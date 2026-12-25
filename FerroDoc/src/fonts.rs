//! Installed fonts: finding them, measuring characters, and reading glyph shapes.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ttf_parser::{GlyphId, OutlineBuilder, name_id};

use crate::model::{CharStyle, Style, Vert};

/// Tried in order when the chosen font lacks a character.
const FALLBACKS: [&str; 14] = [
    "Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji", "Microsoft YaHei", "Yu Gothic", "Malgun Gothic", "Nirmala UI",
    "Leelawadee UI", "Ebrima", "Gadugi", "Segoe UI Historic", "Microsoft Himalaya", "Arial", "Cambria Math",
];

/// Stand-ins for fonts a document asks for that aren't installed.
const SUBSTITUTES: [(&str, &str); 10] = [
    ("aptos", "Calibri"), ("aptos display", "Calibri Light"), ("helvetica", "Arial"), ("helvetica neue", "Arial"),
    ("liberation sans", "Arial"), ("times", "Times New Roman"), ("liberation serif", "Times New Roman"),
    ("courier", "Courier New"), ("carlito", "Calibri"), ("symbol", "Segoe UI Symbol"),
];

#[derive(Clone, Copy, Default)]
struct Family {
    /// Regular, bold, italic, bold italic: indexes into `Fonts::faces`.
    faces: [Option<usize>; 4],
}

pub struct Face {
    /// Mapped font file; stays mapped for the life of the program.
    pub data: &'static [u8],
    pub index: u32,
    ttf: ttf_parser::Face<'static>,
    /// Line metrics as a fraction of the font size.
    pub ascent: f32,
    pub descent: f32,
    pub gap: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub face: usize,
    pub gid: u16,
    /// Advance as a fraction of the font size.
    pub advance: f32,
    /// The font has no bold or italic of its own, so it has to be faked.
    pub fake_bold: bool,
    pub fake_italic: bool,
}

pub struct Fonts {
    /// Family name in lower case, to the name to show and its faces.
    families: BTreeMap<String, (String, Family)>,
    pub faces: Vec<Face>,
    chosen: HashMap<(Arc<str>, bool, bool), (usize, bool, bool)>,
    glyphs: HashMap<(usize, char), Glyph>,
}

impl Fonts {
    pub fn load() -> Self {
        let mut f = Self { families: BTreeMap::new(), faces: Vec::new(), chosen: HashMap::new(), glyphs: HashMap::new() };
        let mut files = Vec::new();
        for dir in font_dirs() {
            collect_files(&dir, &mut files);
        }
        for path in files {
            // SAFETY: font files are only read. Windows keeps installed fonts from being changed in place.
            let Ok(map) = std::fs::File::open(&path).and_then(|file| unsafe { memmap2::Mmap::map(&file) }) else { continue };
            f.add(Box::leak(Box::new(map)));
        }
        if f.faces.is_empty() {
            // No system fonts at all: use the one egui carries.
            for data in eframe::egui::FontDefinitions::default().font_data.values() {
                f.add(Box::leak((*data.font).as_ref().to_vec().into_boxed_slice()));
            }
        }
        f
    }

    fn add(&mut self, data: &'static [u8]) {
        for index in 0..ttf_parser::fonts_in_collection(data).unwrap_or(1) {
            let Ok(ttf) = ttf_parser::Face::parse(data, index) else { continue };
            let Some(name) = family_name(&ttf) else { continue };
            // Bitmap-only fonts have nothing to draw or export.
            if ttf.tables().glyf.is_none() && ttf.tables().cff.is_none() {
                continue;
            }
            let slot = usize::from(ttf.is_bold()) + 2 * usize::from(ttf.is_italic() || ttf.is_oblique());
            let entry = self.families.entry(name.to_lowercase()).or_insert_with(|| (name, Family::default()));
            if entry.1.faces[slot].is_none() {
                entry.1.faces[slot] = Some(self.faces.len());
                self.faces.push(Face::new(data, index, ttf));
            }
        }
    }

