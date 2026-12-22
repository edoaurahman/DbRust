#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod complete;
mod connection;
mod er;
mod export;
mod grid;
mod navigator;
mod pending;
mod tabs;
mod update;
mod worker;

use std::collections::{BTreeMap, HashSet};

use connection::{DbeaverConn, DialogAction, Profile, import_dbeaver_dialog};
use eframe::egui;
use navigator::{Nav, Schema};
use tabs::{Action, Kind, Tab};
use worker::{Cmd, ConnId, Reply, Worker};

/// Reserved id for "Test Connection" replies; real connections start at 1.
const TEST_CONN: ConnId = 0;
const WORKSPACE_KEY: &str = "workspace";

/// One entry in the Database Navigator.
struct Conn {
    id: ConnId,
    profile: Profile,
    password: String,
    connected: bool,
    connecting: bool,
    schemas: BTreeMap<String, Schema>,
    databases: Vec<String>,
    /// Metadata already requested, so the tree doesn't re-ask every frame.
    requested: HashSet<String>,
}

impl Conn {
    fn new(id: ConnId, profile: Profile) -> Self {
        let password = if profile.save_password {
            profile.load_password()
        } else {
            String::new()
        };
        Self {
            id,
            profile,
            password,
            connected: false,
            connecting: false,
            schemas: BTreeMap::new(),
            databases: Vec::new(),
            requested: HashSet::new(),
        }
    }

    fn reset_tree(&mut self) {
        self.schemas.clear();
        self.requested.clear();
    }
}

