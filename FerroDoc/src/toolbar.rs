//! The formatting toolbar, with its own small drawn icons.

use eframe::egui::{
    self, Align2, Color32, ComboBox, CornerRadius, FontId, Rect, Response, ScrollArea, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};

use crate::app::{ACCENT, App};
use crate::canvas;
use crate::model::*;

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Letter(&'static str),
    Script(bool),
    Color(Option<Rgb>),
    Marker(Option<Rgb>),
    Lines(Align),
    List(bool),
    Indent(bool),
    Spacing,
    Undo(bool),
    Clear,
}

/// Fonts whose letters are symbols: their names have to be written in something else.
fn is_symbol(name: &str) -> bool {
    ["dings", "symbol", "mdl2", "icons", "marlett", "emoji", "mt extra", "bookshelf"].iter().any(|k| name.to_lowercase().contains(k))
}

fn button(ui: &mut Ui, icon: Icon, on: bool, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let v = ui.style().interact_selectable(&resp, on);
    if on || resp.hovered() {
        let fill = if on { ACCENT.gamma_multiply(0.28) } else { v.weak_bg_fill };
        ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    }
    let ink = if ui.is_enabled() { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
    draw(ui, rect, icon, ink);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, tip));
    resp.on_hover_text(tip)
}

fn draw(ui: &Ui, rect: Rect, icon: Icon, ink: Color32) {
    let p = ui.painter();
    let c = rect.center();
    let s = Stroke::new(1.5, ink);
    let line = |x0: f32, x1: f32, y: f32| p.line_segment([pos2(c.x + x0, c.y + y), pos2(c.x + x1, c.y + y)], s);
    let text = |dx: f32, dy: f32, t: &str, size: f32| p.text(c + vec2(dx, dy), Align2::CENTER_CENTER, t, FontId::proportional(size), ink);
    match icon {
        Icon::Letter("B") => {
            // The interface font has no bold: write it twice, slightly apart.
            text(-0.4, 0.0, "B", 16.0);
            text(0.4, 0.0, "B", 16.0);
        }
        Icon::Letter("I") => {
            p.line_segment([c + vec2(2.0, -5.5), c + vec2(-2.0, 5.5)], s);
            line(-0.5, 5.0, -5.5);
            line(-5.0, 0.5, 5.5);
        }
        Icon::Letter("U") => {
            text(0.0, -1.0, "U", 14.5);
            line(-5.0, 5.0, 7.5);
        }
        Icon::Letter(t) => {
            text(0.0, 0.0, t, 15.0);
            line(-6.0, 6.0, 0.5);
        }
        Icon::Script(up) => {
            text(-3.0, 1.0, "x", 15.0);
            text(5.0, if up { -4.0 } else { 5.0 }, "2", 9.5);
        }
        Icon::Color(col) => {
            text(0.0, -2.0, "A", 14.5);
            let bar = Rect::from_center_size(c + vec2(0.0, 8.0), vec2(14.0, 3.5));
            p.rect_filled(bar, 0.0, col.map_or(ink, |c| Color32::from_rgb(c[0], c[1], c[2])));
        }
        Icon::Marker(col) => {
            let tip = [c + vec2(-5.0, 3.0), c + vec2(3.0, -7.0), c + vec2(6.0, -4.5), c + vec2(-2.0, 5.0)];
            p.add(egui::Shape::closed_line(tip.to_vec(), s));
            let bar = Rect::from_center_size(c + vec2(0.0, 8.0), vec2(14.0, 3.5));
            match col {
                Some(c) => _ = p.rect_filled(bar, 0.0, Color32::from_rgb(c[0], c[1], c[2])),
                None => _ = p.rect_stroke(bar, 0.0, Stroke::new(1.0, ink), egui::StrokeKind::Inside),
            }
        }
        Icon::Lines(a) => {
            for (i, w) in [14.0, 9.0, 14.0, 7.0].into_iter().enumerate() {
                let w = if a == Align::Justify { 14.0 } else { w };
                let x = match a {
                    Align::Left | Align::Justify => -7.0,
                    Align::Center => -w / 2.0,
                    Align::Right => 7.0 - w,
                };
                line(x, x + w, i as f32 * 4.0 - 6.0);
            }
        }
        Icon::List(bullets) => {
            for (i, n) in ["1", "2", "3"].iter().enumerate() {
                let y = i as f32 * 5.5 - 5.5;
                line(-2.0, 8.0, y);
                if bullets {
                    p.circle_filled(c + vec2(-6.0, y), 1.8, ink);
                } else {
                    text(-6.0, y, n, 7.5);
                }
            }
        }
        Icon::Indent(more) => {
            line(-7.0, 7.0, -6.0);
            line(0.0, 7.0, -2.0);
            line(0.0, 7.0, 2.0);
            line(-7.0, 7.0, 6.0);
            let (tip, back) = if more { (-2.5, -6.0) } else { (-6.5, -3.0) };
            p.line_segment([c + vec2(back, -3.0), c + vec2(tip, 0.0)], s);
            p.line_segment([c + vec2(back, 3.0), c + vec2(tip, 0.0)], s);
        }
        Icon::Spacing => {
            for y in [-6.0, 0.0, 6.0] {
                line(0.0, 8.0, y);
            }
            p.line_segment([c + vec2(-5.0, -7.0), c + vec2(-5.0, 7.0)], s);
            for d in [-1.0, 1.0] {
                p.line_segment([c + vec2(-5.0, 7.0 * d), c + vec2(-7.5, 4.0 * d)], s);
                p.line_segment([c + vec2(-5.0, 7.0 * d), c + vec2(-2.5, 4.0 * d)], s);
            }
        }
        Icon::Undo(redo) => {
            let d = if redo { -1.0 } else { 1.0 };
            let arc = (0..=12).map(|i| {
                let a = std::f32::consts::PI * (1.0 - i as f32 / 12.0);
                c + vec2(a.cos() * 5.5 * d + 0.5 * d, 1.5 - a.sin() * 6.0)
            });
            p.add(egui::Shape::line(arc.collect(), s));
            p.line_segment([c + vec2(-5.0 * d, 2.0), c + vec2(-8.0 * d, -2.0)], s);
            p.line_segment([c + vec2(-5.0 * d, 2.0), c + vec2(-1.5 * d, -0.5)], s);
        }
        Icon::Clear => {
            text(-2.0, 0.0, "A", 15.0);
            p.line_segment([c + vec2(2.0, 2.0), c + vec2(8.0, 8.0)], s);
            p.line_segment([c + vec2(8.0, 2.0), c + vec2(2.0, 8.0)], s);
        }
    }
}