    /// Family names for the font list.
    pub fn names(&self) -> Vec<String> {
        self.families.values().map(|(n, _)| n.clone()).filter(|n| !n.starts_with('@')).collect()
    }

    pub fn has(&self, family: &str) -> bool {
        self.families.contains_key(&family.to_lowercase())
    }

    fn family(&self, name: &str) -> Option<Family> {
        self.families.get(&name.to_lowercase()).map(|f| f.1)
    }

    fn choose(&mut self, name: &Arc<str>, bold: bool, italic: bool) -> (usize, bool, bool) {
        let key = (name.clone(), bold, italic);
        if let Some(c) = self.chosen.get(&key) {
            return *c;
        }
        let lower = name.to_lowercase();
        let sub = SUBSTITUTES.iter().find(|s| s.0 == lower).map(|s| s.1);
        let family = self
            .family(&lower)
            .or_else(|| self.family(sub?))
            .or_else(|| ["Calibri", "Segoe UI", "Arial"].iter().find_map(|n| self.family(n)))
            .unwrap_or_else(|| self.families.values().next().map(|f| f.1).unwrap_or_default());
        let c = pick(&family, bold, italic);
        self.chosen.insert(key, c);
        c
    }

    pub fn glyph(&mut self, style: Style, c: char) -> Glyph {
        let key = (std::ptr::from_ref(style) as usize, c);
        if let Some(g) = self.glyphs.get(&key) {
            return *g;
        }
        let (face, fake_bold, fake_italic) = self.choose(&style.font, style.bold, style.italic);
        let mut found = self.faces[face].lookup(c).map(|gid| (face, gid, fake_bold, fake_italic));
        if found.is_none() {
            found = FALLBACKS.iter().filter_map(|n| self.family(n)).find_map(|fam| {
                let (f, b, i) = pick(&fam, style.bold, style.italic);
                self.faces[f].lookup(c).map(|gid| (f, gid, b, i))
            });
        }
        let (face, gid, fake_bold, fake_italic) = found.unwrap_or((face, 0, false, false));
        let g = Glyph { face, gid, advance: self.faces[face].advance(gid), fake_bold, fake_italic };
        self.glyphs.insert(key, g);
        g
    }

    /// Ascent, descent and gap of a style's own font, in points.
    pub fn metrics(&mut self, style: Style) -> (f32, f32, f32) {
        let (face, ..) = self.choose(&style.font, style.bold, style.italic);
        let (f, s) = (&self.faces[face], style.points());
        (f.ascent * s, f.descent * s, f.gap * s)
    }

    /// Draw a glyph's shape. Coordinates are fractions of the font size with y pointing down.
    pub fn outline(&self, face: usize, gid: u16, out: &mut dyn Pen) {
        let f = &self.faces[face];
        let scale = 1.0 / f.ttf.units_per_em() as f32;
        f.ttf.outline_glyph(GlyphId(gid), &mut Scaled { out, scale });
    }
}

/// Size and baseline shift for super- and subscript, in points.
pub fn script(style: &CharStyle) -> (f32, f32) {
    let s = style.points();
    match style.vert {
        Vert::Normal => (s, 0.0),
        Vert::Super => (s * 0.65, -s * 0.34),
        Vert::Sub => (s * 0.65, s * 0.14),
    }
}

pub trait Pen {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, a: (f32, f32), b: (f32, f32));
    fn cubic_to(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32));
    fn close(&mut self);
}

struct Scaled<'a> {
    out: &'a mut dyn Pen,
    scale: f32,
}

impl Scaled<'_> {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.scale, -y * self.scale)
    }
}

impl OutlineBuilder for Scaled<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.out.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.out.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.out.quad_to(self.p(x1, y1), self.p(x, y));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.out.cubic_to(self.p(x1, y1), self.p(x2, y2), self.p(x, y));
    }
    fn close(&mut self) {
        self.out.close();
    }
}

