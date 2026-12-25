//! Turns a document into pages. The screen, the PDF and the printer all draw the result, so they
//! always agree. Everything is in points, measured from the top left corner of the page.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::edit::{Pos, pos};
use crate::fonts::{Fonts, script};
use crate::model::*;

/// Space between a cell's edge and its text, left and right, as in Word.
pub const CELL_PAD: f32 = 5.4;
const DEFAULT_TAB: f32 = 36.0;
const BORDER: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub struct DrawGlyph {
    pub x: f32,
    /// Baseline shift, for super- and subscript.
    pub dy: f32,
    pub face: usize,
    pub gid: u16,
    pub size: f32,
    pub color: Rgb,
    pub fake_bold: bool,
    pub fake_italic: bool,
    /// The character it stands for, so PDF text can be searched and copied.
    pub c: char,
}

#[derive(Clone, Copy, Debug)]
pub struct DrawImage {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub id: u32,
    pub off: usize,
}

/// One laid-out line. Horizontal positions are relative to the column, vertical ones to the line.
#[derive(Debug, Default)]
pub struct Line {
    pub start: usize,
    pub end: usize,
    /// Caret position before each character, and one after the last.
    pub xs: Vec<f32>,
    pub height: f32,
    pub baseline: f32,
    pub glyphs: Vec<DrawGlyph>,
    pub images: Vec<DrawImage>,
    /// Underlines and strikethroughs: from, to, offset from the baseline, thickness, colour.
    pub rules: Vec<(f32, f32, f32, f32, Rgb)>,
    pub marks: Vec<(f32, f32, Rgb)>,
    pub links: Vec<(f32, f32, Arc<str>)>,
    pub page_break: bool,
    /// The paragraph goes on after this line.
    pub more: bool,
}

#[derive(Clone, Debug)]
pub struct Placed {
    pub para: usize,
    pub line: Arc<Line>,
    /// Left edge of the column and top of the line.
    pub x: f32,
    pub y: f32,
    /// Width of the column.
    pub w: f32,
    pub cell: Option<CellRef>,
    /// A repeated table heading: drawn, but not a place for the caret.
    pub repeat: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Fill {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: Rgb,
    /// Shows where an unbordered table's cells are; never printed.
    pub guide: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct CellBox {
    pub cell: CellRef,
    /// Last grid column the cell covers.
    pub col: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// What one story puts on one page.
#[derive(Clone, Debug, Default)]
pub struct Content {
    pub lines: Vec<Placed>,
    pub fills: Vec<Fill>,
    pub cells: Vec<CellBox>,
    pub height: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub body: Content,
    pub header: Content,
    pub footer: Content,
}

impl Page {
    pub fn part(&self, part: Part) -> &Content {
        match part {
            Part::Body => &self.body,
            Part::Header => &self.header,
            Part::Footer => &self.footer,
        }
    }

    pub fn parts(&self) -> [&Content; 3] {
        [&self.header, &self.footer, &self.body]
    }
}

#[derive(Debug, Default)]
pub struct Layout {
    pub pages: Vec<Page>,
    /// Page on which each body paragraph starts.
    starts: Vec<usize>,
    /// Vertical extent of the text area.
    pub top: f32,
    pub bottom: f32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    para: usize,
    width: u32,
    height: u32,
    label: String,
    fields: (usize, usize),
}

/// Laid-out paragraphs from last time; only what changed is done again.
#[derive(Default)]
pub struct Cache {
    /// The paragraph is kept alongside so its address can't be reused while it is a key.
    map: HashMap<Key, (Arc<Para>, Arc<Vec<Arc<Line>>>, u64)>,
    round: u64,
}

struct Ctx<'a> {
    fonts: &'a mut Fonts,
    cache: &'a mut Cache,
    /// Tallest a picture may be.
    max_h: f32,
    fields: (usize, usize),
}

impl Ctx<'_> {
    fn para(&mut self, p: &Arc<Para>, width: f32, label: &str) -> Arc<Vec<Arc<Line>>> {
        let has_fields = p.chars.iter().any(|c| matches!(c.s.obj, Some(Obj::PageNumber | Obj::PageCount)));
        let key = Key {
            para: Arc::as_ptr(p) as usize,
            width: width.to_bits(),
            height: self.max_h.to_bits(),
            label: label.to_owned(),
            fields: if has_fields { self.fields } else { (0, 0) },
        };
        let round = self.cache.round;
        if let Some(hit) = self.cache.map.get_mut(&key) {
            hit.2 = round;
            return hit.1.clone();
        }
        let lines = Arc::new(break_lines(p, width, label, self));
        self.cache.map.insert(key, (p.clone(), lines.clone(), round));
        lines
    }
}

pub fn layout(doc: &Doc, fonts: &mut Fonts, cache: &mut Cache) -> Layout {
    cache.round += 1;
    let page = &doc.page;
    let max_h = page.text_height();
    let mut ctx = Ctx { fonts, cache, max_h, fields: (1, 1) };

    let mut edge = |story: &Story, fields: (usize, usize)| {
        ctx.fields = fields;
        let mut c = Flow::new(&mut ctx, doc, story, page.left, page.text_width(), 0.0, f32::INFINITY).run();
        std::mem::take(&mut c[0])
    };
    // A tall header or footer pushes the text area in, but never closes it.
    let head = edge(&doc.header, (1, 1)).height;
    let foot = edge(&doc.footer, (1, 1)).height;
    let blank = |s: &Story| s.is_blank();
    let mut top = page.top.min(page.h * 0.45);
    let mut bottom = (page.h - page.bottom).max(page.h * 0.55);
    if !blank(&doc.header) {
        top = top.max((page.header + head + 2.0).min(page.h * 0.45));
    }
    if !blank(&doc.footer) {
        bottom = bottom.min((page.h - page.footer - foot - 2.0).max(page.h * 0.55));
    }

    ctx.max_h = (bottom - top).min(max_h);
    let bodies = Flow::new(&mut ctx, doc, &doc.body, page.left, page.text_width(), top, bottom).run();
    ctx.max_h = page.h * 0.4;
    let count = bodies.len();
    let mut out = Layout { top, bottom, starts: vec![usize::MAX; doc.body.paras.len()], ..Default::default() };
    for (i, body) in bodies.into_iter().enumerate() {
        for l in body.lines.iter().filter(|l| !l.repeat) {
            out.starts[l.para] = out.starts[l.para].min(i);
        }
        let mut part = |story: &Story| {
            ctx.fields = (i + 1, count);
            let mut c = Flow::new(&mut ctx, doc, story, page.left, page.text_width(), 0.0, f32::INFINITY).run();
            std::mem::take(&mut c[0])
        };
        let mut header = part(&doc.header);
        let mut footer = part(&doc.footer);
        shift(&mut header, page.header);
        let foot_top = page.h - page.footer - footer.height;
        shift(&mut footer, foot_top);
        out.pages.push(Page { body, header, footer });
    }
    let round = cache.round;
    cache.map.retain(|_, v| v.2 == round);
    out
}

fn shift(c: &mut Content, dy: f32) {
    c.lines.iter_mut().for_each(|l| l.y += dy);
    c.fills.iter_mut().for_each(|f| f.y += dy);
    c.cells.iter_mut().for_each(|b| b.y += dy);
}

// ---------------------------------------------------------------------------
// Pages

/// Numbers and bullets for every paragraph of a story.
fn labels(doc: &Doc, story: &Story) -> Vec<String> {
    let mut counters: BTreeMap<u32, [u32; 9]> = BTreeMap::new();
    let label = |p: &Arc<Para>| {
        let Some((id, level)) = p.props.list else { return String::new() };
        let Some(def) = doc.lists.get(&id) else { return String::new() };
        let level = (level as usize).min(def.levels.len().saturating_sub(1)).min(8);
        let Some(l) = def.levels.get(level) else { return String::new() };
        if l.fmt == NumFmt::Bullet {
            return l.text.clone();
        }
        let n = counters.entry(id).or_insert([0; 9]);
        n[level] = if n[level] == 0 { l.start.saturating_add(1) } else { n[level].saturating_add(1) };
        n[level + 1..].fill(0);
        // Counters hold the value plus one, so that zero can mean "not started".
        let mut text = l.text.clone();
        for (k, lv) in def.levels.iter().enumerate().take(level + 1) {
            let v = if n[k] == 0 { lv.start } else { n[k] - 1 };
            text = text.replace(&format!("%{}", k + 1), &format_number(lv.fmt, v));
        }
        text
    };
    story.paras.iter().map(label).collect()
}

struct CellLines {
    lines: Vec<(usize, Arc<Line>, f32)>,
    fills: Vec<Fill>,
    height: f32,
}

struct Flow<'a, 'b> {
    ctx: &'a mut Ctx<'b>,
    story: &'a Story,
    labels: Vec<String>,
    pages: Vec<Content>,
    x: f32,
    w: f32,
    top: f32,
    bottom: f32,
    y: f32,
    fresh: bool,
}

impl<'a, 'b> Flow<'a, 'b> {
    fn new(ctx: &'a mut Ctx<'b>, doc: &Doc, story: &'a Story, x: f32, w: f32, top: f32, bottom: f32) -> Self {
        let labels = labels(doc, story);
        Self { ctx, story, labels, pages: vec![Content::default()], x, w, top, bottom, y: top, fresh: true }
    }