/// Connection dialog state: edits a copy, applied on Connect.
struct Edit {
    /// `None` = new connection.
    conn: Option<ConnId>,
    profile: Profile,
    password: String,
    /// Test Connection result; `Some(None)` while running.
    test: Option<Option<Result<String, String>>>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Workspace {
    /// Profile + "was connected" (reconnect on startup).
    conns: Vec<(Profile, bool)>,
    /// Index into `conns` + content.
    tabs: Vec<(Option<usize>, Kind)>,
    active: usize,
}

struct App {
    worker: Worker,
    conns: Vec<Conn>,
    next_conn: ConnId,
    edit: Option<Edit>,
    /// `Some` while the Import from DBeaver dialog is open; holds the scanned
    /// connections plus per-row selection so clicks survive across frames.
    import_dbeaver: Option<(Vec<DbeaverConn>, Vec<bool>)>,
    import_list: Vec<Profile>,
    appearance: appearance::Appearance,
    settings_open: bool,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    /// Tab id waiting for "discard unsaved changes?" before closing.
    closing: Option<u64>,
    status: String,
    ctx: egui::Context,
}

const UPDATE: &str = "dbrust_update";

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let get = |k: &str| cc.storage.and_then(|s| s.get_string(k));
        let mut ws: Workspace = cc
            .storage
            .and_then(|s| eframe::get_value(s, WORKSPACE_KEY))
            .unwrap_or_default();
        // Migrate the old single-profile format.
        if ws.conns.is_empty()
            && let Some(p) = cc
                .storage
                .and_then(|s| eframe::get_value::<Profile>(s, eframe::APP_KEY))
        {
            let connected = get("connected").is_some_and(|v| v == "true");
            ws.conns.push((p, connected));
            let kinds: Vec<Kind> = cc
                .storage
                .and_then(|s| eframe::get_value(s, "tabs"))
                .unwrap_or_default();
            ws.tabs = kinds.into_iter().map(|k| (Some(0), k)).collect();
        }
        let mut app = Self {
            worker: Worker::spawn(cc.egui_ctx.clone()),
            conns: Vec::new(),
            next_conn: 1,
            edit: None,
            import_dbeaver: None,
            import_list: Vec::new(),
            appearance: Default::default(),
            settings_open: false,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            closing: None,
            status: String::new(),
            ctx: cc.egui_ctx.clone(),
        };
        app.appearance = cc.storage.and_then(|s| eframe::get_value(s, appearance::KEY)).unwrap_or_default();
        app.appearance.apply(&cc.egui_ctx);
        if app.appearance.check_updates {
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                if let Some(tag) = update::latest() {
                    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(UPDATE), tag));
                    ctx.request_repaint();
                }
            });
        }
        let mut reconnect = Vec::new();
        for (p, connected) in ws.conns {
            let id = app.add_conn(p);
            if connected {
                reconnect.push(id);
            }
        }
        let ids: Vec<ConnId> = app.conns.iter().map(|c| c.id).collect();
        for (i, kind) in ws.tabs {
            let conn = i.and_then(|i| ids.get(i).copied()).unwrap_or(TEST_CONN);
            app.add_tab(conn, kind);
        }
        if app.tabs.is_empty() {
            app.add_tab(ids.first().copied().unwrap_or(TEST_CONN), Kind::Sql(String::new()));
        }
        app.active = ws.active.min(app.tabs.len() - 1);
        // DBeaver-like: reopen where we left off.
        for id in reconnect {
            app.connect(id);
        }
        if app.conns.is_empty() {
            app.new_connection();
        }
        app
    }

    fn add_conn(&mut self, p: Profile) -> ConnId {
        let id = self.next_conn;
        self.next_conn += 1;
        self.conns.push(Conn::new(id, p));
        id
    }

    fn conn(&self, id: ConnId) -> Option<&Conn> {
        self.conns.iter().find(|c| c.id == id)
    }

    fn conn_mut(&mut self, id: ConnId) -> Option<&mut Conn> {
        self.conns.iter_mut().find(|c| c.id == id)
    }

    fn new_connection(&mut self) {
        self.edit = Some(Edit {
            conn: None,
            profile: Profile::default(),
            password: String::new(),
            test: None,
        });
    }

    fn edit_connection(&mut self, id: ConnId) {
        if let Some(c) = self.conn(id) {
            self.edit = Some(Edit {
                conn: Some(id),
                profile: c.profile.clone(),
                password: c.password.clone(),
                test: None,
            });
        }
    }

    fn connect(&mut self, id: ConnId) {
        let Some(c) = self.conns.iter_mut().find(|c| c.id == id) else {
            return;
        };
        // Keyring calls can block for long without a Secret Service: keep them off the UI thread.
        let (profile, password) = (c.profile.clone(), c.password.clone());
        std::thread::spawn(move || {
            if let Err(e) = profile.store_password(&password) {
                eprintln!("keyring: {e}");
            }
        });
        c.reset_tree();
        c.connected = false;
        c.connecting = true;
        self.status = format!("Connecting to {}…", c.profile.title());
        let cfg = Box::new(c.profile.config(&c.password));
        self.worker.send(id, Cmd::Connect(cfg));
    }

    fn disconnect(&mut self, id: ConnId) {
        self.worker.send(id, Cmd::Disconnect);
        if let Some(c) = self.conn_mut(id) {
            c.reset_tree();
            c.connected = false;
            c.connecting = false;
        }
    }

    fn delete(&mut self, id: ConnId) {
        self.disconnect(id);
        self.conns.retain(|c| c.id != id);
        // Orphaned editors stay open; user can rebind them via the tab's connection picker.
        for t in self.tabs.iter_mut().filter(|t| t.conn == id) {
            t.conn = TEST_CONN;
        }
    }

    fn refresh(&mut self, id: ConnId) {
        if let Some(c) = self.conn_mut(id) {
            c.reset_tree();
        }
        self.worker.send(id, Cmd::Schemas);
        self.worker.send(id, Cmd::Databases);
    }

    fn request(&mut self, id: ConnId, key: String, cmd: Cmd) {
        if self.conn_mut(id).is_some_and(|c| c.requested.insert(key)) {
            self.worker.send(id, cmd);
        }
    }

    fn add_tab(&mut self, conn: ConnId, kind: Kind) {
        self.tabs.push(Tab::new(self.next_id, conn, kind));
        self.next_id += 1;
        self.active = self.tabs.len() - 1;
    }

    /// New script bound to the active tab's connection (DBeaver behaviour).
    fn new_script(&mut self) {
        let conn = self.tabs.get(self.active).map_or(TEST_CONN, |t| t.conn);
        self.add_tab(conn, Kind::Sql(String::new()));
    }

    fn close_tab(&mut self, i: usize) {
        self.tabs.remove(i);
        if self.active > i || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            let conn = self.conns.first().map_or(TEST_CONN, |c| c.id);
            self.add_tab(conn, Kind::Sql(String::new()));
        }
    }

    fn open_table(&mut self, conn: ConnId, schema: String, table: String) {
        if let Some(i) = self.tabs.iter().position(|t| t.is_table(conn, &schema, &table)) {
            self.active = i;
            return;
        }
        self.add_tab(
            conn,
            Kind::Table {
                schema,
                table,
                data: true,
                offset: 0,
            },
        );
        self.execute();
    }

    /// Runs the active tab: table page, or the SQL statement at the caret / selection.
    fn execute(&mut self) {
        self.run(false);
    }

    /// `script`: every statement of the SQL editor, one result tab each (Alt+X).
    fn run(&mut self, script: bool) {
        let tab = &self.tabs[self.active];
        let Some(driver) = self.conn(tab.conn).filter(|c| c.connected).map(|c| c.profile.driver) else {
            return;
        };
        let tab = &mut self.tabs[self.active];
        if tab.out.busy {
            return;
        }
        let conn = tab.conn;
        if script && matches!(tab.kind, Kind::Sql(_)) && !matches!(driver, dbrust_core::Driver::Redis | dbrust_core::Driver::MongoDb) {
            if let Some(stmts) = tab.script() {
                tab.out.busy = true;
                self.worker.send(conn, Cmd::Script(tab.id, stmts.clone()));
                if let Some(c) = self.conn_mut(conn) {
                    stmts.iter().for_each(|s| c.profile.remember(s));
                }
            }
            return;
        }
        let sql = match tab.kind {
            Kind::Sql(_) => tab.query_at_caret(&self.ctx, driver),
            _ => tab.query(driver),
        };
        if matches!(tab.kind, Kind::Sql(_))
            && let Some(sql) = sql.clone()
            && let Some(c) = self.conn_mut(conn)
        {
            c.profile.remember(&sql);
        }
        let tab = &mut self.tabs[self.active];
        if let Some(sql) = sql {
            tab.out.fetched_size = tab.out.page();
            tab.out.busy = true;
            self.worker.send(tab.conn, Cmd::Run(tab.id, sql));
        }
    }

    fn poll(&mut self) {
        while let Ok((id, reply)) = self.worker.rx.try_recv() {
            if let Reply::Test(r) = reply {
                if let Some(e) = &mut self.edit {
                    e.test = Some(Some(r));
                }
                continue;
            }
            if let Reply::Er(tab, r) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    match r {
                        Ok(tables) => t.er.set(tables),
                        Err(e) => (t.er.error, t.er.loading) = (Some(e), false),
                    }
                }
                continue;
            }
            if let Reply::Saved(tab, r) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    t.out.saved(r);
                }
                continue;
            }
            if let Reply::Counted(tab, sql, r) = reply {
                if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
                    let t = &mut self.tabs[i];
                    t.out.counted(sql, r);
                    if std::mem::take(&mut t.out.goto_last) && t.goto_last() {
                        let prev = std::mem::replace(&mut self.active, i);
                        self.execute();
                        self.active = prev;
                    }
                }
                continue;
            }
            if let Reply::Note(tab, r) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    t.out.note(r);
                }
                continue;
            }
            if let Reply::Result(tab, r) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    t.out.finish(r);
                }
                continue;
            }
            if let Reply::Ddl(tab, r) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    (t.ddl, t.ddl_loading) = (Some(r), false);
                }
                continue;
            }
            if let Reply::Script(tab, done) = reply {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    t.out.script(done);
                }
                continue;
            }
            let Some(c) = self.conns.iter_mut().find(|c| c.id == id) else {
                continue;
            };
            match reply {
                Reply::Connected => {
                    c.connected = true;
                    c.connecting = false;
                    self.status = format!("Connected to {}", c.profile.title());
                }
                Reply::Schemas(schemas) => {
                    c.schemas = schemas.into_iter().map(|s| (s, Schema::default())).collect();
                }
                Reply::Databases(dbs) => c.databases = dbs,
                Reply::Tables(schema, tables) => {
                    c.schemas.entry(schema).or_default().tables = Some(tables);
                }
                Reply::Columns(schema, table, cols) => {
                    c.schemas.entry(schema).or_default().columns.insert(table, cols);
                }
                Reply::Error(e) => {
                    let failed = c.connecting;
                    c.connecting = false;
                    self.status = format!("{}: {e}", c.profile.title());
                    if failed {
                        self.edit_connection(id);
                        if let Some(ed) = &mut self.edit {
                            ed.test = Some(Some(Err(e)));
                        }
                    }
                }
                Reply::Result(..) | Reply::Script(..) | Reply::Ddl(..) | Reply::Saved(..) | Reply::Counted(..) | Reply::Note(..) | Reply::Er(..) | Reply::Test(_) => {
                    unreachable!("handled above")
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (run, script, new) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
                {
                    let hit = i.consume_key(egui::Modifiers::ALT, egui::Key::X);
                    // The key also arrives as typed text: keep it out of the editor.
                    if hit {
                        i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t.eq_ignore_ascii_case("x")));
                    }
                    hit
                },
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::CloseBracket),
            )
        });
        if run {
            self.execute();
        }
        if script {
            self.run(true);
        }
        // Cancel button in a result bar.
        if ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("dbrust_cancel"))).is_some() {
            self.worker.send(self.tabs[self.active].conn, Cmd::Cancel);
        }
        if new {
            self.new_script();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("🔌 New Connection").clicked() {
                self.new_connection();
            }
            if ui.button("📥 Import DBeaver").clicked() {
                let items = connection::dbeaver_connections();
                let selected = vec![false; items.len()];
                self.import_dbeaver = Some((items, selected));
            }
            if let Some(tag) = ui.ctx().data(|d| d.get_temp::<String>(egui::Id::unique(UPDATE))) {
                ui.hyperlink_to(format!("⬆ {tag} available"), update::url(&tag));
            }
            if ui.button("⚙ Appearance").clicked() {
                self.settings_open = !self.settings_open;
            }
            ui.separator();
            if ui
                .button("📝 SQL Editor")
                .on_hover_text("New script (Ctrl+])")
                .clicked()
            {
                self.new_script();
            }
            // Active datasource picker, like DBeaver's toolbar combo.
            let tab = &self.tabs[self.active];
            let cur = self.conn(tab.conn).map_or("🗄 <N/A>".into(), |c| format!("{} {}", c.profile.driver.icon(), c.profile.title()));
            let mut pick = tab.conn;
            egui::ComboBox::from_id_salt("datasource")
                .selected_text(cur)
                .width(200.0)
                .show_ui(ui, |ui| {
                    for c in &self.conns {
                        ui.selectable_value(&mut pick, c.id, format!("{} {}", c.profile.driver.icon(), c.profile.title()));
                    }
                });
            if pick != self.tabs[self.active].conn {
                self.tabs[self.active].conn = pick;
                if self.conn(pick).is_some_and(|c| !c.connected && !c.connecting) {
                    self.connect(pick);
                }
            }
            let tab = &self.tabs[self.active];
            let can_run = self.conn(tab.conn).is_some_and(|c| c.connected) && !tab.out.busy;
            if ui
                .add_enabled(can_run, egui::Button::new("▶ Execute"))
                .on_hover_text("Run the statement at the caret, or the selection (Ctrl+Enter)")
                .clicked()
            {
                self.execute();
            }
            let script = can_run && matches!(self.tabs[self.active].kind, Kind::Sql(_));
            let history = self.conn(self.tabs[self.active].conn).map(|c| c.profile.history.clone()).unwrap_or_default();
            let mut open_sql = None;
            ui.add_enabled_ui(!history.is_empty(), |ui| {
                ui.menu_button("⟲ History", |ui| {
                    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                        for h in &history {
                            let line: String = h.split_whitespace().collect::<Vec<_>>().join(" ");
                            let short: String = line.chars().take(90).collect();
                            let label = if short.len() < line.len() { format!("{short}…") } else { short };
                            if ui.button(egui::RichText::new(label).monospace()).on_hover_text(h.as_str()).clicked() {
                                open_sql = Some(h.clone());
                                ui.close();
                            }
                        }
                    });
                })
                .response
                .on_hover_text("Query history of this connection (opens in a new script)");
            });
            if let Some(sql) = open_sql {
                let conn = self.tabs[self.active].conn;
                self.add_tab(conn, Kind::Sql(sql));
            }
            if ui
                .add_enabled(script, egui::Button::new("⏩ Script"))
                .on_hover_text("Run every statement, one result tab each (Alt+X)")
                .clicked()
            {
                self.run(true);
            }
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let c = self.conn(self.tabs[self.active].conn);
            let (color, text) = match c {
                Some(c) if c.connected => (egui::Color32::from_rgb(80, 200, 120), c.profile.title()),
                Some(c) if c.connecting => (egui::Color32::from_rgb(230, 180, 60), "Connecting…".into()),
                _ => (egui::Color32::GRAY, "No connection".into()),
            };
            ui.colored_label(color, "●");
            ui.label(text);
            ui.separator();
            ui.add(egui::Label::new(self.status.lines().next().unwrap_or_default()).truncate()).on_hover_text(&self.status);
        });
    }

    fn navigator(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("Database Navigator");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("➕").on_hover_text("New Connection").clicked() {
                    self.new_connection();
                }
            });
        });
        ui.separator();
        let actions: Vec<(ConnId, Vec<Nav>)> = egui::ScrollArea::both()
            .auto_shrink(false)
            .show(ui, |ui| {
                self.conns
                    .iter()
                    .map(|c| {
                        let (title, hint) = (c.profile.title(), c.profile.key());
                        let tree = navigator::Tree {
                            root: &title,
                            icon: c.profile.driver.icon(),
                            hint: &hint,
                            connected: c.connected,
                            connecting: c.connecting,
                            active_db: &c.profile.dbname,
                            databases: (c.profile.show_all && !c.databases.is_empty()).then_some(c.databases.as_slice()),
                            schemas: &c.schemas,
                            driver: c.profile.driver,
                        };
                        (c.id, ui.push_id(c.id, |ui| navigator::show(ui, &tree)).inner)
                    })
                    .collect()
            })
            .inner;
        for (id, navs) in actions {
            for nav in navs {
                self.nav(id, nav);
            }
        }
    }

    fn nav(&mut self, id: ConnId, nav: Nav) {
        match nav {
            Nav::Connect => self.connect(id),
            Nav::NewScript => self.add_tab(id, Kind::Sql(String::new())),
            Nav::SwitchDb(db) => {
                if let Some(c) = self.conn_mut(id) {
                    c.profile.dbname = db;
                }
                self.connect(id);
            }
            Nav::EditConnection => self.edit_connection(id),
            Nav::Disconnect => self.disconnect(id),
            Nav::Delete => self.delete(id),
            Nav::Refresh => self.refresh(id),
            Nav::RefreshSchema(s) => {
                if let Some(c) = self.conn_mut(id) {
                    c.schemas.insert(s.clone(), Schema::default());
                    let prefix = format!("{s}.");
                    c.requested.retain(|k| *k != s && !k.starts_with(&prefix));
                }
                self.request(id, s.clone(), Cmd::Tables(s));
            }
            Nav::RefreshTable(s, t) => {
                let key = format!("{s}.{t}");
                if let Some(c) = self.conn_mut(id) {
                    if let Some(schema) = c.schemas.get_mut(&s) {
                        schema.columns.remove(&t);
                    }
                    c.requested.remove(&key);
                }
                self.request(id, key, Cmd::Columns(s, t));
            }
            Nav::Tables(s) => self.request(id, s.clone(), Cmd::Tables(s)),
            Nav::Columns(s, t) => self.request(id, format!("{s}.{t}"), Cmd::Columns(s, t)),
            Nav::Open(s, t) => self.open_table(id, s, t),
            Nav::Er(s) => {
                let open = self.tabs.iter().position(|t| t.conn == id && matches!(&t.kind, Kind::Er(x) if *x == s));
                match open {
                    Some(i) => self.active = i,
                    None => self.add_tab(id, Kind::Er(s)),
                }
            }
            Nav::Script(sql) => self.add_tab(id, Kind::Sql(sql)),
            Nav::CreateTable(s) => {
                let driver = self.conn(id).map_or_else(Default::default, |c| c.profile.driver);
                self.add_tab(id, Kind::Sql(dbrust_core::create_table_template(driver, &s)));
            }
            Nav::Select(s, t) => {
                let driver = self.conn(id).map_or_else(Default::default, |c| c.profile.driver);
                let sql = dbrust_core::page_query(driver, &s, &t, &dbrust_core::Page { limit: Some(tabs::PAGE), ..Default::default() });
                self.add_tab(id, Kind::Sql(sql));
            }
        }
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        // A lone script can't be closed: closing it would just reopen a fresh Script-N.
        let closable = self.tabs.len() > 1 || !matches!(self.tabs[0].kind, Kind::Sql(_));
        ui.horizontal_wrapped(|ui| {
            for (i, tab) in self.tabs.iter().enumerate() {
                let conn = self.conn(tab.conn).map_or("<N/A>".into(), |c| c.profile.title());
                let dirty = if tab.dirty() { "● " } else { "" };
                let r = ui
                    .selectable_label(i == self.active, format!("{dirty}{}", tab.label()))
                    .on_hover_text(conn);
                if r.clicked() {
                    self.active = i;
                }
                if closable
                    && (ui.small_button("×").on_hover_text("Close").clicked() || r.middle_clicked())
                {
                    close = Some(i);
                }
                ui.separator();
            }
        });
        match close {
            Some(i) if self.tabs[i].dirty() => self.closing = Some(self.tabs[i].id),
            Some(i) => self.close_tab(i),
            None => {}
        }
        let Some(id) = self.closing else { return };
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
            self.closing = None;
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("close_dirty")).show(ui.ctx(), |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!("{} has {} unsaved change(s).", self.tabs[i].label(), self.tabs[i].out.pending.count()));
            ui.horizontal(|ui| {
                if ui.button("Discard and close").clicked() {
                    return Some(true);
                }
                ui.button("Keep editing").clicked().then_some(false)
            })
            .inner
        });
        match modal.inner {
            Some(true) => {
                self.closing = None;
                self.close_tab(i);
            }
            Some(false) => {
                self.closing = None;
                self.active = i;
            }
            None if modal.should_close() => self.closing = None,
            None => {}
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        self.tab_strip(ui);
        ui.separator();
        let tab = &mut self.tabs[self.active];
        let conn = tab.conn;
        let empty = BTreeMap::new();
        let c = self.conns.iter().find(|c| c.id == conn);
        let schemas = c.map_or(&empty, |c| &c.schemas);
        let driver = c.map_or_else(Default::default, |c| c.profile.driver);
        let live = c.is_some_and(|c| c.connected).then_some(driver);
        let cols = match &tab.kind {
            Kind::Table { schema, table, .. } => schemas.get(schema).and_then(|s| s.columns.get(table)),
            Kind::Sql(_) | Kind::Er(_) => None,
        };
        match tab.ui(ui, live, cols.map(Vec::as_slice), schemas) {
            Some(Action::Execute) => self.execute(),
            Some(Action::Save(stmts)) => {
                let tab = &mut self.tabs[self.active];
                if let Some(page) = tab.query(driver).filter(|_| !tab.out.busy && !stmts.is_empty()) {
                    tab.out.fetched_size = tab.out.page();
                    tab.out.busy = true;
                    self.worker.send(conn, Cmd::Save(tab.id, stmts, page));
                }
            }
            Some(Action::Count) => {
                let tab = &mut self.tabs[self.active];
                if let Some(sql) = tab.count_query(driver).filter(|_| live.is_some()) {
                    self.worker.send(conn, Cmd::Count(tab.id, sql));
                } else {
                    tab.out.goto_last = false;
                }
            }
            Some(Action::FetchMore) => {
                let tab = &mut self.tabs[self.active];
                if let Some(sql) = tab.more_query(driver).filter(|_| live.is_some() && !tab.out.busy) {
                    (tab.out.busy, tab.out.appending) = (true, true);
                    self.worker.send(conn, Cmd::Run(tab.id, sql));
                }
            }
            Some(Action::Export(format)) => {
                let tab = &self.tabs[self.active];
                // Table data: every row the filters match. Script: the rows on screen.
                let sql = tab.all_query(driver).filter(|_| live.is_some());
                let rows = tab.out.result.clone();
                let (id, name) = (tab.id, tab.export_name());
                let (tx, ctx) = (self.worker.sender(), ui.ctx().clone());
                // The save dialog blocks: run it off the UI thread.
                std::thread::spawn(move || {
                    let Some(path) = export::save_dialog(&format!("{name}.{}", format.ext())) else { return };
                    match (sql, rows) {
                        (Some(sql), _) => drop(tx.send((conn, Cmd::Export(id, sql, format, path, name)))),
                        (None, Some(q)) => {
                            let rows: Vec<export::Row> = q.rows.iter().map(|r| r.iter().map(Option::as_deref).collect()).collect();
                            let text = export::render(format, &q.columns, &rows, &name);
                            let note = std::fs::write(&path, text)
                                .map(|()| format!("✔ Exported {} row(s) to {}", q.rows.len(), path.display()))
                                .map_err(|e| format!("Export failed: {e}"));
                            let _ = tx.send((conn, Cmd::Note(id, note)));
                        }
                        (None, None) => {}
                    }
                    ctx.request_repaint();
                });
            }
            Some(Action::ImportCsv) => {
                let slot = self.tabs[self.active].out.import.clone();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let Some(path) = export::open_dialog("Import CSV", "CSV / TSV | *.csv *.tsv *.txt") else { return };
                    let r = std::fs::read(&path)
                        .map(|b| export::parse_csv(&String::from_utf8_lossy(&b)))
                        .map_err(|e| format!("Import failed: {e}"));
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(r);
                    }
                    ctx.request_repaint();
                });
            }
            Some(Action::Ddl(schema, table)) => {
                let tab = &self.tabs[self.active];
                self.worker.send(conn, Cmd::Ddl(tab.id, schema, table));
            }
            Some(Action::LoadEr(schema)) => {
                let tab = &mut self.tabs[self.active];
                tab.er.loading = true;
                tab.er.error = None;
                self.worker.send(conn, Cmd::Er(tab.id, schema));
            }
            Some(Action::CustomQuery) => {
                let driver = self.conn(conn).map_or_else(Default::default, |c| c.profile.driver);
                if let Some(sql) = self.tabs[self.active].query(driver) {
                    self.add_tab(conn, Kind::Sql(sql));
                    self.execute();
                }
            }
            Some(Action::Need(needs)) => {
                for n in needs {
                    match n {
                        complete::Need::Tables(s) => self.request(conn, s.clone(), Cmd::Tables(s)),
                        complete::Need::Columns(s, t) => {
                            self.request(conn, format!("{s}.{t}"), Cmd::Columns(s, t))
                        }
                    }
                }
            }
            Some(Action::Columns(s, t)) => self.request(conn, format!("{s}.{t}"), Cmd::Columns(s, t)),
            None => {}
        }
    }

    fn import_dialog(&mut self, ctx: &egui::Context) {
        let Some((items, selected)) = &mut self.import_dbeaver else { return };
        let mut open = true;
        import_dbeaver_dialog(ctx, items, selected, &mut self.import_list, &mut open);
        let to_add = std::mem::take(&mut self.import_list);
        let count = to_add.len();
        for p in to_add {
            let id = self.add_conn(p);
            self.connect(id);
        }
        if count > 0 {
            self.status = format!("Imported {count} connection(s) from DBeaver");
        }
        if !open {
            self.import_dbeaver = None;
        }
    }

    fn dialog(&mut self, ctx: &egui::Context) {
        let Some(e) = &mut self.edit else {
            return;
        };
        let mut open = true;
        let act = connection::dialog(ctx, &mut e.profile, &mut e.password, &mut open, e.test.as_ref());
        match act {
            Some(DialogAction::Test) => {
                e.test = Some(None);
                let cfg = Box::new(e.profile.config(&e.password));
                self.worker.send(TEST_CONN, Cmd::Test(cfg));
            }
            Some(DialogAction::Connect) => {
                let e = self.edit.take().expect("checked above");
                let id = match e.conn.and_then(|id| self.conn_mut(id)) {
                    Some(c) => {
                        // Rename/move: drop the keyring entry stored under the old key.
                        if c.profile.key() != e.profile.key() {
                            let old = Profile { save_password: false, ..c.profile.clone() };
                            std::thread::spawn(move || old.store_password(""));
                        }
                        c.profile = e.profile;
                        c.password = e.password;
                        c.id
                    }
                    None => {
                        let id = self.add_conn(e.profile);
                        if let Some(c) = self.conn_mut(id) {
                            c.password = e.password;
                        }
                        // Fresh connection: point an empty script at it.
                        if let Some(t) = self.tabs.get_mut(self.active)
                            && self.conns.iter().all(|c| c.id != t.conn)
                        {
                            t.conn = id;
                        }
                        id
                    }
                };
                self.connect(id);
            }
            None => {}
        }
        if !open {
            self.edit = None;
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let ws = Workspace {
            conns: self
                .conns
                .iter()
                .map(|c| (c.profile.clone(), c.connected || c.connecting))
                .collect(),
            tabs: self
                .tabs
                .iter()
                .map(|t| (self.conns.iter().position(|c| c.id == t.conn), t.kind.clone()))
                .collect(),
            active: self.active,
        };
        eframe::set_value(storage, WORKSPACE_KEY, &ws);
        eframe::set_value(storage, appearance::KEY, &self.appearance);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        self.dialog(&ctx);
        self.import_dialog(&ctx);
        let mut open = self.settings_open;
        egui::Window::new("⚙ Appearance")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(&ctx, |ui| {
                if self.appearance.ui(ui) {
                    self.appearance.apply(&ctx);
                }
            });
        self.settings_open = open;
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("nav")
            .resizable(true)
            .default_size(280.0)
            .show(ui, |ui| self.navigator(ui));
        egui::CentralPanel::default().show(ui, |ui| self.editor(ui));
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native("DbRust", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
