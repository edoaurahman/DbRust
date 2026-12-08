//! ER diagram: draggable table boxes, FK curves, zoom/pan via `egui::Scene`.

use std::collections::HashMap;

use dbrust_core::ErTable;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

const ROW: f32 = 18.0;
const HEAD: f32 = 24.0;
const MONO: f32 = 12.0;
/// Advance of egui's default monospace font (Hack: 0.602 em), rounded up.
const CW: f32 = MONO * 0.61;
/// Column name starts after the 🔑/🔗 icon.
const NAME_X: f32 = 26.0;
const MAX_TYPE: usize = 32;
const GAP_X: f32 = 120.0;

pub struct Er {
    pub tables: Option<Vec<ErTable>>,
    pub error: Option<String>,
    /// Top-left of each box, by table name.
    pos: HashMap<String, Pos2>,
    view: Rect,
    /// Table tab: show only this table and its direct neighbours, highlighted.
    pub focus: Option<String>,
    pub loading: bool,
}

impl Default for Er {
    fn default() -> Self {
        Self { tables: None, error: None, pos: HashMap::new(), view: Rect::ZERO, focus: None, loading: false }
    }
}

impl Er {
    pub fn set(&mut self, mut tables: Vec<ErTable>) {
        self.pos = match &self.focus {
            Some(f) => {
                tables = neighbours(tables, f);
                star_layout(&tables, f)
            }
            None => grid_layout(&tables),
        };
        self.view = bounds(&tables, &self.pos);
        self.tables = Some(tables);
        self.error = None;
        self.loading = false;
    }

