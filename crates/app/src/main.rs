#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod connection;
mod grid;
mod navigator;
mod tabs;
mod worker;

use std::collections::{BTreeMap, HashSet};

use connection::Profile;
use dbrust_core::quote_ident;
use eframe::egui;
use navigator::{Nav, Schema};
use tabs::{Action, Kind, Tab};
use worker::{Cmd, Reply, Worker};

struct App {
    worker: Worker,
    profile: Profile,
    password: String,
    show_connect: bool,
    connected: bool,
    connecting: bool,
    schemas: BTreeMap<String, Schema>,
    databases: Vec<String>,
    /// Metadata already requested, so the tree doesn't re-ask every frame.
    requested: HashSet<String>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    status: String,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let profile: Profile = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let password = if profile.save_password {
            profile.load_password()
        } else {
            String::new()
        };
        Self {
            worker: Worker::spawn(cc.egui_ctx.clone()),
            profile,
            password,
            show_connect: true,
            connected: false,
            connecting: false,
            schemas: BTreeMap::new(),
            databases: Vec::new(),
            requested: HashSet::new(),
            tabs: vec![Tab::new(1, Kind::Sql("SELECT version();".into()))],
            active: 0,
            next_id: 2,
            status: "Disconnected".into(),
        }
    }

    fn connect(&mut self) {
        if let Err(e) = self.profile.store_password(&self.password) {
            self.status = format!("Keyring: {e}");
        }
        self.reset_tree();
        self.connected = false;
        self.connecting = true;
        self.show_connect = false;
        self.status = format!("Connecting to {}…", self.profile.key());
        self.worker
            .send(Cmd::Connect(Box::new(self.profile.config(&self.password))));
    }

    fn disconnect(&mut self) {
        self.worker.send(Cmd::Disconnect);
        self.reset_tree();
        self.connected = false;
        self.status = "Disconnected".into();
    }

    fn refresh(&mut self) {
        self.reset_tree();
        self.worker.send(Cmd::Schemas);
        self.worker.send(Cmd::Databases);
    }

    fn reset_tree(&mut self) {
        self.schemas.clear();
        self.requested.clear();
    }

    fn request(&mut self, key: String, cmd: Cmd) {
        if self.requested.insert(key) {
            self.worker.send(cmd);
        }
    }

    fn add_tab(&mut self, kind: Kind) {
        self.tabs.push(Tab::new(self.next_id, kind));
        self.next_id += 1;
        self.active = self.tabs.len() - 1;
    }

    fn close_tab(&mut self, i: usize) {
        self.tabs.remove(i);
        if self.active > i || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.add_tab(Kind::Sql(String::new()));
        }
    }

    fn open_table(&mut self, schema: String, table: String) {
        if let Some(i) = self.tabs.iter().position(|t| t.is_table(&schema, &table)) {
            self.active = i;
            return;
        }
        self.add_tab(Kind::Table {
            schema,
            table,
            data: true,
            offset: 0,
        });
        self.execute();
    }

    fn execute(&mut self) {
        let tab = &mut self.tabs[self.active];
        if !self.connected || tab.out.busy {
            return;
        }
        if let Some(sql) = tab.query() {
            tab.out.busy = true;
            self.worker.send(Cmd::Run(tab.id, sql));
        }
    }

    fn poll(&mut self) {
        while let Ok(reply) = self.worker.rx.try_recv() {
            match reply {
                Reply::Schemas(schemas) => {
                    self.connected = true;
                    self.connecting = false;
                    self.status = format!("Connected to {}", self.profile.key());
                    self.schemas = schemas
                        .into_iter()
                        .map(|s| (s, Schema::default()))
                        .collect();
                }
                Reply::Databases(dbs) => self.databases = dbs,
                Reply::Tables(schema, tables) => {
                    self.schemas.entry(schema).or_default().tables = Some(tables);
                }
                Reply::Columns(schema, table, cols) => {
                    self.schemas
                        .entry(schema)
                        .or_default()
                        .columns
                        .insert(table, cols);
                }
                Reply::Result(id, r) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                        tab.out.finish(r);
                    }
                }
                Reply::Error(e) => {
                    self.show_connect |= self.connecting;
                    self.connecting = false;
                    self.status = format!("Error: {e}");
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (run, new) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::CloseBracket),
            )
        });
        if run {
            self.execute();
        }
        if new {
            self.add_tab(Kind::Sql(String::new()));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("🔌 New Connection").clicked() {
                self.show_connect = true;
            }
            if self.connected {
                if ui.button("⏏ Disconnect").clicked() {
                    self.disconnect();
                }
            } else if ui
                .add_enabled(!self.connecting, egui::Button::new("⚡ Connect"))
                .clicked()
            {
                self.connect();
            }
            ui.separator();
            if ui
                .button("📝 SQL Editor")
                .on_hover_text("New script (Ctrl+])")
                .clicked()
            {
                self.add_tab(Kind::Sql(String::new()));
            }
            let can_run = self.connected && !self.tabs[self.active].out.busy;
            if ui
                .add_enabled(can_run, egui::Button::new("▶ Execute"))
                .on_hover_text("Ctrl+Enter")
                .clicked()
            {
                self.execute();
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("⟳ Refresh"))
                .clicked()
            {
                self.refresh();
            }
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (color, text) = match (self.connected, self.connecting) {
                (true, _) => (egui::Color32::from_rgb(80, 200, 120), self.profile.key()),
                (_, true) => (egui::Color32::from_rgb(230, 180, 60), "Connecting…".into()),
                _ => (egui::Color32::GRAY, "No connection".into()),
            };
            ui.colored_label(color, "●");
            ui.label(text);
            ui.separator();
            ui.label(&self.status);
        });
    }

    fn navigator(&mut self, ui: &mut egui::Ui) {
        ui.strong("Database Navigator");
        ui.separator();
        if !self.connected {
            if self.connecting {
                ui.spinner();
            } else if ui.button("Connect…").clicked() {
                self.show_connect = true;
            }
            return;
        }
        let key = self.profile.key();
        let tree = navigator::Tree {
            root: &key,
            active_db: &self.profile.dbname,
            databases: self.profile.show_all.then_some(self.databases.as_slice()),
            schemas: &self.schemas,
        };
        let actions = egui::ScrollArea::both()
            .auto_shrink(false)
            .show(ui, |ui| navigator::show(ui, &tree))
            .inner;
        for nav in actions {
            match nav {
                Nav::SwitchDb(db) => {
                    self.profile.dbname = db;
                    self.connect();
                }
                Nav::EditConnection => self.show_connect = true,
                Nav::Disconnect => self.disconnect(),
                Nav::Refresh => self.refresh(),
                Nav::RefreshSchema(s) => {
                    self.schemas.insert(s.clone(), Schema::default());
                    let prefix = format!("{s}.");
                    self.requested
                        .retain(|k| *k != s && !k.starts_with(&prefix));
                    self.request(s.clone(), Cmd::Tables(s));
                }
                Nav::RefreshTable(s, t) => {
                    let key = format!("{s}.{t}");
                    if let Some(schema) = self.schemas.get_mut(&s) {
                        schema.columns.remove(&t);
                    }
                    self.requested.remove(&key);
                    self.request(key, Cmd::Columns(s, t));
                }
                Nav::Tables(s) => self.request(s.clone(), Cmd::Tables(s)),
                Nav::Columns(s, t) => self.request(format!("{s}.{t}"), Cmd::Columns(s, t)),
                Nav::Open(s, t) => self.open_table(s, t),
                Nav::Select(s, t) => {
                    let sql = format!(
                        "SELECT * FROM {}.{} LIMIT 200;",
                        quote_ident(&s),
                        quote_ident(&t)
                    );
                    self.add_tab(Kind::Sql(sql));
                }
            }
        }
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        ui.horizontal_wrapped(|ui| {
            for (i, tab) in self.tabs.iter().enumerate() {
                let r = ui.selectable_label(i == self.active, tab.label());
                if r.clicked() {
                    self.active = i;
                }
                if ui.small_button("×").on_hover_text("Close").clicked() || r.middle_clicked() {
                    close = Some(i);
                }
                ui.separator();
            }
        });
        if let Some(i) = close {
            self.close_tab(i);
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        self.tab_strip(ui);
        ui.separator();
        let tab = &mut self.tabs[self.active];
        let cols = match &tab.kind {
            Kind::Table { schema, table, .. } => {
                self.schemas.get(schema).and_then(|s| s.columns.get(table))
            }
            Kind::Sql(_) => None,
        };
        match tab.ui(ui, cols.map(Vec::as_slice)) {
            Some(Action::Execute) => self.execute(),
            Some(Action::Columns(s, t)) => self.request(format!("{s}.{t}"), Cmd::Columns(s, t)),
            None => {}
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.profile);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        if self.show_connect
            && connection::dialog(
                &ctx,
                &mut self.profile,
                &mut self.password,
                &mut self.show_connect,
            )
        {
            self.connect();
        }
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
