//! Draws pages on screen. Glyphs are rasterised once into a shared texture and reused.

use std::collections::HashMap;
use std::sync::Arc;

use ab_glyph_rasterizer::{Point, Rasterizer, point};
use eframe::egui::{
    self, Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureOptions, pos2, vec2,
};

use crate::draw::{self, Canvas, EMBOLDEN, SLANT};
use crate::fonts::{Fonts, Pen};
use crate::layout::DrawGlyph;
use crate::model::{Doc, ImageData, Rgb, Style};

const ATLAS: usize = 2048;
/// Glyphs larger than this are drawn from a scaled-up picture of this size.
const MAX_PX: f32 = 256.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: usize,
    gid: u16,
    /// Size in 1/8 pixels.
    size: u32,
    /// Quarter pixel steps, so letter spacing stays even.
    step: u8,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Copy)]
struct Slot {
    uv: Rect,
    /// Offset of the bitmap from the pen position, and its size, in pixels.
    dx: f32,
    dy: f32,
    w: f32,
    h: f32,
}

#[derive(Default)]
pub struct Atlas {
    tex: Option<TextureHandle>,
    slots: HashMap<Key, Option<Slot>>,
    x: usize,
    y: usize,
    row: usize,
    full: bool,
    images: HashMap<u32, (Arc<ImageData>, Option<TextureHandle>)>,
}

impl Atlas {
    /// Call at the start of a frame, never in the middle: what was already drawn uses the old one.
    pub fn begin(&mut self) {
        if self.full {
            self.tex = None;
            self.slots.clear();
            (self.x, self.y, self.row, self.full) = (0, 0, 0, false);
        }
    }

    fn slot(&mut self, ctx: &egui::Context, fonts: &Fonts, key: Key) -> Option<Slot> {
        if let Some(s) = self.slots.get(&key) {
            return *s;
        }
        let slot = self.add(ctx, fonts, key);
        if !self.full {
            self.slots.insert(key, slot);
        }
        slot
    }

    fn add(&mut self, ctx: &egui::Context, fonts: &Fonts, key: Key) -> Option<Slot> {
        let size = key.size as f32 / 8.0;
        let mut path = Outline { size, slant: if key.italic { SLANT } else { 0.0 }, ..Default::default() };
        fonts.outline(key.face, key.gid, &mut path);
        if path.segs.is_empty() {
            return None;
        }
        let bold = if key.bold { size * EMBOLDEN } else { 0.0 };
        let shift = key.step as f32 / 4.0;
        let (x0, y0) = ((path.min.x + shift).floor() - 1.0, path.min.y.floor() - 1.0);
        let w = (path.max.x + shift + bold - x0).ceil() as usize + 1;
        let h = (path.max.y - y0).ceil() as usize + 1;
        if w > ATLAS / 2 || h > ATLAS / 2 {
            return None;
        }
        let draw = |dx: f32| {
            let mut r = Rasterizer::new(w, h);
            let m = |p: Point| point(p.x - x0 + shift + dx, p.y - y0);
            for s in &path.segs {
                match *s {
                    Seg::Line(a, b) => r.draw_line(m(a), m(b)),
                    Seg::Quad(a, b, c) => r.draw_quad(m(a), m(b), m(c)),
                    Seg::Cubic(a, b, c, d) => r.draw_cubic(m(a), m(b), m(c), m(d)),
                }
            }
            r
        };
        let mut cover = vec![0f32; w * h];
        for dx in if key.bold { vec![0.0, bold / 2.0, bold] } else { vec![0.0] } {
            draw(dx).for_each_pixel(|i, v| cover[i] = cover[i].max(v.min(1.0)));
        }

        if self.x + w > ATLAS {
            (self.x, self.y, self.row) = (0, self.y + self.row, 0);
        }
        if self.y + h > ATLAS {
            self.full = true;
            ctx.request_repaint();
            return None;
        }
        // Slightly fuller than plain coverage, so small text isn't washed out.
        let pixels = cover.iter().map(|v| Color32::from_white_alpha((v.powf(0.8) * 255.0).round() as u8)).collect();
        let img = ColorImage::new([w, h], pixels);
        let tex = self.tex.get_or_insert_with(|| {
            ctx.load_texture("glyphs", ColorImage::filled([ATLAS; 2], Color32::TRANSPARENT), TextureOptions::LINEAR)
        });
        tex.set_partial([self.x, self.y], img, TextureOptions::LINEAR);
        let k = 1.0 / ATLAS as f32;
        let uv = Rect::from_min_size(pos2(self.x as f32 * k, self.y as f32 * k), vec2(w as f32 * k, h as f32 * k));
        self.x += w;
        self.row = self.row.max(h);
        Some(Slot { uv, dx: x0, dy: y0, w: w as f32, h: h as f32 })
    }

