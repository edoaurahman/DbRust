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

/// Virtualized result grid with a DBGate-style per-column filter row under the header.
/// Filtering is always client-side over the rows already loaded; the caller decides
/// whether a submit (Enter pressed) should also trigger a server-side re-query.
/// Returns true when Enter was pressed in a filter box.
pub fn show(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: &QueryResult,
    filters: &mut BTreeMap<String, String>,
) -> bool {
    if r.columns.is_empty() {
        return false;
    }

    let mut submit = false;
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
                            ui.strong(name);
                            let entry = filters.entry(name.clone()).or_default();
                            let resp = ui.add(
                                egui::TextEdit::singleline(entry)
                                    .hint_text("filter")
                                    .desired_width(ui.available_width())
                                    .id_salt((id, "filter", ci)),
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit = true;
                            }
                        });
                    });
                }
            });
        let visible = filtered_rows(r, filters);
        table.body(|body| {
                body.rows(row_h, visible.len(), |mut row| {
                    let i = visible[row.index()];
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
                                ui.weak("[NULL]");
                            }
                        });
                    }
                });
            });
    });
    submit
}
