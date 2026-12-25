//! The pages themselves: drawing them, and turning mouse and keyboard into edits.

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CursorIcon, Event, EventFilter, FontId, Id, ImeEvent, Key, Pos2, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, pos2, vec2,
};

use crate::app::{ACCENT, App};
use crate::canvas::Screen;
use crate::dialogs::Mistake;
use crate::draw;
use crate::edit::{Pos, Sel, TableOp, pos};
use crate::layout::{CellBox, Layout, Page};
use crate::model::*;

/// Gap between pages, and around them.
const GAP: f32 = 18.0;
const SELECTION: Color32 = Color32::from_rgba_premultiplied(66, 34, 11, 72);

#[derive(Clone, Copy, Default)]
pub enum Drag {
    #[default]
    None,
    /// Selecting text; `unit` is what was first clicked: a place, a word or a paragraph.
    Text { unit: (Pos, Pos) },
    Picture { at: Pos, rect: Rect, handle: (f32, f32) },
    Column { table: u32, col: usize, start: f32 },
}

pub struct View {
    /// Page the caret was last on; tells repeated headers apart.
    pub page: usize,
    /// Scroll the caret into view on the next frame.
    pub reveal: bool,
    pub focus: bool,
    pub drag: Drag,
    /// Horizontal place to aim for when moving up and down.
    aim: Option<f32>,
    clicks: (u32, Instant, Pos2),
    /// The word at the cursor is still being typed, so it isn't marked yet.
    typing: bool,
    /// Mistake that was right-clicked.
    mistake: Option<Mistake>,
    blink: Instant,
    /// Half-finished input from an input method (Chinese, Japanese, dead keys).
    preedit: String,
    /// Height of the visible area in points of the document.
    height: f32,
    pub width: f32,
    /// Where the first page is on screen.
    pub pages_at: Pos2,
}

impl Default for View {
    fn default() -> Self {
        Self {
            page: 0,
            reveal: true,
            focus: true,
            drag: Drag::None,
            aim: None,
            clicks: (0, Instant::now(), Pos2::ZERO),
            typing: false,
            mistake: None,
            blink: Instant::now(),
            preedit: String::new(),
            height: 600.0,
            width: 900.0,
            pages_at: Pos2::ZERO,
        }
    }
}

pub fn editor_id() -> Id {
    Id::unique("ferrodoc-pages")
}

/// Screen geometry of the stack of pages.
struct Geo {
    origin: Pos2,
    scale: f32,
    w: f32,
    h: f32,
    count: usize,
}

impl Geo {
    fn page(&self, i: usize) -> Rect {
        let y = self.origin.y + i as f32 * (self.h * self.scale + GAP);
        Rect::from_min_size(pos2(self.origin.x, y), vec2(self.w, self.h) * self.scale)
    }

    fn nearest(&self, y: f32) -> usize {
        let i = (y - self.origin.y + GAP / 2.0) / (self.h * self.scale + GAP);
        (i.max(0.0) as usize).min(self.count - 1)
    }

    /// Page under a screen position, and the place on it in points.
    fn to_page(&self, p: Pos2) -> (usize, f32, f32) {
        let i = self.nearest(p.y);
        let o = self.page(i).min;
        (i, (p.x - o.x) / self.scale, (p.y - o.y) / self.scale)
    }

    fn visible(&self, clip: Rect) -> Range<usize> {
        self.nearest(clip.top() - GAP)..self.nearest(clip.bottom() + GAP) + 1
    }
}