    fn image(&mut self, ctx: &egui::Context, id: u32, img: &Arc<ImageData>) -> Option<egui::TextureId> {
        let stale = self.images.get(&id).is_none_or(|(old, _)| !Arc::ptr_eq(old, img));
        if stale {
            let max = ctx.input(|i| i.max_texture_side).min(4096) as u32;
            let tex = img.decode().map(|mut i| {
                if i.width() > max || i.height() > max {
                    let k = max as f32 / i.width().max(i.height()) as f32;
                    let size = |v: u32| ((v as f32 * k) as u32).max(1);
                    i = image::imageops::thumbnail(&i, size(i.width()), size(i.height()));
                }
                let c = ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i);
                let options = TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR };
                ctx.load_texture("picture", c, options)
            });
            self.images.insert(id, (img.clone(), tex));
        }
        self.images[&id].1.as_ref().map(|t| t.id())
    }
}

#[derive(Clone, Copy)]
enum Seg {
    Line(Point, Point),
    Quad(Point, Point, Point),
    Cubic(Point, Point, Point, Point),
}

struct Outline {
    size: f32,
    slant: f32,
    segs: Vec<Seg>,
    start: Point,
    at: Point,
    min: Point,
    max: Point,
}

impl Default for Outline {
    fn default() -> Self {
        let o = point(0.0, 0.0);
        let (min, max) = (point(f32::MAX, f32::MAX), point(f32::MIN, f32::MIN));
        Self { size: 0.0, slant: 0.0, segs: Vec::new(), start: o, at: o, min, max }
    }
}

impl Outline {
    fn p(&mut self, (x, y): (f32, f32)) -> Point {
        let p = point((x - y * self.slant) * self.size, y * self.size);
        self.min = point(self.min.x.min(p.x), self.min.y.min(p.y));
        self.max = point(self.max.x.max(p.x), self.max.y.max(p.y));
        p
    }
}

impl Pen for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.p((x, y));
        self.at = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p((x, y));
        self.segs.push(Seg::Line(self.at, p));
        self.at = p;
    }
    fn quad_to(&mut self, a: (f32, f32), b: (f32, f32)) {
        let (a, b) = (self.p(a), self.p(b));
        self.segs.push(Seg::Quad(self.at, a, b));
        self.at = b;
    }
    fn cubic_to(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32)) {
        let (a, b, c) = (self.p(a), self.p(b), self.p(c));
        self.segs.push(Seg::Cubic(self.at, a, b, c));
        self.at = c;
    }
    fn close(&mut self) {
        if self.at != self.start {
            self.segs.push(Seg::Line(self.at, self.start));
        }
        self.at = self.start;
    }
}

/// A place on screen to draw document content at.
pub struct Screen<'a> {
    pub painter: &'a Painter,
    pub atlas: &'a mut Atlas,
    pub fonts: &'a Fonts,
    pub doc: Option<&'a Doc>,
    /// Screen position of the page's top left corner.
    pub origin: Pos2,
    /// Screen units per document point.
    pub scale: f32,
    /// Fades content that isn't being edited, such as the header while writing.
    pub fade: f32,
}

