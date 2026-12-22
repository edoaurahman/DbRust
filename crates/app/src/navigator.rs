use std::collections::BTreeMap;

use dbrust_core::{Column, Driver, Relation};
use eframe::egui::{self, CollapsingHeader};

#[derive(Default)]
pub struct Schema {
    pub tables: Option<Vec<Relation>>,
    pub columns: BTreeMap<String, Vec<Column>>,
}

pub enum Nav {
    Tables(String),
    Columns(String, String),
    Open(String, String),
    Select(String, String),
    SwitchDb(String),
    Connect,
    NewScript,
    EditConnection,
    Disconnect,
    Delete,
    Refresh,
    RefreshSchema(String),
    Er(String),
    RefreshTable(String, String),
    /// Open this SQL in a new script for review (DDL actions).
    Script(String),
    /// "Create table…" template for a schema.
    CreateTable(String),
}

/// Context-menu item that pushes `nav` and closes the menu.
fn item(ui: &mut egui::Ui, label: &str, out: &mut Vec<Nav>, nav: impl FnOnce() -> Nav) {
    if ui.button(label).clicked() {
        out.push(nav());
        ui.close();
    }
}

pub struct Tree<'a> {
    pub root: &'a str,
    /// Driver icon (🐘, 🍃, …).
    pub icon: &'a str,
    /// Hover text (connection URL).
    pub hint: &'a str,
    pub connected: bool,
    pub connecting: bool,
    pub active_db: &'a str,
    /// `Some` when "Show all databases" is on.
    pub databases: Option<&'a [String]>,
    pub schemas: &'a BTreeMap<String, Schema>,
    pub driver: Driver,
}

/// Connection > [Databases > db >] Schemas > schema > Tables/Views > relation > columns.
/// Call inside `ui.push_id(conn_id, ..)` so each connection keeps its own expand state.
pub fn show(ui: &mut egui::Ui, tree: &Tree) -> Vec<Nav> {
    let mut out = Vec::new();
    if !tree.connected {
        let r = ui
            .horizontal(|ui| {
                let r = ui
                    // Dimmed while disconnected; the icon shows the database type.
                    .selectable_label(false, egui::RichText::new(format!("{} {}", tree.icon, tree.root)).weak())
                    .on_hover_text(format!("{}\nDouble-click to connect", tree.hint));
                if tree.connecting {
                    ui.spinner();
                }
                r
            })
            .inner;
        if r.double_clicked() && !tree.connecting {
            out.push(Nav::Connect);
        }
        r.context_menu(|ui| {
            item(ui, "⚡ Connect", &mut out, || Nav::Connect);
            item(ui, "✏ Edit Connection…", &mut out, || Nav::EditConnection);
            ui.separator();
            item(ui, "🗑 Delete", &mut out, || Nav::Delete);
        });
        return out;
    }
    let r = CollapsingHeader::new(format!("{} {}", tree.icon, tree.root))
        .id_salt("conn")
        .default_open(true)
        .show(ui, |ui| match tree.databases {
            Some(dbs) => {
                CollapsingHeader::new(format!("📂 Databases ({})", dbs.len()))
                    .default_open(true)
                    .show(ui, |ui| {
                        for db in dbs {
                            database_node(ui, db, tree, &mut out);
                        }
                    })
                    .header_response
                    .context_menu(|ui| item(ui, "⟳ Refresh", &mut out, || Nav::Refresh));
            }
            None => schemas_node(ui, tree.schemas, tree.driver, &mut out),
        });
    r.header_response.on_hover_text(tree.hint).context_menu(|ui| {
        item(ui, "📝 New SQL Script", &mut out, || Nav::NewScript);
        item(ui, "✏ Edit Connection…", &mut out, || {
            Nav::EditConnection
        });
        item(ui, "⟳ Refresh", &mut out, || Nav::Refresh);
        ui.separator();
        item(ui, "⏏ Disconnect", &mut out, || Nav::Disconnect);
        item(ui, "🗑 Delete", &mut out, || Nav::Delete);
    });
    out
}