    /// Returns true when Reload was clicked.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let (mut reload, mut fit) = (false, false);
        ui.horizontal(|ui| {
            reload = ui.add_enabled(!self.loading, egui::Button::new("⟳ Reload")).clicked();
            if self.loading {
                ui.spinner();
            }
            fit = ui.button("⛶ Fit").on_hover_text("Fit diagram to view").clicked();
            match (&self.tables, &self.error) {
                (_, Some(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                (Some(t), _) => {
                    let fks = t.iter().flat_map(|t| &t.columns).filter(|c| c.fk.is_some()).count();
                    ui.weak(format!("{} tables · {fks} relations · drag boxes, scroll to zoom", t.len()));
                }
                (None, _) => {
                    ui.spinner();
                }
            }
        });
        ui.separator();
        let Some(tables) = &self.tables else { return reload };
        if tables.is_empty() {
            ui.weak("No tables in this schema.");
            return reload;
        }
        if fit {
            // Scene's own reset fits `ui.min_rect()`, which painter-drawn boxes don't grow.
            self.view = bounds(tables, &self.pos);
        }
        let (pos, focus) = (&mut self.pos, self.focus.as_deref());
        egui::Scene::new()
            .zoom_range(0.02..=2.0)
            .show(ui, &mut self.view, |ui| draw(ui, tables, pos, focus));
        reload
    }
}

fn height(t: &ErTable) -> f32 {
    HEAD + ROW * t.columns.len() as f32 + 6.0
}

fn type_label(ty: &str) -> String {
    match ty.chars().count() > MAX_TYPE {
        true => ty.chars().take(MAX_TYPE - 1).chain(['…']).collect(),
        false => ty.to_owned(),
    }
}

/// Wide enough that the longest column name never runs into the longest type.
fn width(t: &ErTable) -> f32 {
    let chars = |s: &str| s.chars().count() as f32;
    let name = t.columns.iter().map(|c| chars(&c.name)).fold(0.0, f32::max);
    let ty = t.columns.iter().map(|c| chars(&type_label(&c.data_type))).fold(0.0, f32::max);
    let cols = NAME_X + name * CW + 24.0 + ty * CW + 8.0;
    let title = 30.0 + chars(&t.name) * CW;
    cols.max(title).max(160.0).ceil()
}

/// Everything drawn, plus a margin; what Fit shows.
fn bounds(tables: &[ErTable], pos: &HashMap<String, Pos2>) -> Rect {
    tables
        .iter()
        .filter_map(|t| Some(Rect::from_min_size(*pos.get(&t.name)?, vec2(width(t), height(t)))))
        .reduce(|a, b| a.union(b))
        .map_or(Rect::ZERO, |r| r.expand(40.0))
}

/// `focus` plus every table it references or that references it.
fn neighbours(tables: Vec<ErTable>, focus: &str) -> Vec<ErTable> {
    let refs = |t: &ErTable, other: &str| t.columns.iter().any(|c| c.fk.as_ref().is_some_and(|(rt, _)| rt == other));
    let me = tables.iter().find(|t| t.name == focus).cloned();
    let mut out: Vec<ErTable> = tables
        .into_iter()
        .filter(|t| t.name != focus && (refs(t, focus) || me.as_ref().is_some_and(|m| refs(m, &t.name))))
        .collect();
    out.extend(me);
    out
}

/// Focus table in the middle, referenced tables to the right, referencing ones to the left.
fn star_layout(tables: &[ErTable], focus: &str) -> HashMap<String, Pos2> {
    let me = tables.iter().find(|t| t.name == focus);
    let referenced = |t: &ErTable| me.is_some_and(|m| m.columns.iter().any(|c| c.fk.as_ref().is_some_and(|(rt, _)| *rt == t.name)));
    let others = || tables.iter().filter(|t| t.name != focus);
    let left_w = others().filter(|t| !referenced(t)).map(width).fold(0.0, f32::max);
    let mid_x = if left_w > 0.0 { left_w + GAP_X } else { 0.0 };
    let right_x = mid_x + me.map_or(0.0, width) + GAP_X;
    let mut out = HashMap::new();
    let mut y = [0.0f32; 2];
    for t in others() {
        let (x, i) = if referenced(t) { (right_x, 1) } else { (0.0, 0) };
        out.insert(t.name.clone(), pos2(x, y[i]));
        y[i] += height(t) + 40.0;
    }
    if let Some(m) = me {
        let mid = (y[0].max(y[1]) - height(m)).max(0.0) / 2.0;
        out.insert(m.name.clone(), pos2(mid_x, mid));
    }
    out
}

/// Simple grid, tallest-first so rows stay compact.
fn grid_layout(tables: &[ErTable]) -> HashMap<String, Pos2> {
    let cols = (tables.len() as f32).sqrt().ceil().max(1.0) as usize;
    // Each grid column is as wide as its widest table.
    let mut col_x = vec![0.0f32; cols + 1];
    for c in 0..cols {
        let w = tables.iter().skip(c).step_by(cols).map(width).fold(0.0, f32::max);
        col_x[c + 1] = col_x[c] + w + 80.0;
    }
    let (mut y, mut row_h) = (0.0, 0.0f32);
    let mut out = HashMap::new();
    for (i, t) in tables.iter().enumerate() {
        if i > 0 && i % cols == 0 {
            (y, row_h) = (y + row_h + 60.0, 0.0);
        }
        out.insert(t.name.clone(), pos2(col_x[i % cols], y));
        row_h = row_h.max(height(t));
    }
    out
}

fn draw(ui: &mut egui::Ui, tables: &[ErTable], pos: &mut HashMap<String, Pos2>, focus: Option<&str>) {
    let v = ui.visuals().clone();
    let (fill, head, line) = (v.extreme_bg_color, v.selection.bg_fill, v.widgets.noninteractive.bg_stroke);
    let text = v.text_color();
    let weak = v.weak_text_color();
    let pk = Color32::from_rgb(230, 180, 60);
    let link = Color32::from_rgb(90, 160, 240);
    let mono = FontId::monospace(MONO);

    // Boxes first (dragging updates `pos`), edges after so they use this frame's positions.
    let mut rects = HashMap::new();
    for t in tables {
        let p = pos.entry(t.name.clone()).or_insert(Pos2::ZERO);
        let rect = Rect::from_min_size(*p, vec2(width(t), height(t)));
        let resp = ui.interact(rect, ui.scope_id().with(("er", &t.name)), Sense::drag());
        *p += resp.drag_delta();
        let rect = Rect::from_min_size(*p, rect.size());
        rects.insert(t.name.as_str(), rect);

        let painter = ui.painter();
        painter.rect(rect, 4.0, fill, line, StrokeKind::Inside);
        let head_rect = Rect::from_min_size(rect.min, vec2(rect.width(), HEAD));
        let selected = focus == Some(t.name.as_str());
        if selected {
            painter.rect_stroke(rect.expand(2.0), 5.0, Stroke::new(2.0, pk), StrokeKind::Outside);
        }
        painter.rect_filled(head_rect, 4.0, if selected { pk.gamma_multiply(0.6) } else { head });
        painter.text(head_rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, format!("▦ {}", t.name), FontId::proportional(13.0), text);
        for (i, c) in t.columns.iter().enumerate() {
            let y = rect.top() + HEAD + 3.0 + ROW * (i as f32 + 0.5);
            let color = if c.pk { pk } else if c.fk.is_some() { link } else { text };
            let icon = if c.pk { "🔑" } else if c.fk.is_some() { "🔗" } else { "" };
            painter.text(pos2(rect.left() + 6.0, y), Align2::LEFT_CENTER, icon, FontId::proportional(MONO), color);
            painter.text(pos2(rect.left() + NAME_X, y), Align2::LEFT_CENTER, &c.name, mono.clone(), color);
            painter.text(pos2(rect.right() - 8.0, y), Align2::RIGHT_CENTER, type_label(&c.data_type), mono.clone(), weak);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    let painter = ui.painter();
    for t in tables {
        let from = rects[t.name.as_str()];
        for (i, c) in t.columns.iter().enumerate() {
            let Some((rt, rc)) = &c.fk else { continue };
            let Some(to) = rects.get(rt.as_str()) else { continue };
            let target = tables.iter().find(|x| &x.name == rt);
            let j = target.and_then(|x| x.columns.iter().position(|col| &col.name == rc)).unwrap_or(0);
            let ya = from.top() + HEAD + 3.0 + ROW * (i as f32 + 0.5);
            let yb = to.top() + HEAD + 3.0 + ROW * (j as f32 + 0.5);
            // Leave from the side facing the target; self-references loop out to the right.
            let (a, b, da, db) = if rt == &t.name {
                (pos2(from.right(), ya), pos2(to.right(), yb), 60.0, 60.0)
            } else if to.center().x >= from.center().x {
                (pos2(from.right(), ya), pos2(to.left(), yb), 60.0, -60.0)
            } else {
                (pos2(from.left(), ya), pos2(to.right(), yb), -60.0, 60.0)
            };
            let curve = [a, a + Vec2::X * da, b + Vec2::X * db, b];
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(curve, false, Color32::TRANSPARENT, Stroke::new(1.5, link)));
            painter.circle_filled(b, 3.5, link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(n: &str, cols: usize) -> ErTable {
        ErTable {
            name: n.into(),
            columns: (0..cols)
                .map(|i| dbrust_core::ErColumn { name: i.to_string(), data_type: "int".into(), pk: false, fk: None })
                .collect(),
        }
    }

    fn fk(mut t: ErTable, to: &str) -> ErTable {
        t.columns[0].fk = Some((to.into(), "0".into()));
        t
    }

    #[test]
    fn focus_keeps_direct_neighbours() {
        // orders -> users, users -> roles, logs unrelated, audit -> orders.
        let all = vec![fk(t("orders", 2), "users"), fk(t("users", 2), "roles"), t("roles", 1), t("logs", 1), fk(t("audit", 1), "orders")];
        let mut names: Vec<_> = neighbours(all, "orders").into_iter().map(|t| t.name).collect();
        names.sort();
        assert_eq!(names, ["audit", "orders", "users"]);
        let tables = neighbours(vec![fk(t("orders", 2), "users"), t("users", 2), fk(t("audit", 1), "orders")], "orders");
        let pos = star_layout(&tables, "orders");
        assert!(pos["audit"].x < pos["orders"].x && pos["orders"].x < pos["users"].x);
    }

    #[test]
    fn long_names_fit_and_fit_covers_all() {
        let mut long = t("balans", 2);
        long.columns[0].name = "kategori_balans_desc".into();
        long.columns[1].data_type = "timestamp(0) without time zone".into();
        let w = width(&long);
        // name end < type start, both measured in monospace chars.
        assert!(NAME_X + 20.0 * CW < w - 8.0 - 30.0 * CW, "w={w}");
        assert_eq!(type_label(&"x".repeat(40)).chars().count(), MAX_TYPE);
        let tables = [long, t("b", 3)];
        let pos = grid_layout(&tables);
        let all = bounds(&tables, &pos);
        for x in &tables {
            assert!(all.contains_rect(Rect::from_min_size(pos[&x.name], vec2(width(x), height(x)))));
        }
    }

    #[test]
    fn grid_does_not_overlap() {
        let tables = [t("a", 3), t("b", 10), t("c", 1), t("d", 2), t("e", 4)];
        let pos = grid_layout(&tables);
        let rects: Vec<Rect> = tables.iter().map(|t| Rect::from_min_size(pos[&t.name], vec2(width(t), height(t)))).collect();
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.intersects(*b), "{a:?} overlaps {b:?}");
            }
        }
    }
}
