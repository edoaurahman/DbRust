use dbrust_core::{Config, Driver, Ssh, Tls};
use eframe::egui;

const KEYRING_SERVICE: &str = "dbrust";

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(default)]
pub struct Profile {
    pub driver: Driver,
    /// Display name; empty = `user@host:port/db`.
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub dbname: String,
    pub save_password: bool,
    pub show_all: bool,
    pub tls: Tls,
    pub ssh: Ssh,
    /// Queries run from the SQL editor, newest first.
    pub history: Vec<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            driver: Driver::Postgres,
            name: String::new(),
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            dbname: "postgres".into(),
            save_password: false,
            show_all: true,
            tls: Tls::Off,
            ssh: Ssh::default(),
            history: Vec::new(),
        }
    }
}

impl Profile {
    /// Keyring key; Postgres keeps the old format so saved passwords survive.
    pub fn key(&self) -> String {
        if self.driver == Driver::Sqlite {
            return format!("sqlite://{}", self.host);
        }
        // Connection-string mode: the (password-free) URI identifies the connection.
        if self.uses_uri() {
            return self.host.clone();
        }
        let base = format!("{}@{}:{}/{}", self.user, self.host, self.port, self.dbname);
        match self.driver {
            Driver::Postgres => base,
            d => format!("{}://{base}", d.scheme()),
        }
    }

    /// MongoDB with a full connection string in `host`.
    pub fn uses_uri(&self) -> bool {
        self.driver == Driver::MongoDb && self.host.starts_with("mongodb")
    }

    pub fn for_driver(driver: Driver) -> Self {
        Self {
            driver,
            port: driver.default_port(),
            user: driver.default_user().into(),
            dbname: driver.default_db().into(),
            ..Default::default()
        }
    }

    pub fn title(&self) -> String {
        if self.name.trim().is_empty() && self.driver == Driver::Sqlite {
            // File name reads better than the full path.
            std::path::Path::new(&self.host).file_name().map_or_else(|| self.key(), |f| f.to_string_lossy().into_owned())
        } else if self.name.trim().is_empty() {
            self.key()
        } else {
            self.name.clone()
        }
    }

    pub fn config(&self, password: &str) -> Config {
        Config {
            driver: self.driver,
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            password: password.into(),
            dbname: self.dbname.clone(),
            tls: self.tls,
            ssh: self.ssh.clone(),
        }
    }

    /// Remember a query run from the SQL editor (deduplicated, newest first).
    pub fn remember(&mut self, sql: &str) {
        const MAX: usize = 100;
        let sql = sql.trim();
        if sql.is_empty() {
            return;
        }
        self.history.retain(|h| h != sql);
        self.history.insert(0, sql.to_string());
        self.history.truncate(MAX);
    }

    pub fn load_password(&self) -> String {
        // SQLite has no password: don't wake the keyring (it can block without a Secret Service).
        if self.driver == Driver::Sqlite {
            return String::new();
        }
        keyring::Entry::new(KEYRING_SERVICE, &self.key())
            .and_then(|e| e.get_password())
            .unwrap_or_default()
    }

    /// Saves or forgets the password depending on `save_password`.
    pub fn store_password(&self, password: &str) -> keyring::Result<()> {
        if self.driver == Driver::Sqlite {
            return Ok(());
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, &self.key())?;
        if self.save_password {
            return entry.set_password(password);
        }
        match entry.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            r => r,
        }
    }
}

pub enum DialogAction {
    Connect,
    Test,
}