    fn page(&mut self) -> &mut Content {
        self.pages.last_mut().unwrap()
    }

    fn new_page(&mut self) {
        let h = self.y - self.top;
        self.page().height = h;
        self.pages.push(Content::default());
        self.y = self.top;
        self.fresh = true;
    }

    fn run(mut self) -> Vec<Content> {
        let mut i = 0;
        while i < self.story.paras.len() {
            if let Some(r) = self.story.table_range(i) {
                self.table(r.clone());
                i = r.end;
            } else {
                self.paragraph(i);
                i += 1;
            }
        }
        let h = self.y - self.top;
        self.page().height = h;
        self.pages
    }

    /// Space before and after a paragraph, given its neighbours.
    fn gaps(&self, i: usize) -> (f32, f32) {
        let p = &self.story.paras[i].props;
        let same = |j: Option<usize>| {
            j.and_then(|j| self.story.paras.get(j)).is_some_and(|q| {
                q.props.style == p.style && q.props.cell == p.cell && q.props.list.is_some() == p.list.is_some()
            })
        };
        let before = if p.contextual && same(i.checked_sub(1)) { 0.0 } else { p.before };
        let after = if p.contextual && same(Some(i + 1)) { 0.0 } else { p.after };
        (before, after)
    }

    fn paragraph(&mut self, i: usize) {
        let p = self.story.paras[i].clone();
        let label = std::mem::take(&mut self.labels[i]);
        let lines = self.ctx.para(&p, self.w, &label);
        self.labels[i] = label;
        let (before, after) = self.gaps(i);
        let endless = self.bottom.is_infinite();

        if p.props.page_break_before && !self.fresh && !endless {
            self.new_page();
        }
        // Space before is dropped at the top of a page, except the very first.
        if !self.fresh || self.pages.len() == 1 {
            self.y += before;
        }
        if p.props.keep_next && !self.fresh && self.y + self.kept_height(i) > self.bottom {
            self.new_page();
        }
        let mut n = 0;
        while n < lines.len() {
            // Lines up to a manual page break or the end of the page.
            let stop = lines[n..].iter().position(|l| l.page_break).map_or(lines.len(), |k| n + k + 1);
            let mut fit = n;
            let mut y = self.y;
            while fit < stop && y + lines[fit].height <= self.bottom + 0.01 {
                y += lines[fit].height;
                fit += 1;
            }
            if fit < stop {
                // Don't leave a single line of a paragraph alone on either page.
                if stop - fit == 1 && fit > n {
                    fit -= 1;
                }
                if fit - n == 1 && n == 0 && stop > 1 {
                    fit = n;
                }
                if fit == n && self.fresh {
                    fit = (n + 1).max(self.count_fitting(&lines[n..stop]) + n);
                }
            }
            self.place(i, &p, &lines[n..fit], fit == lines.len());
            let broke = fit > n && lines[fit - 1].page_break;
            n = fit;
            if (n < lines.len() || broke) && !endless {
                self.new_page();
            }
        }
        self.y += after;
    }

