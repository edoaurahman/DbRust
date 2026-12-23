use std::collections::BTreeMap;

use dbrust_core::{Column, Driver, Page, QueryResult, count_query, page_query};
use eframe::egui::{
    self,
    text::{CCursor, CCursorRange},
};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};

use crate::{
    complete::{self, Need, Popup},
    export::{self, Format},
    grid::{self, Sel},
    navigator::Schema,
    pending::Pending,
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

/// Parsed CSV rows (None = empty cell).
type Csv = Vec<Vec<Option<String>>>;
/// New rows for `Pending::import`: per column, unset or a value.
type NewRows = Vec<Vec<Option<Option<String>>>>;

/// Page offset, sort, column filters and filter bar: what a Data-tab reload is asked to show.
type Req = (u64, Option<(String, bool)>, BTreeMap<String, String>, String);

/// DBeaver's result presentations.
#[derive(Default, Clone, Copy, PartialEq)]
pub enum View {
    #[default]
    Grid,
    Text,
    Record,
}

#[derive(Default)]
pub struct Output {
    pub result: Option<QueryResult>,
    pub busy: bool,
    /// DBGate-style per-column filter row: column name -> filter text.
    pub filters: BTreeMap<String, String>,
    /// Sorted column and whether descending.
    pub sort: Option<(String, bool)>,
    /// Unsaved Data-tab edits.
    pub pending: Pending,
    pub sel: Sel,
    /// A reload asked for while edits are unsaved: (offset, sort, filters) to apply on discard.
    confirm: Option<Req>,
    pub view: View,
    /// Side panel showing / editing the focused cell's full value.
    pub value_panel: bool,
    /// Rows per page (0 = default `PAGE`).
    pub page_size: u64,
    /// No paging: fetch every row.
    pub fetch_all: bool,
    /// DBeaver's filter bar: raw SQL condition (Mongo: JSON filter).
    pub where_sql: String,
    history: Vec<String>,
    /// (count query, rows) from the last count; shown while the query still matches.
    total: Option<(String, u64)>,
    /// Go to the last page once the count arrives.
    pub goto_last: bool,
    /// The running query fetches the next page to append ("200+").
    pub appending: bool,
    show_sql: bool,
    /// Page size the shown rows were fetched with.
    pub fetched_size: u64,
    preview: Option<Vec<String>>,
    /// CSV picked off the UI thread, waiting to become pending rows.
    pub import: std::sync::Arc<std::sync::Mutex<Option<Result<Csv, String>>>>,
    /// "Execute script": one result per statement, and the one shown.
    pub results: Vec<(String, QueryResult)>,
    pub shown: usize,
    /// Run in flight was cancelled: drop its reply.
    // ponytail: drivers without a server cancel (ClickHouse, Mongo) may answer after a newer run;
    // add a run sequence number to replies if that mix-up shows up.
    pub cancelled: bool,
    /// Changes in the save in flight.
    saving: usize,
    status: String,
    error: bool,
    /// The driver saves in one transaction (set when a save is sent).
    pub atomic_save: bool,
    /// Full error text open in a dialog.
    error_open: bool,
}

impl Output {
    pub fn finish(&mut self, r: RunResult) {
        if std::mem::take(&mut self.cancelled) {
            return;
        }
        self.results.clear();
        self.busy = false;
        self.error = r.is_err();
        match r {
            Ok((q, took)) if std::mem::take(&mut self.appending) => {
                // "200+": pending edits keep their row indices (new rows are stored apart).
                if let Some(r) = self.result.as_mut().filter(|r| r.columns == q.columns) {
                    let n = q.rows.len();
                    r.rows.extend(q.rows);
                    self.status = format!("+{n} row(s), {} loaded · {took:.2?}", r.rows.len());
                }
            }
            Ok((q, took)) => {
                // Row indices refer to the old result.
                self.pending.clear();
                self.sel.clear();
                self.status = match q.affected {
                    Some(n) if q.columns.is_empty() => format!("{n} row(s) affected · {took:.2?}"),
                    _ => format!("{} row(s) fetched · {took:.2?}", q.rows.len()),
                };
                self.result = Some(q);
            }
            Err(e) => {
                self.appending = false;
                self.status = e;
            }
        }
    }

    /// Script reply: every result becomes a result tab; an error stops it and is shown.
    pub fn script(&mut self, done: Vec<(String, RunResult)>) {
        if std::mem::take(&mut self.cancelled) {
            return;
        }
        let n = done.len();
        let mut results = Vec::new();
        let mut failed: Option<String> = None;
        for (i, (sql, r)) in done.into_iter().enumerate() {
            match r {
                Ok((q, _)) => results.push((sql, q)),
                Err(e) => failed = Some(format!("Statement {} failed: {e}", i + 1)),
            }
        }
        let ok = results.len();
        self.busy = false;
        self.pending.clear();
        self.sel.clear();
        self.shown = ok.saturating_sub(1);
        self.result = results.last().map(|r| r.1.clone());
        self.results = results;
        (self.error, self.status) = match failed {
            Some(e) => (true, format!("{ok} of {n} statement(s) ran · {e}")),
            None => (false, format!("✔ {ok} statement(s) ran")),
        };
    }

    pub fn page(&self) -> u64 {
        if self.page_size == 0 { PAGE } else { self.page_size }
    }

    /// Count reply for `sql`.
    pub fn counted(&mut self, sql: String, r: Result<u64, String>) {
        match r {
            Ok(n) => {
                if !self.goto_last {
                    (self.error, self.status) = (false, format!("Σ {n} row(s) match the filters"));
                }
                self.total = Some((sql, n));
            }
            Err(e) => {
                self.goto_last = false;
                (self.error, self.status) = (true, format!("Count failed: {e}"));
            }
        }
    }

    /// Status line note (export result).
    pub fn note(&mut self, r: Result<String, String>) {
        self.error = r.is_err();
        self.status = r.unwrap_or_else(|e| e);
    }

    pub fn total_for(&self, count_sql: Option<&str>) -> Option<u64> {
        self.total.as_ref().filter(|(s, _)| Some(s.as_str()) == count_sql).map(|t| t.1)
    }

    /// Save reply: on success the edits are gone and `reload` is the fresh page;
    /// on failure everything stays pending so the user can fix it and retry.
    pub fn saved(&mut self, r: Result<RunResult, String>) {
        let n = std::mem::take(&mut self.saving);
        match r {
            Ok(reload) => {
                self.finish(reload);
                if !self.error {
                    self.status = format!("✔ Saved {n} change(s) · {}", self.status);
                }
            }
            Err(e) => {
                self.busy = false;
                self.error = true;
                // ClickHouse / Mongo have no transaction: their error says what was applied.
                self.status = if self.atomic_save { format!("Save failed, nothing was changed: {e}") } else { format!("Save failed: {e}") };
            }
        }
    }

    fn bar(&mut self, ui: &mut egui::Ui) {
        if self.busy {
            ui.spinner();
            ui.label("Executing…");
            if ui.small_button("⏹ Cancel").on_hover_text("Stop the query (Postgres/SQLite cancel it on the server)").clicked() {
                (self.busy, self.cancelled, self.appending, self.saving) = (false, true, false, 0);
                (self.error, self.status) = (true, "Cancelled".into());
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("dbrust_cancel"), true));
            }
        } else if self.error {
            let first = self.status.lines().next().unwrap_or_default();
            let r = ui.add(egui::Label::new(egui::RichText::new(first).color(ui.visuals().error_fg_color)).truncate().sense(egui::Sense::click()));
            if r.on_hover_text("Click for the full message").clicked() || ui.small_button("Details…").clicked() {
                self.error_open = true;
            }
            if self.error_open {
                let m = egui::Modal::new(egui::Id::unique("dbrust_error")).show(ui.ctx(), |ui| {
                    ui.set_max_width(640.0);
                    ui.heading("Error");
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&self.status).monospace()).selectable(true));
                    });
                    ui.horizontal(|ui| {
                        if ui.button("📋 Copy").clicked() {
                            ui.ctx().copy_text(self.status.clone());
                        }
                        ui.button("Close").clicked()
                    })
                    .inner
                });
                if m.inner || m.should_close() {
                    self.error_open = false;
                }
            }
        } else {
            ui.label(&self.status);
        }
    }


}

