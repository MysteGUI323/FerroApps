//! The document: paragraphs of styled characters, tables, pictures, lists and page setup.
//!
//! A story (the body, header or footer) is a flat list of paragraphs. A paragraph inside a table
//! carries the table, row and cell it belongs to, so positions, selections, search and undo all
//! work the same way inside and outside tables.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

pub type Rgb = [u8; 3];

/// Stands for a picture or a field; what it is lives in the character's style.
pub const OBJ: char = '\u{FFFC}';
pub const PAGE_BREAK: char = '\u{000C}';
pub const LINE_BREAK: char = '\u{000B}';

// ---------------------------------------------------------------------------
// Characters

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Vert {
    #[default]
    Normal,
    Super,
    Sub,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Obj {
    /// Size in twentieths of a point.
    Image { id: u32, w: u32, h: u32 },
    PageNumber,
    PageCount,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CharStyle {
    pub font: Arc<str>,
    /// Size in half points, like Word stores it.
    pub size: u16,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub caps: bool,
    pub vert: Vert,
    /// `None` is "automatic": black on paper.
    pub color: Option<Rgb>,
    pub highlight: Option<Rgb>,
    pub link: Option<Arc<str>>,
    pub obj: Option<Obj>,
}

impl Default for CharStyle {
    fn default() -> Self {
        Self {
            font: "Calibri".into(),
            size: 22,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            caps: false,
            vert: Vert::Normal,
            color: None,
            highlight: None,
            link: None,
            obj: None,
        }
    }
}

impl CharStyle {
    pub fn points(&self) -> f32 {
        self.size as f32 / 2.0
    }

    /// The shared copy of this style. Styles are few and small, so they are kept for the life of
    /// the program, which lets every character simply point at its style.
    pub fn intern(self) -> Style {
        static POOL: OnceLock<Mutex<HashSet<&'static CharStyle>>> = OnceLock::new();
        let mut pool = POOL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = pool.get(&self) {
            return s;
        }
        let s: Style = Box::leak(Box::new(self));
        pool.insert(s);
        s
    }

    /// The same style without the picture, field or link it carried.
    pub fn plain(&self) -> CharStyle {
        let mut s = CharStyle { obj: None, ..self.clone() };
        if s.link.take().is_some() {
            (s.color, s.underline) = (None, false);
        }
        s
    }
}

pub type Style = &'static CharStyle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ch {
    pub c: char,
    pub s: Style,
}

// ---------------------------------------------------------------------------
// Paragraphs

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineSpacing {
    Multiple(f32),
    Exact(f32),
    AtLeast(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tab {
    pub pos: f32,
    pub kind: TabKind,
    /// Dots leading up to the tab, as in a table of contents.
    pub dots: bool,
}

/// Which table cell a paragraph sits in. `cell` counts cells in the row, not grid columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellRef {
    pub table: u32,
    pub row: usize,
    pub cell: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParaProps {
    pub style: Arc<str>,
    pub align: Align,
    pub left: f32,
    pub right: f32,
    /// First line indent relative to `left`; negative hangs.
    pub first: f32,
    pub before: f32,
    pub after: f32,
    pub line: LineSpacing,
    pub list: Option<(u32, u8)>,
    pub page_break_before: bool,
    pub keep_next: bool,
    /// No space between neighbouring paragraphs of the same style.
    pub contextual: bool,
    pub tabs: Vec<Tab>,
    pub shade: Option<Rgb>,
    pub bottom_line: Option<Rgb>,
    pub cell: Option<CellRef>,
}

impl Default for ParaProps {
    fn default() -> Self {
        Self {
            style: "Normal".into(),
            align: Align::Left,
            left: 0.0,
            right: 0.0,
            first: 0.0,
            before: 0.0,
            after: 0.0,
            line: LineSpacing::Multiple(1.0),
            list: None,
            page_break_before: false,
            keep_next: false,
            contextual: false,
            tabs: Vec::new(),
            shade: None,
            bottom_line: None,
            cell: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Para {
    pub chars: Vec<Ch>,
    pub props: ParaProps,
    /// Style of the paragraph mark: what typing into an empty paragraph uses.
    pub end: Style,
}

impl Para {
    pub fn new(props: ParaProps, end: Style) -> Self {
        Self { chars: Vec::new(), props, end }
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.c).collect()
    }

    pub fn push_str(&mut self, text: &str, s: Style) {
        self.chars.extend(text.chars().map(|c| Ch { c, s }));
    }

    /// The style typing at `off` picks up: that of the character before it.
    pub fn style_at(&self, off: usize) -> Style {
        let near = if off > 0 { self.chars.get(off - 1) } else { self.chars.first() };
        near.map_or(self.end, |c| c.s)
    }

    /// Stretches of characters that share a style.
    pub fn runs(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        for (i, c) in self.chars.iter().enumerate() {
            match out.last_mut() {
                Some(r) if std::ptr::eq(self.chars[r.start].s, c.s) => r.end = i + 1,
                _ => out.push(i..i + 1),
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Tables and stories

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VMerge {
    #[default]
    None,
    Start,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellProps {
    pub span: usize,
    pub vmerge: VMerge,
    pub shade: Option<Rgb>,
}

impl Default for CellProps {
    fn default() -> Self {
        Self { span: 1, vmerge: VMerge::None, shade: None }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Row {
    pub cells: Vec<CellProps>,
    pub min_height: f32,
    /// Repeated at the top of every page the table continues on.
    pub header: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub cols: Vec<f32>,
    pub rows: Vec<Row>,
    pub border: Option<Rgb>,
    pub align: Align,
}

impl Table {
    /// First grid column of a cell.
    pub fn grid_col(&self, row: usize, cell: usize) -> usize {
        self.rows[row].cells[..cell].iter().map(|c| c.span).sum()
    }

    /// Left edge and width of a cell, relative to the table.
    pub fn cell_x(&self, row: usize, cell: usize) -> (f32, f32) {
        let g = self.grid_col(row, cell).min(self.cols.len());
        let end = (g + self.rows[row].cells[cell].span).min(self.cols.len());
        (self.cols[..g].iter().sum(), self.cols[g..end].iter().sum())
    }

    pub fn width(&self) -> f32 {
        self.cols.iter().sum()
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Story {
    pub paras: Vec<Arc<Para>>,
    pub tables: BTreeMap<u32, Arc<Table>>,
}

impl Story {
    pub fn with_para(p: Para) -> Self {
        Self { paras: vec![Arc::new(p)], tables: BTreeMap::new() }
    }

    /// Paragraphs of the table that `i` is in.
    pub fn table_range(&self, i: usize) -> Option<Range<usize>> {
        let t = self.paras.get(i)?.props.cell?.table;
        Some(self.same(i, |p| p.props.cell.is_some_and(|c| c.table == t)))
    }

    /// Paragraphs of the cell that `i` is in, or just `i` outside a table.
    pub fn cell_range(&self, i: usize) -> Range<usize> {
        match self.paras[i].props.cell {
            None => i..i + 1,
            cell => self.same(i, |p| p.props.cell == cell),
        }
    }

    fn same(&self, i: usize, f: impl Fn(&Para) -> bool) -> Range<usize> {
        let mut a = i;
        while a > 0 && f(&self.paras[a - 1]) {
            a -= 1;
        }
        let mut b = i + 1;
        while b < self.paras.len() && f(&self.paras[b]) {
            b += 1;
        }
        a..b
    }

    pub fn next_table_id(&self) -> u32 {
        self.tables.keys().next_back().map_or(1, |k| k + 1)
    }

    /// Restore what the rest of the program relies on: at least one paragraph, a plain paragraph
    /// after the last table, and no leftover table entries.
    pub fn tidy(&mut self, end: Style, props: &ParaProps) {
        if self.paras.last().is_none_or(|p| p.props.cell.is_some()) {
            self.paras.push(Arc::new(Para::new(props.clone(), end)));
        }
        if !self.tables.is_empty() {
            let used: HashSet<u32> = self.paras.iter().filter_map(|p| p.props.cell).map(|c| c.table).collect();
            self.tables.retain(|k, _| used.contains(k));
        }
    }

    pub fn is_blank(&self) -> bool {
        self.paras.iter().all(|p| p.is_empty() && p.props.cell.is_none())
    }
}

// ---------------------------------------------------------------------------
// Lists

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumFmt {
    Bullet,
    Decimal,
    LowerLetter,
    UpperLetter,
    LowerRoman,
    UpperRoman,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListLevel {
    pub fmt: NumFmt,
    /// `%1.` style pattern for numbers, or the bullet itself.
    pub text: String,
    pub left: f32,
    pub hanging: f32,
    pub start: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListDef {
    pub levels: Vec<ListLevel>,
}

impl ListDef {
    pub fn bullets() -> Self {
        let marks = ["•", "○", "▪"];
        Self::build(|i| (NumFmt::Bullet, marks[i % 3].to_owned()))
    }

    pub fn numbers() -> Self {
        let fmts = [NumFmt::Decimal, NumFmt::LowerLetter, NumFmt::LowerRoman];
        Self::build(|i| (fmts[i % 3], format!("%{}.", i + 1)))
    }

    fn build(f: impl Fn(usize) -> (NumFmt, String)) -> Self {
        let level = |i| {
            let (fmt, text) = f(i);
            ListLevel { fmt, text, left: 36.0 * (i + 1) as f32, hanging: 18.0, start: 1 }
        };
        Self { levels: (0..9).map(level).collect() }
    }

    pub fn is_bullet(&self) -> bool {
        self.levels.first().is_some_and(|l| l.fmt == NumFmt::Bullet)
    }
}

pub fn format_number(fmt: NumFmt, n: u32) -> String {
    let letters = |base: u8| match n {
        0 => String::new(),
        _ => char::from(base + ((n - 1) % 26) as u8).to_string().repeat(((n - 1) / 26 + 1).min(20) as usize),
    };
    match fmt {
        NumFmt::Bullet | NumFmt::None => String::new(),
        NumFmt::Decimal => n.to_string(),
        NumFmt::LowerLetter => letters(b'a'),
        NumFmt::UpperLetter => letters(b'A'),
        NumFmt::LowerRoman => roman(n).to_lowercase(),
        NumFmt::UpperRoman => roman(n),
    }
}

fn roman(mut n: u32) -> String {
    const T: [(u32, &str); 13] = [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"),
        (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ];
    if n > 9999 {
        return n.to_string();
    }
    let mut s = String::new();
    for (v, t) in T {
        while n >= v {
            s.push_str(t);
            n -= v;
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Pictures, styles, page, document

#[derive(Debug, PartialEq)]
pub struct ImageData {
    pub bytes: Vec<u8>,
    /// File extension the picture is stored under in a Word file.
    pub ext: String,
    pub px: (u32, u32),
}

impl ImageData {
    /// Accept picture bytes in any format we can show.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        let bad = |e: &dyn std::fmt::Display| format!("This picture can't be read: {e}");
        let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().map_err(|e| bad(&e))?;
        let format = reader.format().ok_or_else(|| bad(&"unknown format"))?;
        let px = reader.into_dimensions().map_err(|e| bad(&e))?;
        // Word has no WebP; store those as PNG.
        if format == image::ImageFormat::WebP {
            let img = image::load_from_memory(&bytes).map_err(|e| bad(&e))?;
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| bad(&e))?;
            return Ok(Self { bytes: png, ext: "png".into(), px });
        }
        let ext = format.extensions_str().first().copied().unwrap_or("png");
        Ok(Self { bytes, ext: if ext == "jpg" { "jpeg".into() } else { ext.into() }, px })
    }

    pub fn from_rgba(w: u32, h: u32, rgba: Vec<u8>) -> Result<Self, String> {
        let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("The picture on the clipboard is damaged.")?;
        let mut bytes = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(Self { bytes, ext: "png".into(), px: (w, h) })
    }

    pub fn decode(&self) -> Option<image::RgbaImage> {
        image::load_from_memory(&self.bytes).ok().map(|i| i.into_rgba8())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleDef {
    pub id: Arc<str>,
    pub name: String,
    pub chars: CharStyle,
    pub para: ParaProps,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSetup {
    pub w: f32,
    pub h: f32,
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    /// Distance of the header from the top edge and the footer from the bottom edge.
    pub header: f32,
    pub footer: f32,
}

pub const A4: (f32, f32) = (595.3, 841.9);
pub const LETTER: (f32, f32) = (612.0, 792.0);

impl Default for PageSetup {
    fn default() -> Self {
        Self { w: A4.0, h: A4.1, top: 72.0, bottom: 72.0, left: 72.0, right: 72.0, header: 35.4, footer: 35.4 }
    }
}

impl PageSetup {
    pub fn text_width(&self) -> f32 {
        (self.w - self.left - self.right).max(36.0)
    }

    pub fn text_height(&self) -> f32 {
        (self.h - self.top - self.bottom).max(36.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum Part {
    #[default]
    Body,
    Header,
    Footer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub body: Story,
    pub header: Story,
    pub footer: Story,
    pub page: PageSetup,
    pub styles: Arc<Vec<StyleDef>>,
    pub lists: BTreeMap<u32, Arc<ListDef>>,
    pub images: BTreeMap<u32, Arc<ImageData>>,
    /// Title, author and dates of the Word file this came from, handed on unchanged.
    pub core: Option<Arc<Vec<u8>>>,
}

impl Default for Doc {
    fn default() -> Self {
        let styles = default_styles();
        let blank = Story::with_para(Para::new(styles[0].para.clone(), styles[0].chars.clone().intern()));
        let mut edge = blank.clone();
        let p = Arc::make_mut(&mut edge.paras[0]);
        p.props.after = 0.0;
        p.props.line = LineSpacing::Multiple(1.0);
        Self {
            body: blank,
            header: edge.clone(),
            footer: edge,
            page: PageSetup::default(),
            styles: Arc::new(styles),
            lists: BTreeMap::new(),
            images: BTreeMap::new(),
            core: None,
        }
    }
}

impl Doc {
    pub fn story(&self, part: Part) -> &Story {
        match part {
            Part::Body => &self.body,
            Part::Header => &self.header,
            Part::Footer => &self.footer,
        }
    }

    pub fn story_mut(&mut self, part: Part) -> &mut Story {
        match part {
            Part::Body => &mut self.body,
            Part::Header => &mut self.header,
            Part::Footer => &mut self.footer,
        }
    }

    /// A style by id, or Normal (always first) if there is no such style.
    pub fn style(&self, id: &str) -> &StyleDef {
        self.styles.iter().find(|s| &*s.id == id).unwrap_or(&self.styles[0])
    }

    /// Id of the style with this name, whatever the file calls it internally.
    pub fn style_id(&self, name: &str) -> Option<Arc<str>> {
        self.styles.iter().find(|s| s.name.eq_ignore_ascii_case(name)).map(|s| s.id.clone())
    }

    pub fn add_image(&mut self, img: Arc<ImageData>) -> u32 {
        if let Some((k, _)) = self.images.iter().find(|(_, v)| Arc::ptr_eq(v, &img)) {
            return *k;
        }
        let id = self.images.keys().next_back().map_or(1, |k| k + 1);
        self.images.insert(id, img);
        id
    }

    pub fn add_list(&mut self, def: Arc<ListDef>) -> u32 {
        let id = self.lists.keys().next_back().map_or(1, |k| k + 1);
        self.lists.insert(id, def);
        id
    }

    pub fn word_count(&self) -> usize {
        self.body.paras.iter().map(|p| count_words(p.chars.iter().map(|c| c.c))).sum()
    }
}

pub fn count_words(chars: impl Iterator<Item = char>) -> usize {
    let mut n = 0;
    let mut inside = false;
    for c in chars {
        let word = !c.is_whitespace() && c != OBJ;
        n += usize::from(word && !inside);
        inside = word;
    }
    n
}

/// The styles a new document starts with, matching what Word users expect.
pub fn default_styles() -> Vec<StyleDef> {
    let body = CharStyle::default();
    let para = ParaProps { after: 8.0, line: LineSpacing::Multiple(259.0 / 240.0), ..Default::default() };
    let light: Arc<str> = "Calibri Light".into();
    let heading = |n: u8, size: u16, before: f32, color: Rgb| StyleDef {
        id: format!("Heading{n}").into(),
        name: format!("Heading {n}"),
        chars: CharStyle { font: light.clone(), size, color: Some(color), ..body.clone() },
        para: ParaProps {
            style: format!("Heading{n}").into(),
            before,
            after: if n == 1 { 4.0 } else { 2.0 },
            keep_next: true,
            ..para.clone()
        },
    };
    vec![
        StyleDef { id: "Normal".into(), name: "Normal".into(), chars: body.clone(), para: para.clone() },
        StyleDef {
            id: "Title".into(),
            name: "Title".into(),
            chars: CharStyle { font: light.clone(), size: 56, ..body.clone() },
            para: ParaProps { style: "Title".into(), after: 4.0, line: LineSpacing::Multiple(1.0), ..para.clone() },
        },
        StyleDef {
            id: "Subtitle".into(),
            name: "Subtitle".into(),
            chars: CharStyle { size: 28, color: Some([0x59, 0x59, 0x59]), ..body.clone() },
            para: ParaProps { style: "Subtitle".into(), ..para.clone() },
        },
        heading(1, 32, 18.0, [0x2F, 0x54, 0x96]),
        heading(2, 26, 12.0, [0x2F, 0x54, 0x96]),
        heading(3, 24, 10.0, [0x1F, 0x37, 0x63]),
        heading(4, 22, 8.0, [0x2F, 0x54, 0x96]),
        StyleDef {
            id: "Quote".into(),
            name: "Quote".into(),
            chars: CharStyle { italic: true, color: Some([0x40, 0x40, 0x40]), ..body },
            para: ParaProps { style: "Quote".into(), left: 36.0, right: 36.0, before: 8.0, ..para },
        },
    ]
}