    fn count_fitting(&self, lines: &[Arc<Line>]) -> usize {
        let mut y = self.y;
        lines.iter().take_while(|l| { y += l.height; y <= self.bottom + 0.01 }).count()
    }

    /// Height of a heading together with the start of the text it belongs to.
    fn kept_height(&mut self, first: usize) -> f32 {
        let mut h = 0.0;
        for i in first..(first + 8).min(self.story.paras.len()) {
            let p = self.story.paras[i].clone();
            if p.props.cell.is_some() {
                return h + 20.0;
            }
            let lines = self.ctx.para(&p, self.w, &self.labels[i].clone());
            let (before, after) = self.gaps(i);
            if i > first {
                h += before;
            }
            if !p.props.keep_next {
                h += lines.iter().take(2).map(|l| l.height).sum::<f32>();
                break;
            }
            h += lines.iter().map(|l| l.height).sum::<f32>() + after;
        }
        if h > self.bottom - self.top { 0.0 } else { h }
    }

    fn place(&mut self, para: usize, p: &Para, lines: &[Arc<Line>], last: bool) {
        let (x, w, y0) = (self.x, self.w, self.y);
        if lines.is_empty() {
            return;
        }
        for line in lines {
            let y = self.y;
            self.page().lines.push(Placed { para, line: line.clone(), x, y, w, cell: None, repeat: false });
            self.y += line.height;
        }
        let h = self.y - y0;
        let fills = para_fills(&p.props, x, y0, w, h, last);
        self.page().fills.extend(fills);
        self.fresh = false;
    }

    fn cell(&mut self, paras: std::ops::Range<usize>, w: f32) -> CellLines {
        let mut out = CellLines { lines: Vec::new(), fills: Vec::new(), height: 0.0 };
        let mut y = 0.0;
        for i in paras {
            let p = self.story.paras[i].clone();
            let lines = self.ctx.para(&p, w, &self.labels[i].clone());
            let (before, after) = self.gaps(i);
            y += before;
            let y0 = y;
            for l in lines.iter() {
                out.lines.push((i, l.clone(), y));
                y += l.height;
            }
            out.fills.extend(para_fills(&p.props, 0.0, y0, w, y - y0, true));
            y += after;
        }
        out.height = y;
        out
    }

    fn table(&mut self, range: std::ops::Range<usize>) {
        let id = self.story.paras[range.start].props.cell.unwrap().table;
        let table = self.story.tables[&id].clone();
        let slack = self.w - table.width();
        let x = self.x
            + match table.align {
                Align::Center => slack / 2.0,
                Align::Right => slack,
                _ => 0.0,
            };

        let mut rows: Vec<Vec<CellLines>> = Vec::new();
        let mut i = range.start;
        for (r, row) in table.rows.iter().enumerate() {
            let mut cells = Vec::new();
            for c in 0..row.cells.len() {
                let paras = self.story.cell_range(i);
                i = paras.end;
                let w = (table.cell_x(r, c).1 - 2.0 * CELL_PAD).max(8.0);
                cells.push(self.cell(paras, w));
            }
            rows.push(cells);
        }

        // Row heights; a cell merged downwards may use the height of all its rows.
        let full = self.bottom - self.top;
        let mut heights: Vec<f32> = Vec::new();
        for (r, cells) in rows.iter().enumerate() {
            let single = |c: usize| table.rows[r].cells[c].vmerge == VMerge::None || merge_end(&table, r, c) == r;
            let h = cells.iter().enumerate().filter(|(c, _)| single(*c)).map(|(_, c)| c.height).fold(6.0, f32::max);
            heights.push(h.max(table.rows[r].min_height.min(full)));
        }
        let mut together = vec![0usize; rows.len()];
        for r in 0..rows.len() {
            for c in 0..rows[r].len() {
                let end = merge_end(&table, r, c);
                if table.rows[r].cells[c].vmerge != VMerge::Start || end == r {
                    continue;
                }
                let have: f32 = heights[r..=end].iter().sum();
                let need = rows[r][c].height;
                if need.max(have) > full {
                    heights[r] = heights[r].max(need); // too tall for a page: let the first row split
                } else {
                    heights[end] += (need - have).max(0.0);
                    together[r] = together[r].max(end - r);
                }
            }
        }

        let headers = table.rows.iter().take_while(|r| r.header).count();
        let head_h: f32 = heights[..headers].iter().sum();
        let repeat = headers > 0 && headers < rows.len() && head_h < full / 3.0;
        for r in 0..rows.len() {
            let block: f32 = heights[r..=r + together[r]].iter().sum();
            if self.y + block > self.bottom + 0.01 && !self.fresh {
                let room = full - if repeat { head_h } else { 0.0 };
                // Rows taller than a page start right here; others move to the next page whole.
                if block <= room || self.bottom - self.y < 40.0 {
                    self.new_page();
                    if repeat && r >= headers {
                        self.repeat_header(&table, id, &rows, &heights, headers, x);
                    }
                }
            }
            let mut from = vec![0usize; rows[r].len()];
            let mut skipped = 0.0;
            loop {
                let left = heights[r] - skipped;
                let avail = self.bottom - self.y;
                let split = left > avail + 0.01;
                let h = if split { avail } else { left };
                let mut upto: Vec<usize> = rows[r]
                    .iter()
                    .zip(&from)
                    .map(|(c, &f)| {
                        let base = c.lines.get(f).map_or(0.0, |l| if f == 0 { 0.0 } else { l.2 });
                        let n = c.lines[f..].iter().take_while(|l| l.2 + l.1.height - base <= h + 0.01).count();
                        if split { f + n } else { c.lines.len() }
                    })
                    .collect();
                if split && upto == from && self.fresh {
                    // Nothing fits even on an empty page: place one line anyway rather than loop.
                    upto.iter_mut().zip(&rows[r]).for_each(|(u, c)| *u = (*u + 1).min(c.lines.len()));
                }
                let more = split && upto.iter().zip(&rows[r]).any(|(u, c)| *u < c.lines.len());
                // The last piece only needs to be as tall as what is left in it.
                let h = if split && !more || (!split && from.iter().any(|f| *f > 0)) {
                    let piece = |(c, (f, u)): (&CellLines, (&usize, &usize))| {
                        if f >= u { 0.0 } else { c.lines[u - 1].2 + c.lines[u - 1].1.height - if *f == 0 { 0.0 } else { c.lines[*f].2 } }
                    };
                    rows[r].iter().zip(from.iter().zip(&upto)).map(piece).fold(6.0, f32::max)
                } else {
                    h
                };
                self.row(&table, id, r, &rows[r], &from, &upto, x, h, more, false);
                self.y += h;
                self.fresh = false;
                if !more {
                    break;
                }
                skipped += h;
                from = upto;
                self.new_page();
                if repeat && r >= headers {
                    self.repeat_header(&table, id, &rows, &heights, headers, x);
                }
            }
        }
    }

