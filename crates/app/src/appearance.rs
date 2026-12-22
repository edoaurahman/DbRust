//! Appearance settings: light/dark mode and accent colour, persisted with the workspace.

use eframe::egui::{self, Color32, Stroke, Theme, ThemePreference};

pub const KEY: &str = "appearance";

/// (name, RGB) accent presets.
const ACCENTS: [(&str, [u8; 3]); 8] = [
    ("Blue", [0, 92, 128]),
    ("Teal", [0, 128, 110]),
    ("Green", [46, 125, 50]),
    ("Purple", [106, 64, 160]),
    ("Pink", [173, 20, 87]),
    ("Orange", [200, 90, 0]),
    ("Red", [183, 28, 28]),
    ("Gray", [90, 96, 104]),
];

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Appearance {
    pub theme: ThemePreference,
    pub accent: [u8; 3],
    /// Look for a newer GitHub release at startup.
    pub check_updates: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { theme: ThemePreference::System, accent: ACCENTS[0].1, check_updates: true }
    }
}

impl Appearance {
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(self.theme);
        let [r, g, b] = self.accent;
        let accent = Color32::from_rgb(r, g, b);
        for theme in [Theme::Light, Theme::Dark] {
            // Start from egui's defaults so switching accents never accumulates tints.
            let mut v = theme.default_visuals();
            let light = theme == Theme::Light;
            v.selection.bg_fill = if light { lerp(accent, Color32::WHITE, 0.55) } else { accent };
            v.selection.stroke = Stroke::new(1.0, if light { darken(accent, 0.35) } else { lerp(accent, Color32::WHITE, 0.75) });
            v.hyperlink_color = if light { accent } else { lerp(accent, Color32::WHITE, 0.45) };
            let w = &mut v.widgets;
            w.hovered.bg_stroke = Stroke::new(1.0, lerp(accent, w.hovered.bg_stroke.color, 0.4));
            w.active.bg_fill = lerp(accent, w.active.bg_fill, 0.5);
            w.active.weak_bg_fill = w.active.bg_fill;
            ctx.set_visuals_of(theme, v);
        }
    }

    /// Settings window body; returns true when something changed.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.clone();
        egui::Grid::new("appearance").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            ui.label("Theme");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.theme, ThemePreference::System, "💻 System");
                ui.selectable_value(&mut self.theme, ThemePreference::Light, "☀ Light");
                ui.selectable_value(&mut self.theme, ThemePreference::Dark, "🌙 Dark");
            });
            ui.end_row();

            ui.label("Accent color");
            ui.horizontal_wrapped(|ui| {
                for (name, rgb) in ACCENTS {
                    let [r, g, b] = rgb;
                    let selected = self.accent == rgb;
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                    let stroke = if selected { Stroke::new(2.5, ui.visuals().text_color()) } else { Stroke::NONE };
                    ui.painter().circle(rect.center(), 9.0, Color32::from_rgb(r, g, b), stroke);
                    if resp.on_hover_text(name).clicked() {
                        self.accent = rgb;
                    }
                }
                let mut custom = self.accent;
                if ui.color_edit_button_srgb(&mut custom).on_hover_text("Custom color").changed() {
                    self.accent = custom;
                }
            });
            ui.end_row();

            ui.label("Updates");
            ui.checkbox(&mut self.check_updates, "Check GitHub for a new release at startup");
            ui.end_row();
        });
        *self != before
    }
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

fn darken(c: Color32, t: f32) -> Color32 {
    lerp(c, Color32::BLACK, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_colors() {
        assert_eq!(lerp(Color32::BLACK, Color32::WHITE, 0.5), Color32::from_rgb(128, 128, 128));
        assert_eq!(darken(Color32::from_rgb(200, 100, 0), 0.0), Color32::from_rgb(200, 100, 0));
        let a: Appearance = serde_json::from_str("{}").unwrap();
        assert!(a == Appearance::default());
    }
}