/// DBeaver-style "Connection settings" dialog.
/// `test` = last Test Connection result (`None` while running).
pub fn dialog(
    ctx: &egui::Context,
    profile: &mut Profile,
    password: &mut String,
    open: &mut bool,
    test: Option<&Option<Result<String, String>>>,
) -> Option<DialogAction> {
    let mut act = None;
    let resp = egui::Modal::new(egui::Id::unique("connect")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.heading("Connection settings");
        let mut driver = profile.driver;
        ui.horizontal(|ui| {
            for d in Driver::ALL {
                ui.selectable_value(&mut driver, d, format!("{} {}", d.icon(), d.name()));
            }
        });
        if driver != profile.driver {
            // Swap driver defaults, keep what the user typed for host/name.
            // A file path is not a host name: don't carry it across SQLite <-> server drivers.
            let host = if (driver == Driver::Sqlite) == (profile.driver == Driver::Sqlite) {
                std::mem::take(&mut profile.host)
            } else if driver == Driver::Sqlite {
                String::new()
            } else {
                "localhost".into()
            };
            *profile = Profile {
                name: std::mem::take(&mut profile.name),
                host,
                save_password: profile.save_password,
                tls: profile.tls,
                ssh: std::mem::take(&mut profile.ssh),
                history: std::mem::take(&mut profile.history),
                ..Profile::for_driver(driver)
            };
        }
        ui.separator();
        let grid = |ui: &mut egui::Ui, id: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
            egui::Grid::new(id)
                .num_columns(2)
                .spacing([12.0, 8.0])
                .min_col_width(110.0)
                .show(ui, add);
        };
        let key = profile.key();
        grid(ui, "conn_name", &mut |ui| {
            ui.label("Connection name");
            ui.add(
                egui::TextEdit::singleline(&mut profile.name)
                    .hint_text(key.clone())
                    .desired_width(300.0),
            );
            ui.end_row();
        });
        ui.add_space(4.0);
        if profile.driver == Driver::Sqlite {
            ui.group(|ui| {
                ui.strong("Database file");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut profile.host)
                            .hint_text("/path/to/database.db")
                            .desired_width(330.0),
                    );
                    if ui.button("📂 Browse…").clicked() {
                        pick_file(ctx);
                    }
                });
                if let Some(path) = take_picked(ctx) {
                    profile.host = path;
                }
            });
        }
        if profile.driver != Driver::Sqlite {
        ui.group(|ui| {
            ui.strong("Server");
            grid(ui, "conn_server", &mut |ui| {
                if profile.driver == Driver::MongoDb {
                    ui.label("Connect by");
                    ui.horizontal(|ui| {
                        let uri = profile.uses_uri();
                        if ui.selectable_label(!uri, "Host").clicked() && uri {
                            profile.host = "localhost".into();
                        }
                        if ui.selectable_label(uri, "Connection string").clicked() && !uri {
                            profile.host = "mongodb://".into();
                        }
                    });
                    ui.end_row();
                }
                if profile.uses_uri() {
                    ui.label("URI");
                    ui.add(
                        egui::TextEdit::singleline(&mut profile.host)
                            .hint_text("mongodb://user:pass@host:27017/?authSource=admin")
                            .desired_width(300.0),
                    );
                    ui.end_row();
                    // Keep the secret out of the saved profile: it moves to the password field / keyring.
                    if let Some((stripped, pwd)) = split_uri_password(&profile.host) {
                        profile.host = stripped;
                        *password = pwd;
                    }
                } else {
                    field(ui, "Host", &mut profile.host, false);
                    ui.label("Port");
                    ui.add(egui::DragValue::new(&mut profile.port).range(1..=65535));
                    ui.end_row();
                }
                let db = if profile.driver == Driver::Redis { "DB index" } else { "Database" };
                field(ui, db, &mut profile.dbname, false);
            });
            ui.horizontal(|ui| {
                if profile.driver != Driver::Redis {
                    ui.checkbox(&mut profile.show_all, "Show all databases");
                }
                ui.label("SSL / TLS");
                egui::ComboBox::from_id_salt("conn_tls")
                    .selected_text(profile.tls.name())
                    .show_ui(ui, |ui| {
                        for t in Tls::ALL {
                            ui.selectable_value(&mut profile.tls, t, t.name());
                        }
                    })
                    .response
                    .on_hover_text("Require: encrypted, any certificate.\nVerify full: certificate and host name checked.");
            });
        });
        ui.group(|ui| {
            ui.strong("Authentication");
            let uri = profile.uses_uri();
            grid(ui, "conn_auth", &mut |ui| {
                if !uri {
                    field(ui, "Username", &mut profile.user, false);
                }
                field(ui, "Password", password, true);
            });
            if uri {
                ui.weak("Username and options come from the URI; a password typed in the URI moves here.");
            }
            ui.checkbox(&mut profile.save_password, "Save password (OS keyring)");
        });
        ssh_ui(ui, &mut profile.ssh);
        }
        ui.horizontal(|ui| {
            ui.weak("URL:");
            ui.monospace(if profile.uses_uri() || profile.driver == Driver::Sqlite {
                profile.key()
            } else {
                format!("{}://{}@{}:{}/{}", profile.driver.scheme(), profile.user, profile.host, profile.port, profile.dbname)
            });
        });
        match test {
            Some(None) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Testing…");
                });
            }
            Some(Some(Ok(v))) => {
                ui.colored_label(egui::Color32::from_rgb(80, 200, 120), format!("✔ Connected: {v}"));
            }
            Some(Some(Err(e))) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("✖ {e}"));
            }
            None => {}
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("🔍 Test Connection").clicked() {
                act = Some(DialogAction::Test);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    *open = false;
                }
                if ui.button("Connect").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    act = Some(DialogAction::Connect);
                }
            });
        });
    });
    if resp.should_close() {
        *open = false;
    }
    act
}