impl App {
    pub fn pages(&mut self, ui: &mut egui::Ui) {
        self.relayout();
        self.atlas.begin();
        self.view.width = ui.available_width();
        let scale = self.scale();
        self.view.height = ui.available_height() / scale;
        let page = self.ed.doc.page;
        let count = self.layout.pages.len();
        let need = vec2(page.w * scale + 2.0 * GAP, count as f32 * (page.h * scale + GAP) + GAP);

        let dark = ui.visuals().dark_mode;
        let desk = if dark { Color32::from_gray(32) } else { Color32::from_gray(226) };
        ui.painter().rect_filled(ui.max_rect(), 0.0, desk);
        // The usual fade at the edges would look like a shadow on the paper.
        ui.spacing_mut().scroll.fade.strength = 0.0;
        ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            let size = need.max(ui.available_size());
            let rect = Rect::from_min_size(ui.min_rect().min, size);
            ui.allocate_rect(rect, Sense::hover());
            let resp = ui.interact(rect, editor_id(), Sense::click_and_drag());
            let x = rect.left() + ((size.x - page.w * scale) / 2.0).max(GAP);
            let geo = Geo { origin: pos2(x.round(), rect.top() + GAP), scale, w: page.w, h: page.h, count };

            self.view.pages_at = geo.origin;

            if self.view.focus {
                self.view.focus = false;
                resp.request_focus();
            }
            let blocked = self.dialog_open();
            if ui.memory(|m| m.focused().is_none()) && !blocked {
                resp.request_focus();
            }
            let focused = resp.has_focus() && !blocked;
            if focused {
                let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: false };
                ui.memory_mut(|m| m.set_focus_lock_filter(editor_id(), filter));
            }
            if !blocked {
                self.mouse(ui, &resp, &geo);
            }
            if focused {
                self.keyboard(ui);
            }
            // Input may have changed the text; draw what it looks like now.
            self.relayout();
            let geo = Geo { count: self.layout.pages.len(), ..geo };
            self.paint(ui, &geo, focused);
            if self.view.reveal {
                self.view.reveal = false;
                self.reveal(ui, &geo);
            }
            self.context_menu(&resp);
        });
    }

    fn reveal(&mut self, ui: &egui::Ui, geo: &Geo) {
        if let Some(c) = self.layout.caret(self.ed.part, self.ed.sel.head, self.view.page) {
            let o = geo.page(c.page).min;
            let at = o + vec2(c.x, c.y) * geo.scale;
            let r = Rect::from_min_size(at, vec2(2.0, c.h * geo.scale));
            ui.scroll_to_rect_animation(r.expand2(vec2(30.0, 40.0)), None, egui::style::ScrollAnimation::none());
        }
        // The page count may have grown past what this frame allocated.
        ui.ctx().request_repaint();
    }

    /// Something was typed or moved: show the caret, solid, and forget the vertical aim.
    pub fn touched(&mut self) {
        self.view.reveal = true;
        self.view.focus = true;
        self.view.aim = None;
        self.view.blink = Instant::now();
    }

    // -- drawing -------------------------------------------------------------

    fn paint(&mut self, ui: &egui::Ui, geo: &Geo, focused: bool) {
        let painter = ui.painter().clone();
        let clip = ui.clip_rect();
        let part = self.ed.part;
        let dark = ui.visuals().dark_mode;
        if self.s.spelling {
            self.check_visible(geo.visible(clip));
        }
        for i in geo.visible(clip) {
            let rect = geo.page(i);
            if !rect.intersects(clip) {
                continue;
            }
            painter.rect_filled(rect.translate(vec2(0.0, 1.5)).expand(1.0), 1.0, Color32::from_black_alpha(if dark { 90 } else { 36 }));
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            let inside = painter.with_clip_rect(rect.intersect(clip));
            let page = &self.layout.pages[i];
            for (which, content) in [(Part::Header, &page.header), (Part::Footer, &page.footer), (Part::Body, &page.body)] {
                let mut s = Screen {
                    painter: &inside,
                    atlas: &mut self.atlas,
                    fonts: &self.fonts,
                    doc: Some(&self.ed.doc),
                    origin: rect.min,
                    scale: geo.scale,
                    fade: if which == part { 0.0 } else { 0.5 },
                };
                draw::content(content, true, &mut s);
            }
            if part != Part::Body {
                self.edge_marks(&inside, rect, geo.scale);
            }
            for r in selection_rects(&self.layout, page, part, self.ed.sel, &self.ed.doc) {
                let r = Rect::from_min_size(rect.min + r.min.to_vec2() * geo.scale, r.size() * geo.scale);
                inside.rect_filled(r, 0.0, SELECTION);
            }
            if self.s.spelling {
                for which in [Part::Header, Part::Footer, Part::Body] {
                    self.underlines(&inside, i, which, rect.min, geo.scale);
                }
            }
        }
        if let Some((_, r)) = self.selected_picture(geo) {
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
            for (h, _) in HANDLES {
                let c = r.center() + vec2(h.0 * r.width(), h.1 * r.height()) / 2.0;
                painter.rect(Rect::from_center_size(c, vec2(9.0, 9.0)), 1.0, Color32::WHITE, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
            }
        }
        match self.view.drag {
            Drag::Picture { rect, handle, .. } => {
                if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                    painter.rect_stroke(resized(rect, handle, p), 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
                }
            }
            Drag::Column { .. } => {
                if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                    painter.vline(p.x, clip.y_range(), Stroke::new(1.0, ACCENT));
                }
            }
            _ => {}
        }
        self.caret(ui, geo, focused);
    }

    /// Ask about everything on these pages at once, then give the answers a moment to arrive.
    fn check_visible(&mut self, pages: Range<usize>) {
        for page in &self.layout.pages[pages] {
            for part in [Part::Header, Part::Footer, Part::Body] {
                let paras = &self.ed.doc.story(part).paras;
                page.part(part).lines.iter().for_each(|l| _ = self.speller.misses(&paras[l.para]));
            }
        }
        self.speller.settle(Duration::from_millis(8));
    }

    fn underlines(&mut self, painter: &egui::Painter, page: usize, part: Part, origin: Pos2, scale: f32) {
        let paras = &self.ed.doc.story(part).paras;
        let head = self.ed.sel.head;
        for l in &self.layout.pages[page].part(part).lines {
            let Some(found) = self.speller.misses(&paras[l.para]) else { continue };
            let line = &l.line;
            for m in found.iter().filter(|m| m.start < line.end && m.end > line.start) {
                if self.view.typing && part == self.ed.part && head == pos(l.para, m.end) {
                    continue;
                }
                let (a, b) = (m.start.max(line.start), m.end.min(line.end));
                let x0 = origin.x + (l.x + line.xs[a - line.start]) * scale;
                let x1 = origin.x + (l.x + line.xs[b - line.start]) * scale;
                let y = origin.y + (l.y + line.baseline + 1.8) * scale;
                let step = 2.0 * scale.max(0.75);
                let wave = (0..=((x1 - x0) / step) as usize)
                    .map(|i| pos2(x0 + i as f32 * step, y + if i % 2 == 0 { step * 0.4 } else { -step * 0.4 }));
                painter.line(wave.collect(), Stroke::new(1.2, Color32::from_rgb(220, 40, 40)));
            }
        }
    }

    fn mistake_at(&mut self, p: Pos) -> Option<Mistake> {
        let para = self.ed.doc.story(self.ed.part).paras[p.para].clone();
        let found = self.speller.misses(&para).filter(|_| self.s.spelling)?;
        found.iter().find(|m| m.start <= p.off && p.off <= m.end).map(|m| self.mistake(p.para, m))
    }

    /// What can be done about the misspelled word that was right-clicked.
    fn mistake_menu(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.view.mistake.clone() else { return };
        if m.repeated {
            if ui.button("Delete repeated word").clicked() {
                self.correct(&m, None);
            }
            ui.separator();
            return;
        }
        match self.speller.suggestions(&m.word) {
            None => _ = ui.weak("Looking for suggestions…"),
            Some(l) if l.is_empty() => _ = ui.weak("No suggestions"),
            Some(l) => {
                for s in l.iter().take(6) {
                    if ui.button(egui::RichText::new(s).strong()).clicked() {
                        self.correct(&m, Some(s));
                    }
                }
            }
        }
        ui.separator();
        if ui.button("Ignore all").clicked() {
            self.speller.accept(&m.word, false);
        }
        if ui.button("Add to dictionary").clicked() {
            self.speller.accept(&m.word, true);
        }
        ui.separator();
    }

    fn edge_marks(&self, painter: &egui::Painter, page: Rect, scale: f32) {
        let (top, bottom) = (page.top() + self.layout.top * scale, page.top() + self.layout.bottom * scale);
        let font = FontId::proportional(11.0);
        for (y, name, align) in [(top, "Header", egui::Align2::LEFT_BOTTOM), (bottom, "Footer", egui::Align2::LEFT_TOP)] {
            let line = [pos2(page.left(), y), pos2(page.right(), y)];
            painter.extend(egui::Shape::dashed_line(&line, Stroke::new(1.0, ACCENT), 5.0, 4.0));
            painter.text(pos2(page.left() + 8.0, y), align, name, font.clone(), ACCENT);
        }
    }

    fn caret(&mut self, ui: &egui::Ui, geo: &Geo, focused: bool) {
        let Some(c) = self.layout.caret(self.ed.part, self.ed.sel.head, self.view.page) else { return };
        self.view.page = c.page;
        if !focused {
            return;
        }
        let page = geo.page(c.page);
        let at = page.min + vec2(c.x, c.y) * geo.scale;
        let rect = Rect::from_min_size(at, vec2(1.0, c.h * geo.scale));
        // Tells Windows where to put the input method's window.
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: Default::default(),
                rect: page,
                cursor_rect: rect,
                should_interrupt_composition: false,
            });
        });
        if !self.view.preedit.is_empty() {
            let size = self.ed.current_style().points() * geo.scale;
            let g = ui.painter().layout_no_wrap(self.view.preedit.clone(), FontId::proportional(size), Color32::BLACK);
            let r = Rect::from_min_size(at, g.size());
            ui.painter().rect_filled(r, 0.0, Color32::from_rgb(255, 244, 220));
            ui.painter().galley(at, g, Color32::BLACK);
            ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, Color32::BLACK));
            return;
        }
        if !self.ed.sel.is_empty() {
            return;
        }
        let ms = self.view.blink.elapsed().as_millis();
        if ms % 1060 < 530 {
            let x = (rect.left() * ui.pixels_per_point()).round() / ui.pixels_per_point();
            ui.painter().vline(x, rect.y_range(), Stroke::new(1.5, Color32::BLACK));
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(530 - (ms % 530) as u64));
    }

    /// The picture that is selected on its own, with its place on screen.
    fn selected_picture(&self, geo: &Geo) -> Option<(Pos, Rect)> {
        let (a, b) = self.ed.sel.range();
        if a.para != b.para || b.off != a.off + 1 {
            return None;
        }
        let (page, l) = self.layout.find(self.ed.part, a, self.view.page)?;
        let img = l.line.images.iter().find(|i| i.off == a.off)?;
        let min = geo.page(page).min + vec2(l.x + img.x, l.y + img.y) * geo.scale;
        Some((a, Rect::from_min_size(min, vec2(img.w, img.h) * geo.scale)))
    }

    // -- mouse ---------------------------------------------------------------

    fn column_edge(&self, geo: &Geo, p: Pos2) -> Option<CellBox> {
        let (page, x, y) = geo.to_page(p);
        let cells = &self.layout.pages.get(page)?.part(self.ed.part).cells;
        cells.iter().find(|c| (c.x + c.w - x).abs() * geo.scale < 4.0 && y >= c.y && y <= c.y + c.h).copied()
    }

    fn mouse(&mut self, ui: &egui::Ui, resp: &egui::Response, geo: &Geo) {
        let Some(p) = ui.input(|i| i.pointer.latest_pos()) else { return };
        let (down, pressed, released, right, mods) = ui.input(|i| {
            let p = &i.pointer;
            (p.primary_down(), p.primary_pressed(), p.primary_released(), p.secondary_pressed(), i.modifiers)
        });
        let picture = self.selected_picture(geo);
        let handle = picture.and_then(|(at, r)| {
            let near = |h: &((f32, f32), CursorIcon)| (r.center() + vec2(h.0.0 * r.width(), h.0.1 * r.height()) / 2.0).distance(p) < 9.0;
            HANDLES.iter().find(|h| near(h)).map(|h| (at, r, *h))
        });
        let (page, x, y) = geo.to_page(p);
        let over = resp.contains_pointer();

        if over && matches!(self.view.drag, Drag::None) {
            let on_link = self.link_under(page, x, y);
            let icon = if let Some((.., h)) = handle {
                h.1
            } else if self.column_edge(geo, p).is_some() {
                CursorIcon::ResizeHorizontal
            } else if on_link.is_some() && mods.command {
                CursorIcon::PointingHand
            } else if geo.page(page).contains(p) {
                CursorIcon::Text
            } else {
                CursorIcon::Default
            };
            ui.ctx().set_cursor_icon(icon);
            if let Some(url) = on_link.filter(|_| down.not()) {
                resp.clone().on_hover_text_at_pointer(format!("{url}\nCtrl+click to open"));
            }
        }

        if pressed && over {
            self.view.focus = true;
            if let Some((at, rect, h)) = handle {
                self.view.drag = Drag::Picture { at, rect, handle: h.0 };
                return;
            }
            if let Some(c) = self.column_edge(geo, p) {
                self.view.drag = Drag::Column { table: c.cell.table, col: c.col, start: p.x };
                return;
            }
            if mods.command
                && let Some(url) = self.link_under(page, x, y)
            {
                self.open_link(&url);
                return;
            }
            let (n, when, place) = self.view.clicks;
            let again = when.elapsed().as_millis() < 450 && place.distance(p) < 5.0;
            let n = if again { n % 3 + 1 } else { 1 };
            self.view.clicks = (n, Instant::now(), p);
            self.press(page, x, y, n, mods.shift);
        }
        if right && over {
            self.view.focus = true;
            self.view.mistake = None;
            if let Some(at) = self.layout.hit(self.ed.part, page, x, y) {
                self.view.mistake = self.mistake_at(at);
                let (a, b) = self.ed.sel.range();
                if at < a || at > b || a == b {
                    self.view.page = page;
                    self.ed.go(at, false);
                    self.pick_picture(page, x, y, at);
                }
            }
        }
        match self.view.drag {
            Drag::Text { unit } if down && !pressed => {
                // Near the edge of the window, keep scrolling while the button is held.
                let clip = ui.clip_rect();
                let push = (clip.top() + 12.0 - p.y).max(0.0) - (p.y - clip.bottom() + 12.0).max(0.0);
                if push != 0.0 {
                    ui.scroll_with_delta_animation(vec2(0.0, push.clamp(-40.0, 40.0)), egui::style::ScrollAnimation::none());
                    ui.ctx().request_repaint();
                }
                let page = if self.ed.part == Part::Body { page } else { self.view.page };
                if let Some(at) = self.layout.hit(self.ed.part, page, x, y)
                    && self.view.clicks.2.distance(p) > 3.0
                {
                    let (a, b) = if unit.0 == unit.1 { (at, at) } else { self.ed.word_at(at) };
                    let (from, to) = if at < unit.0 { (unit.1, a) } else { (unit.0, b.max(unit.1)) };
                    self.ed.sel = Sel { anchor: from, head: to };
                }
            }
            Drag::Picture { at, rect, handle } if released => {
                let r = resized(rect, handle, p);
                if (r.size() - rect.size()).length() > 2.0 {
                    self.ed.resize_image(at, r.width() / geo.scale, r.height() / geo.scale);
                }
            }
            Drag::Column { table, col, start } if released && (p.x - start).abs() > 1.0 => {
                self.ed.resize_column(table, col, (p.x - start) / geo.scale);
            }
            _ => {}
        }
        if !down {
            self.view.drag = Drag::None;
        }
    }

    fn press(&mut self, page: usize, x: f32, y: f32, clicks: u32, shift: bool) {
        // Double-click in the margin at the top or bottom edits the header or footer; elsewhere, the text.
        let zone = match y {
            y if y < self.layout.top => Part::Header,
            y if y > self.layout.bottom => Part::Footer,
            _ => Part::Body,
        };
        if clicks == 2 && zone != self.ed.part {
            self.view.page = page;
            self.ed.set_part(zone);
        }
        let Some(at) = self.layout.hit(self.ed.part, page, x, y) else { return };
        self.view.page = page;
        self.view.aim = None;
        self.view.typing = false;
        self.view.blink = Instant::now();
        let unit = match clicks {
            2 => self.ed.word_at(at),
            3 => (pos(at.para, 0), pos(at.para, self.ed.para(at.para).len())),
            _ => (at, at),
        };
        if clicks > 1 {
            self.ed.select(unit.0, unit.1);
        } else {
            self.ed.go(at, shift);
            if !shift && self.pick_picture(page, x, y, at) {
                return;
            }
        }
        self.view.drag = Drag::Text { unit };
    }

    /// Clicking a picture selects it.
    fn pick_picture(&mut self, page: usize, x: f32, y: f32, near: Pos) -> bool {
        let lines = &self.layout.pages[page].part(self.ed.part).lines;
        let inside = |l: &&crate::layout::Placed| l.para == near.para && y >= l.y && y <= l.y + l.line.height;
        let hit = lines.iter().filter(inside).find_map(|l| {
            let i = l.line.images.iter().find(|i| x >= l.x + i.x && x <= l.x + i.x + i.w && y >= l.y + i.y)?;
            Some(pos(l.para, i.off))
        });
        if let Some(p) = hit {
            self.ed.select(p, pos(p.para, p.off + 1));
        }
        hit.is_some()
    }

    fn link_under(&self, page: usize, x: f32, y: f32) -> Option<String> {
        let c = self.layout.pages.get(page)?.part(self.ed.part);
        let l = c.lines.iter().find(|l| y >= l.y && y < l.y + l.line.height && x >= l.x && x <= l.x + l.w)?;
        l.line.links.iter().find(|k| x >= l.x + k.0 && x <= l.x + k.1).map(|k| k.2.to_string())
    }

    fn context_menu(&mut self, resp: &egui::Response) {
        resp.context_menu(|ui| {
            self.mistake_menu(ui);
            let some = !self.ed.sel.is_empty();
            if ui.add_enabled(some, egui::Button::new("Cut")).clicked() {
                self.cut();
            }
            if ui.add_enabled(some, egui::Button::new("Copy")).clicked() {
                self.copy();
            }
            if ui.button("Paste").clicked() {
                self.paste();
            }
            if let Some((a, _)) = self.ed.link_at(self.ed.sel.head) {
                ui.separator();
                let url = self.ed.para(a.para).chars[a.off].s.link.clone().unwrap_or_default();
                if ui.button("Open link").clicked() {
                    self.open_link(&url);
                }
                if ui.button("Edit link…").clicked() {
                    self.link_dialog();
                }
                if ui.button("Remove link").clicked() {
                    self.ed.set_link("");
                }
            }
            if self.ed.para(self.ed.sel.head.para).props.list.is_some() && self.ed.list_kind() == Some(false) {
                ui.separator();
                if ui.button("Restart numbering").clicked() {
                    self.ed.restart_list();
                }
            }
            if self.ed.in_table().is_some() {
                ui.separator();
                self.table_menu(ui);
            }
        });
    }

    pub fn table_menu(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(self.ed.in_table().is_some(), |ui| {
            let ops = [
                ("Insert row above", TableOp::RowAbove),
                ("Insert row below", TableOp::RowBelow),
                ("Insert column left", TableOp::ColLeft),
                ("Insert column right", TableOp::ColRight),
                ("Delete row", TableOp::DeleteRow),
                ("Delete column", TableOp::DeleteCol),
                ("Delete table", TableOp::DeleteTable),
            ];
            for (i, (name, op)) in ops.into_iter().enumerate() {
                if i == 4 {
                    ui.separator();
                }
                if ui.button(name).clicked() {
                    self.ed.table_op(op);
                    self.touched();
                }
            }
            ui.separator();
            if ui.button("Borders on or off").clicked() {
                self.ed.toggle_borders();
            }
            ui.menu_button("Cell colour", |ui| {
                if let Some(c) = crate::toolbar::palette(ui, "No colour") {
                    self.ed.shade_cells(c);
                    ui.close();
                }
            });
        });
    }

    // -- keyboard ------------------------------------------------------------

    fn keyboard(&mut self, ui: &egui::Ui) {
        for ev in ui.input(|i| i.events.clone()) {
            match ev {
                Event::Text(t) => {
                    self.type_text(&t);
                    self.touched();
                }
                Event::Paste(t) => self.paste_text(&t),
                Event::PasteImage(i) => {
                    let rgba = i.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
                    match ImageData::from_rgba(i.width() as u32, i.height() as u32, rgba) {
                        Ok(img) => self.insert_picture(img),
                        Err(e) => self.error(e),
                    }
                }
                Event::Copy => self.copy(),
                Event::Cut => self.cut(),
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    self.view.preedit = text;
                    self.view.reveal = true;
                }
                Event::Ime(ImeEvent::Commit(t)) => {
                    self.view.preedit.clear();
                    self.ed.type_text(&t);
                    self.touched();
                }
                Event::Key { key, pressed: true, modifiers, .. } => self.key(key, modifiers),
                _ => {}
            }
        }
    }

    fn type_text(&mut self, t: &str) {
        self.view.typing = true;
        self.ed.type_text(t);
        // "- " or "1. " at the start of a line begins a list, as in Word. Undo turns it back.
        if t == " " && self.s.auto_lists {
            let h = self.ed.sel.head;
            let p = self.ed.para(h.para);
            let start = p.text();
            let bullets = match start.as_str() {
                "- " | "* " => true,
                "1. " | "1) " => false,
                _ => return,
            };
            if p.props.list.is_none() && h.off == p.len() {
                self.ed.select(pos(h.para, 0), h);
                self.ed.backspace(false);
                self.ed.toggle_list(bullets);
            }
        }
    }

    fn key(&mut self, key: Key, m: egui::Modifiers) {
        let (ctrl, shift) = (m.command && !m.alt, m.shift);
        // Keys that only accompany typing (Shift for a capital, say) don't end the word.
        if key.name().starts_with("Arrow") || matches!(key, Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::Escape) {
            self.view.typing = false;
        }
        let ed = &mut self.ed;
        let (head, part) = (ed.sel.head, ed.part);
        let (a, b) = ed.sel.range();
        let page = self.view.page;
        match key {
            Key::ArrowLeft | Key::ArrowRight => {
                let right = key == Key::ArrowRight;
                // Without Shift, an arrow first collapses the selection.
                let to = match (a == b || shift || ctrl, right) {
                    (false, false) => a,
                    (false, true) => b,
                    (true, false) => ed.left_of(head, ctrl),
                    (true, true) => ed.right_of(head, ctrl),
                };
                ed.go(to, shift);
                self.touched();
            }
            Key::ArrowUp | Key::ArrowDown => {
                self.relayout();
                let aim = self.view.aim.or_else(|| self.layout.caret(part, head, page).map(|c| c.x)).unwrap_or(0.0);
                let down = key == Key::ArrowDown;
                let edge = if down { self.ed.doc_end() } else { Pos::default() };
                let to = self.layout.vertical(part, head, page, aim, down).unwrap_or(edge);
                self.ed.go(to, shift);
                self.touched();
                self.view.aim = Some(aim);
            }
            Key::PageUp | Key::PageDown => {
                self.relayout();
                let Some(c) = self.layout.caret(part, head, page).filter(|_| part == Part::Body) else { return };
                let aim = self.view.aim.unwrap_or(c.x);
                let ph = self.ed.doc.page.h + GAP / self.scale();
                let dy = self.view.height * 0.9 * if key == Key::PageDown { 1.0 } else { -1.0 };
                let y = (c.page as f32 * ph + c.y + dy).max(0.0);
                let target = ((y / ph) as usize).min(self.layout.pages.len() - 1);
                if let Some(to) = self.layout.hit(part, target, aim, y - target as f32 * ph) {
                    self.ed.go(to, shift);
                }
                self.touched();
                self.view.aim = Some(aim);
            }
            Key::Home | Key::End => {
                self.relayout();
                let end = key == Key::End;
                let to = match (ctrl, end) {
                    (true, true) => self.ed.doc_end(),
                    (true, false) => Pos::default(),
                    _ => self.layout.line_edge(part, head, page, end),
                };
                self.ed.go(to, shift);
                self.touched();
            }
            Key::Enter if ctrl => {
                ed.page_break();
                self.touched();
            }
            Key::Enter => {
                if shift { ed.line_break() } else { ed.enter() }
                self.touched();
            }
            Key::Backspace => {
                ed.backspace(ctrl);
                self.touched();
            }
            Key::Delete if !shift => {
                ed.delete_forward(ctrl);
                self.touched();
            }
            Key::Tab if !ctrl => {
                ed.tab(shift);
                self.touched();
            }
            Key::Escape if part != Part::Body => {
                ed.set_part(Part::Body);
                self.touched();
            }
            _ => {}
        }
    }
}

