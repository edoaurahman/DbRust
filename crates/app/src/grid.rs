use std::collections::{BTreeMap, BTreeSet};

use dbrust_core::QueryResult;
use eframe::egui::{self, Color32};
use egui_extras::{Column, TableBuilder};

use crate::{
    export::{self, Format},
    pending::{Mark, Pending},
};

/// DBeaver-style column type badge.
#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Int,
    Num,
    Bool,
    Date,
    Json,
    Bin,
    Text,
    Unknown,
}

fn ty(t: Option<&str>) -> Ty {
    let Some(t) = t.map(str::to_lowercase) else { return Ty::Unknown };
    let has = |w: &[&str]| w.iter().any(|w| t.contains(w));
    if has(&["int", "serial"]) && !has(&["interval", "point"]) {
        Ty::Int
    } else if has(&["numeric", "decimal", "float", "double", "real", "money", "number"]) {
        Ty::Num
    } else if has(&["bool", "bit"]) {
        Ty::Bool
    } else if has(&["date", "time"]) {
        Ty::Date
    } else if has(&["json", "xml", "document", "array"]) {
        Ty::Json
    } else if has(&["bytea", "blob", "binary", "image"]) {
        Ty::Bin
    } else {
        Ty::Text
    }
}

impl Ty {
    fn badge(self) -> &'static str {
        match self {
            Ty::Int | Ty::Num => "123",
            Ty::Bool => "☑",
            Ty::Date => "📅",
            Ty::Json => "{}",
            Ty::Bin => "01",
            Ty::Text => "AZ",
            Ty::Unknown => "",
        }
    }
}

/// `1234567` -> `1,234,567` (display only; copy and edit use the raw value).
fn thousands(v: &str) -> Option<String> {
    let n: i128 = v.parse().ok()?;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    Some(if n < 0 { format!("-{out}") } else { out })
}

/// Plain text = substring (case-insensitive); `=value` = exact match. Empty = match all.
fn matches(value: Option<&String>, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let hay = value.map_or(String::new(), |s| s.to_lowercase());
    match filter.strip_prefix('=') {
        Some(exact) => hay == exact.to_lowercase(),
        None => hay.contains(&filter.to_lowercase()),
    }
}

fn filtered_rows(r: &QueryResult, filters: &BTreeMap<String, String>) -> Vec<usize> {
    (0..r.rows.len())
        .filter(|&i| {
            r.columns.iter().enumerate().all(|(ci, name)| {
                let f = filters.get(name).map_or("", String::as_str);
                matches(r.rows[i].get(ci).and_then(Option::as_ref), f)
            })
        })
        .collect()
}

/// Numbers compare numerically, NULL first, else text.
fn cmp_cells(a: Option<&String>, b: Option<&String>) -> std::cmp::Ordering {
    match (a.and_then(|s| s.parse::<f64>().ok()), b.and_then(|s| s.parse::<f64>().ok())) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        _ => a.cmp(&b),
    }
}

/// Tab-separated lines (Excel / DBeaver clipboard format).
fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).split('\t').map(str::to_owned).collect())
        .collect()
}

/// Cell selection and in-place editing state of one grid. Rows are data indices:
/// fetched rows first, then the pending new rows.
#[derive(Default)]
pub struct Sel {
    cells: BTreeSet<(usize, usize)>,
    anchor: Option<(usize, usize)>,
    /// In-place editor: (row, column, text, focus requested).
    editing: Option<(usize, usize, String, bool)>,
    /// Multi-line value editor window: (row, column, text).
    window: Option<(usize, usize, String)>,
    scroll_to_end: bool,
    /// Number shown for the first row (page offset).
    pub first_row: u64,
    /// Table name for "Copy as SQL INSERT" (empty: "table").
    pub table: String,
}

impl Sel {
    pub fn clear(&mut self) {
        *self = Self { first_row: self.first_row, table: std::mem::take(&mut self.table), ..Self::default() };
    }

    pub fn rows(&self) -> BTreeSet<usize> {
        self.cells.iter().map(|c| c.0).collect()
    }

    /// The focused cell (last clicked / moved to).
    pub fn anchor(&self) -> Option<(usize, usize)> {
        self.anchor
    }

    /// Focuses one cell (record view navigation).
    pub fn focus(&mut self, cell: (usize, usize)) {
        self.select(cell);
    }

    fn select(&mut self, cell: (usize, usize)) {
        self.cells = BTreeSet::from([cell]);
        self.anchor = Some(cell);
    }