pub enum Action {
    Execute,
    /// Run these edit statements in one transaction, then reload the page.
    Save(Vec<String>),
    /// (Re)load the ER diagram of this schema.
    LoadEr(String),
    /// Open the table's current query (with filters) in a new SQL script.
    CustomQuery,
    /// Count the rows the filters match (then jump to the last page if `goto_last`).
    Count,
    /// Fetch the next page and append it ("200+").
    FetchMore,
    Export(Format),
    Columns(String, String),
    /// Load the DDL tab.
    Ddl(String, String),
    /// Pick a CSV file and add its rows as pending inserts.
    ImportCsv,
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
    /// DDL tab text; `Some(Err)` on failure, `None` until loaded.
    pub ddl: Option<Result<String, String>>,
    pub ddl_loading: bool,
}

impl Tab {
    pub fn new(id: u64, conn: ConnId, kind: Kind) -> Self {
        Self {
            id,
            conn,
            kind,
            out: Output::default(),
            er: Default::default(),
            ddl: None,
            ddl_loading: false,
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

    /// SQL editor: the selection, else the statement at the caret (DBeaver's Ctrl+Enter).
    /// Redis / Mongo editors run the whole text (their own line/command syntax).
    pub fn query_at_caret(&self, ctx: &egui::Context, driver: Driver) -> Option<String> {
        let Kind::Sql(sql) = &self.kind else { return self.query(driver) };
        if matches!(driver, Driver::Redis | Driver::MongoDb) {
            return self.query(driver);
        }
        let caret: Option<(usize, usize)> = ctx.data(|d| d.get_temp(self.editor_id().with("caret")));
        match caret {
            Some((a, b)) if a < b && b <= sql.len() && !sql[a..b].trim().is_empty() => Some(sql[a..b].to_string()),
            Some((a, _)) => dbrust_core::statement_at(sql, a.min(sql.len())).map(str::to_string),
            None => self.query(driver),
        }
    }

    /// SQL editor: every statement of the script, in order.
    pub fn script(&self) -> Option<Vec<String>> {
        let Kind::Sql(sql) = &self.kind else { return None };
        let all: Vec<String> = dbrust_core::split_sql(sql).into_iter().map(|r| sql[r].to_string()).collect();
        (!all.is_empty()).then_some(all)
    }

    fn editor_id(&self) -> egui::Id {
        egui::Id::unique(("tab", self.id)).with("editor")
    }

    pub fn query(&self, driver: Driver) -> Option<String> {
        match &self.kind {
            Kind::Sql(sql) => (!sql.trim().is_empty()).then(|| sql.clone()),
            Kind::Table { schema, table, offset, .. } => {
                let o = &self.out;
                let page = (!o.fetch_all).then(|| o.page());
                Some(page_query(driver, schema, table, &self.page(page, if o.fetch_all { 0 } else { *offset })))
            }
            Kind::Er(_) => None,
        }
    }

    fn page(&self, limit: Option<u64>, offset: u64) -> Page<'_> {
        let o = &self.out;
        Page { filters: &o.filters, where_sql: &o.where_sql, sort: o.sort.as_ref().map(|(c, d)| (c.as_str(), *d)), limit, offset }
    }

    /// The next page after the loaded rows ("200+").
    pub fn more_query(&self, driver: Driver) -> Option<String> {
        let Kind::Table { schema, table, offset, .. } = &self.kind else { return None };
        let loaded = self.out.result.as_ref().map_or(0, |r| r.rows.len() as u64);
        Some(page_query(driver, schema, table, &self.page(Some(self.out.page()), offset + loaded)))
    }

    /// Every row the filters match (Export).
    pub fn all_query(&self, driver: Driver) -> Option<String> {
        let Kind::Table { schema, table, .. } = &self.kind else { return None };
        Some(page_query(driver, schema, table, &self.page(None, 0)))
    }

    pub fn count_query(&self, driver: Driver) -> Option<String> {
        let Kind::Table { schema, table, .. } = &self.kind else { return None };
        count_query(driver, schema, table, &self.page(None, 0))
    }

    /// Base file name for exports.
    pub fn export_name(&self) -> String {
        match &self.kind {
            Kind::Table { table, .. } => table.clone(),
            _ => format!("script-{}", self.id),
        }
    }

    /// Re-queries from the first page after "go to last page" computed its offset.
    pub fn goto_last(&mut self) -> bool {
        let Kind::Table { offset, .. } = &mut self.kind else { return false };
        let Some(total) = self.out.total.as_ref().map(|t| t.1) else { return false };
        let page = self.out.page();
        *offset = total.saturating_sub(1) / page * page;
        true
    }

    /// Unsaved Data-tab edits (closing the tab would lose them).
    pub fn dirty(&self) -> bool {
        !self.out.pending.is_empty()
    }

    /// `driver`: the tab connection's driver while connected.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        driver: Option<Driver>,
        columns: Option<&[Column]>,
        meta: &BTreeMap<String, Schema>,
    ) -> Option<Action> {
        let id = egui::Id::unique(("tab", self.id));
        let page_sql = driver.and_then(|d| self.query(d));
        let count_sql = driver.and_then(|d| self.count_query(d));
        let edit = driver.filter(|d| d.editable());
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
                let ddl_id = id.with("ddl_view");
                let mut show_er: bool = ui.ctx().data(|d| d.get_temp(er_id)).unwrap_or(false);
                let mut show_ddl: bool = ui.ctx().data(|d| d.get_temp(ddl_id)).unwrap_or(false);
                ui.horizontal(|ui| {
                    if ui.selectable_label(!show_er && !show_ddl && !*data, "📋 Properties").clicked() {
                        (show_er, show_ddl, *data) = (false, false, false);
                    }
                    if ui.selectable_label(!show_er && !show_ddl && *data, "▦ Data").clicked() {
                        (show_er, show_ddl, *data) = (false, false, true);
                    }
                    if ui.selectable_label(show_ddl, "🖹 DDL").on_hover_text("CREATE statement").clicked() {
                        (show_er, show_ddl) = (false, true);
                    }
                    if ui
                        .selectable_label(show_er, "🔀 ER Diagram")
                        .on_hover_text("This table and the tables it is linked to")
                        .clicked()
                    {
                        (show_er, show_ddl) = (true, false);
                    }
                });
                ui.ctx().data_mut(|d| {
                    d.insert_temp(er_id, show_er);
                    d.insert_temp(ddl_id, show_ddl);
                });
                ui.separator();
                if show_ddl {
                    let reload = ui.horizontal(|ui| {
                        let r = ui.button("⟳ Reload").clicked();
                        if let Some(Ok(t)) = &self.ddl
                            && ui.button("📋 Copy").clicked()
                        {
                            ui.ctx().copy_text(t.clone());
                        }
                        r
                    }).inner;
                    match &self.ddl {
                        None => {
                            ui.spinner();
                        }
                        Some(Ok(t)) => {
                            egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(t).monospace()).selectable(true));
                            });
                        }
                        Some(Err(e)) => {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                    }
                    ((self.ddl.is_none() && !self.ddl_loading) || reload).then(|| {
                        (self.ddl, self.ddl_loading) = (None, true);
                        Action::Ddl(schema.clone(), table.clone())
                    })
                } else if show_er {
                    self.er.focus = Some(table.clone());
                    let first = self.er.tables.is_none() && self.er.error.is_none() && !self.er.loading;
                    (self.er.ui(ui) || first).then(|| Action::LoadEr(schema.clone()))
                } else if *data {
                    let ed = edit.map(|driver| Editing { driver, schema, table, columns });
                    // Column types for the header badges.
                    let types: Vec<String> = self.out.result.as_ref().map_or_else(Vec::new, |r| {
                        r.columns
                            .iter()
                            .map(|n| columns.and_then(|cs| cs.iter().find(|c| c.name == *n)).map_or(String::new(), |c| c.data_type.clone()))
                            .collect()
                    });
                    self.out.sel.table.clone_from(table);
                    let ctx = DataCtx { driver, page_sql, count_sql, types };
                    data_ui(ui, id, offset, &mut self.out, ed, ctx)
                } else if let Some(cols) = columns {
                    // Properties is a small, static list; no filter row needed.
                    let mut unused = BTreeMap::new();
                    grid::show(ui, id.with("props"), &properties(cols), &mut unused, &mut None, false, &mut Sel::default(), None, &[]);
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
    let res = egui::Panel::bottom(id.with("results"))
        .resizable(true)
        .default_size(ui.available_height() * 0.6)
        .show(ui, |ui| {
            let mut act = None;
            ui.horizontal(|ui| {
                ui.strong("Results");
                ui.separator();
                act = view_bar(ui, out);
                ui.separator();
                out.bar(ui);
            });
            if out.results.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    for i in 0..out.results.len() {
                        let (sql, q) = &out.results[i];
                        let label = match q.affected {
                            Some(n) if q.columns.is_empty() => format!("{}: {n} affected", i + 1),
                            _ => format!("{}: {} row(s)", i + 1, q.rows.len()),
                        };
                        if ui.selectable_label(out.shown == i, label).on_hover_text(sql.as_str()).clicked() {
                            out.shown = i;
                            out.result = Some(q.clone());
                            out.sel.clear();
                        }
                    }
                });
            }
            ui.separator();
            // SQL Editor results are arbitrary queries: filtering and sorting are client-side only.
            results(ui, id.with("grid"), out, None, true, &[]);
            act
        })
        .inner;
    let ed = egui::ScrollArea::vertical()
        .id_salt(id.with("sql"))
        .auto_shrink(false)
        .show(ui, |ui| editor(ui, id.with("editor"), sql, meta))
        .inner;
    ed.or(res)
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
    if let Some(r) = out.cursor_range {
        // Byte range of the selection (or the caret) for "execute statement / selection".
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        ctx.data_mut(|d| d.insert_temp(id.with("caret"), (byte_at(sql, a), byte_at(sql, b))));
    }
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

