use dbrust_core::Config;
use eframe::egui;

const KEYRING_SERVICE: &str = "dbrust";

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Profile {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub dbname: String,
    pub save_password: bool,
    #[serde(default)]
    pub show_all: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            dbname: "postgres".into(),
            save_password: false,
            show_all: true,
        }
    }
}

impl Profile {
    pub fn key(&self) -> String {
        format!("{}@{}:{}/{}", self.user, self.host, self.port, self.dbname)
    }

    pub fn config(&self, password: &str) -> Config {
        let mut c = Config::new();
        c.host(&self.host)
            .port(self.port)
            .user(&self.user)
            .dbname(&self.dbname);
        if !password.is_empty() {
            c.password(password);
        }
        c.application_name("DbRust");
        c
    }

    pub fn load_password(&self) -> String {
        keyring::Entry::new(KEYRING_SERVICE, &self.key())
            .and_then(|e| e.get_password())
            .unwrap_or_default()
    }

    /// Saves or forgets the password depending on `save_password`.
    pub fn store_password(&self, password: &str) -> keyring::Result<()> {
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

/// DBeaver-style "Connect to a database" dialog. Returns true when Connect is pressed.
pub fn dialog(
    ctx: &egui::Context,
    profile: &mut Profile,
    password: &mut String,
    open: &mut bool,
) -> bool {
    let mut connect = false;
    let resp = egui::Modal::new(egui::Id::unique("connect")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.heading("Connect to a database");
        ui.label("🐘 PostgreSQL");
        ui.separator();
        egui::Grid::new("conn")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                field(ui, "Host", &mut profile.host, false);
                ui.label("Port");
                ui.add(egui::DragValue::new(&mut profile.port));
                ui.end_row();
                field(ui, "Database", &mut profile.dbname, false);
                field(ui, "Username", &mut profile.user, false);
                field(ui, "Password", password, true);
            });
        ui.checkbox(&mut profile.show_all, "Show all databases");
        ui.checkbox(&mut profile.save_password, "Save password (OS keyring)");
        ui.separator();
        ui.horizontal(|ui| {
            connect =
                ui.button("Connect").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Cancel").clicked() {
                *open = false;
            }
        });
    });
    if resp.should_close() {
        *open = false;
    }
    connect
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, secret: bool) {
    ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(secret)
            .desired_width(260.0),
    );
    ui.end_row();
}
