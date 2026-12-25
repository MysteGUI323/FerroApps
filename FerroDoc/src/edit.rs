//! Everything that changes a document: typing, formatting, lists, tables, clipboard, find, undo.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use unicode_segmentation::UnicodeSegmentation;

use crate::model::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub para: usize,
    pub off: usize,
}

pub const fn pos(para: usize, off: usize) -> Pos {
    Pos { para, off }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sel {
    pub anchor: Pos,
    pub head: Pos,
}

impl Sel {
    pub fn at(p: Pos) -> Self {
        Self { anchor: p, head: p }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self) -> (Pos, Pos) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }
}

/// Copied content with its formatting.
#[derive(Clone, Debug, Default)]
pub struct Fragment {
    pub paras: Vec<Para>,
    pub tables: BTreeMap<u32, Arc<Table>>,
    pub images: BTreeMap<u32, Arc<ImageData>>,
    pub lists: BTreeMap<u32, Arc<ListDef>>,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Type,
    Delete,
    Other,
}

struct Snapshot {
    doc: Doc,
    part: Part,
    sel: Sel,
    revision: u64,
}

const UNDO_LIMIT: usize = 500;
const TYPING_PAUSE: Duration = Duration::from_millis(1500);

pub struct Editor {
    pub doc: Doc,
    pub part: Part,
    pub sel: Sel,
    /// Formatting picked with nothing selected; the next typed text uses it.
    typing: Option<Style>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last: Option<(Kind, Instant, Pos)>,
    /// Identifies the document's current content; undoing brings the old number back.
    pub revision: u64,
    next_revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TableOp {
    RowAbove,
    RowBelow,
    ColLeft,
    ColRight,
    DeleteRow,
    DeleteCol,
    DeleteTable,
}

impl Editor {
    pub fn new(doc: Doc) -> Self {
        Self {
            doc,
            part: Part::Body,
            sel: Sel::default(),
            typing: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last: None,
            revision: 0,
            next_revision: 1,
        }
    }

    pub fn story(&self) -> &Story {
        self.doc.story(self.part)
    }

    fn story_mut(&mut self) -> &mut Story {
        self.doc.story_mut(self.part)
    }

    pub fn para(&self, i: usize) -> &Para {
        &self.story().paras[i]
    }

    fn para_mut(&mut self, i: usize) -> &mut Para {
        Arc::make_mut(&mut self.story_mut().paras[i])
    }

    // -- undo ---------------------------------------------------------------

    fn begin(&mut self, kind: Kind) {
        let joined = kind != Kind::Other
            && self.last.is_some_and(|(k, t, p)| k == kind && t.elapsed() < TYPING_PAUSE && p == self.sel.head)
            && self.sel.is_empty();
        if !joined {
            self.undo.push(self.snapshot());
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.revision = self.next_revision;
        self.next_revision += 1;
    }

    fn end(&mut self, kind: Kind) {
        let (end, props) = (self.doc.styles[0].chars.clone().intern(), self.doc.styles[0].para.clone());
        self.story_mut().tidy(end, &props);
        self.sel = Sel { anchor: self.clamp(self.sel.anchor), head: self.clamp(self.sel.head) };
        self.last = Some((kind, Instant::now(), self.sel.head));
    }

    fn change(&mut self, f: impl FnOnce(&mut Self)) {
        self.begin(Kind::Other);
        f(self);
        self.typing = None;
        self.end(Kind::Other);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { doc: self.doc.clone(), part: self.part, sel: self.sel, revision: self.revision }
    }

    fn restore(&mut self, s: Snapshot) {
        self.doc = s.doc;
        self.part = s.part;
        self.sel = s.sel;
        self.revision = s.revision;
        self.typing = None;
        self.last = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(s);
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(s);
        }
    }

    // -- positions ----------------------------------------------------------

    pub fn clamp(&self, p: Pos) -> Pos {
        let para = p.para.min(self.story().paras.len() - 1);
        pos(para, if p.para > para { self.para(para).len() } else { p.off.min(self.para(para).len()) })
    }

    pub fn doc_end(&self) -> Pos {
        let last = self.story().paras.len() - 1;
        pos(last, self.para(last).len())
    }

    /// Move the caret; `extend` keeps the other end of the selection where it is.
    pub fn go(&mut self, p: Pos, extend: bool) {
        let p = self.clamp(p);
        self.sel = if extend { Sel { anchor: self.sel.anchor, head: p } } else { Sel::at(p) };
        self.typing = None;
        self.last = None;
    }

    pub fn select(&mut self, a: Pos, b: Pos) {
        self.go(a, false);
        self.go(b, true);
    }

    pub fn select_all(&mut self) {
        self.select(Pos::default(), self.doc_end());
    }

    pub fn set_part(&mut self, part: Part) {
        if part != self.part {
            self.part = part;
            self.go(Pos::default(), false);
        }
    }

    pub fn left_of(&self, p: Pos, word: bool) -> Pos {
        if p.off == 0 {
            return if p.para == 0 { p } else { pos(p.para - 1, self.para(p.para - 1).len()) };
        }
        let para = self.para(p.para);
        if word {
            return pos(p.para, word_left(&para.chars, p.off));
        }
        pos(p.para, grapheme_left(&para.chars, p.off))
    }

    pub fn right_of(&self, p: Pos, word: bool) -> Pos {
        let para = self.para(p.para);
        if p.off >= para.len() {
            return if p.para + 1 < self.story().paras.len() { pos(p.para + 1, 0) } else { p };
        }
        pos(p.para, if word { word_right(&para.chars, p.off) } else { grapheme_right(&para.chars, p.off) })
    }

    /// The word at a position, for double-click.
    pub fn word_at(&self, p: Pos) -> (Pos, Pos) {
        let chars = &self.para(p.para).chars;
        if chars.is_empty() {
            return (p, p);
        }
        let i = p.off.min(chars.len() - 1);
        let k = class(chars[i].c);
        let a = (0..i).rev().find(|&j| class(chars[j].c) != k).map_or(0, |j| j + 1);
        let b = (i..chars.len()).find(|&j| class(chars[j].c) != k).unwrap_or(chars.len());
        (pos(p.para, a), pos(p.para, b))
    }

    /// Paragraphs the selection touches.
    pub fn selected_paras(&self) -> Range<usize> {
        let (a, b) = self.sel.range();
        // A selection that stops right before a paragraph's first letter doesn't include it.
        let end = if b.para > a.para && b.off == 0 && !self.para(b.para).is_empty() { b.para } else { b.para + 1 };
        a.para..end
    }

    /// Character ranges, per paragraph, between two positions.
    fn spans(&self, a: Pos, b: Pos) -> Vec<(usize, Range<usize>)> {
        (a.para..=b.para)
            .map(|i| {
                let lo = if i == a.para { a.off } else { 0 };
                let hi = if i == b.para { b.off } else { self.para(i).len() };
                (i, lo..hi)
            })
            .collect()
    }

    /// Style new text gets, and the one the toolbar shows.
    pub fn current_style(&self) -> Style {
        if let Some(s) = self.typing {
            return s;
        }
        let (a, b) = self.sel.range();
        if a == b {
            return self.para(a.para).style_at(a.off);
        }
        self.spans(a, b).into_iter().find(|(_, r)| !r.is_empty()).map_or(self.para(a.para).end, |(i, r)| self.para(i).chars[r.start].s)
    }