    fn repeat_header(&mut self, t: &Table, id: u32, rows: &[Vec<CellLines>], heights: &[f32], n: usize, x: f32) {
        for r in 0..n {
            let upto: Vec<usize> = rows[r].iter().map(|c| c.lines.len()).collect();
            self.row(t, id, r, &rows[r], &vec![0; upto.len()], &upto, x, heights[r], false, true);
            self.y += heights[r];
        }
    }

    /// Put one row, or the piece of it from line `from` up to `upto` in each cell, on the page.
    #[expect(clippy::too_many_arguments)]
    fn row(&mut self, t: &Table, id: u32, r: usize, cells: &[CellLines], from: &[usize], upto: &[usize], x: f32, h: f32, more: bool, repeat: bool) {
        let y = self.y;
        let page = self.pages.last_mut().unwrap();
        for (c, content) in cells.iter().enumerate() {
            let (cx, cw) = t.cell_x(r, c);
            let props = &t.rows[r].cells[c];
            let cell = CellRef { table: id, row: r, cell: c };
            let cx = x + cx;
            if let Some(color) = props.shade {
                page.fills.push(Fill { x: cx, y, w: cw, h, color, guide: false });
            }
            let base = if from[c] == 0 { 0.0 } else { content.lines.get(from[c]).map_or(0.0, |l| l.2) };
            if from[c] == 0 && upto[c] == content.lines.len() {
                page.fills.extend(content.fills.iter().map(|f| Fill { x: f.x + cx + CELL_PAD, y: f.y + y, ..*f }));
            }
            for (para, line, ly) in &content.lines[from[c]..upto[c]] {
                page.lines.push(Placed {
                    para: *para,
                    line: line.clone(),
                    x: cx + CELL_PAD,
                    y: y + ly - base,
                    w: cw - 2.0 * CELL_PAD,
                    cell: Some(cell),
                    repeat,
                });
            }
            if !repeat {
                let col = t.grid_col(r, c) + props.span - 1;
                page.cells.push(CellBox { cell, col, x: cx, y, w: cw, h });
            }
            let color = t.border.unwrap_or([200, 200, 200]);
            let guide = t.border.is_none();
            let mut edge = |x: f32, y: f32, w: f32, h: f32| page.fills.push(Fill { x, y, w, h, color, guide });
            let half = BORDER / 2.0;
            edge(cx - half, y - half, BORDER, h + BORDER);
            edge(cx + cw - half, y - half, BORDER, h + BORDER);
            if props.vmerge != VMerge::Continue || page_top(y, self.top) {
                edge(cx - half, y - half, cw + BORDER, BORDER);
            }
            if merge_end(t, r, c) == r || more {
                edge(cx - half, y + h - half, cw + BORDER, BORDER);
            }
        }
    }
}

fn page_top(y: f32, top: f32) -> bool {
    (y - top).abs() < 0.01
}

fn para_fills(p: &ParaProps, x: f32, y: f32, w: f32, h: f32, last: bool) -> Vec<Fill> {
    let (x, w) = (x + p.left.min(p.left + p.first), w - p.left.min(p.left + p.first) - p.right);
    let mut out = Vec::new();
    if let Some(color) = p.shade {
        out.push(Fill { x, y, w, h, color, guide: false });
    }
    if let Some(color) = p.bottom_line.filter(|_| last) {
        out.push(Fill { x, y: y + h + 1.0, w, h: 0.75, color, guide: false });
    }
    out
}

/// Last row that a cell merged downwards from `row` reaches.
fn merge_end(t: &Table, row: usize, cell: usize) -> usize {
    if t.rows[row].cells[cell].vmerge == VMerge::None {
        return row;
    }
    let g = t.grid_col(row, cell);
    let mut end = row;
    while let Some(next) = t.rows.get(end + 1) {
        let mut x = 0;
        let hit = next.cells.iter().find(|c| { x += c.span; g < x });
        if hit.is_none_or(|c| c.vmerge != VMerge::Continue) {
            break;
        }
        end += 1;
    }
    end
}

// ---------------------------------------------------------------------------
// Lines

struct Item {
    /// Glyphs with their offset from the item's left edge; fields can have several.
    glyphs: Vec<(f32, crate::fonts::Glyph, char)>,
    width: f32,
    size: f32,
    dy: f32,
    ascent: f32,
    descent: f32,
    gap: f32,
    image: Option<(u32, f32, f32)>,
}

fn measure(c: Ch, avail: f32, ctx: &mut Ctx) -> Item {
    let (a, d, g) = ctx.fonts.metrics(c.s);
    let (size, dy) = script(c.s);
    let mut it = Item { glyphs: Vec::new(), width: 0.0, size, dy, ascent: a, descent: d, gap: g, image: None };
    let mut add = |ch: char| {
        let ch = if c.s.caps { ch.to_uppercase().next().unwrap_or(ch) } else { ch };
        let gl = ctx.fonts.glyph(c.s, ch);
        let f = &ctx.fonts.faces[gl.face];
        it.ascent = it.ascent.max(f.ascent * size);
        it.descent = it.descent.max(f.descent * size);
        it.glyphs.push((it.width, gl, ch));
        it.width += gl.advance * size;
    };
    match (c.c, c.s.obj) {
        (OBJ, Some(Obj::Image { id, w, h })) => {
            let (w, h) = (w as f32 / 20.0, h as f32 / 20.0);
            // Always show the whole picture: shrink it to the column and the page.
            let k = (avail / w).min((ctx.max_h - d - g - 1.0) / h).min(1.0);
            it.image = Some((id, w * k, h * k));
            it.width = w * k;
            it.ascent = h * k;
        }
        (OBJ, Some(Obj::PageNumber)) => ctx.fields.0.to_string().chars().for_each(&mut add),
        (OBJ, Some(Obj::PageCount)) => ctx.fields.1.to_string().chars().for_each(&mut add),
        ('\t' | OBJ | PAGE_BREAK | LINE_BREAK, _) => {}
        ('\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' | '\u{FE00}'..='\u{FE0F}' | '\u{AD}', _) => {}
        ('\u{2011}', _) => add('-'),
        (ch, _) => add(ch),
    }
    it
}

fn next_tab(p: &ParaProps, x: f32, limit: f32) -> Tab {
    let own = p.tabs.iter().map(|t| Tab { pos: if t.kind == TabKind::Left { t.pos } else { t.pos.min(limit) }, ..*t });
    if let Some(t) = own.filter(|t| t.pos > x + 0.1).min_by(|a, b| a.pos.total_cmp(&b.pos)) {
        return t;
    }
    let plain = |pos| Tab { pos, kind: TabKind::Left, dots: false };
    if p.first < 0.0 && x < p.left - 0.1 {
        return plain(p.left);
    }
    plain(((x + 0.1) / DEFAULT_TAB).floor() * DEFAULT_TAB + DEFAULT_TAB)
}

fn break_lines(p: &Para, width: f32, label: &str, ctx: &mut Ctx) -> Vec<Arc<Line>> {
    let props = &p.props;
    let limit = (width - props.right).max(props.left + 12.0).max(12.0);
    let left = props.left.min(limit - 12.0);
    let first = (left + props.first).min(limit - 12.0);
    let n = p.len();
    let items: Vec<Item> = p.chars.iter().map(|c| measure(*c, limit - left.max(first), ctx)).collect();

    // Where a line may end: `can_break[i]` allows a break before character `i`.
    let text = p.text();
    let mut can_break = vec![false; n + 1];
    let mut k = 0;
    let mut bytes = text.char_indices().map(|(b, _)| b).chain([text.len()]).enumerate();
    for (at, _) in unicode_linebreak::linebreaks(&text) {
        for (i, b) in bytes.by_ref() {
            k = i;
            if b >= at {
                break;
            }
        }
        can_break[k] = true;
    }

    // The number or bullet sits in the hanging indent before the first line.
    let label_style = CharStyle { underline: false, strike: false, highlight: None, vert: Vert::Normal, ..p.end.plain() }.intern();
    let label_items: Vec<Item> = label.chars().map(|c| measure(Ch { c, s: label_style }, limit, ctx)).collect();
    let label_w: f32 = label_items.iter().map(|i| i.width).sum();
    let start_x = if label.is_empty() { first } else { next_tab(props, first + label_w, limit).pos.min(limit - 12.0) };

    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        let is_first = lines.is_empty();
        let mut x = if is_first { start_x } else { left };
        let mut xs = vec![x];
        let mut dots = Vec::new();
        let mut flush = start; // characters from here on can be stretched when justifying
        let mut brk = None;
        let mut i = start;
        let mut forced = false;
        while i < n {
            let c = p.chars[i].c;
            if i > start && can_break[i] {
                brk = Some(i);
            }
            let mut w = items[i].width;
            if c == '\t' {
                let t = next_tab(props, x, limit);
                let seg: f32 = match t.kind {
                    TabKind::Left => 0.0,
                    _ => (i + 1..n).take_while(|&j| !matches!(p.chars[j].c, '\t' | LINE_BREAK | PAGE_BREAK)).map(|j| items[j].width).sum(),
                };
                let to = if t.kind == TabKind::Center { t.pos - seg / 2.0 } else { t.pos - seg };
                w = (to - x).max(if t.kind == TabKind::Left { 0.0 } else { 3.0 });
                if t.dots {
                    dots.push((x, x + w, p.chars[i].s));
                }
                flush = i + 1;
            }
            let hangs = c.is_whitespace() && c != '\t';
            if !hangs && x + w > limit + 0.01 && i > start {
                break;
            }
            x += w;
            xs.push(x);
            i += 1;
            if c == LINE_BREAK || c == PAGE_BREAK {
                forced = true;
                break;
            }
        }
        let end = if i == n || forced { i } else { brk.unwrap_or(i) };
        xs.truncate(end - start + 1);

        let more = end < n || (forced && p.chars[end - 1].c == LINE_BREAK);
        let mut line = Line { start, end, more, page_break: forced && p.chars[end - 1].c == PAGE_BREAK, ..Default::default() };

        // Alignment. Spaces at the end of a line don't count.
        let mut solid = end;
        while solid > start && p.chars[solid - 1].c.is_whitespace() && p.chars[solid - 1].c != '\t' {
            solid -= 1;
        }
        let spare = limit - xs[solid - start];
        match props.align {
            Align::Center => xs.iter_mut().for_each(|x| *x += (spare / 2.0).max(0.0)),
            Align::Right => xs.iter_mut().for_each(|x| *x += spare.max(0.0)),
            Align::Justify if end < n && !forced && spare > 0.0 => {
                let gaps = (flush..solid).filter(|&j| p.chars[j].c == ' ').count();
                let each = spare / gaps.max(1) as f32;
                let mut add = 0.0;
                for j in flush.max(start)..end {
                    if gaps > 0 && j < solid && p.chars[j].c == ' ' {
                        add += each;
                    }
                    xs[j - start + 1] += add;
                }
            }
            _ => {}
        }

        // Height.
        let (mut a, mut d, mut g) = (0f32, 0f32, 0f32);
        let mut grow = |ia: f32, id: f32, ig: f32| {
            a = a.max(ia);
            d = d.max(id);
            g = g.max(ig);
        };
        items[start..end].iter().for_each(|it| grow(it.ascent, it.descent, it.gap));
        if start == end {
            let (x, y, z) = ctx.fonts.metrics(p.end);
            grow(x, y, z);
        }
        if is_first {
            label_items.iter().for_each(|it| grow(it.ascent, it.descent, it.gap));
        }
        let single = a + d + g;
        let has_image = items[start..end].iter().any(|i| i.image.is_some());
        (line.height, line.baseline) = match props.line {
            LineSpacing::Multiple(m) => {
                // Pictures aren't stretched by line spacing, only the text's share is.
                let extra = if has_image { 0.0 } else { single * (m.max(0.06) - 1.0) };
                (single + extra, a + extra)
            }
            LineSpacing::AtLeast(v) => (single.max(v), a + (v - single).max(0.0)),
            LineSpacing::Exact(v) if !has_image => (v.max(1.0), v - d * (v / (a + d)).min(1.0)),
            LineSpacing::Exact(_) => (single, a),
        };

        // Drawing.
        let emit = |it: &Item, x: f32, s: Style, line: &mut Line| {
            for (gx, gl, c) in &it.glyphs {
                line.glyphs.push(DrawGlyph {
                    x: x + gx,
                    dy: it.dy,
                    face: gl.face,
                    gid: gl.gid,
                    size: it.size,
                    color: s.color.unwrap_or([0; 3]),
                    fake_bold: gl.fake_bold,
                    fake_italic: gl.fake_italic,
                    c: *c,
                });
            }
        };
        if is_first && !label.is_empty() {
            // Centred and right-aligned items take their number along.
            let mut x = first + (xs[0] - start_x);
            for it in &label_items {
                emit(it, x, label_style, &mut line);
                x += it.width;
            }
        }
        for j in start..end {
            let (it, x) = (&items[j], xs[j - start]);
            emit(it, x, p.chars[j].s, &mut line);
            if let Some((id, w, h)) = it.image {
                line.images.push(DrawImage { x, y: line.baseline - h, w, h, id, off: j });
            }
        }
        for (x0, x1, s) in dots {
            let dot = measure(Ch { c: '.', s: s.plain().intern() }, limit, ctx);
            let step = (dot.width * 1.1).max(1.0);
            let mut x = (x0 / step).ceil() * step;
            while x + dot.width < x1 - 1.0 {
                emit(&dot, x, s, &mut line);
                x += step;
            }
        }
        for r in p.runs() {
            let (r0, r1) = (r.start.max(start), r.end.min(end));
            if r0 >= r1 {
                continue;
            }
            let s = p.chars[r0].s;
            let r1_solid = r1.min(solid.max(r0));
            let (x0, x1) = (xs[r0 - start], xs[r1_solid - start]);
            let color = s.color.unwrap_or([0; 3]);
            let pt = s.points();
            if x1 > x0 && s.underline {
                line.rules.push((x0, x1, pt * 0.11, (pt * 0.06).max(0.5), color));
            }
            if x1 > x0 && s.strike {
                line.rules.push((x0, x1, -pt * 0.25, (pt * 0.05).max(0.5), color));
            }
            if let Some(h) = s.highlight {
                line.marks.push((xs[r0 - start], xs[r1 - start].min(limit.max(x1)), h));
            }
            if let Some(l) = &s.link {
                line.links.push((x0, x1, l.clone()));
            }
        }
        line.xs = xs;
        lines.push(Arc::new(line));
        start = end;
        if start >= n {
            // A line break at the very end opens one more, empty line.
            if forced && p.chars[n - 1].c == LINE_BREAK {
                let (a, d, g) = ctx.fonts.metrics(p.end);
                lines.push(Arc::new(Line { start: n, end: n, xs: vec![left], height: a + d + g, baseline: a, ..Default::default() }));
            }
            return lines;
        }
    }
}