const COLORS: [Rgb; 40] = [
    [0, 0, 0], [67, 67, 67], [102, 102, 102], [153, 153, 153], [183, 183, 183], [204, 204, 204], [239, 239, 239], [255, 255, 255],
    [152, 0, 0], [255, 0, 0], [232, 120, 40], [255, 192, 0], [0, 150, 60], [0, 160, 190], [30, 100, 220], [128, 0, 160],
    [244, 204, 204], [252, 229, 205], [255, 242, 204], [217, 234, 211], [208, 224, 227], [201, 218, 248], [217, 210, 233], [234, 209, 220],
    [234, 153, 153], [249, 203, 156], [255, 229, 153], [182, 215, 168], [162, 196, 201], [164, 194, 244], [180, 167, 214], [213, 166, 189],
    [102, 0, 0], [120, 63, 4], [127, 96, 0], [39, 78, 19], [12, 52, 61], [28, 69, 135], [32, 18, 77], [76, 17, 48],
];

/// A grid of colours. `Some(None)` is the "no colour" choice.
pub fn palette(ui: &mut Ui, none: &str) -> Option<Option<Rgb>> {
    let mut picked = None;
    if ui.button(none).clicked() {
        picked = Some(None);
    }
    ui.spacing_mut().item_spacing = vec2(3.0, 3.0);
    for row in COLORS.chunks(8) {
        ui.horizontal(|ui| {
            for c in row {
                let (r, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                ui.painter().rect_filled(r, 2.0, Color32::from_rgb(c[0], c[1], c[2]));
                let edge = if resp.hovered() { Stroke::new(2.0, ACCENT) } else { Stroke::new(1.0, Color32::from_gray(140)) };
                ui.painter().rect_stroke(r, 2.0, edge, egui::StrokeKind::Inside);
                if resp.on_hover_text(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).clicked() {
                    picked = Some(Some(*c));
                }
            }
        });
    }
    // Any other colour.
    let id = ui.scope_id().with("custom");
    let mut custom: Rgb = ui.data(|d| d.get_temp(id)).unwrap_or([232, 120, 40]);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.color_edit_button_srgb(&mut custom).changed() {
            ui.data_mut(|d| d.insert_temp(id, custom));
        }
        if ui.button("Use this colour").clicked() {
            picked = Some(Some(custom));
        }
    });
    picked
}

