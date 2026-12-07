#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod worker;

use std::collections::BTreeMap;

use dbrust_core::{Column, Config, QueryResult, quote_ident};
use eframe::egui;
use egui_extras::{Column as TableColumn, TableBuilder};
use worker::{Cmd, Reply, Worker};

const PAGE: u64 = 200;
const KEYRING_SERVICE: &str = "dbrust";

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Profile {
    host: String,
    port: u16,
    user: String,
    dbname: String,
    save_password: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            dbname: "postgres".into(),
            save_password: false,
        }
    }
}

impl Profile {
    fn key(&self) -> String {
        format!("{}@{}:{}/{}", self.user, self.host, self.port, self.dbname)
    }

    fn config(&self, password: &str) -> Config {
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
}

#[derive(Default)]
struct Schema {
    tables: Option<Vec<String>>,
    columns: BTreeMap<String, Vec<Column>>,
}

struct Preview {
    schema: String,
    table: String,
    offset: u64,
}

struct App {
    worker: Worker,
    profile: Profile,
    password: String,
    connected: bool,
    busy: bool,
    schemas: BTreeMap<String, Schema>,
    sql: String,
    result: Option<QueryResult>,
    status: String,
    preview: Option<Preview>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let profile: Profile = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let password = if profile.save_password {
            load_password(&profile.key())
        } else {
            String::new()
        };
        Self {
            worker: Worker::spawn(cc.egui_ctx.clone()),
            profile,
            password,
            connected: false,
            busy: false,
            schemas: BTreeMap::new(),
            sql: "SELECT version();".into(),
            result: None,
            status: "Not connected".into(),
            preview: None,
        }
    }

    fn send(&mut self, cmd: Cmd) {
        self.busy = true;
        self.worker.send(cmd);
    }

