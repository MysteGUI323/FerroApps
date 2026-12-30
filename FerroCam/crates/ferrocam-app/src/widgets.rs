//! The window's own controls: switches, choices, round and icon buttons.

use std::f32::consts::TAU;
use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align2, Color32, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind,
    TextStyle, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::theme::{CONTROL, FOCUS, HOVER, ON_ORANGE, ORANGE, QUIET, RECORD, TEXT};

/// Symbols, drawn as shapes so they stay sharp at every size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Camera,
    FlipHorizontal,
    FlipVertical,
    RotateLeft,
    RotateRight,
    Panel,
    Plus,
}

impl Icon {
    /// Draw in a square of side `size` around `c`.
    fn paint(self, p: &Painter, c: Pos2, size: f32, color: Color32) {
        let u = size / 16.0;
        let at = |x: f32, y: f32| c + vec2(x, y) * u;
        let line = Stroke::new(1.5 * u, color);
        match self {
            Icon::Camera => {
                let body = Rect::from_center_size(at(0.0, 1.0), vec2(15.0, 10.5) * u);
                p.rect_stroke(body, 2.5 * u, line, StrokeKind::Inside);
                let hump = [at(-3.5, -4.0), at(-2.2, -6.4), at(2.2, -6.4), at(3.5, -4.0)];
                p.add(Shape::convex_polygon(hump.into(), color, Stroke::NONE));
                p.circle_stroke(at(0.0, 1.0), 2.6 * u, line);
            }
            Icon::FlipHorizontal | Icon::FlipVertical => {
                // Drawn for left-right, turned a quarter for up-down.
                let at = |x: f32, y: f32| {
                    if self == Icon::FlipHorizontal {
                        at(x, y)
                    } else {
                        at(y, x)
                    }
                };
                for y in [-6.5, -2.0, 2.5] {
                    p.line_segment([at(0.0, y), at(0.0, y + 3.0)], line);
                }
                let side = |s: f32| vec![at(2.6 * s, -4.5), at(7.2 * s, 4.5), at(2.6 * s, 4.5)];
                p.add(Shape::closed_line(side(-1.0), Stroke::new(1.2 * u, color)));
                p.add(Shape::convex_polygon(side(1.0), color, Stroke::NONE));
            }
            Icon::RotateLeft | Icon::RotateRight => {
                let s = if self == Icon::RotateRight { 1.0 } else { -1.0 };
                // Three quarters of a circle, ending in an arrowhead at the top.
                let r = 5.6;
                let on = |a: f32| at(s * r * a.cos(), r * a.sin());
                let arc = (0..=24).map(|i| on(TAU * 0.75 * i as f32 / 24.0)).collect();
                p.add(Shape::line(arc, line));
                let head = [at(0.0, -9.0), at(s * 4.4, -r), at(0.0, -2.2)];
                p.add(Shape::convex_polygon(head.into(), color, Stroke::NONE));
            }
            Icon::Panel => {
                let frame = Rect::from_center_size(c, vec2(15.0, 12.0) * u);
                p.rect_stroke(frame, 2.5 * u, line, StrokeKind::Inside);
                let side = Rect::from_min_max(at(2.4, -6.0), at(7.5, 6.0));
                p.rect_filled(side, 2.0 * u, color);
            }
            Icon::Plus => {
                p.line_segment([at(-4.5, 0.0), at(4.5, 0.0)], line);
                p.line_segment([at(0.0, -4.5), at(0.0, 4.5)], line);
            }
        }
    }
}

fn focus_ring(ui: &Ui, r: &Response, shape: Rect, radius: f32) {
    if r.has_focus() {
        let ring = Stroke::new(1.5, FOCUS);
        ui.painter()
            .rect_stroke(shape.expand(2.0), radius + 2.0, ring, StrokeKind::Inside);
    }
}

fn fill(r: &Response, selected: bool) -> (Color32, Color32) {
    match (selected, r.hovered()) {
        (true, false) => (ORANGE, ON_ORANGE),
        (true, true) => (ORANGE.lerp_to_gamma(Color32::WHITE, 0.12), ON_ORANGE),
        (false, false) => (CONTROL, TEXT),
        (false, true) => (HOVER, TEXT),
    }
}

