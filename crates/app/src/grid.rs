use std::collections::BTreeMap;

use dbrust_core::QueryResult;
use eframe::egui;
use egui_extras::{Column, TableBuilder};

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

/// What the user did in the grid this frame.
pub enum Event {
    /// Enter pressed in a filter box.
    Submit,
    /// Column header clicked; the new sort is already stored.
    Sort,
    /// Cell edit saved: (row index into `r.rows`, column, new value; None = NULL).
    Edit(usize, usize, Option<String>),
}

/// Virtualized result grid with a DBGate-style per-column filter row under the header.
/// Filtering is always client-side over the rows already loaded; the caller decides
/// whether a submit (Enter pressed) should also trigger a server-side re-query.
/// With `editable`, double-clicking a cell opens an editor.
/// Clicking a header cycles `sort` asc → desc → off; with `local_sort` rows are also
/// sorted here (the Data tab instead re-queries with ORDER BY).
pub fn show(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: &QueryResult,
    filters: &mut BTreeMap<String, String>,
    sort: &mut Option<(String, bool)>,
    local_sort: bool,
    editable: bool,
) -> Option<Event> {
    if r.columns.is_empty() {
        return None;
    }

    let mut event = None;
    let edit_id = id.with("edit");
    let mut open: Option<(usize, usize, String)> = None;
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        let header_h = row_h * 2.0 + 10.0;
        // `.header()` runs its closure (and so updates `filters` from this frame's
        // keystroke) synchronously; compute the filtered rows only after it returns,
        // so a just-typed character is reflected in the same frame instead of lagging
        // one repaint behind.
        let table = TableBuilder::new(ui)
            .id_salt(id)
            .striped(true)
            .resizable(true)
            .column(Column::auto().at_least(40.0))
            .columns(
                Column::initial(150.0).at_least(40.0).clip(true),
                r.columns.len(),
            )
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
                            let head = egui::Label::new(egui::RichText::new(format!("{name}{arrow}")).strong())
                                .selectable(false)
                                .sense(egui::Sense::click());
                            if ui.add(head).on_hover_text("Click to sort").clicked() {
                                *sort = match sort.take() {
                                    Some((c, false)) if c == *name => Some((c, true)),
                                    Some((c, true)) if c == *name => None,
                                    _ => Some((name.clone(), false)),
                                };
                                event = Some(Event::Sort);
                            }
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
        let mut visible = filtered_rows(r, filters);
        if let Some((col, desc)) = sort.as_ref().filter(|_| local_sort)
            && let Some(ci) = r.columns.iter().position(|c| c == col)
        {
            let cell = |i: usize| r.rows[i].get(ci).and_then(Option::as_ref);
            visible.sort_by(|&a, &b| {
                let o = cmp_cells(cell(a), cell(b));
                if *desc { o.reverse() } else { o }
            });
        }
        table.body(|body| {
                body.rows(row_h, visible.len(), |mut row| {
                    let i = visible[row.index()];
                    row.col(|ui| {
                        ui.weak((i + 1).to_string());
                    });
                    for (ci, v) in r.rows[i].iter().enumerate() {
                        let (_, resp) = row.col(|ui| {
                            let text = match v {
                                Some(v) => egui::RichText::new(v).monospace(),
                                None => egui::RichText::new("[NULL]").weak(),
                            };
                            // Non-selectable + click sense: text selection would swallow the double-click.
                            let l = egui::Label::new(text).truncate();
                            let l = if editable { l.selectable(false).sense(egui::Sense::click()) } else { l };
                            if ui.add(l).double_clicked() && editable {
                                open = Some((i, ci, v.clone().unwrap_or_default()));
                            }
                        });
                        if editable && resp.interact(egui::Sense::click()).on_hover_text("Double-click to edit").double_clicked() {
                            open = Some((i, ci, v.clone().unwrap_or_default()));
                        }
                    }
                });
            });
    });
    if let Some(o) = open {
        ui.ctx().data_mut(|d| d.insert_temp(edit_id, o));
    }
    let Some((ri, ci, mut buf)) = ui.ctx().data(|d| d.get_temp::<(usize, usize, String)>(edit_id)) else {
        return event;
    };
    let mut close = false;
    egui::Window::new(format!("Edit {}", r.columns[ci]))
        .id(edit_id)
        .collapsible(false)
        .default_width(500.0)
        .show(ui.ctx(), |ui| {
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut buf).code_editor().desired_width(f32::INFINITY));
            });
            ui.horizontal(|ui| {
                if ui.button("💾 Save").clicked() {
                    event = Some(Event::Edit(ri, ci, Some(buf.clone())));
                    close = true;
                }
                if ui.button("Set NULL").clicked() {
                    event = Some(Event::Edit(ri, ci, None));
                    close = true;
                }
                close |= ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
    ui.ctx().data_mut(|d| {
        if close {
            d.remove::<(usize, usize, String)>(edit_id);
        } else {
            d.insert_temp(edit_id, (ri, ci, buf));
        }
    });
    event
}

#[test]
fn sorts_numbers_numerically() {
    let (a, b, n) = (Some("9".to_string()), Some("10".to_string()), None);
    assert!(cmp_cells(a.as_ref(), b.as_ref()).is_lt());
    assert!(cmp_cells(n.as_ref(), a.as_ref()).is_lt());
}
