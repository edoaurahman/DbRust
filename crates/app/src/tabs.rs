use dbrust_core::{Column, QueryResult, quote_ident};
use eframe::egui;

use crate::{grid, worker::RunResult};

pub const PAGE: u64 = 200;

pub enum Kind {
    Sql(String),
    Table {
        schema: String,
        table: String,
        data: bool,
        offset: u64,
    },
}

#[derive(Default)]
pub struct Output {
    pub result: Option<QueryResult>,
    pub busy: bool,
    status: String,
    error: bool,
}

impl Output {
    pub fn finish(&mut self, r: RunResult) {
        self.busy = false;
        self.error = r.is_err();
        match r {
            Ok((q, took)) => {
                self.status = match q.affected {
                    Some(n) if q.columns.is_empty() => format!("{n} row(s) affected · {took:.2?}"),
                    _ => format!("{} row(s) fetched · {took:.2?}", q.rows.len()),
                };
                self.result = Some(q);
            }
            Err(e) => self.status = e,
        }
    }

    fn bar(&self, ui: &mut egui::Ui) {
        if self.busy {
            ui.spinner();
            ui.label("Executing…");
        } else if self.error {
            ui.colored_label(ui.visuals().error_fg_color, &self.status);
        } else {
            ui.label(&self.status);
        }
    }

    fn grid(&self, ui: &mut egui::Ui, id: egui::Id) {
        if let Some(r) = &self.result {
            grid::show(ui, id, r);
        }
    }
}

pub enum Action {
    Execute,
    Columns(String, String),
}

pub struct Tab {
    pub id: u64,
    pub kind: Kind,
    pub out: Output,
}

impl Tab {
    pub fn new(id: u64, kind: Kind) -> Self {
        Self {
            id,
            kind,
            out: Output::default(),
        }
    }

    pub fn label(&self) -> String {
        let busy = if self.out.busy { " ⏳" } else { "" };
        match &self.kind {
            Kind::Sql(_) => format!("📝 Script-{}{busy}", self.id),
            Kind::Table { table, .. } => format!("▦ {table}{busy}"),
        }
    }

    pub fn is_table(&self, s: &str, t: &str) -> bool {
        matches!(&self.kind, Kind::Table { schema, table, .. } if schema == s && table == t)
    }

    pub fn query(&self) -> Option<String> {
        match &self.kind {
            Kind::Sql(sql) => (!sql.trim().is_empty()).then(|| sql.clone()),
            Kind::Table {
                schema,
                table,
                offset,
                ..
            } => Some(page_sql(schema, table, *offset)),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, columns: Option<&[Column]>) -> Option<Action> {
        let id = egui::Id::unique(("tab", self.id));
        match &mut self.kind {
            Kind::Sql(sql) => {
                sql_ui(ui, id, sql, &self.out);
                None
            }
            Kind::Table {
                schema,
                table,
                data,
                offset,
            } => {
                ui.horizontal(|ui| {
                    ui.selectable_value(data, false, "📋 Properties");
                    ui.selectable_value(data, true, "▦ Data");
                });
                ui.separator();
                if *data {
                    data_ui(ui, id, offset, &self.out)
                } else if let Some(cols) = columns {
                    grid::show(ui, id.with("props"), &properties(cols));
                    None
                } else {
                    ui.spinner();
                    Some(Action::Columns(schema.clone(), table.clone()))
                }
            }
        }
    }
}

pub fn page_sql(schema: &str, table: &str, offset: u64) -> String {
    format!(
        "SELECT * FROM {}.{} LIMIT {PAGE} OFFSET {offset};",
        quote_ident(schema),
        quote_ident(table)
    )
}

fn sql_ui(ui: &mut egui::Ui, id: egui::Id, sql: &mut String, out: &Output) {
    egui::Panel::bottom(id.with("results"))
        .resizable(true)
        .default_size(ui.available_height() * 0.6)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Results");
                ui.separator();
                out.bar(ui);
            });
            ui.separator();
            out.grid(ui, id.with("grid"));
        });
    egui::ScrollArea::vertical()
        .id_salt(id.with("sql"))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(sql)
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .min_size(ui.available_size()),
            );
        });
}

fn data_ui(ui: &mut egui::Ui, id: egui::Id, offset: &mut u64, out: &Output) -> Option<Action> {
    let mut act = None;
    let rows = out.result.as_ref().map_or(0, |r| r.rows.len() as u64);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(*offset > 0 && !out.busy, egui::Button::new("◀"))
            .clicked()
        {
            *offset = offset.saturating_sub(PAGE);
            act = Some(Action::Execute);
        }
        ui.label(format!("{}–{}", *offset + rows.min(1), *offset + rows));
        if ui
            .add_enabled(rows == PAGE && !out.busy, egui::Button::new("▶"))
            .clicked()
        {
            *offset += PAGE;
            act = Some(Action::Execute);
        }
        if ui
            .add_enabled(!out.busy, egui::Button::new("⟳"))
            .on_hover_text("Reload")
            .clicked()
        {
            act = Some(Action::Execute);
        }
        ui.separator();
        out.bar(ui);
    });
    ui.separator();
    out.grid(ui, id.with("data"));
    act
}

fn properties(cols: &[Column]) -> QueryResult {
    QueryResult {
        columns: ["Column", "Data type", "Not null"]
            .map(String::from)
            .to_vec(),
        rows: cols
            .iter()
            .map(|c| {
                vec![
                    Some(c.name.clone()),
                    Some(c.data_type.clone()),
                    Some((!c.nullable).to_string()),
                ]
            })
            .collect(),
        affected: None,
    }
}