// ---------------------------------------------------------------------------
// Finding things on the page

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

impl Layout {
    /// Page a body paragraph starts on.
    pub fn page_of(&self, para: usize) -> usize {
        self.starts.get(para).copied().filter(|p| *p != usize::MAX).unwrap_or(0)
    }

    /// The placed line that shows a position, and its page. `page` says which copy of the header to use.
    pub fn find(&self, part: Part, p: Pos, page: usize) -> Option<(usize, &Placed)> {
        let page = page.min(self.pages.len().checked_sub(1)?);
        let pages = if part == Part::Body { self.page_of(p.para)..self.pages.len() } else { page..page + 1 };
        let mut best = None;
        for i in pages {
            for l in &self.pages[i].part(part).lines {
                if l.para == p.para && !l.repeat {
                    if l.line.start <= p.off {
                        best = Some((i, l));
                    }
                    if p.off < l.line.end {
                        return best;
                    }
                } else if part == Part::Body && l.para > p.para && l.cell.is_none() && !l.repeat && best.is_some() {
                    return best;
                }
            }
        }
        best
    }

    pub fn caret(&self, part: Part, p: Pos, page: usize) -> Option<Caret> {
        let (page, l) = self.find(part, p, page)?;
        let x = l.x + l.line.xs[(p.off - l.line.start).min(l.line.xs.len() - 1)];
        Some(Caret { page, x, y: l.y, h: l.line.height })
    }

