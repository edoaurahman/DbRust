use dbrust_core::QueryResult;
use eframe::egui;
use egui_extras::{Column, TableBuilder};

/// Virtualized result grid: row numbers, bold headers, grey [NULL].
pub fn show(ui: &mut egui::Ui, id: egui::Id, r: &QueryResult) {
    if r.columns.is_empty() {
        return;
    }
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        TableBuilder::new(ui)
            .id_salt(id)
            .striped(true)
            .resizable(true)
            .column(Column::auto().at_least(40.0))
            .columns(
                Column::initial(150.0).at_least(40.0).clip(true),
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
                                ui.weak("[NULL]");
                            }
                        });
                    }
                });
            });
    });
}
