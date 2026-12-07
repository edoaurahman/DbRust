use std::collections::BTreeMap;

use dbrust_core::{Column, Relation};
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
}

/// Connection > Schemas > schema > Tables/Views > relation > columns.
pub fn show(ui: &mut egui::Ui, root: &str, schemas: &BTreeMap<String, Schema>) -> Vec<Nav> {
    let mut out = Vec::new();
    CollapsingHeader::new(format!("🗄 {root}"))
        .default_open(true)
        .show(ui, |ui| {
            CollapsingHeader::new("📂 Schemas")
                .default_open(true)
                .show(ui, |ui| {
                    for (name, schema) in schemas {
                        schema_node(ui, name, schema, &mut out);
                    }
                });
        });
    out
}

fn schema_node(ui: &mut egui::Ui, name: &str, schema: &Schema, out: &mut Vec<Nav>) {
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
                            relation_node(ui, name, rel, schema.columns.get(&rel.name), out);
                        }
                    });
            }
        });
    if r.body_returned.is_some() && schema.tables.is_none() {
        out.push(Nav::Tables(name.to_owned()));
    }
}

fn relation_node(
    ui: &mut egui::Ui,
    schema: &str,
    rel: &Relation,
    cols: Option<&Vec<Column>>,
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
        if ui.button("Open").clicked() {
            let (s, t) = key();
            out.push(Nav::Open(s, t));
            ui.close();
        }
        if ui.button("Generate SELECT").clicked() {
            let (s, t) = key();
            out.push(Nav::Select(s, t));
            ui.close();
        }
    });
}