/// What the Data tab needs to turn grid edits into SQL.
struct Editing<'a> {
    driver: Driver,
    schema: &'a str,
    table: &'a str,
    /// Table metadata (primary keys); None until loaded.
    columns: Option<&'a [Column]>,
}

/// What the Data toolbar needs to know about the connection and the current query.
struct DataCtx {
    driver: Option<Driver>,
    page_sql: Option<String>,
    count_sql: Option<String>,
    /// Data type per result column ("" unknown).
    types: Vec<String>,
}

fn data_ui(ui: &mut egui::Ui, id: egui::Id, offset: &mut u64, out: &mut Output, ed: Option<Editing>, cx: DataCtx) -> Option<Action> {
    let mut act = None;
    let before: Req = (*offset, out.sort.clone(), out.filters.clone(), out.where_sql.clone());
    let rows = out.result.as_ref().map_or(0, |r| r.rows.len() as u64);
    let page = out.page();
    let idle = !out.busy;
    out.sel.first_row = if out.fetch_all { 0 } else { *offset };
    let total = out.total_for(cx.count_sql.as_deref());

    // DBeaver's filter bar.
    if let Some(submit) = filter_bar(ui, id, out, cx.driver == Some(Driver::MongoDb)) {
        if submit {
            *offset = 0;
        }
        act = Some(Action::Execute);
    }

    ui.horizontal_wrapped(|ui| {
        let paged = !out.fetch_all;
        let first = ui.add_enabled(paged && *offset > 0 && idle, egui::Button::new("⏮")).on_hover_text("First page");
        if first.clicked() {
            *offset = 0;
            act = Some(Action::Execute);
        }
        if ui.add_enabled(paged && *offset > 0 && idle, egui::Button::new("◀")).on_hover_text("Previous page").clicked() {
            *offset = offset.saturating_sub(page);
            act = Some(Action::Execute);
        }
        let shown = if out.fetch_all { 0 } else { *offset };
        let of = total.map_or(String::new(), |t| format!(" of {t}"));
        ui.label(format!("{}–{}{of}", shown + rows.min(1), shown + rows));
        let more = paged && rows > 0 && rows.is_multiple_of(out.fetched_size.max(1));
        if ui.add_enabled(more && idle, egui::Button::new("▶")).on_hover_text("Next page").clicked() {
            *offset += rows;
            act = Some(Action::Execute);
        }
        let can_count = cx.count_sql.is_some();
        let not_last = total.is_none_or(|t| *offset + page < t);
        if ui.add_enabled(paged && can_count && not_last && idle, egui::Button::new("⏭")).on_hover_text("Last page").clicked() {
            out.goto_last = true;
            act = Some(Action::Count);
        }
        ui.separator();
        if ui.add_enabled(idle, egui::Button::new("⟳")).on_hover_text("Reload").clicked() {
            act = Some(Action::Execute);
        }
        let mut size_v = page;
        let size = ui
            .add_enabled(paged, egui::DragValue::new(&mut size_v).range(1..=1_000_000).prefix("Page size: "))
            .on_hover_text("Rows per page (applied on Enter / when you leave the box)");
        out.page_size = size_v;
        // Compare with the size the loaded page was fetched with, not last frame's value.
        if (size.lost_focus() || size.drag_stopped()) && size_v != out.fetched_size {
            *offset = 0;
            act = Some(Action::Execute);
        }
        if ui.add_enabled(more && idle, egui::Button::new(format!("{page}+"))).on_hover_text("Fetch the next page and append it").clicked() {
            act = Some(Action::FetchMore);
        }
        if ui.toggle_value(&mut out.fetch_all, "All").on_hover_text("Fetch all rows (no paging)").changed() {
            *offset = 0;
            act = Some(Action::Execute);
        }
        if ui.add_enabled(can_count && idle, egui::Button::new("Σ")).on_hover_text("Count rows matching the filters").clicked() {
            act = Some(Action::Count);
        }
        ui.separator();
        if ui.button("📝 Custom Query").on_hover_text("Open this query in a new SQL script").clicked() {
            act = Some(Action::CustomQuery);
        }
        ui.toggle_value(&mut out.show_sql, "Show SQL");
    });
    ui.horizontal_wrapped(|ui| {
        if let Some(a) = view_bar(ui, out) {
            act = Some(a);
        }
        ui.separator();
        out.bar(ui);
    });
    if out.show_sql && let Some(sql) = &cx.page_sql {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(sql).monospace()).selectable(true).wrap());
            if ui.small_button("📋").on_hover_text("Copy").clicked() {
                ui.ctx().copy_text(sql.clone());
            }
        });
    }
    ui.separator();

    // Primary-key columns of the result; rows are matched by them when saving.
    let keys: Vec<usize> = match (&ed, &out.result) {
        (Some(Editing { columns: Some(meta), .. }), Some(r)) => r
            .columns
            .iter()
            .enumerate()
            .filter(|(_, n)| meta.iter().any(|c| c.pk && c.name == **n))
            .map(|(i, _)| i)
            .collect(),
        _ => Vec::new(),
    };
    if let Some(e) = &ed {
        if let Some(a) = edit_bar(ui, id, out, e, &keys) {
            act = Some(a);
        }
        if e.columns.is_none() && act.is_none() {
            act = Some(Action::Columns(e.schema.to_owned(), e.table.to_owned()));
        }
    }

    // Enter in a filter box / sort re-queries the server from page 1.
    let ev = ui
        .add_enabled_ui(idle, |ui| results(ui, id.with("data"), out, ed.is_some().then_some(&keys[..]), false, &cx.types))
        .inner;
    if ev.is_some() {
        *offset = 0;
        act = Some(Action::Execute);
    }

    // A reload would drop unsaved edits: ask first (DBeaver does the same).
    if matches!(act, Some(Action::Execute)) && !out.pending.is_empty() {
        let after = (*offset, out.sort.clone(), out.filters.clone(), out.where_sql.clone());
        (*offset, out.sort, out.filters, out.where_sql) = before;
        out.confirm = Some(after);
        act = None;
    }
    if let Some(after) = out.confirm.take() {
        let modal = egui::Modal::new(id.with("discard")).show(ui.ctx(), |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!("{} unsaved change(s) will be lost.", out.pending.count()));
            ui.horizontal(|ui| {
                if ui.button("Discard and continue").clicked() {
                    return Some(true);
                }
                ui.button("Keep editing").clicked().then_some(false)
            })
            .inner
        });
        match modal.inner {
            Some(true) => {
                (*offset, out.sort, out.filters, out.where_sql) = after;
                out.pending.clear();
                out.sel.clear();
                act = Some(Action::Execute);
            }
            Some(false) => {}
            None if modal.should_close() => {}
            None => out.confirm = Some(after),
        }
    }
    act
}