/// Collapsible "SSH tunnel" group; uses the system ssh client (keys / agent / ~/.ssh/config).
fn ssh_ui(ui: &mut egui::Ui, ssh: &mut Ssh) {
    let title = if ssh.enabled() { format!("🔐 SSH tunnel: {}", ssh.host) } else { "🔐 SSH tunnel (off)".into() };
    let hint = "Uses the system ssh client: keys, agent and ~/.ssh/config work; no password prompt.\nHost/Port above are as seen from the SSH host.";
    egui::CollapsingHeader::new(title).id_salt("conn_ssh").show(ui, |ui| {
        egui::Grid::new("conn_ssh_grid").num_columns(2).spacing([12.0, 8.0]).min_col_width(110.0).show(ui, |ui| {
            ui.label("SSH host");
            ui.add(egui::TextEdit::singleline(&mut ssh.host).hint_text("bastion.example.com or ~/.ssh/config alias").desired_width(300.0));
            ui.end_row();
            ui.label("SSH port");
            ui.add(egui::DragValue::new(&mut ssh.port).range(0..=65535).custom_formatter(|v, _| if v == 0.0 { "default".into() } else { v.to_string() }));
            ui.end_row();
            ui.label("SSH user");
            ui.add(egui::TextEdit::singleline(&mut ssh.user).hint_text("default").desired_width(300.0));
            ui.end_row();
            ui.label("Private key");
            ui.add(egui::TextEdit::singleline(&mut ssh.key).hint_text("~/.ssh/id_ed25519 (empty: agent / default keys)").desired_width(300.0));
            ui.end_row();
        });
    })
    .header_response
    .on_hover_text(hint);
}

#[derive(serde::Deserialize)]
struct DbeaverCred {
    #[serde(rename = "#connection")]
    conn: std::collections::HashMap<String, String>,
}

/// Try to read and decrypt DBeaver credentials.
#[allow(unused_imports)]
fn dbeaver_creds() -> Option<std::collections::HashMap<String, DbeaverCred>> {
    use cbc::Decryptor;
    use aes::Aes128;
    use cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
    use std::fs;
    let base = dirs::data_local_dir()?.join("DBeaverData");
    let creds = base.join("workspace6").join("General").join(".dbeaver").join("credentials-config.json");
    let data = fs::read(creds).ok()?;
    if data.len() < 16 { return None; }
    let iv = &data[..16];
    let ct = &data[16..];
    const KEY: [u8; 16] = [0xba, 0xbb, 0x4a, 0x9f, 0x77, 0x4a, 0xb8, 0x53, 0xc9, 0x6c, 0x2d, 0x65, 0x3d, 0xfe, 0x54, 0x4a];
    let cipher = cbc::Decryptor::<aes::Aes128>::new_from_slices(&KEY, iv).ok()?;
    let buf = ct.to_vec();
    let pt = cipher.decrypt_padded_vec::<Pkcs7>(&buf).ok()?;
    serde_json::from_slice(&pt).ok()
}
/// (profile, password).
pub type DbeaverConn = (Profile, String);