    /// Selects a new row and opens its first cell for editing.
    pub fn edit_new_row(&mut self, row: usize) {
        self.select((row, 0));
        self.editing = Some((row, 0, String::new(), false));
        self.scroll_to_end = true;
    }
}

/// Editing hooks: unsaved changes and primary-key column indices.
pub struct Edit<'a> {
    pub pending: &'a mut Pending,
    pub keys: &'a [usize],
}

/// What the user did in the grid this frame.
pub enum Event {
    /// Enter pressed in a filter box (or "Filter by value").
    Submit,
    /// Column header clicked; the new sort is already stored.
    Sort,
}

enum Op {
    Set(Vec<((usize, usize), Option<String>)>),
    Add,
    Duplicate,
    Delete,
    Undo,
}

/// Virtualized result grid, DBeaver-style: a DBGate-style per-column filter row under the
/// header, click/Shift/Ctrl cell selection, Ctrl+C copies as TSV. With `edit`: in-place
/// editing (double-click, Enter, F2 or just type), Ctrl+V paste, Delete marks rows for
/// deletion, Ctrl+Z undo; all held in `Pending` until saved.
/// Filtering is client-side over the loaded rows; the caller decides whether a submit
/// should also re-query. Header clicks cycle `sort` asc → desc → off; with `local_sort`
/// rows are also sorted here (the Data tab instead re-queries with ORDER BY).
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: &QueryResult,
    filters: &mut BTreeMap<String, String>,
    sort: &mut Option<(String, bool)>,
    local_sort: bool,
    sel: &mut Sel,
    mut edit: Option<Edit>,
    types: &[String],
) -> Option<Event> {
    if r.columns.is_empty() {
        return None;
    }
    let ncols = r.columns.len();
    let tys: Vec<Ty> = (0..ncols).map(|i| ty(types.get(i).map(String::as_str))).collect();
    let editable = edit.is_some();
    let pending = edit.as_ref().map(|e| &*e.pending);
    let value = |ri: usize, ci: usize| -> Option<Option<&str>> {
        match pending {
            Some(p) => p.get(&r.rows, ri, ci),
            None => Some(r.rows.get(ri)?.get(ci)?.as_deref()),
        }
    };
    let mark = |ri: usize, ci: usize| pending.map_or(Mark::Clean, |p| p.mark(&r.rows, ri, ci));

    let mut event = None;
    let mut ops: Vec<Op> = Vec::new();
    let mut visible = Vec::new();
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        let header_h = row_h * 2.0 + 10.0;
        let (shift, command) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
        let sel_bg = ui.visuals().selection.bg_fill.gamma_multiply(0.45);
        // `.header()` runs its closure (and so updates `filters` from this frame's
        // keystroke) synchronously; compute the filtered rows only after it returns,
        // so a just-typed character is reflected in the same frame.
        let mut builder = TableBuilder::new(ui);
        if std::mem::take(&mut sel.scroll_to_end) {
            // New rows are last; the index is clamped to the row count.
            builder = builder.scroll_to_row(usize::MAX, None);
        }
        let table = builder
            .id_salt(id)
            .sense(egui::Sense::click())
            .striped(true)
            .resizable(true)
            .column(Column::auto().at_least(40.0))
            .columns(Column::initial(150.0).at_least(40.0).clip(true), ncols)
            .header(header_h, |mut h| {
                h.col(|ui| {
                    ui.weak("#");
                });
                for (ci, name) in r.columns.iter().enumerate() {
                    h.col(|ui| {
                        ui.vertical(|ui| {
                            let arrow = match sort {
                                Some((c, desc)) if c == name => if *desc { " ⬇" } else { " ⬆" },
                                _ => "",
                            };
                            let head = ui
                                .horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let b = tys[ci].badge();
                                    if !b.is_empty() {
                                        ui.add(egui::Label::new(egui::RichText::new(b).small().weak()).selectable(false));
                                    }
                                    let head = egui::Label::new(egui::RichText::new(format!("{name}{arrow}")).strong())
                                        .selectable(false)
                                        .truncate()
                                        .sense(egui::Sense::click());
                                    ui.add(head)
                                })
                                .inner;
                            let tip = types.get(ci).map_or(String::new(), |t| format!("{t}\n"));
                            let head = head.on_hover_text(format!("{tip}Click to sort, right-click for options"));
                            if head.clicked() {
                                *sort = match sort.take() {
                                    Some((c, false)) if c == *name => Some((c, true)),
                                    Some((c, true)) if c == *name => None,
                                    _ => Some((name.clone(), false)),
                                };
                                event = Some(Event::Sort);
                            }
                            head.context_menu(|ui| {
                                for (label, to) in [("⬆ Sort ascending", Some(false)), ("⬇ Sort descending", Some(true)), ("✖ No sort", None)] {
                                    if ui.button(label).clicked() {
                                        *sort = to.map(|d| (name.clone(), d));
                                        event = Some(Event::Sort);
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                if ui.button("🔍 Clear this filter").clicked() {
                                    filters.remove(name);
                                    event = Some(Event::Submit);
                                    ui.close();
                                }
                                if ui.button("🔍 Clear all filters").clicked() {
                                    filters.clear();
                                    event = Some(Event::Submit);
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("📋 Copy column name").clicked() {
                                    ui.ctx().copy_text(name.clone());
                                    ui.close();
                                }
                                if ui.button("▦ Select column").clicked() {
                                    sel.cells = (0..r.rows.len()).map(|ri| (ri, ci)).collect();
                                    sel.anchor = Some((0, ci));
                                    ui.close();
                                }
                            });
                            let entry = filters.entry(name.clone()).or_default();
                            let resp = ui.add(
                                egui::TextEdit::singleline(entry)
                                    .hint_text("filter")
                                    .desired_width(ui.available_width())
                                    .id_salt((id, "filter", ci)),
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                event = Some(Event::Submit);
                            }
                        });
                    });
                }
            });
        visible = filtered_rows(r, filters);
        if let Some((col, desc)) = sort.as_ref().filter(|_| local_sort)
            && let Some(ci) = r.columns.iter().position(|c| c == col)
        {
            let cell = |i: usize| r.rows[i].get(ci).and_then(Option::as_ref);
            visible.sort_by(|&a, &b| {
                let o = cmp_cells(cell(a), cell(b));
                if *desc { o.reverse() } else { o }
            });
        }
        // New rows always show, after the fetched ones.
        visible.extend(r.rows.len()..r.rows.len() + pending.map_or(0, Pending::inserted));
        let pos = |ri: usize| visible.iter().position(|&v| v == ri);
        // Shift+click: the rectangle between the anchor and `to`, in on-screen order.
        let range = |sel: &Sel, to: (usize, usize), all_cols: bool| -> Option<BTreeSet<(usize, usize)>> {
            let a = sel.anchor?;
            let (p0, p1) = (pos(a.0)?, pos(to.0)?);
            let (c0, c1) = if all_cols { (0, ncols - 1) } else { (a.1.min(to.1), a.1.max(to.1)) };
            Some(visible[p0.min(p1)..=p0.max(p1)].iter().flat_map(|&ri| (c0..=c1).map(move |c| (ri, c))).collect())
        };
        table.body(|body| {
            body.rows(row_h, visible.len(), |mut row| {
                let ri = visible[row.index()];
                let (_, num) = row.col(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new((sel.first_row + ri as u64 + 1).to_string()).weak()).selectable(false));
                });
                // Row-number click selects whole rows.
                if num.clicked() {
                    let all: BTreeSet<_> = (0..ncols).map(|c| (ri, c)).collect();
                    if shift && let Some(cells) = range(sel, (ri, 0), true) {
                        sel.cells = cells;
                    } else if command {
                        sel.cells.extend(all);
                        sel.anchor = Some((ri, 0));
                    } else {
                        sel.cells = all;
                        sel.anchor = Some((ri, 0));
                    }
                }
                for ci in 0..ncols {
                    let v = value(ri, ci);
                    let m = mark(ri, ci);
                    let editing_here = matches!(&sel.editing, Some((er, ec, ..)) if (*er, *ec) == (ri, ci));
                    let (_, resp) = row.col(|ui| {
                        let rect = ui.max_rect();
                        let bg = match m {
                            Mark::Edited => Some(Color32::from_rgba_unmultiplied(230, 170, 30, 70)),
                            Mark::Deleted => Some(Color32::from_rgba_unmultiplied(220, 60, 60, 70)),
                            Mark::Inserted => Some(Color32::from_rgba_unmultiplied(60, 190, 90, 60)),
                            Mark::Clean => None,
                        };
                        if let Some(bg) = bg {
                            ui.painter().rect_filled(rect, 0.0, bg);
                        }
                        if sel.cells.contains(&(ri, ci)) {
                            ui.painter().rect_filled(rect, 0.0, sel_bg);
                        }
                        if editing_here && let Some((_, _, buf, focused)) = &mut sel.editing {
                            let te = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(id.with("cell_editor"))
                                    .font(egui::TextStyle::Monospace)
                                    .margin(egui::Margin::ZERO)
                                    .desired_width(f32::INFINITY),
                            );
                            if !*focused {
                                te.request_focus();
                                *focused = true;
                            } else if te.lost_focus() {
                                // Enter or clicking elsewhere commits; Esc cancels.
                                if !ui.input(|i| i.key_pressed(egui::Key::Escape))
                                    && let Some((er, ec, buf, _)) = sel.editing.take()
                                {
                                    ops.push(Op::Set(vec![((er, ec), Some(buf))]));
                                } else {
                                    sel.editing = None;
                                }
                            }
                            return;
                        }
                        let numeric = matches!(tys[ci], Ty::Int | Ty::Num);
                        let shown = match (v, tys[ci]) {
                            (Some(Some(v)), Ty::Int) => thousands(v),
                            _ => None,
                        };
                        let mut text = match v {
                            Some(Some(v)) => egui::RichText::new(shown.as_deref().unwrap_or(v)).monospace(),
                            Some(None) => egui::RichText::new("[NULL]").weak(),
                            None => egui::RichText::new("[default]").weak().italics(),
                        };
                        if m == Mark::Deleted {
                            text = text.strikethrough();
                        }
                        let label = egui::Label::new(text).truncate().selectable(false);
                        if numeric && v.is_some_and(|v| v.is_some()) {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.add(label));
                        } else {
                            ui.add(label);
                        }
                    });
                    if resp.clicked() || (resp.secondary_clicked() && !sel.cells.contains(&(ri, ci))) {
                        if shift && let Some(cells) = range(sel, (ri, ci), false) {
                            sel.cells = cells;
                        } else if command && resp.clicked() {
                            if !sel.cells.remove(&(ri, ci)) {
                                sel.cells.insert((ri, ci));
                            }
                            sel.anchor = Some((ri, ci));
                        } else {
                            sel.select((ri, ci));
                        }
                    }
                    if editable && resp.double_clicked() && m != Mark::Deleted {
                        sel.editing = Some((ri, ci, v.flatten().unwrap_or_default().to_owned(), false));
                    }
                    resp.context_menu(|ui| {
                        let cur = v.flatten().unwrap_or_default().to_owned();
                        if editable {
                            if ui.button("✏ Edit cell").clicked() {
                                sel.editing = Some((ri, ci, cur.clone(), false));
                                ui.close();
                            }
                            if ui.button("📝 Edit value…").clicked() {
                                sel.window = Some((ri, ci, cur.clone()));
                                ui.close();
                            }
                            if ui.button("∅ Set NULL").clicked() {
                                ops.push(Op::Set(sel.cells.iter().map(|&c| (c, None)).collect()));
                                ui.close();
                            }
                        }
                        if ui.button("📋 Copy").clicked() {
                            ui.ctx().copy_text(copy_text(sel, &visible, &value));
                            ui.close();
                        }
                        if ui.button("📋 Copy with column names").clicked() {
                            let cols = sel.cells.iter().map(|c| c.1).collect::<BTreeSet<_>>();
                            let head = cols.iter().map(|&c| r.columns[c].as_str()).collect::<Vec<_>>().join("\t");
                            ui.ctx().copy_text(format!("{head}\n{}", copy_text(sel, &visible, &value)));
                            ui.close();
                        }
                        ui.menu_button("📋 Copy as", |ui| {
                            for f in Format::ALL {
                                if ui.button(f.name()).clicked() {
                                    let (cols, rows) = selection(sel, &visible, &value);
                                    let names: Vec<String> = cols.iter().map(|&c| r.columns[c].clone()).collect();
                                    ui.ctx().copy_text(export::render(f, &names, &rows, if sel.table.is_empty() { "table" } else { &sel.table }));
                                    ui.close();
                                }
                            }
                        });
                        if ui.button("🔍 Filter by this value").clicked() {
                            let f = match v.flatten() {
                                Some(v) => format!("={v}"),
                                None => String::new(),
                            };
                            filters.insert(r.columns[ci].clone(), f);
                            event = Some(Event::Submit);
                            ui.close();
                        }
                        if editable {
                            ui.separator();
                            if ui.button("➕ Add row").clicked() {
                                ops.push(Op::Add);
                                ui.close();
                            }
                            if ui.button("⧉ Duplicate row").clicked() {
                                ops.push(Op::Duplicate);
                                ui.close();
                            }
                            if ui.button("➖ Delete row").clicked() {
                                ops.push(Op::Delete);
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
    });

    // Keyboard, when no text box has focus (DBeaver grid shortcuts).
    let ctx = ui.ctx().clone();
    // Skipped on the frame an edit was committed: its Enter must not reopen the editor.
    if ops.is_empty() && !sel.cells.is_empty() && sel.editing.is_none() && sel.window.is_none() && !ctx.egui_wants_keyboard_input() {
        let (copy, paste, typed) = ctx.input(|i| {
            let mut copy = false;
            let mut paste = None;
            let mut typed = String::new();
            for e in &i.events {
                match e {
                    egui::Event::Copy => copy = true,
                    egui::Event::Paste(t) => paste = Some(t.clone()),
                    egui::Event::Text(t) => typed.push_str(t),
                    _ => {}
                }
            }
            (copy, paste, typed)
        });
        if copy {
            ctx.copy_text(copy_text(sel, &visible, &value));
        }
        use egui::{Key, Modifiers as M};
        if ctx.input_mut(|i| i.consume_key(M::NONE, Key::Escape)) {
            sel.cells.clear();
        }
        // Arrow keys move the selection.
        if let Some((ar, ac)) = sel.anchor
            && let Some(p) = visible.iter().position(|&v| v == ar)
        {
            let to = ctx.input_mut(|i| {
                if i.consume_key(M::NONE, Key::ArrowDown) {
                    Some((visible[(p + 1).min(visible.len() - 1)], ac))
                } else if i.consume_key(M::NONE, Key::ArrowUp) {
                    Some((visible[p.saturating_sub(1)], ac))
                } else if i.consume_key(M::NONE, Key::ArrowRight) {
                    Some((ar, (ac + 1).min(ncols - 1)))
                } else if i.consume_key(M::NONE, Key::ArrowLeft) {
                    Some((ar, ac.saturating_sub(1)))
                } else {
                    None
                }
            });
            if let Some(to) = to {
                sel.select(to);
            }
        }
        if editable {
            let (enter, del, undo) = ctx.input_mut(|i| {
                (
                    i.consume_key(M::NONE, Key::Enter) || i.consume_key(M::NONE, Key::F2),
                    i.consume_key(M::NONE, Key::Delete),
                    i.consume_key(M::COMMAND, Key::Z),
                )
            });
            let start = sel.anchor.filter(|a| mark(a.0, a.1) != Mark::Deleted);
            if let Some((ar, ac)) = start {
                if enter {
                    sel.editing = Some((ar, ac, value(ar, ac).flatten().unwrap_or_default().to_owned(), false));
                } else if !typed.is_empty() && !ctx.input(|i| i.modifiers.command) {
                    sel.editing = Some((ar, ac, typed, false));
                }
            }
            if del {
                ops.push(Op::Delete);
            }
            if undo {
                ops.push(Op::Undo);
            }
            if let Some(text) = paste {
                ops.push(paste_cells(sel, &visible, ncols, &text));
            }
        }
    }

    // Multi-line value editor.
    if let Some((wr, wc, mut buf)) = sel.window.take() {
        let mut close = false;
        egui::Window::new(format!("Edit {}", r.columns[wc]))
            .id(id.with("value_editor"))
            .collapsible(false)
            .default_width(500.0)
            .show(&ctx, |ui| {
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut buf).code_editor().desired_width(f32::INFINITY));
                });
                ui.horizontal(|ui| {
                    if ui.button("✔ Apply").clicked() {
                        ops.push(Op::Set(vec![((wr, wc), Some(buf.clone()))]));
                        close = true;
                    }
                    if ui.button("∅ Set NULL").clicked() {
                        ops.push(Op::Set(vec![((wr, wc), None)]));
                        close = true;
                    }
                    close |= ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
                });
            });
        if !close {
            sel.window = Some((wr, wc, buf));
        }
    }

    if let Some(e) = edit.as_mut() {
        for op in ops {
            let p = &mut *e.pending;
            match op {
                Op::Set(cells) => p.set(&r.rows, cells),
                Op::Add => {
                    let row = p.add(&r.rows, ncols);
                    sel.edit_new_row(row);
                }
                Op::Duplicate => p.duplicate(&r.rows, &sel.rows(), e.keys, ncols),
                Op::Delete => {
                    p.delete(&r.rows, &sel.rows());
                    // Removed new rows shift indices; don't leave a stale selection.
                    sel.cells.retain(|c| c.0 < r.rows.len() + p.inserted());
                }
                Op::Undo => p.undo(),
            }
        }
    }
    event
}