/// Raw filter expression with history and column-name completion (Tab accepts).
/// Returns Some(true) to apply it, Some(false) after clearing it.
fn filter_bar(ui: &mut egui::Ui, id: egui::Id, out: &mut Output, mongo: bool) -> Option<bool> {
    let mut apply = None;
    let cols: Vec<String> = out.result.as_ref().map_or_else(Vec::new, |r| r.columns.clone());
    ui.horizontal(|ui| {
        ui.label("🔍");
        let hint = match mongo {
            true => r#"JSON filter, e.g. {"age": {"$gt": 30}}"#,
            false => "SQL expression to filter results, e.g. id > 5 AND name LIKE 'A%'",
        };
        let te_id = id.with("where");
        // Tab completes the column name before the cursor; take it before the TextEdit sees it.
        let focused = ui.ctx().memory(|m| m.has_focus(te_id));
        let tab = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
        // Tab completes (never moves focus); our consume_key above takes it first.
        let te = egui::TextEdit::singleline(&mut out.where_sql)
            .id(te_id)
            .lock_focus(true)
            .hint_text(hint)
            .font(egui::TextStyle::Monospace)
            .desired_width((ui.available_width() - 130.0).max(100.0))
            .show(ui);
        let cursor = te.cursor_range.map(|r| r.primary.index.0);
        let (start, prefix) = match cursor {
            Some(c) => {
                let end = byte_at(&out.where_sql, c);
                let head = &out.where_sql[..end];
                let start = head.rfind(|ch: char| !(ch.is_alphanumeric() || ch == '_')).map_or(0, |i| i + 1);
                (start, head[start..].to_owned())
            }
            None => (0, String::new()),
        };
        let cands: Vec<&String> = match prefix.is_empty() {
            true => Vec::new(),
            false => {
                let p = prefix.to_lowercase();
                cols.iter().filter(|c| c.to_lowercase().starts_with(&p) && c.len() > p.len()).take(8).collect()
            }
        };
        let mut pick = tab.then(|| cands.first().copied()).flatten();
        if te.response.has_focus() && !cands.is_empty() {
            egui::Area::new(id.with("where_popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(te.response.rect.left_bottom())
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.weak("Tab to complete");
                        for c in &cands {
                            if ui.selectable_label(false, format!("▪ {c}")).clicked() {
                                pick = Some(c);
                            }
                        }
                    });
                });
        }
        if let (Some(c), Some(cur)) = (pick, cursor) {
            let end = byte_at(&out.where_sql, cur);
            let name = if c.chars().all(|ch| ch.is_alphanumeric() || ch == '_') { c.clone() } else { dbrust_core::quote_ident(c) };
            out.where_sql.replace_range(start..end, &name);
            let mut state = te.state;
            let at = out.where_sql[..start].chars().count() + name.chars().count();
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
            state.store(ui.ctx(), te_id);
            te.response.request_focus();
        }
        if te.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            apply = Some(true);
        }
        if ui.button("▶").on_hover_text("Apply filter (Enter)").clicked() {
            apply = Some(true);
        }
        ui.add_enabled_ui(!out.history.is_empty(), |ui| {
            ui.menu_button("⟲", |ui| {
                for h in out.history.clone() {
                    if ui.button(egui::RichText::new(&h).monospace()).clicked() {
                        out.where_sql = h;
                        apply = Some(true);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Filter history");
        });
        if ui.add_enabled(!out.where_sql.is_empty(), egui::Button::new("⌫")).on_hover_text("Clear filter").clicked() {
            out.where_sql.clear();
            apply = Some(false);
        }
    });
    let w = out.where_sql.trim().to_owned();
    if apply == Some(true) && !w.is_empty() {
        out.history.retain(|h| *h != w);
        out.history.insert(0, w);
        out.history.truncate(20);
    }
    apply
}

/// Grid / Text / Record switch, value panel toggle and Export menu.
fn view_bar(ui: &mut egui::Ui, out: &mut Output) -> Option<Action> {
    let mut act = None;
    for (v, label, tip) in [
        (View::Grid, "▦ Grid", "Grid view"),
        (View::Text, "🖹 Text", "Plain-text table"),
        (View::Record, "☰ Record", "One row at a time, columns as rows"),
    ] {
        if ui.selectable_label(out.view == v, label).on_hover_text(tip).clicked() {
            out.view = v;
        }
    }
    ui.toggle_value(&mut out.value_panel, "◫ Value").on_hover_text("Value viewer panel for the selected cell");
    ui.add_enabled_ui(out.result.as_ref().is_some_and(|r| !r.columns.is_empty()), |ui| {
        ui.menu_button("⇪ Export", |ui| {
            for f in Format::ALL {
                if ui.button(f.name()).clicked() {
                    act = Some(Action::Export(f));
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text("Export to a file (table data: all rows matching the filters)");
    });
    act
}

/// CSV (header first) to pending rows in the grid's column order: (status, rows).
fn csv_rows(columns: &[String], mut csv: Csv) -> ((bool, String), NewRows) {
    if csv.is_empty() {
        return ((true, "CSV is empty".into()), Vec::new());
    }
    let head: Vec<String> = csv.remove(0).into_iter().map(|h| h.unwrap_or_default().trim().to_string()).collect();
    let map: Vec<Option<usize>> = head.iter().map(|h| columns.iter().position(|c| c.eq_ignore_ascii_case(h))).collect();
    let unknown: Vec<&str> = head.iter().zip(&map).filter(|(_, m)| m.is_none()).map(|(h, _)| h.as_str()).collect();
    if map.iter().all(Option::is_none) {
        return ((true, format!("No CSV column matches the table (header: {})", head.join(", "))), Vec::new());
    }
    let rows: Vec<_> = csv
        .into_iter()
        .filter(|r| r.iter().any(Option::is_some))
        .map(|r| {
            let mut row = vec![None; columns.len()];
            // An empty cell stays unset, so the server DEFAULT (serial ids, timestamps) applies.
            for (v, m) in r.into_iter().zip(&map) {
                if let (Some(i), Some(v)) = (m, v) {
                    row[*i] = Some(Some(v));
                }
            }
            row
        })
        .collect();
    let mut note = format!("📥 {} row(s) added from CSV: review, then Save", rows.len());
    if !unknown.is_empty() {
        note += &format!(" · ignored column(s): {}", unknown.join(", "));
    }
    ((false, note), rows)
}

#[test]
fn csv_maps_columns() {
    let cols = ["id".to_string(), "name".to_string(), "x".to_string()];
    let csv = vec![vec![Some("Name".into()), Some("zzz".into()), Some("id".into())], vec![Some("a".into()), Some("q".into()), None], vec![None, None, None]];
    let ((err, note), rows) = csv_rows(&cols, csv);
    assert!(!err && note.contains("1 row(s)") && note.contains("zzz"), "{note}");
    assert_eq!(rows, vec![vec![None, Some(Some("a".into())), None]]);
}

/// The result in the chosen view, plus the value panel. `keys` = editable (primary keys).
fn results(ui: &mut egui::Ui, id: egui::Id, out: &mut Output, keys: Option<&[usize]>, local_sort: bool, types: &[String]) -> Option<grid::Event> {
    let r = out.result.as_ref()?;
    if r.columns.is_empty() {
        return None;
    }
    let editable = keys.is_some();
    if out.value_panel {
        egui::Panel::right(id.with("value"))
            .resizable(true)
            .default_size(320.0)
            .show(ui, |ui| value_ui(ui, id, r, &out.sel, &mut out.pending, editable));
    }
    match out.view {
        View::Grid => {
            let edit = keys.map(|keys| grid::Edit { pending: &mut out.pending, keys });
            grid::show(ui, id, r, &mut out.filters, &mut out.sort, local_sort, &mut out.sel, edit, types)
        }
        View::Text => {
            let n = r.rows.len() + out.pending.inserted();
            let rows: Vec<export::Row> =
                (0..n).map(|ri| (0..r.columns.len()).map(|ci| out.pending.get(&r.rows, ri, ci).flatten()).collect()).collect();
            // ponytail: re-rendered every frame; cache it if "All" on huge tables gets slow.
            let text = export::text_table(&r.columns, &rows);
            egui::ScrollArea::both().id_salt(id.with("text")).auto_shrink(false).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).monospace()).extend());
            });
            None
        }
        View::Record => {
            record_ui(ui, id, r, &mut out.sel, &mut out.pending, editable, types);
            None
        }
    }
}