    fn connect(&mut self) {
        let key = self.profile.key();
        let stored = if self.profile.save_password {
            keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| e.set_password(&self.password))
        } else {
            keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| match e.delete_credential() {
                Err(keyring::Error::NoEntry) => Ok(()),
                r => r,
            })
        };
        if let Err(e) = stored {
            self.status = format!("Keyring: {e}");
        }
        self.schemas.clear();
        self.result = None;
        self.preview = None;
        self.send(Cmd::Connect(Box::new(self.profile.config(&self.password))));
    }

    fn run(&mut self, sql: String, preview: Option<Preview>) {
        self.preview = preview;
        self.send(Cmd::Run(sql));
    }

    fn open_table(&mut self, schema: String, table: String, offset: u64) {
        self.sql = format!(
            "SELECT * FROM {}.{} LIMIT {PAGE} OFFSET {offset};",
            quote_ident(&schema),
            quote_ident(&table)
        );
        self.run(
            self.sql.clone(),
            Some(Preview {
                schema,
                table,
                offset,
            }),
        );
    }

    fn poll(&mut self) {
        while let Ok(reply) = self.worker.rx.try_recv() {
            self.busy = false;
            match reply {
                Reply::Connected(schemas) => {
                    self.connected = true;
                    self.status = format!("Connected to {}", self.profile.key());
                    self.schemas = schemas
                        .into_iter()
                        .map(|s| (s, Schema::default()))
                        .collect();
                }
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
                Reply::Result(r, took) => {
                    self.status = match r.affected {
                        Some(n) if r.columns.is_empty() => {
                            format!("{n} row(s) affected in {took:.2?}")
                        }
                        _ => format!("{} row(s) in {took:.2?}", r.rows.len()),
                    };
                    self.result = Some(r);
                }
                Reply::Error(e) => {
                    self.status = format!("Error: {e}");
                    self.preview = None;
                }
            }
        }
    }

    fn connection_ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("conn").num_columns(2).show(ui, |ui| {
            ui.label("Host");
            ui.text_edit_singleline(&mut self.profile.host);
            ui.end_row();
            ui.label("Port");
            ui.add(egui::DragValue::new(&mut self.profile.port));
            ui.end_row();
            ui.label("User");
            ui.text_edit_singleline(&mut self.profile.user);
            ui.end_row();
            ui.label("Password");
            ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
            ui.end_row();
            ui.label("Database");
            ui.text_edit_singleline(&mut self.profile.dbname);
            ui.end_row();
        });
        ui.checkbox(
            &mut self.profile.save_password,
            "Save password in OS keyring",
        );
        if ui
            .add_enabled(!self.busy, egui::Button::new("Connect"))
            .clicked()
        {
            self.connect();
        }
    }

    fn tree_ui(&mut self, ui: &mut egui::Ui) {
        let mut requests = Vec::new();
        let mut open = None;
        for (name, schema) in &self.schemas {
            let header = egui::CollapsingHeader::new(name)
                .id_salt(("schema", name))
                .show(ui, |ui| {
                    let Some(tables) = &schema.tables else {
                        ui.spinner();
                        return;
                    };
                    for table in tables {
                        let resp = egui::CollapsingHeader::new(table)
                            .id_salt(("table", name, table))
                            .show(ui, |ui| match schema.columns.get(table) {
                                Some(cols) => cols.iter().for_each(|c| {
                                    let null = if c.nullable { "" } else { " not null" };
                                    ui.weak(format!("{}: {}{null}", c.name, c.data_type));
                                }),
                                None => {
                                    ui.spinner();
                                }
                            });
                        if resp.fully_open()
                            && !schema.columns.contains_key(table)
                            && resp.body_returned.is_some()
                        {
                            requests.push(Cmd::Columns(name.clone(), table.clone()));
                        }
                        if resp.header_response.double_clicked() {
                            open = Some((name.clone(), table.clone()));
                        }
                    }
                });
            if header.body_returned.is_some() && schema.tables.is_none() {
                requests.push(Cmd::Tables(name.clone()));
            }
        }
        // ponytail: one metadata request at a time via `busy`; add an in-flight set for parallel loads.
        if let Some(r) = requests.into_iter().next().filter(|_| !self.busy) {
            self.send(r);
        }
        if let Some((s, t)) = open {
            self.open_table(s, t, 0);
        }
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let run = ui.add_enabled(
                self.connected && !self.busy,
                egui::Button::new("▶ Run (Ctrl+Enter)"),
            );
            let shortcut =
                ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
            if (run.clicked() || shortcut) && self.connected && !self.busy {
                self.run(self.sql.clone(), None);
            }
            self.pager_ui(ui);
            if self.busy {
                ui.spinner();
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("sql")
            .max_height(200.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.sql)
                        .code_editor()
                        .desired_rows(8)
                        .desired_width(f32::INFINITY),
                );
            });
    }

    fn pager_ui(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.preview else { return };
        let (schema, table, offset) = (p.schema.clone(), p.table.clone(), p.offset);
        let full_page = self
            .result
            .as_ref()
            .is_some_and(|r| r.rows.len() as u64 == PAGE);
        ui.separator();
        ui.label(format!(
            "{schema}.{table} rows {}–{}",
            offset + 1,
            offset + PAGE
        ));
        if ui
            .add_enabled(offset > 0 && !self.busy, egui::Button::new("◀"))
            .clicked()
        {
            self.open_table(schema.clone(), table.clone(), offset.saturating_sub(PAGE));
        }
        if ui
            .add_enabled(full_page && !self.busy, egui::Button::new("▶"))
            .clicked()
        {
            self.open_table(schema, table, offset + PAGE);
        }
    }
}

fn result_ui(ui: &mut egui::Ui, r: &QueryResult) {
    if r.columns.is_empty() {
        return;
    }
    egui::ScrollArea::horizontal().show(ui, |ui| {
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .column(TableColumn::auto().at_least(40.0))
            .columns(
                TableColumn::initial(140.0).at_least(40.0).clip(true),
                r.columns.len(),
            )
            .header(row_h + 4.0, |mut h| {
                h.col(|ui| {
                    ui.weak("#");
                });
                for c in &r.columns {
                    h.col(|ui| {
                        ui.strong(c);
                    });
                }
            })
            .body(|body| {
                body.rows(row_h, r.rows.len(), |mut row| {
                    let i = row.index();
                    row.col(|ui| {
                        ui.weak((i + 1).to_string());
                    });
                    for v in &r.rows[i] {
                        row.col(|ui| match v {
                            Some(v) => {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(v).monospace()).truncate(),
                                );
                            }
                            None => {
                                ui.weak("NULL");
                            }
                        });
                    }
                });
            });
    });
}

fn load_password(key: &str) -> String {
    keyring::Entry::new(KEYRING_SERVICE, key)
        .and_then(|e| e.get_password())
        .unwrap_or_default()
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.profile);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.label(&self.status);
        });
        egui::Panel::left("nav")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| {
                egui::CollapsingHeader::new("Connection")
                    .default_open(!self.connected)
                    .show(ui, |ui| self.connection_ui(ui));
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| self.tree_ui(ui));
            });
        egui::CentralPanel::default().show(ui, |ui| {
            self.editor_ui(ui);
            ui.separator();
            if let Some(r) = &self.result {
                result_ui(ui, r);
            }
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native("DbRust", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