const HANDLES: [((f32, f32), CursorIcon); 8] = [
    ((-1.0, -1.0), CursorIcon::ResizeNwSe),
    ((1.0, 1.0), CursorIcon::ResizeNwSe),
    ((1.0, -1.0), CursorIcon::ResizeNeSw),
    ((-1.0, 1.0), CursorIcon::ResizeNeSw),
    ((0.0, -1.0), CursorIcon::ResizeVertical),
    ((0.0, 1.0), CursorIcon::ResizeVertical),
    ((-1.0, 0.0), CursorIcon::ResizeHorizontal),
    ((1.0, 0.0), CursorIcon::ResizeHorizontal),
];

/// A picture's frame while its handle is dragged to `p`. Corners keep the proportions.
fn resized(r: Rect, h: (f32, f32), p: Pos2) -> Rect {
    let c = r.center() + vec2(h.0 * r.width(), h.1 * r.height()) / 2.0;
    let grow = vec2((p.x - c.x) * h.0, (p.y - c.y) * h.1);
    let (mut w, mut hh) = (r.width() + grow.x, r.height() + grow.y);
    if h.0 != 0.0 && h.1 != 0.0 {
        let k = (w / r.width()).max(hh / r.height()).max(10.0 / r.width().min(r.height()));
        (w, hh) = (r.width() * k, r.height() * k);
    }
    Rect::from_min_size(r.min, vec2(w.max(10.0), hh.max(10.0)))
}

/// Highlighted areas on one page, in points.
fn selection_rects(layout: &Layout, page: &Page, part: Part, sel: Sel, doc: &Doc) -> Vec<Rect> {
    let (a, b) = sel.range();
    let mut out = Vec::new();
    if a == b || layout.pages.is_empty() {
        return out;
    }
    for l in page.part(part).lines.iter().filter(|l| !l.repeat && l.para >= a.para && l.para <= b.para) {
        let line = &l.line;
        let lo = if l.para == a.para { a.off.max(line.start) } else { line.start };
        let hi = if l.para == b.para { b.off.min(line.end) } else { line.end };
        if lo > line.end || hi < line.start || lo > hi {
            continue;
        }
        let x0 = line.xs[lo - line.start];
        let mut x1 = line.xs[hi - line.start];
        // Show that the end of the paragraph is included too.
        let ends = l.para < b.para && line.end == doc.story(part).paras[l.para].len();
        if ends {
            x1 += 4.0;
        }
        if x1 > x0 {
            out.push(Rect::from_min_size(pos2(l.x + x0, l.y), vec2(x1 - x0, line.height)));
        }
    }
    out
}

use std::ops::Not;