/// Parse DBeaver data-sources.json and return every connection of a supported driver.
pub fn dbeaver_connections() -> Vec<DbeaverConn> {
    use std::fs;
    let Some(creds) = dbeaver_creds() else { return Vec::new(); };
    let Some(base) = dirs::data_local_dir() else { return Vec::new(); };
    let ds = base.join("DBeaverData").join("workspace6").join("General").join(".dbeaver").join("data-sources.json");
    let data = match fs::read_to_string(ds) { Ok(d) => d, Err(_) => return Vec::new() };
    let v: serde_json::Value = match serde_json::from_str(&data) { Ok(v) => v, Err(_) => return Vec::new() };
    let Some(conns) = v.get("connections").and_then(|v| v.as_object()) else { return Vec::new(); };
    let mut out = Vec::new();
    for (id, c) in conns {
        let driver = match c.get("provider").and_then(|v| v.as_str()) {
            Some("postgresql") => Driver::Postgres,
            Some("sqlserver") => Driver::SqlServer,
            Some("clickhouse") => Driver::ClickHouse,
            Some("redis") => Driver::Redis,
            Some("mongodb") => Driver::MongoDb,
            Some("sqlite") => Driver::Sqlite,
            _ => continue,
        };
        let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let cfg = match c.get("configuration") { Some(cfg) => cfg, None => continue };
        let host = cfg.get("host").and_then(|v| v.as_str()).unwrap_or("localhost").to_string();
        // DBeaver stores port as a string ("5432").
        let port = cfg.get("port")
            .and_then(|v| v.as_str().and_then(|s| s.parse().ok()).or(v.as_u64().map(|n| n as u16)))
            .unwrap_or(driver.default_port());
        let db = cfg.get("database").and_then(|v| v.as_str()).unwrap_or(driver.default_db()).to_string();
        let cred = match creds.get(id) {
            Some(c) => match (c.conn.get("user"), c.conn.get("password")) {
                (Some(u), Some(p)) => (u.clone(), p.clone()),
                _ => continue,
            },
            None => continue,
        };
        // A password in credentials-config.json means DBeaver saved it; keep it.
        let save = c.get("save-password").and_then(|v| v.as_bool()).unwrap_or(!cred.1.is_empty());
        let (user, password) = cred;
        let profile = Profile { name, host, port, dbname: db, user, save_password: save, ..Profile::for_driver(driver) };
        out.push((profile, password));
    }
    out
}

/// Import dialog for DBeaver connections.
/// `items`/`selected` must persist across frames (own by the caller): re-reading
/// the DBeaver files and resetting selection every frame would wipe every click.
pub fn import_dbeaver_dialog(
    ctx: &egui::Context,
    items: &[DbeaverConn],
    selected: &mut Vec<bool>,
    out: &mut Vec<Profile>,
    open: &mut bool,
) {
    selected.resize(items.len(), false);
    let resp = egui::Modal::new(egui::Id::unique("import_dbeaver")).show(ctx, |ui| {
        ui.set_width(600.0);
        ui.heading("Import from DBeaver");
        ui.label("Supported connections found in ~/.local/share/DBeaverData");
        ui.separator();
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            egui::Grid::new("imp").num_columns(8).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.strong("✓"); ui.strong("Driver"); ui.strong("Name"); ui.strong("Host"); ui.strong("Port");
                ui.strong("Database"); ui.strong("User"); ui.strong("Save pwd"); ui.end_row();
                for (i, (p, _)) in items.iter().enumerate() {
                    ui.checkbox(&mut selected[i], "");
                    ui.label(format!("{} {}", p.driver.icon(), p.driver.name()));
                    ui.label(&p.name);
                    ui.label(&p.host);
                    ui.label(p.port.to_string());
                    ui.label(&p.dbname);
                    ui.label(&p.user);
                    ui.label(if p.save_password { "yes" } else { "no" });
                    ui.end_row();
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Select All").clicked() { selected.fill(true); }
            if ui.button("Select None").clicked() { selected.fill(false); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() { *open = false; }
                if ui.button("Import Selected").clicked() {
                    for (i, sel) in selected.iter().enumerate() {
                        if *sel {
                            let (prof, pwd) = items[i].clone();
                            if prof.save_password {
                                let _ = prof.store_password(&pwd);
                            }
                            out.push(prof);
                        }
                    }
                    *open = false;
                }
            });
        });
    });
    if resp.should_close() { *open = false; }
}
const PICKED: &str = "dbrust_sqlite_picked";