/// One TextEdit whose text survives frames while focused; commits on Enter / focus loss.
/// Returns the new value when it changed.
fn field(ui: &mut egui::Ui, key: egui::Id, cur: Option<&str>, enabled: bool, multiline: bool, width: f32) -> Option<String> {
    let mut buf: String = ui.data(|d| d.get_temp(key)).unwrap_or_else(|| cur.unwrap_or_default().to_owned());
    let te = match multiline {
        true => egui::TextEdit::multiline(&mut buf).code_editor().desired_rows(12),
        false => egui::TextEdit::singleline(&mut buf).font(egui::TextStyle::Monospace),
    };
    let te = te.id(key).hint_text(if cur.is_none() { "[NULL]" } else { "" }).desired_width(width);
    let resp = ui.add_enabled(enabled, te);
    if resp.has_focus() {
        ui.data_mut(|d| d.insert_temp(key, buf.clone()));
    } else {
        ui.data_mut(|d| d.remove_temp::<String>(key));
    }
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    // Unchanged text (including an untouched NULL shown as empty) isn't an edit.
    let changed = match cur {
        Some(c) => buf != c,
        None => !buf.is_empty(),
    };
    (resp.lost_focus() && !esc && changed).then_some(buf)
}

/// DBeaver's record mode: the focused row, columns as rows.
fn record_ui(ui: &mut egui::Ui, id: egui::Id, r: &QueryResult, sel: &mut Sel, pending: &mut Pending, editable: bool, types: &[String]) {
    let n = r.rows.len() + pending.inserted();
    if n == 0 {
        ui.weak("No rows");
        return;
    }
    let (ri, ci) = sel.anchor().unwrap_or((0, 0));
    let ri = ri.min(n - 1);
    ui.horizontal(|ui| {
        if ui.add_enabled(ri > 0, egui::Button::new("◀")).clicked() {
            sel.focus((ri - 1, ci));
        }
        ui.label(format!("Row {} of {n}", sel.first_row + ri as u64 + 1));
        if ui.add_enabled(ri + 1 < n, egui::Button::new("▶")).clicked() {
            sel.focus((ri + 1, ci));
        }
        if pending.mark(&r.rows, ri, 0) == crate::pending::Mark::Deleted {
            ui.colored_label(ui.visuals().error_fg_color, "marked for deletion");
        }
    });
    ui.separator();
    let deleted = pending.mark(&r.rows, ri, 0) == crate::pending::Mark::Deleted;
    let mut set = Vec::new();
    egui::ScrollArea::vertical().id_salt(id.with("record")).auto_shrink(false).show(ui, |ui| {
        let name_w = r.columns.iter().map(|c| c.chars().count()).max().unwrap_or(0) as f32 * 8.0 + 16.0;
        for (c, name) in r.columns.iter().enumerate() {
            ui.horizontal(|ui| {
                let label = ui.add_sized([name_w.min(240.0), 20.0], egui::Label::new(egui::RichText::new(name).strong()).truncate());
                if let Some(t) = types.get(c).filter(|t| !t.is_empty()) {
                    label.on_hover_text(t);
                }
                let cur = pending.get(&r.rows, ri, c).flatten();
                let w = (ui.available_width() - 40.0).max(120.0);
                if let Some(v) = field(ui, id.with(("rec", ri, c)), cur, editable && !deleted, false, w) {
                    set.push(((ri, c), Some(v)));
                }
                if editable && !deleted && ui.small_button("∅").on_hover_text("Set NULL").clicked() {
                    set.push(((ri, c), None));
                }
            });
        }
    });
    if !set.is_empty() {
        pending.set(&r.rows, set);
    }
}