impl Face {
    fn new(data: &'static [u8], index: u32, ttf: ttf_parser::Face<'static>) -> Self {
        let em = ttf.units_per_em() as f32;
        let (hhea_a, hhea_d) = (ttf.tables().hhea.ascender as f32, -ttf.tables().hhea.descender as f32);
        let hhea_gap = ttf.tables().hhea.line_gap as f32;
        // The same rules Windows and Word use, so lines come out as tall as in Word.
        let (a, d, g) = match ttf.tables().os2 {
            Some(os2) if os2.use_typographic_metrics() => {
                (os2.typographic_ascender() as f32, -os2.typographic_descender() as f32, os2.typographic_line_gap() as f32)
            }
            Some(os2) if os2.windows_ascender() != 0 => {
                let (a, d) = (os2.windows_ascender() as f32, -os2.windows_descender() as f32);
                (a, d, (hhea_gap - ((a + d) - (hhea_a + hhea_d))).max(0.0))
            }
            _ => (hhea_a, hhea_d, hhea_gap),
        };
        Self { data, index, ttf, ascent: a / em, descent: d / em, gap: g.max(0.0) / em }
    }

    fn lookup(&self, c: char) -> Option<u16> {
        let find = |c| self.ttf.glyph_index(c).map(|g| g.0).filter(|g| *g != 0);
        // Symbol fonts such as Wingdings keep their characters at U+F000.
        find(c).or_else(|| if (c as u32) < 0x100 { find(char::from_u32(0xF000 + c as u32)?) } else { None })
    }

    fn advance(&self, gid: u16) -> f32 {
        self.ttf.glyph_hor_advance(GlyphId(gid)).unwrap_or(0) as f32 / self.ttf.units_per_em() as f32
    }
}

/// The closest face a family has, and whether bold or italic must be faked.
fn pick(f: &Family, bold: bool, italic: bool) -> (usize, bool, bool) {
    let (b, i) = (usize::from(bold), usize::from(italic));
    for (slot, fb, fi) in [(b + 2 * i, false, false), (2 * i, bold, false), (b, false, italic), (0, bold, italic)] {
        if let Some(face) = f.faces[slot] {
            return (face, fb, fi);
        }
    }
    (f.faces.iter().flatten().next().copied().unwrap_or(0), false, false)
}

/// The four-style family name Word uses ("Calibri Light" is its own family there).
fn family_name(ttf: &ttf_parser::Face) -> Option<String> {
    let names = ttf.names();
    let all = || (0..names.len()).filter_map(|i| names.get(i)).filter(|n| n.name_id == name_id::FAMILY && n.is_unicode());
    all().find(|n| n.language_id == 0x0409).or_else(|| all().next())?.to_string().filter(|s| !s.is_empty())
}

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(win) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(win).join("Fonts"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
    }
    if cfg!(not(windows)) {
        dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts", "/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
    }
    dirs
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.extension().is_some_and(|e| ["ttf", "otf", "ttc"].iter().any(|k| e.eq_ignore_ascii_case(k))) {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_fonts_and_falls_back() {
        let t = std::time::Instant::now();
        let mut f = Fonts::load();
        eprintln!("{} faces in {:?}", f.faces.len(), t.elapsed());
        let s = CharStyle::default().intern();
        let a = f.glyph(s, 'a');
        assert!(a.gid != 0 && a.advance > 0.1);
        if f.has("Segoe UI Emoji") && f.has("Microsoft YaHei") {
            for c in ['😀', '漢', '→', '✓'] {
                assert_ne!(f.glyph(s, c).gid, 0, "{c}");
            }
        }
        if f.has("Calibri") {
            // Word's single line spacing for Calibri is 1.22 times the size.
            let (a, d, g) = f.metrics(s);
            assert!(((a + d + g) / 11.0 - 1.2207).abs() < 0.001);
            assert!(f.has("Calibri Light"));
        }
    }
}