impl App {
    pub fn toolbar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(3.0, 4.0);
        ui.horizontal_wrapped(|ui| {
            let style = self.ed.current_style();
            let props = self.ed.para(self.ed.sel.head.para).props.clone();
            let mut done = false;

            ui.add_enabled_ui(self.ed.can_undo(), |ui| {
                if button(ui, Icon::Undo(false), false, "Undo (Ctrl+Z)").clicked() {
                    self.ed.undo();
                    done = true;
                }
            });
            ui.add_enabled_ui(self.ed.can_redo(), |ui| {
                if button(ui, Icon::Undo(true), false, "Redo (Ctrl+Y)").clicked() {
                    self.ed.redo();
                    done = true;
                }
            });
            ui.separator();
            done |= self.style_list(ui, &props);
            done |= self.font_list(ui, style);
            done |= self.size_list(ui, style);
            ui.separator();

            let bold = self.ed.all_chars(|s| s.bold);
            if button(ui, Icon::Letter("B"), bold, "Bold (Ctrl+B)").clicked() {
                self.toggle_bold();
                done = true;
            }
            if button(ui, Icon::Letter("I"), self.ed.all_chars(|s| s.italic), "Italic (Ctrl+I)").clicked() {
                self.toggle_italic();
                done = true;
            }
            if button(ui, Icon::Letter("U"), self.ed.all_chars(|s| s.underline), "Underline (Ctrl+U)").clicked() {
                self.toggle_underline();
                done = true;
            }
            let strike = self.ed.all_chars(|s| s.strike);
            if button(ui, Icon::Letter("S"), strike, "Strikethrough").clicked() {
                self.ed.format(|s| s.strike = !strike);
                done = true;
            }
            for (vert, up, tip) in [(Vert::Sub, false, "Subscript (Ctrl+=)"), (Vert::Super, true, "Superscript (Ctrl+Shift+=)")] {
                let on = self.ed.all_chars(|s| s.vert == vert);
                if button(ui, Icon::Script(up), on, tip).clicked() {
                    self.ed.format(|s| s.vert = if on { Vert::Normal } else { vert });
                    done = true;
                }
            }
            let color = button(ui, Icon::Color(style.color), false, "Text colour");
            egui::Popup::menu(&color).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                if let Some(c) = palette(ui, "Automatic") {
                    self.ed.format(|s| s.color = c);
                    done = true;
                    ui.close();
                }
            });
            let mark = button(ui, Icon::Marker(style.highlight), false, "Highlight");
            egui::Popup::menu(&mark).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                if let Some(c) = palette(ui, "No highlight") {
                    self.ed.format(|s| s.highlight = c);
                    done = true;
                    ui.close();
                }
            });
            if button(ui, Icon::Clear, false, "Clear formatting (Ctrl+Space)").clicked() {
                self.ed.clear_formatting();
                done = true;
            }
            ui.separator();

            for (a, tip) in [
                (Align::Left, "Align left (Ctrl+L)"),
                (Align::Center, "Centre (Ctrl+E)"),
                (Align::Right, "Align right (Ctrl+R)"),
                (Align::Justify, "Justify (Ctrl+J)"),
            ] {
                if button(ui, Icon::Lines(a), props.align == a, tip).clicked() {
                    self.ed.format_paras(|p| p.align = a);
                    done = true;
                }
            }
            let spacing = button(ui, Icon::Spacing, false, "Line and paragraph spacing");
            egui::Popup::menu(&spacing).show(|ui| {
                for v in [1.0, 1.15, 1.5, 2.0, 2.5, 3.0] {
                    let on = props.line == LineSpacing::Multiple(v);
                    if ui.selectable_label(on, format!("{v}")).clicked() {
                        self.ed.format_paras(|p| p.line = LineSpacing::Multiple(v));
                        done = true;
                        ui.close();
                    }
                }
                ui.separator();
                let after = props.after > 0.0;
                if ui.button(if after { "Remove space after paragraph" } else { "Add space after paragraph" }).clicked() {
                    self.ed.format_paras(|p| p.after = if after { 0.0 } else { 8.0 });
                    done = true;
                }
                if ui.button("Paragraph settings…").clicked() {
                    self.paragraph_dialog();
                }
            });
            ui.separator();

            let kind = self.ed.list_kind();
            for (bullets, tip) in [(true, "Bulleted list"), (false, "Numbered list")] {
                if button(ui, Icon::List(bullets), kind == Some(bullets), tip).clicked() {
                    self.ed.toggle_list(bullets);
                    done = true;
                }
            }
            for (more, tip) in [(false, "Less indent"), (true, "More indent")] {
                if button(ui, Icon::Indent(more), false, tip).clicked() {
                    self.ed.indent(if more { 1 } else { -1 });
                    done = true;
                }
            }
            if done {
                self.touched();
            }
        });
    }

    fn style_list(&mut self, ui: &mut Ui, props: &ParaProps) -> bool {
        let mut done = false;
        let name = self.ed.doc.style(&props.style).name.clone();
        let combo = ComboBox::from_id_salt("style").selected_text(name).width(118.0).height(420.0).show_ui(ui, |ui| {
            for s in self.ed.doc.styles.clone().iter() {
                // The name in the style's own look, kept to a size that fits the list.
                let size = s.chars.size.clamp(20, 40);
                let look = CharStyle { size, color: None, ..s.chars.clone() }.intern();
                if self.sample_row(ui, &s.name, look, s.id == props.style, 200.0) {
                    self.ed.set_style(&s.id);
                    done = true;
                    ui.close();
                }
            }
        });
        combo.response.on_hover_text("Paragraph style");
        done
    }

    /// A list row written in a document font.
    fn sample_row(&mut self, ui: &mut Ui, text: &str, look: Style, on: bool, width: f32) -> bool {
        let h = (look.points() * 1.7).max(24.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width.max(ui.available_width()), h), Sense::click());
        if on || resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ACCENT.gamma_multiply(if on { 0.35 } else { 0.18 }));
        }
        if ui.is_rect_visible(rect) {
            let at = pos2(rect.left() + 6.0, rect.center().y + look.points() * 0.33);
            let color = ui.visuals().strong_text_color();
            canvas::sample(&ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())), &mut self.atlas, &mut self.fonts, at, text, look, color);
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, text));
        resp.clicked()
    }

    fn font_list(&mut self, ui: &mut Ui, style: Style) -> bool {
        let mut picked: Option<String> = None;
        let missing = !self.fonts.has(&style.font);
        let shown = if missing { format!("{} (not installed)", style.font) } else { style.font.to_string() };
        let combo = ComboBox::from_id_salt("font")
            .selected_text(shown)
            .width(150.0)
            .height(460.0)
            .truncate()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                let field = ui.add(TextEdit::singleline(&mut self.font_filter).hint_text("Search fonts").desired_width(230.0));
                field.request_focus();
                let filter = self.font_filter.to_lowercase();
                let names: Vec<String> = self.font_names.iter().filter(|n| n.to_lowercase().contains(&filter)).cloned().collect();
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    picked = names.first().cloned();
                }
                ScrollArea::vertical().max_height(400.0).show_rows(ui, 24.0, names.len(), |ui, rows| {
                    for n in &names[rows] {
                        let font = if is_symbol(n) { "Segoe UI".into() } else { n.as_str().into() };
                        let look = CharStyle { font, size: 28, ..Default::default() }.intern();
                        if self.sample_row(ui, n, look, **n == *style.font, 230.0) {
                            picked = Some(n.clone());
                        }
                    }
                });
                if picked.is_some() {
                    ui.close();
                }
            });
        if combo.inner.is_none() {
            self.font_filter.clear();
        }
        combo.response.on_hover_text("Font");
        let Some(f) = picked else { return false };
        self.ed.format(|s| s.font = f.as_str().into());
        true
    }

    fn size_list(&mut self, ui: &mut Ui, style: Style) -> bool {
        let mut picked: Option<f32> = None;
        let combo = ComboBox::from_id_salt("size")
            .selected_text(size_text(style.points()))
            .width(52.0)
            .height(420.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.set_min_width(70.0);
                let field = ui.add(TextEdit::singleline(&mut self.size_text).hint_text("Size").desired_width(60.0));
                field.request_focus();
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    picked = self.size_text.trim().replace(',', ".").parse().ok();
                    ui.close();
                }
                for v in SIZES {
                    if ui.selectable_label(style.points() == v, size_text(v)).clicked() {
                        picked = Some(v);
                        ui.close();
                    }
                }
            });
        if combo.inner.is_none() {
            self.size_text.clear();
        }
        combo.response.on_hover_text("Font size (Ctrl+Shift+> and Ctrl+Shift+<)");
        let Some(v) = picked.filter(|v| v.is_finite()) else { return false };
        self.ed.format(|s| s.size = (v.clamp(1.0, 1638.0) * 2.0).round() as u16);
        true
    }

    /// One step up or down the usual sizes.
    pub fn step_size(&mut self, up: bool) {
        self.ed.format(|s| {
            let now = s.points();
            let next = if up { SIZES.iter().find(|v| **v > now) } else { SIZES.iter().rev().find(|v| **v < now) };
            let v = next.copied().unwrap_or(if up { now + 10.0 } else { (now - 1.0).max(1.0) });
            s.size = (v.min(1638.0) * 2.0) as u16;
        });
    }
}

const SIZES: [f32; 17] = [8.0, 9.0, 10.0, 10.5, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0, 26.0, 28.0, 36.0, 48.0, 72.0];

fn size_text(v: f32) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v}") }
}