/// Value viewer panel: the focused cell in full (JSON pretty-printed), editable.
fn value_ui(ui: &mut egui::Ui, id: egui::Id, r: &QueryResult, sel: &Sel, pending: &mut Pending, editable: bool) {
    let Some((ri, ci)) = sel.anchor().filter(|a| a.0 < r.rows.len() + pending.inserted() && a.1 < r.columns.len()) else {
        ui.weak("Select a cell to see its value");
        return;
    };
    let cur = pending.get(&r.rows, ri, ci).flatten();
    ui.horizontal(|ui| {
        ui.strong(&r.columns[ci]);
        ui.weak(format!("row {}", ri + 1));
    });
    // JSON is shown pretty; saving it back keeps the pretty form (same value).
    let pretty = cur.and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok().filter(|j| j.is_object() || j.is_array()));
    let shown = pretty.map(|j| serde_json::to_string_pretty(&j).expect("json value"));
    let shown = shown.as_deref().or(cur);
    let deleted = pending.mark(&r.rows, ri, ci) == crate::pending::Mark::Deleted;
    let key = id.with(("value", ri, ci));
    let mut set = None;
    egui::ScrollArea::vertical().id_salt(id.with("value_scroll")).show(ui, |ui| {
        if let Some(v) = field(ui, key, shown, editable && !deleted, true, f32::INFINITY) {
            set = Some(Some(v));
        }
    });
    ui.horizontal(|ui| {
        if ui.button("📋 Copy").clicked() {
            ui.ctx().copy_text(cur.unwrap_or_default().to_owned());
        }
        if editable && !deleted && ui.button("∅ Set NULL").clicked() {
            set = Some(None);
        }
    });
    if let Some(v) = set {
        pending.set(&r.rows, [((ri, ci), v)]);
    }
}