    /// Whether everything selected has some formatting; decides if Bold turns on or off.
    pub fn all_chars(&self, f: impl Fn(&CharStyle) -> bool) -> bool {
        if self.sel.is_empty() {
            return f(self.current_style());
        }
        let (a, b) = self.sel.range();
        let mut chars = self.spans(a, b).into_iter().flat_map(|(i, r)| &self.para(i).chars[r]).peekable();
        if chars.peek().is_none() {
            return f(self.para(a.para).end);
        }
        chars.all(|c| f(c.s))
    }

    // -- typing and deleting ------------------------------------------------

    pub fn type_text(&mut self, text: &str) {
        let text: String = clean(text);
        if text.is_empty() {
            return;
        }
        let kind = if self.sel.is_empty() && !text.contains('\n') { Kind::Type } else { Kind::Other };
        self.begin(kind);
        let mut style = self.current_style();
        if style.obj.is_some() {
            style = CharStyle { obj: None, ..style.clone() }.intern();
        }
        // Typing after a link doesn't extend it, typing inside it does.
        if let Some(link) = &style.link {
            let h = self.sel.range().1;
            let inside = self.para(h.para).chars.get(h.off).is_some_and(|c| c.s.link.as_ref() == Some(link));
            if !inside || h.off == 0 {
                style = style.plain().intern();
            }
        }
        self.delete_selection();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.split();
            }
            let at = self.sel.head;
            let new = line.chars().map(|c| Ch { c, s: style });
            self.para_mut(at.para).chars.splice(at.off..at.off, new);
            self.sel = Sel::at(pos(at.para, at.off + line.chars().count()));
        }
        if self.para(self.sel.head.para).len() == text.chars().count() {
            self.para_mut(self.sel.head.para).end = style;
        }
        self.typing = None;
        self.end(kind);
    }

    fn insert_char(&mut self, c: char, s: Style) {
        self.delete_selection();
        let at = self.sel.head;
        self.para_mut(at.para).chars.insert(at.off, Ch { c, s });
        self.sel = Sel::at(pos(at.para, at.off + 1));
    }

    fn plain_style(&self) -> Style {
        self.current_style().plain().intern()
    }

    pub fn enter(&mut self) {
        let h = self.sel.head;
        let p = self.para(h.para);
        // Enter on an empty list item ends the list.
        if self.sel.is_empty() && p.is_empty() && p.props.list.is_some() {
            return self.clear_list();
        }
        // Enter at the very start of a table that opens the document makes room above it.
        let first_cell = p.props.cell.is_some_and(|c| c.row == 0 && c.cell == 0);
        if self.sel.is_empty() && h == Pos::default() && first_cell {
            return self.change(|e| {
                let n = &e.doc.styles[0];
                let new = Para::new(n.para.clone(), n.chars.clone().intern());
                e.story_mut().paras.insert(0, Arc::new(new));
                e.sel = Sel::default();
            });
        }
        let keep = self.typing;
        self.change(|e| {
            e.delete_selection();
            e.split();
        });
        self.typing = keep;
    }

    /// Split the paragraph at the caret.
    fn split(&mut self) {
        let at = self.sel.head;
        let style = self.para(at.para).style_at(at.off);
        let normal = self.doc.style("Normal").clone();
        let p = self.para_mut(at.para);
        let tail = p.chars.split_off(at.off);
        let mut next = Para { chars: tail, props: p.props.clone(), end: p.end };
        next.props.page_break_before = false;
        next.props.bottom_line = None;
        if next.is_empty() {
            let heading = &*p.props.style != "Normal" && p.props.keep_next || matches!(&*p.props.style, "Title" | "Subtitle");
            if heading && !p.is_empty() {
                // After a heading comes ordinary text.
                next.props = ParaProps { cell: p.props.cell, ..normal.para };
                next.end = normal.chars.intern();
            } else {
                next.end = style.plain().intern();
            }
        }
        self.story_mut().paras.insert(at.para + 1, Arc::new(next));
        self.sel = Sel::at(pos(at.para + 1, 0));
    }

    pub fn delete_selection(&mut self) {
        let (a, b) = self.sel.range();
        if a != b {
            let p = self.delete_range(a, b);
            self.sel = Sel::at(p);
        }
    }

    /// Delete text between two positions. Tables fully inside a larger selection go with it;
    /// otherwise cells are emptied and the table keeps its shape.
    fn delete_range(&mut self, a: Pos, b: Pos) -> Pos {
        let spans = self.spans(a, b);
        let last_props = self.para(b.para).props.clone();
        let mut gone = vec![false; self.story().paras.len()];
        for &(i, _) in &spans {
            let Some(t) = self.story().table_range(i) else { continue };
            let whole = a <= pos(t.start, 0) && b >= pos(t.end - 1, self.para(t.end - 1).len());
            let beyond = a.para < t.start || b.para >= t.end;
            gone[i] = whole && beyond;
        }
        for (i, r) in &spans {
            if !r.is_empty() {
                self.para_mut(*i).chars.drain(r.clone());
            }
        }
        for i in (a.para + 1..=b.para).rev() {
            if gone[i] {
                self.story_mut().paras.remove(i);
                continue;
            }
            // The previous paragraph that survives, if the two can be joined.
            let prev = (a.para..i).rev().find(|&j| !gone[j]);
            if let Some(j) = prev
                && self.para(j).props.cell == self.para(i).props.cell
                && (j..i).skip(1).all(|k| gone[k])
            {
                let next = self.story_mut().paras.remove(i);
                self.para_mut(j).chars.extend_from_slice(&next.chars);
                if self.para(j).is_empty() {
                    self.para_mut(j).end = next.end;
                }
            }
        }
        if gone[a.para] {
            self.story_mut().paras.remove(a.para);
        } else if a.off == 0 && a.para != b.para && self.para(a.para).props.cell == last_props.cell && !self.para(a.para).is_empty() {
            self.para_mut(a.para).props = last_props;
        }
        a
    }

    pub fn backspace(&mut self, word: bool) {
        if !self.sel.is_empty() {
            return self.change(Self::delete_selection);
        }
        let h = self.sel.head;
        if h.off == 0 {
            let p = self.para(h.para);
            if p.props.list.is_some() {
                return self.clear_list();
            }
            if p.props.first != 0.0 || p.props.left != 0.0 {
                return self.change(|e| {
                    let p = e.para_mut(h.para);
                    (p.props.first, p.props.left) = (0.0, 0.0);
                });
            }
            if h.para == 0 {
                return;
            }
            let prev = pos(h.para - 1, self.para(h.para - 1).len());
            if self.para(h.para - 1).props.cell != p.props.cell {
                // Next to a table: drop an empty line, then step into the table.
                let removable = p.is_empty() && self.story().cell_range(h.para).len() == 1 && p.props.cell.is_none();
                if removable && h.para + 1 < self.story().paras.len() {
                    self.change(|e| {
                        e.story_mut().paras.remove(h.para);
                        e.sel = Sel::at(prev);
                    });
                } else if self.story().cell_range(h.para).start != h.para || p.props.cell.is_none() {
                    self.go(prev, false);
                }
                return;
            }
            return self.change(|e| {
                // An empty paragraph above simply goes; this one keeps its look.
                if e.para(prev.para).is_empty() {
                    e.story_mut().paras.remove(prev.para);
                } else {
                    e.delete_range(prev, h);
                }
                e.sel = Sel::at(prev);
            });
        }
        let from = self.left_of(h, word);
        self.delete_step(from, h);
    }

    pub fn delete_forward(&mut self, word: bool) {
        if !self.sel.is_empty() {
            return self.change(Self::delete_selection);
        }
        let h = self.sel.head;
        let to = self.right_of(h, word);
        if to == h || (to.para != h.para && self.para(to.para).props.cell != self.para(h.para).props.cell) {
            return;
        }
        self.delete_step(h, to);
    }

    fn delete_step(&mut self, a: Pos, b: Pos) {
        self.begin(Kind::Delete);
        let style = self.para(a.para).style_at(a.off + 1);
        self.delete_range(a, b);
        if self.para(a.para).is_empty() {
            self.para_mut(a.para).end = style.plain().intern();
        }
        self.sel = Sel::at(a);
        self.end(Kind::Delete);
    }

    // -- formatting ---------------------------------------------------------

    pub fn format(&mut self, f: impl Fn(&mut CharStyle)) {
        let apply = |s: Style| {
            let mut n = s.clone();
            f(&mut n);
            n.intern()
        };
        if self.sel.is_empty() {
            let h = self.sel.head;
            let s = apply(self.current_style());
            if self.para(h.para).is_empty() {
                self.change(|e| e.para_mut(h.para).end = s);
            }
            self.typing = Some(s);
            return;
        }
        let (a, b) = self.sel.range();
        self.change(|e| {
            for (i, r) in e.spans(a, b) {
                let whole = r.end == e.para(i).len();
                let p = e.para_mut(i);
                restyle(&mut p.chars[r], &apply);
                if whole {
                    p.end = apply(p.end);
                }
            }
        });
    }

    pub fn clear_formatting(&mut self) {
        let range = self.selected_paras();
        let (a, b) = self.sel.range();
        self.change(|e| {
            for (i, r) in e.spans(a, b) {
                if !range.contains(&i) {
                    continue;
                }
                let base = e.doc.style(&e.para(i).props.style).chars.clone();
                let r = if a == b { 0..e.para(i).len() } else { r };
                restyle(&mut e.para_mut(i).chars[r], &|s| CharStyle { link: s.link.clone(), obj: s.obj, ..base.clone() }.intern());
            }
        });
    }

    pub fn format_paras(&mut self, f: impl Fn(&mut ParaProps)) {
        let range = self.selected_paras();
        self.change(|e| range.for_each(|i| f(&mut e.para_mut(i).props)));
    }

    /// Give the selected paragraphs a named style. Words that were formatted by hand keep that.
    pub fn set_style(&mut self, id: &str) {
        let new = self.doc.style(id).clone();
        let range = self.selected_paras();
        self.change(|e| {
            for i in range {
                let old = e.doc.style(&e.para(i).props.style).chars.clone();
                let p = e.para_mut(i);
                let keep = ParaProps {
                    cell: p.props.cell,
                    list: p.props.list,
                    page_break_before: p.props.page_break_before,
                    align: p.props.align,
                    ..new.para.clone()
                };
                let (left, first) = (p.props.left, p.props.first);
                p.props = keep;
                if p.props.list.is_some() {
                    (p.props.left, p.props.first) = (left, first);
                }
                // If most of the text shares some formatting, that isn't emphasis: restyle fully.
                let full = |s: Style| {
                    let (o, n) = (&old, &new.chars);
                    CharStyle {
                        font: if s.font == o.font { n.font.clone() } else { s.font.clone() },
                        size: if s.size == o.size { n.size } else { s.size },
                        bold: if s.bold == o.bold { n.bold } else { s.bold },
                        italic: if s.italic == o.italic { n.italic } else { s.italic },
                        color: if s.color == o.color { n.color } else { s.color },
                        ..s.clone()
                    }
                    .intern()
                };
                restyle(&mut p.chars, &full);
                p.end = full(p.end);
            }
        });
    }

    pub fn set_link(&mut self, url: &str) {
        let link: Option<Arc<str>> = (!url.is_empty()).then(|| url.into());
        let set = |s: &mut CharStyle| {
            if link.is_some() {
                (s.color, s.underline) = (Some([0x05, 0x63, 0xC1]), true);
            } else if s.link.is_some() {
                (s.color, s.underline) = (None, false);
            }
            s.link = link.clone();
        };
        if self.sel.is_empty() {
            // Inside a link: change that whole link. Elsewhere: insert the address itself.
            if let Some((a, b)) = self.link_at(self.sel.head) {
                self.select(a, b);
            } else if !url.is_empty() {
                let mut style = self.plain_style().clone();
                set(&mut style);
                let style = style.intern();
                self.change(|e| url.chars().filter(|c| !c.is_control()).for_each(|c| e.insert_char(c, style)));
                return;
            }
        }
        self.format(set);
    }

    /// The extent of the link around a position.
    pub fn link_at(&self, p: Pos) -> Option<(Pos, Pos)> {
        let chars = &self.para(p.para).chars;
        let i = if chars.get(p.off).is_some_and(|c| c.s.link.is_some()) { p.off } else { p.off.checked_sub(1)? };
        let link = chars.get(i)?.s.link.clone()?;
        let same = |j: usize| chars[j].s.link.as_ref() == Some(&link);
        let a = (0..i).rev().find(|&j| !same(j)).map_or(0, |j| j + 1);
        let b = (i..chars.len()).find(|&j| !same(j)).unwrap_or(chars.len());
        Some((pos(p.para, a), pos(p.para, b)))
    }

    // -- lists --------------------------------------------------------------

    /// `Some(true)` for bullets, `Some(false)` for numbers.
    pub fn list_kind(&self) -> Option<bool> {
        let (id, level) = self.para(self.sel.head.para).props.list?;
        Some(self.doc.lists.get(&id)?.levels.get(level as usize)?.fmt == NumFmt::Bullet)
    }

    pub fn toggle_list(&mut self, bullets: bool) {
        if self.list_kind() == Some(bullets) {
            return self.clear_list();
        }
        let range = self.selected_paras();
        self.change(|e| {
            // Carry on with the list right above if it is the same kind.
            let above = range.start.checked_sub(1).and_then(|i| e.para(i).props.list).map(|l| l.0);
            let id = above.filter(|id| e.doc.lists.get(id).is_some_and(|l| l.is_bullet() == bullets)).unwrap_or_else(|| {
                e.doc.add_list(Arc::new(if bullets { ListDef::bullets() } else { ListDef::numbers() }))
            });
            for i in range {
                let level = e.para(i).props.list.map_or(0, |l| l.1);
                e.set_list(i, id, level);
                e.para_mut(i).props.contextual = true;
            }
        });
    }

    fn set_list(&mut self, i: usize, id: u32, level: u8) {
        let Some(def) = self.doc.lists.get(&id) else { return };
        let l = &def.levels[(level as usize).min(def.levels.len() - 1)];
        let (left, first) = (l.left, -l.hanging);
        let p = &mut self.para_mut(i).props;
        p.list = Some((id, level));
        (p.left, p.first) = (left, first);
    }

    fn clear_list(&mut self) {
        self.format_paras(|p| {
            if p.list.take().is_some() {
                (p.left, p.first, p.contextual) = (0.0, 0.0, false);
            }
        });
    }

    /// Start numbering again from the first number at the caret.
    pub fn restart_list(&mut self) {
        let at = self.sel.head.para;
        let Some((id, _)) = self.para(at).props.list else { return };
        let Some(def) = self.doc.lists.get(&id).cloned() else { return };
        self.change(|e| {
            let new = e.doc.add_list(def);
            for i in at..e.story().paras.len() {
                if let Some((old, level)) = e.para(i).props.list
                    && old == id
                {
                    e.para_mut(i).props.list = Some((new, level));
                }
            }
        });
    }

    /// Indent or outdent: list items change level, other paragraphs move by half an inch.
    pub fn indent(&mut self, by: i32) {
        let range = self.selected_paras();
        self.change(|e| {
            for i in range {
                match e.para(i).props.list {
                    Some((id, level)) => e.set_list(i, id, (level as i32 + by).clamp(0, 8) as u8),
                    None => {
                        let p = &mut e.para_mut(i).props;
                        p.left = (p.left + 36.0 * by as f32).clamp(0.0, 360.0);
                    }
                }
            }
        });
    }

    /// Tab: next cell in a table, list level at the start of an item, otherwise a tab character.
    pub fn tab(&mut self, back: bool) {
        let h = self.sel.head;
        if self.para(h.para).props.cell.is_some() {
            return self.next_cell(back);
        }
        let multi = self.selected_paras().len() > 1;
        if multi || back || (h.off == 0 && self.para(h.para).props.list.is_some()) {
            return self.indent(if back { -1 } else { 1 });
        }
        self.type_text("\t");
    }

    // -- objects ------------------------------------------------------------

    pub fn page_break(&mut self) {
        if self.part != Part::Body || self.touches_table() {
            return;
        }
        let s = self.plain_style();
        self.change(|e| {
            e.insert_char(PAGE_BREAK, s);
            e.split();
        });
    }

    pub fn line_break(&mut self) {
        let s = self.plain_style();
        self.change(|e| e.insert_char(LINE_BREAK, s));
    }

    pub fn insert_field(&mut self, obj: Obj) {
        let s = CharStyle { obj: Some(obj), ..self.plain_style().clone() }.intern();
        self.change(|e| e.insert_char(OBJ, s));
    }

    /// Insert a picture at its natural size, shrunk to fit `max` points if needed.
    pub fn insert_image(&mut self, img: ImageData, max: (f32, f32)) {
        let (w, h) = (img.px.0 as f32 * 0.75, img.px.1 as f32 * 0.75);
        let k = (max.0 / w).min(max.1 / h).min(1.0);
        let size = |v: f32| (v * k * 20.0).round().max(20.0) as u32;
        let style = self.plain_style().clone();
        self.change(|e| {
            let id = e.doc.add_image(Arc::new(img));
            let obj = Some(Obj::Image { id, w: size(w), h: size(h) });
            e.insert_char(OBJ, CharStyle { obj, ..style }.intern());
        });
    }

    pub fn resize_image(&mut self, at: Pos, w: f32, h: f32) {
        let Some(Obj::Image { id, .. }) = self.para(at.para).chars.get(at.off).and_then(|c| c.s.obj) else { return };
        let obj = Some(Obj::Image { id, w: (w * 20.0).max(100.0) as u32, h: (h * 20.0).max(100.0) as u32 });
        let sel = self.sel;
        self.change(|e| {
            let c = &mut e.para_mut(at.para).chars[at.off];
            c.s = CharStyle { obj, ..c.s.clone() }.intern();
            e.sel = sel;
        });
    }

    /// Replace the header or footer with a centred "Page X of Y".
    pub fn add_page_numbers(&mut self, part: Part) {
        self.change(|e| {
            let s = e.doc.styles[0].chars.clone();
            let field = |o| Ch { c: OBJ, s: CharStyle { obj: Some(o), ..s.clone() }.intern() };
            let plain = s.clone().intern();
            let props = ParaProps { align: Align::Center, after: 0.0, line: LineSpacing::Multiple(1.0), ..e.doc.styles[0].para.clone() };
            let mut p = Para::new(props, plain);
            p.push_str("Page ", plain);
            p.chars.push(field(Obj::PageNumber));
            p.push_str(" of ", plain);
            p.chars.push(field(Obj::PageCount));
            let story = e.doc.story_mut(part);
            if story.is_blank() {
                *story = Story::with_para(p);
            } else {
                story.paras.push(Arc::new(p));
            }
        });
    }

    pub fn set_page(&mut self, page: PageSetup) {
        if page != self.doc.page {
            let sel = self.sel;
            self.change(|e| {
                e.doc.page = page;
                e.sel = sel;
            });
        }
    }

    // -- tables -------------------------------------------------------------

    pub fn in_table(&self) -> Option<CellRef> {
        self.para(self.sel.head.para).props.cell
    }

    /// Whether either end of the selection is in a table, where tables and page breaks can't go.
    pub fn touches_table(&self) -> bool {
        [self.sel.anchor, self.sel.head].iter().any(|p| self.para(p.para).props.cell.is_some())
    }

    pub fn insert_table(&mut self, rows: usize, cols: usize, width: f32) {
        if self.touches_table() || rows == 0 || cols == 0 {
            return;
        }
        self.change(|e| {
            e.delete_selection();
            let mut at = e.sel.head.para;
            // Keep the text around the caret: split it, or take the place of an empty line.
            if !e.para(at).is_empty() {
                e.split();
                at = e.sel.head.para;
            }
            let id = e.story().next_table_id();
            let normal = &e.doc.styles[0];
            let props = ParaProps { after: 0.0, line: LineSpacing::Multiple(1.0), ..normal.para.clone() };
            let end = normal.chars.clone().intern();
            let table = Table {
                cols: vec![width / cols as f32; cols],
                rows: vec![Row { cells: vec![CellProps::default(); cols], ..Default::default() }; rows],
                border: Some([0; 3]),
                align: Align::Left,
            };
            let cells = (0..rows).flat_map(|row| (0..cols).map(move |cell| CellRef { table: id, row, cell }));
            let paras: Vec<_> =
                cells.map(|c| Arc::new(Para::new(ParaProps { cell: Some(c), ..props.clone() }, end))).collect();
            let story = e.story_mut();
            story.tables.insert(id, Arc::new(table));
            story.paras.splice(at..at, paras);
            e.sel = Sel::at(pos(at, 0));
        });
    }

    fn next_cell(&mut self, back: bool) {
        let at = self.sel.head.para;
        let (cell, table) = (self.story().cell_range(at), self.story().table_range(at).unwrap());
        let target = if back { cell.start.checked_sub(1).filter(|i| *i >= table.start) } else { Some(cell.end) };
        let Some(i) = target else { return };
        if i >= table.end {
            // Tab in the last cell adds a row, as in Word.
            let row = self.para(at).props.cell.map(|c| c.row);
            let first = table.clone().find(|&i| self.para(i).props.cell.map(|c| c.row) == row).unwrap_or(table.start);
            self.go(pos(first, 0), false);
            self.table_op(TableOp::RowBelow);
            return;
        }
        let r = self.story().cell_range(i);
        self.select(pos(r.start, 0), pos(r.end - 1, self.para(r.end - 1).len()));
    }

    pub fn table_op(&mut self, op: TableOp) {
        let Some(at) = self.in_table() else { return };
        let story = self.story();
        let range = story.table_range(self.sel.head.para).unwrap();
        let mut table = (*story.tables[&at.table]).clone();
        // Contents as rows of cells of paragraphs, so rows and columns can be moved freely.
        let mut grid: Vec<Vec<Vec<Para>>> = table.rows.iter().map(|r| vec![Vec::new(); r.cells.len()]).collect();
        for p in &story.paras[range.clone()] {
            let c = p.props.cell.unwrap();
            grid[c.row][c.cell].push((**p).clone());
        }
        let blank = |like: &[Para]| {
            let p = &like[0];
            vec![Para::new(ParaProps { list: None, page_break_before: false, ..p.props.clone() }, p.end)]
        };
        let g = table.grid_col(at.row, at.cell);
        let span = table.rows[at.row].cells[at.cell].span;
        let mut focus = (at.row, g);
        match op {
            TableOp::RowAbove | TableOp::RowBelow => {
                let i = at.row + usize::from(op == TableOp::RowBelow);
                let cells = grid[at.row].iter().map(|c| blank(c)).collect();
                let mut row = Row { header: false, ..table.rows[at.row].clone() };
                for (k, c) in row.cells.iter_mut().enumerate() {
                    // A new row inside a merged cell continues it; elsewhere it stands alone.
                    let gc = table.grid_col(at.row, k);
                    let below = table.rows.get(i).and_then(|r| cell_at(r, gc)).map(|n| table.rows[i].cells[n].vmerge);
                    c.vmerge = if below == Some(VMerge::Continue) { VMerge::Continue } else { VMerge::None };
                }
                grid.insert(i, cells);
                table.rows.insert(i, row);
                focus.0 = i;
            }
            TableOp::ColLeft | TableOp::ColRight => {
                let at_g = if op == TableOp::ColLeft { g } else { g + span };
                for (r, row) in table.rows.iter_mut().enumerate() {
                    let mut x = 0;
                    let mut k = 0;
                    while k < row.cells.len() && x + row.cells[k].span <= at_g {
                        x += row.cells[k].span;
                        k += 1;
                    }
                    if k < row.cells.len() && x < at_g {
                        row.cells[k].span += 1; // a merged cell stretches over the new column
                        continue;
                    }
                    let like = k.min(row.cells.len() - 1);
                    let new = blank(&grid[r][like]);
                    grid[r].insert(k, new);
                    let vmerge = row.cells[like].vmerge;
                    row.cells.insert(k, CellProps { shade: row.cells[like].shade, vmerge, span: 1 });
                }
                let total = table.width();
                let like = table.cols[at_g.saturating_sub(1).min(table.cols.len() - 1)];
                table.cols.insert(at_g, like);
                // Share the old width out, so the table doesn't run off the page.
                let k = total / table.width();
                table.cols.iter_mut().for_each(|c| *c *= k);
                focus.1 = at_g;
            }
            TableOp::DeleteRow => {
                let row = table.rows.remove(at.row);
                let old = grid.remove(at.row);
                let mut x = 0;
                for (c, content) in row.cells.iter().zip(old) {
                    if c.vmerge == VMerge::Start
                        && let Some(next) = table.rows.get_mut(at.row)
                        && let Some(k) = cell_at(next, x)
                        && next.cells[k].vmerge == VMerge::Continue
                    {
                        next.cells[k].vmerge = VMerge::Start;
                        grid[at.row][k] = content;
                    }
                    x += c.span;
                }
            }
            TableOp::DeleteCol => {
                for (row, cells) in table.rows.iter_mut().zip(&mut grid) {
                    let mut left = span;
                    while left > 0 {
                        let Some(k) = cell_at(row, g) else { break };
                        if row.cells[k].span > 1 {
                            row.cells[k].span -= 1;
                        } else {
                            row.cells.remove(k);
                            cells.remove(k);
                        }
                        left -= 1;
                    }
                }
                let end = (g + span).min(table.cols.len());
                table.cols.drain(g.min(end)..end);
                // Rows that only had cells in that column are gone with it.
                let keep: Vec<bool> = table.rows.iter().map(|r| !r.cells.is_empty()).collect();
                let mut k = keep.iter();
                table.rows.retain(|_| *k.next().unwrap());
                let mut k = keep.iter();
                grid.retain(|_| *k.next().unwrap());
            }
            TableOp::DeleteTable => table.rows.clear(),
        }
        if table.rows.is_empty() || table.cols.is_empty() {
            table.rows.clear();
            grid.clear();
        }
        let mut paras = Vec::new();
        let mut caret = range.start;
        focus.0 = focus.0.min(table.rows.len().saturating_sub(1));
        for (r, row) in grid.into_iter().enumerate() {
            let want = cell_at(&table.rows[r], focus.1).unwrap_or(table.rows[r].cells.len() - 1);
            for (c, cell) in row.into_iter().enumerate() {
                if (r, c) == (focus.0, want) {
                    caret = range.start + paras.len();
                }
                for mut p in cell {
                    p.props.cell = Some(CellRef { table: at.table, row: r, cell: c });
                    paras.push(Arc::new(p));
                }
            }
        }
        self.change(|e| {
            let story = e.story_mut();
            story.paras.splice(range, paras);
            story.tables.insert(at.table, Arc::new(table));
            e.sel = Sel::at(pos(caret, 0));
        });
    }

    /// Drag the border right of grid column `col` by `dx` points.
    pub fn resize_column(&mut self, table: u32, col: usize, dx: f32) {
        let Some(t) = self.story().tables.get(&table) else { return };
        let mut t = (**t).clone();
        const MIN: f32 = 14.0;
        if col >= t.cols.len() {
            return;
        }
        let room = t.cols.get(col + 1).map_or(1000.0, |w| w - MIN);
        let dx = dx.clamp((MIN - t.cols[col]).min(0.0), room.max(0.0));
        t.cols[col] += dx;
        if let Some(next) = t.cols.get_mut(col + 1) {
            *next -= dx;
        }
        self.edit_table(table, t);
    }

    pub fn toggle_borders(&mut self) {
        let Some(at) = self.in_table() else { return };
        let mut t = (*self.story().tables[&at.table]).clone();
        t.border = if t.border.is_some() { None } else { Some([0; 3]) };
        self.edit_table(at.table, t);
    }

    pub fn shade_cells(&mut self, color: Option<Rgb>) {
        let Some(at) = self.in_table() else { return };
        let mut t = (*self.story().tables[&at.table]).clone();
        for i in self.selected_paras() {
            if let Some(c) = self.para(i).props.cell.filter(|c| c.table == at.table) {
                t.rows[c.row].cells[c.cell].shade = color;
            }
        }
        self.edit_table(at.table, t);
    }

    fn edit_table(&mut self, id: u32, t: Table) {
        let sel = self.sel;
        self.change(|e| {
            e.story_mut().tables.insert(id, Arc::new(t));
            e.sel = sel;
        });
    }

    // -- clipboard ----------------------------------------------------------

    pub fn copy(&self) -> Fragment {
        let (a, b) = self.sel.range();
        let story = self.story();
        let mut out = Fragment::default();
        for (i, r) in self.spans(a, b) {
            let p = self.para(i);
            let mut q = Para { chars: p.chars[r].to_vec(), props: p.props.clone(), end: p.end };
            // Only a table copied whole stays a table.
            if let Some(t) = story.table_range(i) {
                let whole = a <= pos(t.start, 0) && b >= pos(t.end - 1, self.para(t.end - 1).len());
                match p.props.cell {
                    Some(c) if whole => _ = out.tables.insert(c.table, story.tables[&c.table].clone()),
                    _ => q.props.cell = None,
                }
            }
            for c in &q.chars {
                if let Some(Obj::Image { id, .. }) = c.s.obj
                    && let Some(img) = self.doc.images.get(&id)
                {
                    out.images.insert(id, img.clone());
                }
            }
            if let Some((id, _)) = q.props.list
                && let Some(l) = self.doc.lists.get(&id)
            {
                out.lists.insert(id, l.clone());
            }
            out.paras.push(q);
        }
        out.text = plain_text(&out.paras);
        out
    }

    /// Paragraphs from elsewhere, with their pictures, lists and tables made part of this document.
    fn adopt(&mut self, frag: &Fragment, in_cell: Option<CellRef>) -> Vec<Para> {
        let images: BTreeMap<u32, u32> = frag.images.iter().map(|(k, v)| (*k, self.doc.add_image(v.clone()))).collect();
        let mut lists = BTreeMap::new();
        for (k, v) in &frag.lists {
            let same = self.doc.lists.get(k).is_some_and(|l| Arc::ptr_eq(l, v));
            lists.insert(*k, if same { *k } else { self.doc.add_list(v.clone()) });
        }
        let mut tables = BTreeMap::new();
        if in_cell.is_none() {
            for (k, v) in &frag.tables {
                let id = self.story().next_table_id();
                tables.insert(*k, id);
                self.story_mut().tables.insert(id, v.clone());
            }
        }
        let mut paras: Vec<Para> = frag.paras.clone();
        for p in &mut paras {
            p.props.cell = match p.props.cell.and_then(|c| Some((c, *tables.get(&c.table)?))) {
                Some((c, table)) => Some(CellRef { table, ..c }),
                None => in_cell,
            };
            p.props.list = p.props.list.map(|(id, l)| (lists[&id], l));
            for c in &mut p.chars {
                if let Some(Obj::Image { id, w, h }) = c.s.obj {
                    let obj = Some(Obj::Image { id: images.get(&id).copied().unwrap_or(id), w, h });
                    c.s = CharStyle { obj, ..c.s.clone() }.intern();
                }
            }
            if self.part != Part::Body {
                p.chars.retain(|c| c.c != PAGE_BREAK);
            }
        }
        paras
    }

    /// Put other paragraphs in place of `r`, or before `r.start` if it is empty; then `cell` says
    /// which cell they go into. Returns how many there are now.
    pub fn replace_paras(&mut self, r: Range<usize>, cell: Option<CellRef>, frag: &Fragment) -> Result<usize, String> {
        let story = self.story();
        let n = story.paras.len();
        if r.start > r.end || r.end > n {
            return Err(format!("there are only {n} paragraphs"));
        }
        let cell = if r.is_empty() { cell } else { story.paras[r.start].props.cell };
        let one_cell = r.clone().all(|i| story.paras[i].props.cell == cell);
        let mut cell = cell.filter(|_| one_cell);
        if let Some(t) = r.clone().find_map(|i| story.table_range(i)).filter(|_| !r.is_empty()) {
            let whole = r.clone().filter_map(|i| story.table_range(i)).all(|t| t.start >= r.start && t.end <= r.end);
            if whole {
                cell = None;
            } else if cell.is_none() {
                return Err(format!("this covers part of the table in paragraphs {}-{}", t.start + 1, t.end));
            }
        }
        if r.is_empty() && cell.is_none() && r.start > 0 && r.start < n {
            let table = |i: usize| story.paras[i].props.cell.map(|c| c.table);
            if table(r.start).is_some() && table(r.start) == table(r.start - 1) {
                return Err("that is in the middle of a table".into());
            }
        }
        if cell.is_some() && !frag.tables.is_empty() {
            return Err("a table can't go inside a table".into());
        }
        let empties = cell.is_some() && frag.paras.is_empty() && !r.is_empty() && story.cell_range(r.start) == r;
        let mut count = frag.paras.len();
        self.change(|e| {
            let mut paras = e.adopt(frag, cell);
            if empties {
                let old = e.para(r.start);
                paras.push(Para { chars: Vec::new(), ..old.clone() });
                count = 1;
            }
            e.story_mut().paras.splice(r.clone(), paras.into_iter().map(Arc::new));
            e.sel = Sel::at(pos(r.start, 0));
        });
        Ok(count)
    }

    /// Take over a whole other version of the document, as one step that can be undone.
    pub fn replace_doc(&mut self, doc: Doc) {
        let sel = self.sel;
        self.change(|e| {
            e.doc = doc;
            e.sel = sel;
        });
    }

    pub fn paste(&mut self, frag: &Fragment) {
        if frag.paras.is_empty() {
            return;
        }
        self.change(|e| {
            e.delete_selection();
            let in_cell = e.in_table();
            let mut paras = e.adopt(frag, in_cell);
            let at = e.sel.head;
            let is_table = |p: &Para| p.props.cell != in_cell;
            if paras.len() == 1 {
                let n = paras[0].len();
                e.para_mut(at.para).chars.splice(at.off..at.off, paras.remove(0).chars);
                e.sel = Sel::at(pos(at.para, at.off + n));
                return;
            }
            let head = e.para_mut(at.para);
            let tail = Para { chars: head.chars.split_off(at.off), props: head.props.clone(), end: head.end };
            let mut i = at.para;
            let mut rest = paras.into_iter().peekable();
            if !rest.peek().is_some_and(is_table) {
                let first = rest.next().unwrap();
                let head = e.para_mut(at.para);
                if head.is_empty() {
                    (head.props, head.end) = (first.props, first.end);
                }
                head.chars.extend(first.chars);
                i += 1;
            } else if e.para(at.para).is_empty() {
                e.story_mut().paras.remove(at.para);
            } else {
                i += 1;
            }
            let mut last_is_table = false;
            for p in rest {
                last_is_table = is_table(&p);
                e.story_mut().paras.insert(i, Arc::new(p));
                i += 1;
            }
            if last_is_table {
                e.story_mut().paras.insert(i, Arc::new(tail));
                e.sel = Sel::at(pos(i, 0));
            } else {
                let last = e.para_mut(i - 1);
                let off = last.len();
                last.chars.extend(tail.chars);
                e.sel = Sel::at(pos(i - 1, off));
            }
        });
    }

    // -- find ---------------------------------------------------------------

    pub fn find_all(&self, needle: &str, match_case: bool) -> Vec<(Pos, Pos)> {
        let fold = |c: char| if match_case { c } else { c.to_lowercase().next().unwrap_or(c) };
        let needle: Vec<char> = needle.chars().map(fold).collect();
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        for (pi, p) in self.story().paras.iter().enumerate() {
            let hay: Vec<char> = p.chars.iter().map(|c| fold(c.c)).collect();
            let mut i = 0;
            while i + needle.len() <= hay.len() {
                if hay[i..i + needle.len()] == needle[..] {
                    out.push((pos(pi, i), pos(pi, i + needle.len())));
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
        out
    }

    pub fn find_next(&mut self, needle: &str, match_case: bool, forward: bool) -> bool {
        let all = self.find_all(needle, match_case);
        let (a, b) = self.sel.range();
        let hit = if forward {
            all.iter().find(|m| m.0 >= b && **m != (a, b)).or(all.first())
        } else {
            all.iter().rev().find(|m| m.1 <= a && **m != (a, b)).or(all.last())
        };
        let Some(&(a, b)) = hit else { return false };
        self.select(a, b);
        true
    }

    /// Replace the selected match, then select the next one.
    pub fn replace_next(&mut self, needle: &str, with: &str, match_case: bool) -> bool {
        let sel = self.sel.range();
        if self.find_all(needle, match_case).contains(&sel) {
            if with.is_empty() {
                self.change(Self::delete_selection);
            } else {
                self.type_text(with);
            }
        }
        self.find_next(needle, match_case, true)
    }

    pub fn replace_all(&mut self, needle: &str, with: &str, match_case: bool) -> usize {
        let all = self.find_all(needle, match_case);
        if all.is_empty() {
            return 0;
        }
        let with: Vec<char> = clean(with).chars().filter(|c| *c != '\n').collect();
        self.change(|e| {
            for (a, b) in all.iter().rev() {
                let p = e.para_mut(a.para);
                let s = p.chars[a.off].s;
                p.chars.splice(a.off..b.off, with.iter().map(|&c| Ch { c, s }));
            }
        });
        all.len()
    }

    pub fn selected_text(&self) -> String {
        let (a, b) = self.sel.range();
        let part: Vec<Para> = self
            .spans(a, b)
            .into_iter()
            .map(|(i, r)| Para { chars: self.para(i).chars[r].to_vec(), ..self.para(i).clone() })
            .collect();
        plain_text(&part)
    }
}

// ---------------------------------------------------------------------------
// Helpers

/// Run `f` once per distinct style instead of once per character.
fn restyle(chars: &mut [Ch], f: &impl Fn(Style) -> Style) {
    let mut last: Option<(Style, Style)> = None;
    for c in chars {
        let new = match last {
            Some((from, to)) if std::ptr::eq(from, c.s) => to,
            _ => f(c.s),
        };
        last = Some((c.s, new));
        c.s = new;
    }
}

fn cell_at(row: &Row, grid_col: usize) -> Option<usize> {
    let mut x = 0;
    row.cells.iter().position(|c| {
        x += c.span;
        grid_col < x
    })
}

/// Normalise line ends and drop control characters that would upset the document.
fn clean(text: &str) -> String {
    text.replace("\r\n", "\n").chars().map(|c| if c == '\r' { '\n' } else { c }).filter(|&c| c == '\n' || c == '\t' || (!c.is_control() && c != OBJ)).collect()
}

fn plain_text(paras: &[Para]) -> String {
    let mut s = String::new();
    for (i, p) in paras.iter().enumerate() {
        if i > 0 {
            let same_row = match (paras[i - 1].props.cell, p.props.cell) {
                (Some(a), Some(b)) => a.table == b.table && a.row == b.row && a.cell != b.cell,
                _ => false,
            };
            s.push(if same_row { '\t' } else { '\n' });
        }
        s.extend(p.chars.iter().filter(|c| c.c != OBJ && c.c != PAGE_BREAK).map(|c| if c.c == LINE_BREAK { '\n' } else { c.c }));
    }
    s
}

fn class(c: char) -> u8 {
    if c.is_whitespace() || c.is_control() {
        0
    } else if c.is_alphanumeric() || c == '_' || c == '\'' || c == '’' {
        1
    } else {
        2
    }
}

fn word_left(chars: &[Ch], mut i: usize) -> usize {
    while i > 0 && class(chars[i - 1].c) == 0 {
        i -= 1;
    }
    if i > 0 {
        let k = class(chars[i - 1].c);
        while i > 0 && class(chars[i - 1].c) == k {
            i -= 1;
        }
    }
    i
}

fn word_right(chars: &[Ch], mut i: usize) -> usize {
    let k = class(chars[i].c);
    while i < chars.len() && class(chars[i].c) == k {
        i += 1;
    }
    while i < chars.len() && class(chars[i].c) == 0 {
        i += 1;
    }
    i
}

/// Visible characters can be several code points (an accent, a family emoji); step over all of them.
fn grapheme_right(chars: &[Ch], i: usize) -> usize {
    let text: String = chars[i..(i + 32).min(chars.len())].iter().map(|c| c.c).collect();
    i + text.graphemes(true).next().map_or(1, |g| g.chars().count())
}

fn grapheme_left(chars: &[Ch], i: usize) -> usize {
    let text: String = chars[i.saturating_sub(32)..i].iter().map(|c| c.c).collect();
    i - text.graphemes(true).next_back().map_or(1, |g| g.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        let mut e = Editor::new(Doc::default());
        e.type_text(text);
        e.go(Pos::default(), false);
        e.undo.clear();
        e
    }

    fn texts(e: &Editor) -> Vec<String> {
        e.story().paras.iter().map(|p| p.text()).collect()
    }

    #[test]
    fn typing_is_one_undo_step_and_undo_restores_the_revision() {
        let mut e = ed("");
        let r = e.revision;
        for c in ["a", "b", "c"] {
            e.type_text(c);
        }
        assert_eq!(texts(&e), ["abc"]);
        e.undo();
        assert_eq!(texts(&e), [""]);
        assert_eq!(e.revision, r);
        e.redo();
        assert_eq!(texts(&e), ["abc"]);
        assert_ne!(e.revision, r);
    }

    #[test]
    fn bold_applies_to_selection_and_to_next_typing() {
        let mut e = ed("hello world");
        e.select(pos(0, 0), pos(0, 5));
        e.format(|s| s.bold = true);
        assert!(e.all_chars(|s| s.bold));
        assert_eq!(e.para(0).runs(), [0..5, 5..11]);
        e.go(pos(0, 11), false);
        e.format(|s| s.italic = true);
        e.type_text("!");
        assert!(e.para(0).chars[11].s.italic && !e.para(0).chars[10].s.italic);
    }

    #[test]
    fn enter_and_backspace_split_and_join() {
        let mut e = ed("onetwo");
        e.go(pos(0, 3), false);
        e.enter();
        assert_eq!(texts(&e), ["one", "two"]);
        e.backspace(false);
        assert_eq!(texts(&e), ["onetwo"]);
        assert_eq!(e.sel.head, pos(0, 3));
        e.delete_forward(true);
        assert_eq!(texts(&e), ["one"]);
    }

    #[test]
    fn enter_after_a_heading_gives_normal_text() {
        let mut e = ed("Big");
        e.set_style("Heading1");
        assert_eq!(e.para(0).chars[0].s.size, 32);
        e.go(pos(0, 3), false);
        e.enter();
        e.type_text("small");
        assert_eq!(&*e.para(1).props.style, "Normal");
        assert_eq!(e.para(1).chars[0].s.size, 22);
    }

    #[test]
    fn style_change_keeps_emphasis() {
        let mut e = ed("a b");
        e.select(pos(0, 0), pos(0, 1));
        e.format(|s| s.bold = true);
        e.set_style("Heading2");
        assert!(e.para(0).chars[0].s.bold && !e.para(0).chars[2].s.bold);
        assert_eq!(e.para(0).chars[0].s.size, 26);
    }

    fn table() -> Editor {
        let mut e = ed("above");
        e.go(pos(0, 5), false);
        e.insert_table(2, 2, 400.0);
        for t in ["a", "b", "c", "d"] {
            e.type_text(t);
            if t != "d" {
                e.tab(false);
            }
        }
        e
    }

    #[test]
    fn table_is_made_and_filled_with_tab() {
        let e = table();
        assert_eq!(texts(&e), ["above", "a", "b", "c", "d", ""]);
        assert_eq!(e.para(4).props.cell, Some(CellRef { table: 1, row: 1, cell: 1 }));
        assert_eq!(e.para(5).props.cell, None);
    }

    #[test]
    fn deleting_across_cells_keeps_the_table() {
        let mut e = table();
        e.select(pos(0, 2), pos(3, 1));
        e.backspace(false);
        assert_eq!(texts(&e), ["ab", "", "", "", "d", ""]);
        e.undo();
        // Typing over a cell selection behaves the same way.
        e.select(pos(1, 0), pos(4, 1));
        e.type_text("x");
        assert_eq!(texts(&e), ["above", "x", "", "", "", ""]);
    }

    #[test]
    fn deleting_around_a_table_removes_it() {
        let mut e = table();
        e.select_all();
        e.backspace(false);
        assert_eq!(texts(&e), [""]);
        assert!(e.story().tables.is_empty());
    }

    #[test]
    fn rows_and_columns() {
        let mut e = table();
        e.go(pos(1, 0), false);
        e.table_op(TableOp::ColRight);
        assert_eq!(texts(&e), ["above", "a", "", "b", "c", "", "d", ""]);
        assert!((e.story().tables[&1].width() - 400.0).abs() < 0.01);
        e.table_op(TableOp::DeleteCol);
        assert_eq!(texts(&e), ["above", "a", "b", "c", "d", ""]);
        e.table_op(TableOp::RowAbove);
        e.go(pos(1, 0), false);
        e.table_op(TableOp::DeleteRow);
        e.go(pos(1, 0), false);
        e.table_op(TableOp::DeleteRow);
        assert_eq!(texts(&e), ["above", "c", "d", ""]);
        e.table_op(TableOp::DeleteRow);
        assert_eq!(texts(&e), ["above", ""]);
    }

    #[test]
    fn tab_in_last_cell_adds_a_row() {
        let mut e = table();
        e.tab(false);
        assert_eq!(e.story().tables[&1].rows.len(), 3);
        assert_eq!(e.in_table().unwrap(), CellRef { table: 1, row: 2, cell: 0 });
    }

    #[test]
    fn lists_join_and_end() {
        let mut e = ed("one\ntwo\nthree");
        e.toggle_list(false);
        e.go(pos(1, 0), false);
        e.toggle_list(false);
        assert_eq!(e.para(0).props.list, e.para(1).props.list);
        e.tab(false);
        assert_eq!(e.para(1).props.list.unwrap().1, 1);
        e.go(pos(1, 3), false);
        e.enter();
        assert!(e.para(2).props.list.is_some());
        e.enter();
        assert_eq!(e.para(2).props.list, None);
        assert_eq!(e.para(2).props.left, 0.0);
    }

    #[test]
    fn rich_copy_and_paste() {
        let mut e = table();
        e.select_all();
        let all = e.copy();
        assert_eq!(all.text, "above\na\tb\nc\td\n");
        e.go(e.doc_end(), false);
        e.paste(&all);
        assert_eq!(e.story().tables.len(), 2);
        assert_eq!(texts(&e), ["above", "a", "b", "c", "d", "above", "a", "b", "c", "d", ""]);
        // Into a cell: the table flattens, the outer one survives.
        e.go(pos(1, 1), false);
        e.paste(&all);
        assert_eq!(e.story().tables.len(), 2);
        assert_eq!(e.para(2).props.cell, e.para(1).props.cell);
    }

    #[test]
    fn paste_in_the_middle_of_a_paragraph() {
        let mut e = ed("x1\n2y");
        e.select_all();
        let f = e.copy();
        let mut e = ed("ab");
        e.go(pos(0, 1), false);
        e.paste(&f);
        assert_eq!(texts(&e), ["ax1", "2yb"]);
        assert_eq!(e.sel.head, pos(1, 2));
    }

    #[test]
    fn find_and_replace() {
        let mut e = ed("Cat cat\nconcat");
        assert_eq!(e.find_all("cat", false).len(), 3);
        assert_eq!(e.find_all("cat", true).len(), 2);
        assert!(e.find_next("cat", false, false));
        assert_eq!(e.sel.head, pos(1, 6));
        assert_eq!(e.replace_all("cat", "horse", false), 3);
        assert_eq!(texts(&e), ["horse horse", "conhorse"]);
        // Replacing with text that contains the search text moves on.
        let mut e = ed("a a");
        e.find_next("a", true, true);
        e.replace_next("a", "aa", true);
        assert_eq!(e.sel.range(), (pos(0, 3), pos(0, 4)));
    }

    #[test]
    fn caret_steps_over_whole_characters() {
        let e = ed("e\u{301}x👨‍👩‍👧");
        assert_eq!(e.right_of(pos(0, 0), false), pos(0, 2));
        assert_eq!(e.left_of(e.doc_end(), false), pos(0, 3));
    }

    #[test]
    fn links_do_not_swallow_later_typing() {
        let mut e = ed("site");
        e.select_all();
        e.set_link("https://example.com");
        e.go(pos(0, 4), false);
        e.type_text(" next");
        assert!(e.para(0).chars[3].s.link.is_some() && e.para(0).chars[4].s.link.is_none());
        assert_eq!(e.link_at(pos(0, 2)), Some((pos(0, 0), pos(0, 4))));
        e.go(pos(0, 4), false);
        e.enter();
        e.enter();
        e.type_text("new line");
        assert_eq!((e.para(2).chars[0].s.color, e.para(2).chars[0].s.underline), (None, false));
    }

    #[test]
    fn random_edits_never_break_the_document() {
        let mut seed = 7u32;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n.max(1)
        };
        let mut e = table();
        for step in 0..6000 {
            let n = e.story().paras.len();
            let (a, b) = (pos(rnd(n), rnd(6)), pos(rnd(n), rnd(6)));
            e.go(a, false);
            if rnd(3) == 0 {
                e.go(b, true);
            }
            match rnd(16) {
                0..=2 => e.type_text("word"),
                3 => e.enter(),
                4 => e.backspace(false),
                5 => e.delete_forward(rnd(2) == 0),
                6 => e.tab(rnd(2) == 0),
                7 => e.toggle_list(rnd(2) == 0),
                8 => e.insert_table(1 + rnd(3), 1 + rnd(3), 300.0),
                9 => {
                    let f = e.copy();
                    e.go(b, false);
                    if n < 200 {
                        e.paste(&f);
                    }
                }
                10 => e.undo(),
                11 => e.set_style(["Normal", "Heading1", "Title"][rnd(3)]),
                12 => e.page_break(),
                _ => {
                    use TableOp::*;
                    e.table_op([RowAbove, RowBelow, ColLeft, ColRight, DeleteRow, DeleteCol, DeleteTable][rnd(7)]);
                }
            }
            check(&e, step);
        }
    }

    /// Every table's paragraphs must be together, in order, with no cell missing.
    fn check(e: &Editor, step: usize) {
        let s = e.story();
        assert!(s.paras.last().unwrap().props.cell.is_none(), "step {step}");
        let mut i = 0;
        let mut seen = Vec::new();
        while i < s.paras.len() {
            let Some(r) = s.table_range(i) else {
                i += 1;
                continue;
            };
            let id = s.paras[i].props.cell.unwrap().table;
            assert!(!seen.contains(&id), "table split in two at step {step}");
            seen.push(id);
            let mut cells: Vec<_> = s.paras[r.clone()].iter().map(|p| p.props.cell.unwrap()).collect();
            assert!(cells.is_sorted(), "step {step}");
            cells.dedup();
            let t = &s.tables[&id];
            let want: Vec<_> = (0..t.rows.len())
                .flat_map(|row| (0..t.rows[row].cells.len()).map(move |cell| CellRef { table: id, row, cell }))
                .collect();
            assert_eq!(cells, want, "step {step}");
            for row in &t.rows {
                assert_eq!(row.cells.iter().map(|c| c.span).sum::<usize>(), t.cols.len(), "step {step}");
            }
            i = r.end;
        }
        assert_eq!(seen.len(), s.tables.len(), "step {step}");
        assert_eq!(e.clamp(e.sel.head), e.sel.head);
    }
}