/// Selected columns (sorted) and, per selected row in on-screen order, their values.
/// Unselected cells inside the box come back as NULL.
fn selection<'a>(sel: &Sel, visible: &[usize], value: &impl Fn(usize, usize) -> Option<Option<&'a str>>) -> (Vec<usize>, Vec<export::Row<'a>>) {
    let cols: Vec<usize> = sel.cells.iter().map(|c| c.1).collect::<BTreeSet<_>>().into_iter().collect();
    let rows = visible
        .iter()
        .filter(|&&ri| sel.cells.iter().any(|c| c.0 == ri))
        .map(|&ri| cols.iter().map(|&c| if sel.cells.contains(&(ri, c)) { value(ri, c).flatten() } else { None }).collect())
        .collect();
    (cols, rows)
}

/// Selected cells as TSV, rows in on-screen order. NULL copies as empty.
fn copy_text<'a>(sel: &Sel, visible: &[usize], value: &impl Fn(usize, usize) -> Option<Option<&'a str>>) -> String {
    let mut by_row: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(ri, ci) in &sel.cells {
        if let Some(p) = visible.iter().position(|&v| v == ri) {
            by_row.entry(p).or_default().push(ci);
        }
    }
    by_row
        .into_iter()
        .map(|(p, cols)| {
            cols.iter().map(|&c| value(visible[p], c).flatten().unwrap_or_default()).collect::<Vec<_>>().join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One value fills every selected cell; a block pastes from the top-left selected cell.
fn paste_cells(sel: &Sel, visible: &[usize], ncols: usize, text: &str) -> Op {
    let block = parse_tsv(text);
    if let [line] = block.as_slice()
        && let [v] = line.as_slice()
    {
        return Op::Set(sel.cells.iter().map(|&c| (c, Some(v.clone()))).collect());
    }
    let top = sel.cells.iter().filter_map(|&(r, _)| visible.iter().position(|&v| v == r)).min();
    let left = sel.cells.iter().map(|c| c.1).min();
    let (Some(top), Some(left)) = (top, left) else {
        return Op::Set(Vec::new());
    };
    let mut cells = Vec::new();
    for (dr, line) in block.iter().enumerate() {
        let Some(&ri) = visible.get(top + dr) else { break };
        for (dc, v) in line.iter().enumerate().filter(|(dc, _)| left + dc < ncols) {
            cells.push(((ri, left + dc), Some(v.clone())));
        }
    }
    Op::Set(cells)
}

#[test]
fn sorts_numbers_numerically() {
    let (a, b, n) = (Some("9".to_string()), Some("10".to_string()), None);
    assert!(cmp_cells(a.as_ref(), b.as_ref()).is_lt());
    assert!(cmp_cells(n.as_ref(), a.as_ref()).is_lt());
}

#[test]
fn pastes_blocks_and_fills() {
    let sel = Sel { cells: BTreeSet::from([(5, 1), (7, 1)]), ..Default::default() };
    // visible order 7, 5, 9: the block starts at on-screen row of 7.
    let Op::Set(c) = paste_cells(&sel, &[7, 5, 9], 3, "a\tb\tc\r\nd\te\n") else { panic!() };
    assert_eq!(c.iter().map(|((r, c), _)| (*r, *c)).collect::<Vec<_>>(), [(7, 1), (7, 2), (5, 1), (5, 2)]);
    let Op::Set(c) = paste_cells(&sel, &[7, 5], 3, "x") else { panic!() };
    assert_eq!(c.len(), 2);
}

#[test]
fn formats_numbers_and_types() {
    assert_eq!(thousands("1096").as_deref(), Some("1,096"));
    assert_eq!(thousands("-1234567").as_deref(), Some("-1,234,567"));
    assert_eq!(thousands("12").as_deref(), Some("12"));
    assert!(thousands("1.5").is_none());
    assert!(ty(Some("Nullable(Int64)")) == Ty::Int && ty(Some("timestamp with time zone")) == Ty::Date);
    assert!(ty(Some("interval")) == Ty::Text && ty(Some("character varying(20)")) == Ty::Text);
}
