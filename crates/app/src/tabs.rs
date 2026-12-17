use std::collections::BTreeMap;

use dbrust_core::{Column, Driver, QueryResult, page_query};
use eframe::egui::{
    self,
    text::{CCursor, CCursorRange},
};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};

use crate::{
    complete::{self, Need, Popup},
    grid,
    navigator::Schema,
    worker::{ConnId, RunResult},
};

pub const PAGE: u64 = 200;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub enum Kind {
    Sql(String),
    Table {
        schema: String,
        table: String,
        data: bool,
        offset: u64,
    },
    Er(String),
}

#[derive(Default)]
pub struct Output {
    pub result: Option<QueryResult>,
    pub busy: bool,
    /// DBGate-style per-column filter row: column name -> filter text.
    pub filters: BTreeMap<String, String>,
    /// Sorted column and whether descending.
    pub sort: Option<(String, bool)>,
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

    /// Draws the grid with filter boxes.
    fn grid(&mut self, ui: &mut egui::Ui, id: egui::Id, local_sort: bool, editable: bool) -> Option<grid::Event> {
        grid::show(ui, id, self.result.as_ref()?, &mut self.filters, &mut self.sort, local_sort, editable)
    }
}

pub enum Action {
    Execute,
    /// Save an inline cell edit: (row index, column, new value; None = NULL).
    Edit(usize, usize, Option<String>),
    /// (Re)load the ER diagram of this schema.
    LoadEr(String),
    /// Open the table's current query (with filters) in a new SQL script.
    CustomQuery,
    Columns(String, String),
    /// Metadata the autocomplete wants loaded.
    Need(Vec<Need>),
}

pub struct Tab {
    pub id: u64,
    /// Connection this editor runs against (DBeaver "active datasource").
    pub conn: ConnId,
    pub kind: Kind,
    pub out: Output,
    pub er: crate::er::Er,
}

impl Tab {
    pub fn new(id: u64, conn: ConnId, kind: Kind) -> Self {
        Self {
            id,
            conn,
            kind,
            out: Output::default(),
            er: Default::default(),
        }
    }

    pub fn label(&self) -> String {
        let busy = if self.out.busy { " ⏳" } else { "" };
        match &self.kind {
            Kind::Sql(_) => format!("📝 Script-{}{busy}", self.id),
            Kind::Table { table, .. } => format!("▦ {table}{busy}"),
            Kind::Er(schema) => format!("🔀 ER {schema}"),
        }
    }

    pub fn is_table(&self, conn: ConnId, s: &str, t: &str) -> bool {
        self.conn == conn
            && matches!(&self.kind, Kind::Table { schema, table, .. } if schema == s && table == t)
    }

    pub fn query(&self, driver: Driver) -> Option<String> {
        match &self.kind {
            Kind::Sql(sql) => (!sql.trim().is_empty()).then(|| sql.clone()),
            Kind::Table {
                schema,
                table,
                offset,
                ..
            } => {
                let sort = self.out.sort.as_ref().map(|(c, d)| (c.as_str(), *d));
                Some(page_query(driver, schema, table, &self.out.filters, sort, PAGE, *offset))
            }
            Kind::Er(_) => None,
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        columns: Option<&[Column]>,
        meta: &BTreeMap<String, Schema>,
    ) -> Option<Action> {
        let id = egui::Id::unique(("tab", self.id));
        match &mut self.kind {
            Kind::Sql(sql) => sql_ui(ui, id, sql, &mut self.out, meta),
            Kind::Er(schema) => {
                let first = self.er.tables.is_none() && self.er.error.is_none() && !self.er.loading;
                (self.er.ui(ui) || first).then(|| Action::LoadEr(schema.clone()))
            }
            Kind::Table {
                schema,
                table,
                data,
                offset,
            } => {
                let er_id = id.with("er_view");
                let mut show_er: bool = ui.ctx().data(|d| d.get_temp(er_id)).unwrap_or(false);
                ui.horizontal(|ui| {
                    if ui.selectable_label(!show_er && !*data, "📋 Properties").clicked() {
                        (show_er, *data) = (false, false);
                    }
                    if ui.selectable_label(!show_er && *data, "▦ Data").clicked() {
                        (show_er, *data) = (false, true);
                    }
                    if ui
                        .selectable_label(show_er, "🔀 ER Diagram")
                        .on_hover_text("This table and the tables it is linked to")
                        .clicked()
                    {
                        show_er = true;
                    }
                });
                ui.ctx().data_mut(|d| d.insert_temp(er_id, show_er));
                ui.separator();
                if show_er {
                    self.er.focus = Some(table.clone());
                    let first = self.er.tables.is_none() && self.er.error.is_none() && !self.er.loading;
                    (self.er.ui(ui) || first).then(|| Action::LoadEr(schema.clone()))
                } else if *data {
                    data_ui(ui, id, offset, &mut self.out)
                } else if let Some(cols) = columns {
                    // Properties is a small, static list; no filter row needed.
                    let mut unused = BTreeMap::new();
                    grid::show(ui, id.with("props"), &properties(cols), &mut unused, &mut None, false, false);
                    None
                } else {
                    ui.spinner();
                    Some(Action::Columns(schema.clone(), table.clone()))
                }
            }
        }
    }
}


fn sql_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    sql: &mut String,
    out: &mut Output,
    meta: &BTreeMap<String, Schema>,
) -> Option<Action> {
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
            // SQL Editor results are arbitrary queries: filtering is client-side only.
            out.grid(ui, id.with("grid"), true, false);
        });
    egui::ScrollArea::vertical()
        .id_salt(id.with("sql"))
        .auto_shrink(false)
        .show(ui, |ui| editor(ui, id.with("editor"), sql, meta))
        .inner
}

