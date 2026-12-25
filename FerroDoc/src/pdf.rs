//! PDF export.

use std::collections::HashMap;
use std::sync::Arc;

use krilla::Document;
use krilla::action::{Action, LinkAction};
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::destination::XyzDestination;
use krilla::geom::{PathBuilder, Point, Rect, Size, Transform};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::outline::{Outline, OutlineNode};
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph};

use crate::draw::{self, Canvas, EMBOLDEN, SLANT};
use crate::edit::pos;
use crate::fonts::Fonts;
use crate::layout::{DrawGlyph, Layout};
use crate::model::*;

struct Pdf<'a, 's> {
    surface: Surface<'s>,
    doc: &'a Doc,
    fonts: &'a Fonts,
    faces: &'a mut HashMap<usize, Option<Font>>,
    images: &'a mut HashMap<u32, Option<Image>>,
    links: Vec<(Rect, Arc<str>)>,
}

fn paint(c: Rgb) -> krilla::paint::Paint {
    rgb::Color::new(c[0], c[1], c[2]).into()
}

fn fill(c: Rgb) -> Option<Fill> {
    Some(Fill { paint: paint(c), opacity: NormalizedF32::ONE, rule: Default::default() })
}

impl Canvas for Pdf<'_, '_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgb) {
        let Some(r) = Rect::from_xywh(x, y, w, h) else { return };
        let mut p = PathBuilder::new();
        p.push_rect(r);
        if let Some(p) = p.finish() {
            self.surface.set_fill(fill(color));
            self.surface.draw_path(&p);
        }
    }

    fn glyphs(&mut self, x: f32, y: f32, glyphs: &[DrawGlyph]) {
        for run in draw::runs(glyphs) {
            let g0 = &run[0];
            let face = &self.fonts.faces[g0.face];
            let font = self.faces.entry(g0.face).or_insert_with(|| Font::new(face.data.into(), face.index));
            let Some(font) = font.clone() else { continue };
            let mut text = String::new();
            let mut out = Vec::with_capacity(run.len());
            for (i, g) in run.iter().enumerate() {
                let from = text.len();
                text.push(g.c);
                let advance = run.get(i + 1).map_or(0.5, |n| (n.x - g.x) / g.size);
                out.push(KrillaGlyph::new(GlyphId::new(g.gid as u32), advance, 0.0, 0.0, 0.0, from..text.len(), None));
            }
            let (x, y) = (x + g0.x, y + g0.dy);
            if g0.fake_italic {
                self.surface.push_transform(&Transform::from_row(1.0, 0.0, -SLANT, 1.0, SLANT * y, 0.0));
            }
            self.surface.set_fill(fill(g0.color));
            if g0.fake_bold {
                self.surface.set_stroke(Some(Stroke { paint: paint(g0.color), width: g0.size * EMBOLDEN, ..Default::default() }));
            }
            self.surface.draw_glyphs(Point::from_xy(x, y), &out, font, &text, g0.size, false);
            self.surface.set_stroke(None);
            if g0.fake_italic {
                self.surface.pop();
            }
        }
    }

    fn image(&mut self, id: u32, x: f32, y: f32, w: f32, h: f32) {
        let doc = self.doc;
        let img = self.images.entry(id).or_insert_with(|| load(doc.images.get(&id)?));
        if let (Some(img), Some(size)) = (img.clone(), Size::from_wh(w, h)) {
            self.surface.push_transform(&Transform::from_translate(x, y));
            self.surface.draw_image(img, size);
            self.surface.pop();
        }
    }

    fn link(&mut self, x: f32, y: f32, w: f32, h: f32, url: &Arc<str>) {
        self.links.extend(Rect::from_xywh(x, y, w, h).map(|r| (r, url.clone())));
    }
}

fn load(img: &ImageData) -> Option<Image> {
    let bytes = || img.bytes.clone().into();
    let direct = match img.ext.as_str() {
        "jpeg" | "jpg" => Image::from_jpeg(bytes(), true).ok(),
        "png" => Image::from_png(bytes(), true).ok(),
        _ => None,
    };
    direct.or_else(|| {
        let i = img.decode()?;
        let (w, h) = i.dimensions();
        Some(Image::from_rgba8(i.into_raw(), w, h))
    })
}

/// Headings as PDF bookmarks, nested by level.
fn outline(doc: &Doc, layout: &Layout) -> Outline {
    let mut heads = Vec::new();
    for (i, p) in doc.body.paras.iter().enumerate() {
        let name = &doc.style(&p.props.style).name;
        let level = name.strip_prefix("Heading ").and_then(|n| n.parse::<u8>().ok());
        let text: String = p.text().chars().filter(|c| !c.is_control() && *c != OBJ).collect();
        if let (Some(level), false) = (level, text.trim().is_empty())
            && let Some(c) = layout.caret(Part::Body, pos(i, 0), 0)
        {
            heads.push((level, text, XyzDestination::new(c.page, Point::from_xy(c.x, c.y))));
        }
    }
    fn nodes(heads: &[(u8, String, XyzDestination)]) -> Vec<OutlineNode> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < heads.len() {
            let (level, text, dest) = &heads[i];
            let end = (i + 1..heads.len()).find(|&j| heads[j].0 <= *level).unwrap_or(heads.len());
            let mut n = OutlineNode::new(text.clone(), dest.clone());
            nodes(&heads[i + 1..end]).into_iter().for_each(|c| n.push_child(c));
            out.push(n);
            i = end;
        }
        out
    }
    let mut o = Outline::new();
    nodes(&heads).into_iter().for_each(|n| o.push_child(n));
    o
}

pub fn export(doc: &Doc, layout: &Layout, fonts: &Fonts, title: &str) -> Result<Vec<u8>, String> {
    let mut pdf = Document::new();
    let (mut faces, mut images) = (HashMap::new(), HashMap::new());
    for p in &layout.pages {
        let settings = PageSettings::from_wh(doc.page.w, doc.page.h).ok_or("The page size is not valid.")?;
        let mut page = pdf.start_page_with(settings);
        let links = {
            let mut c = Pdf { surface: page.surface(), doc, fonts, faces: &mut faces, images: &mut images, links: Vec::new() };
            draw::page(p, &mut c);
            let Pdf { surface, links, .. } = c;
            surface.finish();
            links
        };
        for (rect, url) in links {
            let target = Target::Action(Action::Link(LinkAction::new(url.to_string())));
            page.add_annotation(Annotation::new_link(LinkAnnotation::new(rect, target), None));
        }
        page.finish();
    }
    pdf.set_outline(outline(doc, layout));
    pdf.set_metadata(Metadata::new().title(title.to_owned()).creator("FerroDoc".to_owned()));
    pdf.finish().map_err(|e| format!("The PDF could not be made: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Cache, layout};

    #[test]
    fn exports_every_feature() {
        let doc = crate::docx::full_example();
        let mut fonts = Fonts::load();
        let l = layout(&doc, &mut fonts, &mut Cache::default());
        let pdf = export(&doc, &l, &fonts, "Test").unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        if let Some(dir) = std::env::var_os("FERRODOC_OUT") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::write(dir.join("full.pdf"), &pdf).unwrap();
            std::fs::write(dir.join("full.docx"), crate::docx::write(&doc).unwrap()).unwrap();
        }
    }
}