impl Screen<'_> {
    pub fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.scale
    }

    fn tint(&self, c: Rgb) -> Color32 {
        // Fade towards the white of the paper.
        let f = |v: u8| (v as f32 + (255.0 - v as f32) * self.fade) as u8;
        Color32::from_rgb(f(c[0]), f(c[1]), f(c[2]))
    }
}

impl Canvas for Screen<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgb) {
        let ppp = self.painter.pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let (a, b) = (self.at(x, y), self.at(x + w, y + h));
        let a = pos2(snap(a.x), snap(a.y));
        let b = pos2(snap(b.x).max(a.x + 1.0 / ppp), snap(b.y).max(a.y + 1.0 / ppp));
        self.painter.rect_filled(Rect::from_min_max(a, b), 0.0, self.tint(color));
    }

    fn glyphs(&mut self, x: f32, y: f32, glyphs: &[DrawGlyph]) {
        let ppp = self.painter.pixels_per_point();
        let mut mesh = Mesh::default();
        for g in glyphs {
            let want = g.size * self.scale * ppp;
            let px = want.min(MAX_PX);
            let grow = want / px;
            let p = self.at(x + g.x, y + g.dy);
            let (px_x, px_y) = (p.x * ppp, (p.y * ppp).round());
            let step = if grow > 1.0 { 0 } else { ((px_x - px_x.floor()) * 4.0) as u8 };
            let key = Key { face: g.face, gid: g.gid, size: (px * 8.0).round() as u32, step, bold: g.fake_bold, italic: g.fake_italic };
            let Some(s) = self.atlas.slot(self.painter.ctx(), self.fonts, key) else { continue };
            let base = if grow > 1.0 { px_x } else { px_x.floor() };
            let min = pos2(base + s.dx * grow, px_y + s.dy * grow) / ppp;
            mesh.add_rect_with_uv(Rect::from_min_size(min, vec2(s.w, s.h) * grow / ppp), s.uv, self.tint(g.color));
        }
        if let Some(t) = &self.atlas.tex
            && !mesh.is_empty()
        {
            mesh.texture_id = t.id();
            self.painter.add(Shape::mesh(mesh));
        }
    }

    fn image(&mut self, id: u32, x: f32, y: f32, w: f32, h: f32) {
        let rect = Rect::from_min_max(self.at(x, y), self.at(x + w, y + h));
        let Some(img) = self.doc.and_then(|d| d.images.get(&id)) else { return };
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        match self.atlas.image(self.painter.ctx(), id, img) {
            Some(t) => _ = self.painter.image(t, rect, uv, Color32::WHITE.gamma_multiply(1.0 - self.fade)),
            None => {
                self.painter.rect_filled(rect, 0.0, Color32::from_gray(235));
                let text = format!("{} picture (kept, can't be shown)", img.ext.to_uppercase());
                self.painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(11.0), Color32::from_gray(110));
            }
        }
    }
}

/// Write a word in a document font, for the font list. Returns nothing drawn if letters are missing.
pub fn sample(painter: &Painter, atlas: &mut Atlas, fonts: &mut Fonts, at: Pos2, text: &str, style: Style, color: Color32) {
    let mut x = 0.0;
    let size = style.points();
    let glyphs: Vec<DrawGlyph> = text
        .chars()
        .map(|c| {
            let g = fonts.glyph(style, c);
            let d = DrawGlyph {
                x,
                dy: 0.0,
                face: g.face,
                gid: g.gid,
                size,
                color: [color.r(), color.g(), color.b()],
                fake_bold: g.fake_bold,
                fake_italic: g.fake_italic,
                c,
            };
            x += g.advance * size;
            d
        })
        .collect();
    let mut s = Screen { painter, atlas, fonts, doc: None, origin: at, scale: 1.0, fade: 0.0 };
    draw::runs(&glyphs).for_each(|r| s.glyphs(0.0, 0.0, r));
}