    /// The position nearest to a point on a page.
    pub fn hit(&self, part: Part, page: usize, x: f32, y: f32) -> Option<Pos> {
        let c = self.pages.get(page)?.part(part);
        let inside = c.cells.iter().find(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h).map(|b| b.cell);
        let near = |l: &&Placed| {
            let dy = (l.y - y).max(y - l.y - l.line.height).max(0.0);
            let dx = (l.x - x).max(x - l.x - l.w).max(0.0);
            dy * 4.0 + dx
        };
        let mut lines: Vec<&Placed> = c.lines.iter().filter(|l| !l.repeat).collect();
        if inside.is_some() && lines.iter().any(|l| l.cell == inside) {
            lines.retain(|l| l.cell == inside);
        }
        let l = lines.into_iter().min_by(|a, b| near(a).total_cmp(&near(b)))?;
        Some(pos(l.para, off_at(l, x)))
    }

    /// One line up or down from `p`, staying as close as possible to `x`.
    pub fn vertical(&self, part: Part, p: Pos, page: usize, x: f32, down: bool) -> Option<Pos> {
        let (page, cur) = self.find(part, p, page)?;
        let content = self.pages[page].part(part);
        let mid = cur.y + cur.line.height / 2.0;
        let ahead = |l: &&Placed| {
            let m = l.y + l.line.height / 2.0;
            !l.repeat && if down { l.y >= cur.y + cur.line.height - 0.5 && m > mid } else { l.y + l.line.height <= cur.y + 0.5 && m < mid }
        };
        let score = |l: &&Placed| {
            let dx = (l.x - x).max(x - l.x - l.w).max(0.0);
            (l.y - cur.y).abs() + dx * 10.0
        };
        let all: Vec<&Placed> = content.lines.iter().filter(ahead).collect();
        let same: Vec<&Placed> = all.iter().filter(|l| l.cell == cur.cell && cur.cell.is_some()).copied().collect();
        let pool = if same.is_empty() { all } else { same };
        let mut target = pool.into_iter().min_by(|a, b| score(a).total_cmp(&score(b)));
        if target.is_none() && part == Part::Body {
            let next = if down { page + 1 } else { page.checked_sub(1)? };
            let lines = self.pages.get(next)?.body.lines.iter().filter(|l| !l.repeat);
            let edge = |l: &&Placed| (if down { l.y } else { -l.y }) + (l.x - x).max(x - l.x - l.w).max(0.0) * 10.0;
            target = lines.min_by(|a, b| edge(a).total_cmp(&edge(b)));
        }
        target.map(|l| pos(l.para, off_at(l, x)))
    }