/// A full-width row with a label and an on/off switch.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let size = vec2(ui.available_width(), 28.0);
    let (rect, mut r) = ui.allocate_exact_size(size, Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *on, label));
    let font = TextStyle::Body.resolve(ui.style());
    let p = ui.painter();
    p.text(rect.left_center(), Align2::LEFT_CENTER, label, font, TEXT);
    let track = Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(36.0, 20.0));
    let t = ui.ctx().animate_bool(r.id, *on);
    let off = if r.hovered() {
        HOVER.lerp_to_gamma(TEXT, 0.15)
    } else {
        HOVER
    };
    p.rect_filled(track, 10.0, off.lerp_to_gamma(ORANGE, t));
    let x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, t);
    p.circle_filled(pos2(x, track.center().y), 7.5, TEXT);
    focus_ring(ui, &r, track, 10.0);
    r
}

/// Pick one of a few, side by side.
pub fn choice<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    let gap = 4.0;
    let n = options.len() as f32;
    let width = (ui.available_width() - gap * (n - 1.0)) / n;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for &(option, name) in options {
            let selected = *value == option;
            let r = text_button(ui, name, vec2(width, 28.0), selected);
            if r.clicked() {
                *value = option;
            }
        }
    });
}

pub fn text_button(ui: &mut Ui, text: &str, size: Vec2, selected: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, text));
    let (back, front) = fill(&r, selected);
    ui.painter().rect_filled(rect, 7.0, back);
    let font = TextStyle::Button.resolve(ui.style());
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, front);
    focus_ring(ui, &r, rect, 7.0);
    r
}

/// A button showing a symbol; `label` is its tooltip and what a screen reader says.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str, size: Vec2, selected: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, label));
    let (back, front) = fill(&r, selected);
    let round = if size.x == size.y && size.x > 36.0 {
        size.x / 2.0
    } else {
        7.0
    };
    ui.painter().rect_filled(rect, round, back);
    icon.paint(ui.painter(), rect.center(), (size.y * 0.5).min(20.0), front);
    focus_ring(ui, &r, rect, round);
    r.on_hover_text(label)
}

/// The big round record / stop button.
pub fn record_button(ui: &mut Ui, recording: bool) -> Response {
    let label = if recording {
        "Stop recording"
    } else {
        "Record"
    };
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(50.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let p = ui.painter();
    let ring = if r.hovered() { Color32::WHITE } else { TEXT };
    p.circle_stroke(rect.center(), 23.5, Stroke::new(3.0, ring));
    // The dot turns into a square while recording.
    let t = ui.ctx().animate_bool(r.id, recording);
    let side = egui::lerp(37.0..=20.0, t);
    let dot = Rect::from_center_size(rect.center(), Vec2::splat(side));
    p.rect_filled(dot, egui::lerp(18.5..=4.0, t), RECORD);
    focus_ring(ui, &r, rect, 25.0);
    r.on_hover_text(label)
}

/// A label, its value (click to type one), and a slider under them.
pub fn slider(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    show: fn(f64) -> String,
    read: fn(f64) -> f64,
) {
    ui.spacing_mut().item_spacing.y = 2.0;
    let speed = (range.end() - range.start()) / 200.0;
    let name = ui
        .horizontal(|ui| {
            let name = ui.label(label).id;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.visuals_mut().override_text_color = Some(QUIET);
                let number = egui::DragValue::new(value)
                    .range(range.clone())
                    .speed(speed)
                    .custom_formatter(move |v, _| show(v))
                    .custom_parser(move |s| {
                        let digits = s.trim().trim_end_matches(['×', 'x', '%']);
                        digits.parse().ok().map(read)
                    });
                ui.add(number).labelled_by(name);
            });
            name
        })
        .inner;
    ui.spacing_mut().slider_width = ui.available_width();
    ui.visuals_mut().widgets.inactive.bg_fill = HOVER;
    ui.add(egui::Slider::new(value, range).show_value(false))
        .labelled_by(name);
}