/// Native "open file" dialog via zenity/kdialog on a thread, so the UI keeps drawing.
// ponytail: Linux only (zenity/kdialog); add the `rfd` crate if other desktops need a picker.
fn pick_file(ctx: &egui::Context) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let filter = "SQLite databases | *.db *.sqlite *.sqlite3 *.db3";
        let tries: [(&str, Vec<&str>); 2] = [
            ("zenity", vec!["--file-selection", "--title=Open SQLite database", "--file-filter", filter, "--file-filter=All files | *"]),
            ("kdialog", vec!["--getopenfilename", ".", "*.db *.sqlite *.sqlite3 *.db3|SQLite databases"]),
        ];
        for (cmd, args) in tries {
            let Ok(out) = std::process::Command::new(cmd).args(args).output() else { continue };
            let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if out.status.success() && !path.is_empty() {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(PICKED), path));
                ctx.request_repaint();
            }
            return; // the tool ran (picked or cancelled): don't open a second dialog
        }
    });
}

fn take_picked(ctx: &egui::Context) -> Option<String> {
    ctx.data_mut(|d| d.remove_temp::<String>(egui::Id::unique(PICKED)))
}

/// `mongodb://user:p%40ss@host/…` -> (`mongodb://user@host/…`, `p@ss`); `None` without a password.
fn split_uri_password(uri: &str) -> Option<(String, String)> {
    let (scheme, rest) = uri.split_once("://")?;
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let at = rest[..authority_end].rfind('@')?;
    let (user, pwd) = rest[..at].split_once(':')?;
    Some((format!("{scheme}://{user}{}", &rest[at..]), percent_decode(pwd)))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}


fn field(ui: &mut egui::Ui, label: &str, value: &mut String, secret: bool) {
    ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(secret)
            .desired_width(300.0),
    );
    ui.end_row();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_password_from_uri() {
        let (uri, pwd) = split_uri_password("mongodb://user:p%23ss!w0rd%40x@db.example.com:27017/").unwrap();
        assert_eq!((uri.as_str(), pwd.as_str()), ("mongodb://user@db.example.com:27017/", "p#ss!w0rd@x"));
        let (uri, pwd) = split_uri_password("mongodb+srv://a:b@c.net/db?authSource=x&w=1").unwrap();
        assert_eq!((uri.as_str(), pwd.as_str()), ("mongodb+srv://a@c.net/db?authSource=x&w=1", "b"));
        assert!(split_uri_password("mongodb://user@host:27017/").is_none());
        assert!(split_uri_password("mongodb://host/?x=a:b@c").is_none());
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn remembers_history() {
        let mut p = Profile::default();
        for q in ["select 1", "  ", "select 2", "select 1 "] {
            p.remember(q);
        }
        assert_eq!(p.history, ["select 1", "select 2"]);
        (0..150).for_each(|i| p.remember(&format!("q{i}")));
        assert_eq!((p.history.len(), p.history[0].as_str()), (100, "q149"));
    }
}