/// Only the active database is browsable; picking another one reconnects to it.
fn database_node(ui: &mut egui::Ui, db: &str, tree: &Tree, out: &mut Vec<Nav>) {
    if db == tree.active_db {
        CollapsingHeader::new(egui::RichText::new(format!("🛢 {db}")).strong())
            .id_salt(("db", db))
            .default_open(true)
            .show(ui, |ui| schemas_node(ui, tree.schemas, tree.driver, out))
            .header_response
            .context_menu(|ui| {
                item(ui, "✏ Edit Connection…", out, || Nav::EditConnection);
                item(ui, "⟳ Refresh", out, || Nav::Refresh);
            });
        return;
    }
    let r = ui
        .selectable_label(false, format!("    🛢 {db}"))
        .on_hover_text("Click to connect to this database");
    if r.clicked() {
        out.push(Nav::SwitchDb(db.to_owned()));
    }
    r.context_menu(|ui| item(ui, "⚡ Connect", out, || Nav::SwitchDb(db.to_owned())));
}

fn schemas_node(ui: &mut egui::Ui, schemas: &BTreeMap<String, Schema>, driver: Driver, out: &mut Vec<Nav>) {
    CollapsingHeader::new("📂 Schemas")
        .default_open(true)
        .show(ui, |ui| {
            for (name, schema) in schemas {
                schema_node(ui, name, schema, driver, out);
            }
        });
}

fn schema_node(ui: &mut egui::Ui, name: &str, schema: &Schema, driver: Driver, out: &mut Vec<Nav>) {
    let r = CollapsingHeader::new(format!("🗁 {name}"))
        .id_salt(("schema", name))
        .show(ui, |ui| {
            let Some(rels) = &schema.tables else {
                ui.spinner();
                return;
            };
            for (label, view) in [("Tables", false), ("Views", true)] {
                let items: Vec<_> = rels.iter().filter(|r| r.view == view).collect();
                CollapsingHeader::new(format!("📂 {label} ({})", items.len()))
                    .id_salt((label, name))
                    .default_open(!view)
                    .show(ui, |ui| {
                        for rel in items {
                            relation_node(ui, name, rel, schema.columns.get(&rel.name), driver, out);
                        }
                    });
            }
        });
    if r.body_returned.is_some() && schema.tables.is_none() {
        out.push(Nav::Tables(name.to_owned()));
    }
    r.header_response.context_menu(|ui| {
        item(ui, "🔀 ER Diagram", out, || Nav::Er(name.to_owned()));
        if driver != Driver::Redis {
            item(ui, "➕ Create table…", out, || Nav::CreateTable(name.to_owned()));
        }
        item(ui, "⟳ Refresh", out, || {
            Nav::RefreshSchema(name.to_owned())
        });
    });
}

fn relation_node(
    ui: &mut egui::Ui,
    schema: &str,
    rel: &Relation,
    cols: Option<&Vec<Column>>,
    driver: Driver,
    out: &mut Vec<Nav>,
) {
    let icon = if rel.view { "👁" } else { "▦" };
    let key = || (schema.to_owned(), rel.name.clone());
    let r = CollapsingHeader::new(format!("{icon} {}", rel.name))
        .id_salt(("rel", schema, &rel.name))
        .show(ui, |ui| match cols {
            Some(cols) => cols.iter().for_each(|c| {
                ui.horizontal(|ui| {
                    ui.label(format!("▪ {}", c.name));
                    ui.weak(&c.data_type);
                });
            }),
            None => {
                ui.spinner();
            }
        });
    if r.body_returned.is_some() && cols.is_none() {
        let (s, t) = key();
        out.push(Nav::Columns(s, t));
    }
    let header = r.header_response.on_hover_text("Double-click to open");
    if header.double_clicked() {
        let (s, t) = key();
        out.push(Nav::Open(s, t));
    }
    header.context_menu(|ui| {
        item(ui, "▦ Open", out, || {
            let (s, t) = key();
            Nav::Open(s, t)
        });
        item(ui, "📝 Generate SELECT", out, || {
            let (s, t) = key();
            Nav::Select(s, t)
        });
        ui.separator();
        // Destructive statements open in a script to review and run, never directly.
        for (label, sql) in dbrust_core::table_ops(driver, schema, &rel.name, rel.view) {
            item(ui, label, out, || Nav::Script(sql));
        }
        ui.separator();
        item(ui, "⟳ Refresh", out, || {
            let (s, t) = key();
            Nav::RefreshTable(s, t)
        });
    });
}
