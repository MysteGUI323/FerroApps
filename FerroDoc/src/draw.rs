//! Walks a laid-out page in painting order. Screen, PDF and printer each implement `Canvas`.

use std::sync::Arc;

use crate::layout::{Content, DrawGlyph, Page};
use crate::model::Rgb;

pub trait Canvas {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgb);
    /// Glyphs of one line: `x` is added to each glyph's own position, `y` is the baseline.
    fn glyphs(&mut self, x: f32, y: f32, glyphs: &[DrawGlyph]);
    fn image(&mut self, id: u32, x: f32, y: f32, w: f32, h: f32);
    fn link(&mut self, _x: f32, _y: f32, _w: f32, _h: f32, _url: &Arc<str>) {}
}

pub fn page(page: &Page, out: &mut dyn Canvas) {
    page.parts().into_iter().for_each(|c| content(c, false, out));
}

pub fn content(c: &Content, guides: bool, out: &mut dyn Canvas) {
    // Backgrounds first, so a cell's shading never covers its neighbour's border.
    let thin = |f: &&crate::layout::Fill| f.w.min(f.h) < 1.0;
    let shown = || c.fills.iter().filter(move |f| guides || !f.guide);
    for f in shown().filter(|f| !thin(f)).chain(shown().filter(thin)) {
        out.rect(f.x, f.y, f.w, f.h, f.color);
    }
    for l in &c.lines {
        let line = &l.line;
        for (a, b, color) in &line.marks {
            out.rect(l.x + a, l.y, b - a, line.height, *color);
        }
        for i in &line.images {
            out.image(i.id, l.x + i.x, l.y + i.y, i.w, i.h);
        }
        let base = l.y + line.baseline;
        out.glyphs(l.x, base, &line.glyphs);
        for (a, b, dy, thick, color) in &line.rules {
            out.rect(l.x + a, base + dy - thick / 2.0, b - a, *thick, *color);
        }
        for (a, b, url) in &line.links {
            out.link(l.x + a, l.y, b - a, line.height, url);
        }
    }
}

/// Neighbouring glyphs that can be drawn in one go.
pub fn runs(glyphs: &[DrawGlyph]) -> impl Iterator<Item = &[DrawGlyph]> {
    glyphs.chunk_by(|a, b| {
        (a.face, a.size, a.color, a.dy, a.fake_bold, a.fake_italic) == (b.face, b.size, b.color, b.dy, b.fake_bold, b.fake_italic) && b.x >= a.x
    })
}

/// How far slanted text leans, and how much wider faked bold strokes get, per point of size.
pub const SLANT: f32 = 0.2;
pub const EMBOLDEN: f32 = 0.03;