/// DBeaver's results toolbar: Save / Cancel / undo, add, duplicate and delete rows, preview SQL.
fn edit_bar(ui: &mut egui::Ui, id: egui::Id, out: &mut Output, e: &Editing, keys: &[usize]) -> Option<Action> {
    let r = out.result.as_ref()?;
    if r.columns.is_empty() {
        return None;
    }
    let mut act = None;
    let n = out.pending.count();
    let dirty = n > 0 && !out.busy;
    let picked = out.import.lock().ok().and_then(|mut g| g.take());
    match picked {
        Some(Ok(csv)) => {
            let (status, rows) = csv_rows(&r.columns, csv);
            if !rows.is_empty() {
                out.pending.import(rows);
            }
            (out.error, out.status) = status;
        }
        Some(Err(e)) => (out.error, out.status) = (true, e),
        None => {}
    }
    let statements = |p: &Pending| p.statements(e.driver, e.schema, e.table, &r.columns, &r.rows, keys).unwrap_or_default();
    let save_key = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    let atomic = !matches!(e.driver, Driver::MongoDb | Driver::ClickHouse);
    ui.horizontal(|ui| {
        let save = ui
            .add_enabled(dirty, egui::Button::new(format!("💾 Save ({n})")))
            .on_hover_text(if atomic { "Save all changes in one transaction (Ctrl+S)" } else { "Save all changes, in order (Ctrl+S)" });
        if save.clicked() || (save_key && dirty) {
            (out.saving, out.atomic_save) = (n, atomic);
            act = Some(Action::Save(statements(&out.pending)));
        }
        if ui.add_enabled(dirty, egui::Button::new("✖ Cancel")).on_hover_text("Discard all changes").clicked() {
            out.pending.clear();
            out.sel.clear();
        }
        if ui
            .add_enabled(out.pending.can_undo() && !out.busy, egui::Button::new("↶ Undo"))
            .on_hover_text("Undo last change (Ctrl+Z)")
            .clicked()
        {
            out.pending.undo();
        }
        ui.separator();
        if ui.add_enabled(!out.busy, egui::Button::new("➕ Add")).on_hover_text("Add row").clicked() {
            let row = out.pending.add(&r.rows, r.columns.len());
            out.sel.edit_new_row(row);
        }
        let picked = out.sel.rows();
        let any = !picked.is_empty() && !out.busy;
        if ui.add_enabled(any, egui::Button::new("⧉ Duplicate")).on_hover_text("Copy selected rows as new rows").clicked() {
            out.pending.duplicate(&r.rows, &picked, keys, r.columns.len());
        }
        if ui.add_enabled(any, egui::Button::new("➖ Delete")).on_hover_text("Delete selected rows (Delete)").clicked() {
            out.pending.delete(&r.rows, &picked);
            out.sel.clear();
        }
        if ui.add_enabled(!out.busy, egui::Button::new("📥 Import CSV")).on_hover_text("Add rows from a CSV/TSV file (header row = column names); review, then Save").clicked() {
            act = Some(Action::ImportCsv);
        }
        ui.separator();
        if ui.add_enabled(n > 0, egui::Button::new("👁 SQL")).on_hover_text("Preview the statements Save will run").clicked() {
            out.preview = Some(statements(&out.pending));
        }
        if keys.is_empty() && e.columns.is_some() {
            ui.weak("⚠ no primary key: rows are matched by all their values");
        }
        if e.driver == Driver::MongoDb {
            ui.weak("ℹ MongoDB: no multi-document transaction; values keep the cell's JSON type");
        }
        if e.driver == Driver::ClickHouse {
            ui.weak("ℹ ClickHouse: no transaction; each change is a mutation that must match exactly one row; sorting-key columns can't be changed");
        }
    });
    if let Some(sql) = &out.preview {
        let text = sql.join("\n");
        let modal = egui::Modal::new(id.with("preview")).show(ui.ctx(), |ui| {
            ui.heading(if !atomic { "Save will run (in order, stops at the first miss)" } else { "Save will run (in one transaction)" });
            egui::ScrollArea::both().max_height(400.0).max_width(800.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&text).monospace()).selectable(true));
            });
            ui.horizontal(|ui| {
                if ui.button("📋 Copy").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                ui.button("Close").clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            out.preview = None;
        }
    }
    ui.separator();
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