    /// Start or end of the line a position is on.
    pub fn line_edge(&self, part: Part, p: Pos, page: usize, end: bool) -> Pos {
        let Some((_, l)) = self.find(part, p, page) else { return p };
        pos(p.para, if end { off_at(l, f32::INFINITY) } else { l.line.start })
    }
}

fn off_at(l: &Placed, x: f32) -> usize {
    let line = &l.line;
    let x = x - l.x;
    let i = line.xs.partition_point(|v| *v < x);
    let i = match i {
        0 => 0,
        _ if i >= line.xs.len() => line.xs.len() - 1,
        _ if x - line.xs[i - 1] < line.xs[i] - x => i - 1,
        _ => i,
    };
    // The end of a wrapped line would show at the start of the next one, so stop just before it.
    let off = line.start + i;
    if off == line.end && line.more && line.end > line.start { off - 1 } else { off }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Editor, TableOp};

    fn run(e: &Editor) -> Layout {
        thread_local!(static F: std::cell::RefCell<Fonts> = std::cell::RefCell::new(Fonts::load()));
        F.with(|f| layout(&e.doc, &mut f.borrow_mut(), &mut Cache::default()))
    }

    fn words(n: usize) -> String {
        "lorem ipsum dolor sit amet ".repeat(n / 5)
    }

    fn check_inside(l: &Layout) {
        for p in &l.pages {
            for line in &p.body.lines {
                assert!(line.y >= l.top - 0.1 && line.y + line.line.height <= l.bottom + 0.1, "{} {}", line.y, line.line.height);
                for g in &line.line.glyphs {
                    assert!(g.x >= -0.1 && (g.c == ' ' || g.x <= line.w), "{}", g.x);
                }
            }
        }
    }

    /// Every character of the body is on some page exactly once.
    fn check_complete(e: &Editor, l: &Layout) {
        let mut seen: Vec<usize> = vec![0; e.doc.body.paras.len()];
        for line in l.pages.iter().flat_map(|p| &p.body.lines).filter(|l| !l.repeat) {
            assert_eq!(seen[line.para], line.line.start);
            seen[line.para] = line.line.end;
        }
        for (p, n) in e.doc.body.paras.iter().zip(seen) {
            assert_eq!(p.len(), n);
        }
    }

    #[test]
    fn long_text_fills_pages_inside_the_margins() {
        let mut e = Editor::new(Doc::default());
        for align in [Align::Left, Align::Justify, Align::Center, Align::Right] {
            e.format_paras(|p| p.align = align);
            e.type_text(&words(900));
            e.type_text("\n");
        }
        let l = run(&e);
        assert!(l.pages.len() > 3);
        check_inside(&l);
        check_complete(&e, &l);
    }

    #[test]
    fn a_word_wider_than_the_page_is_broken() {
        let mut e = Editor::new(Doc::default());
        e.type_text(&"x".repeat(500));
        let l = run(&e);
        assert!(l.pages[0].body.lines.len() > 3);
        check_inside(&l);
    }

    #[test]
    fn page_break_starts_a_new_page() {
        let mut e = Editor::new(Doc::default());
        e.type_text("one");
        e.page_break();
        e.type_text("two");
        let l = run(&e);
        assert_eq!(l.pages.len(), 2);
        assert_eq!(l.caret(Part::Body, pos(1, 0), 0).unwrap().page, 1);
        assert_eq!(l.caret(Part::Body, pos(0, 0), 0).unwrap().page, 0);
    }

    #[test]
    fn heading_stays_with_its_text() {
        for lines in 30..60 {
            let mut e = Editor::new(Doc::default());
            e.type_text(&"line\n".repeat(lines));
            e.type_text("Heading");
            e.set_style("Heading1");
            e.enter();
            e.type_text(&words(60));
            let l = run(&e);
            assert_eq!(l.page_of(lines), l.page_of(lines + 1), "{lines}");
        }
    }

    #[test]
    fn tall_rows_split_and_keep_everything() {
        let mut e = Editor::new(Doc::default());
        e.insert_table(3, 2, 451.0);
        e.tab(false);
        e.type_text(&words(1500));
        e.type_text("\n");
        e.type_text(&words(500));
        let l = run(&e);
        assert!(l.pages.len() > 3);
        check_inside(&l);
        check_complete(&e, &l);
        // Cells stay within the paper too.
        for b in l.pages.iter().flat_map(|p| &p.body.cells) {
            assert!(b.y + b.h <= l.bottom + 0.1);
        }
    }

    #[test]
    fn table_header_repeats() {
        let mut e = Editor::new(Doc::default());
        e.insert_table(80, 2, 451.0);
        e.type_text("Name");
        let t = Arc::make_mut(e.doc.body.tables.get_mut(&1).unwrap());
        t.rows[0].header = true;
        let l = run(&e);
        assert!(l.pages.len() > 1);
        assert!(l.pages[1].body.lines[0].repeat && !l.pages[0].body.lines[0].repeat);
        check_inside(&l);
        check_complete(&e, &l);
        e.go(pos(0, 0), false);
        e.table_op(TableOp::DeleteRow);
        check_complete(&e, &run(&e));
    }

    #[test]
    fn huge_picture_is_shrunk_to_fit() {
        let mut e = Editor::new(Doc::default());
        let img = ImageData::from_rgba(4, 9, vec![9; 144]).unwrap();
        e.insert_image(img, (400.0, 600.0));
        e.resize_image(pos(0, 0), 3000.0, 5000.0);
        let l = run(&e);
        assert_eq!(l.pages.len(), 1);
        check_inside(&l);
        let im = l.pages[0].body.lines[0].line.images[0];
        assert!(im.w <= 452.0 && im.h <= 698.0 && (im.h / im.w - 5.0 / 3.0).abs() < 0.01);
    }

    #[test]
    fn numbering_counts_and_nests() {
        let mut e = Editor::new(Doc::default());
        e.type_text("a\nb\nc\nd");
        e.select_all();
        e.toggle_list(false);
        e.go(pos(1, 0), false);
        e.indent(1);
        e.go(pos(2, 0), false);
        e.indent(1);
        assert_eq!(labels(&e.doc, &e.doc.body), ["1.", "a.", "b.", "2."]);
        e.go(pos(3, 0), false);
        e.restart_list();
        assert_eq!(labels(&e.doc, &e.doc.body)[3], "1.");
        assert_eq!(format_number(NumFmt::LowerRoman, 14), "xiv");
        assert_eq!(format_number(NumFmt::UpperLetter, 28), "BB");
    }

    #[test]
    fn clicking_where_the_caret_is_gives_the_same_place() {
        let mut e = Editor::new(Doc::default());
        e.type_text(&words(120));
        e.insert_table(2, 2, 451.0);
        e.type_text("cell one");
        let l = run(&e);
        for (i, p) in e.doc.body.paras.iter().enumerate() {
            for off in 0..=p.len() {
                let c = l.caret(Part::Body, pos(i, off), 0).unwrap();
                assert_eq!(l.hit(Part::Body, c.page, c.x, c.y + c.h / 2.0), Some(pos(i, off)));
            }
        }
    }

    #[test]
    fn arrow_down_reaches_the_end_and_up_comes_back() {
        let mut e = Editor::new(Doc::default());
        e.type_text(&words(1200));
        e.enter();
        e.insert_table(2, 2, 451.0);
        e.go(e.doc_end(), false);
        e.type_text("end");
        let l = run(&e);
        let mut p = pos(0, 0);
        let mut steps = 0;
        while let Some(next) = l.vertical(Part::Body, p, 0, 80.0, true) {
            assert!(next > p);
            p = next;
            steps += 1;
            assert!(steps < 500);
        }
        assert_eq!(p.para, e.doc.body.paras.len() - 1);
        while let Some(next) = l.vertical(Part::Body, p, 0, 80.0, false) {
            assert!(next < p);
            p = next;
        }
        assert!(p.para == 0 && p.off < 20);
    }

    #[test]
    fn page_numbers_differ_per_page() {
        let mut e = Editor::new(Doc::default());
        e.type_text("a");
        e.page_break();
        e.add_page_numbers(Part::Footer);
        let l = run(&e);
        let text = |i: usize| l.pages[i].footer.lines[0].line.glyphs.iter().map(|g| g.c).collect::<String>();
        assert_eq!(text(0), "Page 1 of 2");
        assert_eq!(text(1), "Page 2 of 2");
        assert!(l.pages[0].footer.lines[0].y > l.bottom);
    }

    #[test]
    fn big_documents_stay_quick() {
        let mut e = Editor::new(Doc::default());
        for _ in 0..1500 {
            e.type_text(&words(80));
            e.type_text("\n");
        }
        let (mut f, mut c) = (Fonts::load(), Cache::default());
        let t = std::time::Instant::now();
        let pages = layout(&e.doc, &mut f, &mut c).pages.len();
        let full = t.elapsed();
        e.type_text("x");
        let t = std::time::Instant::now();
        layout(&e.doc, &mut f, &mut c);
        eprintln!("{pages} pages: first {full:?}, after one key {:?}", t.elapsed());
    }
}