/// Byte offset of char index `c`.
fn byte_at(s: &str, c: usize) -> usize {
    s.char_indices().nth(c).map_or(s.len(), |(b, _)| b)
}

/// Highlighted SQL editor with DBeaver-like autocomplete
/// (as you type, Ctrl+Space to force; ↑↓ pick, Enter/Tab accept, Esc close).
fn editor(
    ui: &mut egui::Ui,
    id: egui::Id,
    sql: &mut String,
    meta: &BTreeMap<String, Schema>,
) -> Option<Action> {
    let pid = id.with("popup");
    let ctx = ui.ctx().clone();
    let mut popup: Option<Popup> = ctx.data(|d| d.get_temp(pid));
    let mut accept = None;
    let focused = ctx.memory(|m| m.has_focus(id));
    if let Some(p) = popup.as_mut().filter(|p| focused && !p.items.is_empty()) {
        ctx.input_mut(|i| {
            use egui::{Key, Modifiers as M};
            if i.consume_key(M::NONE, Key::ArrowDown) {
                p.sel = (p.sel + 1) % p.items.len();
            }
            if i.consume_key(M::NONE, Key::ArrowUp) {
                p.sel = p.sel.checked_sub(1).unwrap_or(p.items.len() - 1);
            }
            if i.consume_key(M::NONE, Key::Enter) || i.consume_key(M::NONE, Key::Tab) {
                accept = Some(p.sel);
            }
        });
    }
    if popup.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        popup = None;
    }
    let manual = focused && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Space));

    let theme = CodeTheme::from_memory(&ctx, ui.style());
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = highlight(ui.ctx(), ui.style(), &theme, buf.as_str(), "sql");
        job.wrap.max_width = wrap;
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let out = egui::TextEdit::multiline(sql)
        .id(id)
        .code_editor()
        .layouter(&mut layouter)
        .desired_width(f32::INFINITY)
        .min_size(ui.available_size())
        .show(ui);
    let cursor = out
        .cursor_range
        .filter(|r| r.is_empty())
        .map(|r| r.primary.index.0);

    let mut action = None;
    // Open on edit / Ctrl+Space; close when the caret moves elsewhere.
    let edited = out.response.changed() || manual;
    popup = match (popup, cursor) {
        (_, None) => None,
        (Some(p), Some(c)) if accept.is_some() || c == p.cursor || edited => Some(p),
        (None, Some(_)) if edited => Some(Popup::default()),
        _ => None,
    };
    if let (Some(p), Some(c), None) = (popup.as_mut(), cursor, accept) {
        // Recomputed every frame so metadata that arrives later shows up.
        let found = complete::complete(sql, byte_at(sql, c), meta, manual || p.forced);
        p.forced |= manual;
        let sel = p.items.get(p.sel).map(|i| i.0.clone());
        p.sel = sel
            .and_then(|s| found.items.iter().position(|i| i.0 == s))
            .unwrap_or(0);
        (p.items, p.prefix, p.cursor) = (found.items, found.prefix, c);
        if found.need.is_empty() && p.items.is_empty() {
            popup = None;
        } else if !found.need.is_empty() {
            action = Some(Action::Need(found.need));
        }
    }

    if let Some(p) = popup.as_ref().filter(|p| !p.items.is_empty()) {
        let at = out.galley_pos + out.galley.pos_from_cursor(CCursor::new(p.cursor)).left_bottom().to_vec2();
        egui::Area::new(pid)
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.set_min_width(220.0);
                        for (i, (name, kind)) in p.items.iter().enumerate() {
                            let r = ui.selectable_label(i == p.sel, format!("{} {name}", kind.icon()));
                            if i == p.sel {
                                r.scroll_to_me(None);
                            }
                            if r.clicked() {
                                accept = Some(i);
                            }
                        }
                    });
                });
            });
    }

    if let Some((p, i)) = popup.as_ref().zip(accept) {
        let (text, _) = &p.items[i];
        let (start, end) = (byte_at(sql, p.cursor - p.prefix), byte_at(sql, p.cursor));
        sql.replace_range(start..end, text);
        let mut state = out.state;
        let c = p.cursor - p.prefix + text.chars().count();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(c))));
        state.store(&ctx, id);
        out.response.request_focus();
        ctx.request_repaint();
        popup = None;
    }
    ctx.data_mut(|d| match popup {
        Some(p) => {
            d.insert_temp(pid, p);
        }
        None => {
            d.remove::<Popup>(pid);
        }
    });
    action
}

fn data_ui(ui: &mut egui::Ui, id: egui::Id, offset: &mut u64, out: &mut Output) -> Option<Action> {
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
        if ui
            .button("📝 Custom Query")
            .on_hover_text("Open this query in a new SQL script")
            .clicked()
        {
            act = Some(Action::CustomQuery);
        }
        ui.separator();
        out.bar(ui);
    });
    ui.separator();
    // Enter in a filter box re-queries the server (WHERE pushed into page_sql) from page 1.
    match out.grid(ui, id.with("data"), false, !out.busy) {
        Some(grid::Event::Submit | grid::Event::Sort) => {
            *offset = 0;
            act = Some(Action::Execute);
        }
        Some(grid::Event::Edit(r, c, v)) => act = Some(Action::Edit(r, c, v)),
        None => {}
    }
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
