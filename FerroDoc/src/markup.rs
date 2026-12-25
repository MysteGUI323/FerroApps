//! Documents as plain text: every paragraph, table and picture written out in a small
//! Markdown-like language, and read back. The command line uses it to show and change documents.
//! `HELP` in `cli.rs` describes the language.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crate::edit::Fragment;
use crate::model::*;

pub type Attr = (String, String);

// ---------------------------------------------------------------------------
// Values

const NAMES: [(&str, Rgb); 11] = [
    ("black", [0, 0, 0]), ("white", [255, 255, 255]), ("red", [255, 0, 0]), ("green", [0, 128, 0]),
    ("blue", [0, 0, 255]), ("yellow", [255, 255, 0]), ("orange", [232, 120, 40]), ("purple", [128, 0, 128]),
    ("grey", [128, 128, 128]), ("gray", [128, 128, 128]), ("lime", [0, 255, 0]),
];

fn color(v: &str) -> Result<Option<Rgb>, String> {
    if ["none", "auto", "off"].contains(&v) {
        return Ok(None);
    }
    if let Some(n) = NAMES.iter().find(|n| n.0 == v) {
        return Ok(Some(n.1));
    }
    let hex = v.strip_prefix('#').unwrap_or(v);
    let n = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
    n.map(|n| Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])).ok_or_else(|| format!("“{v}” isn't a colour (use #RRGGBB or a name like red)"))
}

fn hex(c: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn num(k: &str, v: &str, r: Range<f32>) -> Result<f32, String> {
    let n = v.parse::<f32>().ok().filter(|n| n.is_finite());
    let n = n.ok_or_else(|| format!("{k}={v}: that isn't a number"))?;
    if n < r.start || n > r.end { Err(format!("{k}={v}: must be from {} to {}", r.start, r.end)) } else { Ok(n) }
}

/// A number without needless decimals.
fn short(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn quoted(v: &str) -> String {
    if v.is_empty() || v.contains([' ', '"', '}', '=']) { format!("\"{}\"", v.replace('"', "'")) } else { v.to_owned() }
}

/// Split `a b=c d="x y"` into names and values.
pub fn attrs(text: &str) -> Result<Vec<Attr>, String> {
    let mut out = Vec::new();
    let mut it = text.chars().peekable();
    loop {
        while it.next_if(|c| c.is_whitespace()).is_some() {}
        if it.peek().is_none() {
            return Ok(out);
        }
        let mut key = String::new();
        while let Some(c) = it.next_if(|c| !c.is_whitespace() && *c != '=') {
            key.push(c);
        }
        let mut val = String::new();
        if it.next_if_eq(&'=').is_some() {
            if it.next_if_eq(&'"').is_some() {
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some(c) => val.push(c),
                        None => return Err(format!("{key}: the closing quote is missing")),
                    }
                }
            } else {
                while let Some(c) = it.next_if(|c| !c.is_whitespace()) {
                    val.push(c);
                }
            }
        }
        if key.is_empty() {
            return Err(format!("there is a value without a name in “{text}”"));
        }
        out.push((key, val));
    }
}

/// Apply one attribute to letters. `Ok(false)`: it isn't about letters.
pub fn char_attr(s: &mut CharStyle, (k, v): &Attr) -> Result<bool, String> {
    let on = v != "off";
    match k.as_str() {
        "b" => s.bold = on,
        "i" => s.italic = on,
        "u" => s.underline = on,
        "s" => s.strike = on,
        "caps" => s.caps = on,
        "sup" => s.vert = if on { Vert::Super } else { Vert::Normal },
        "sub" => s.vert = if on { Vert::Sub } else { Vert::Normal },
        "color" => s.color = color(v)?,
        "mark" => s.highlight = color(if v.is_empty() { "yellow" } else { v })?,
        "size" => s.size = (num(k, v, 1.0..1638.0)? * 2.0).round() as u16,
        "font" if !v.is_empty() => s.font = v.as_str().into(),
        "link" => s.link = (!v.is_empty()).then(|| v.as_str().into()),
        _ => return Ok(false),
    }
    Ok(true)
}

/// Apply one attribute to a paragraph, except its style. `Ok(false)`: it isn't about paragraphs.
pub fn para_attr(p: &mut ParaProps, (k, v): &Attr) -> Result<bool, String> {
    let on = v != "off";
    match k.as_str() {
        "align" => {
            p.align = match v.as_str() {
                "left" => Align::Left,
                "center" | "centre" => Align::Center,
                "right" => Align::Right,
                "justify" => Align::Justify,
                _ => return Err(format!("align={v}: use left, center, right or justify")),
            }
        }
        "left" => p.left = num(k, v, -500.0..1000.0)?,
        "right" => p.right = num(k, v, -500.0..1000.0)?,
        "first" => p.first = num(k, v, -500.0..1000.0)?,
        "before" => p.before = num(k, v, 0.0..1000.0)?,
        "after" => p.after = num(k, v, 0.0..1000.0)?,
        "line" => {
            p.line = if let Some(n) = v.strip_suffix("pt+") {
                LineSpacing::AtLeast(num(k, n, 1.0..1000.0)?)
            } else if let Some(n) = v.strip_suffix("pt") {
                LineSpacing::Exact(num(k, n, 1.0..1000.0)?)
            } else {
                LineSpacing::Multiple(num(k, v, 0.1..20.0)?)
            }
        }
        "shade" => p.shade = color(v)?,
        "rule" => p.bottom_line = color(if v.is_empty() { "black" } else { v })?,
        "break" => p.page_break_before = on,
        "keep" => p.keep_next = on,
        "tabs" => {
            p.tabs = Vec::new();
            for t in v.split(',').filter(|t| !t.is_empty() && *t != "off") {
                let dots = t.ends_with('.');
                let t = t.trim_end_matches('.');
                let (n, kind) = match t.strip_suffix('r') {
                    Some(n) => (n, TabKind::Right),
                    None => t.strip_suffix('c').map_or((t, TabKind::Left), |n| (n, TabKind::Center)),
                };
                p.tabs.push(Tab { pos: num(k, n, 0.0..2000.0)?, kind, dots });
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn unknown(a: &Attr) -> String {
    format!("“{}” isn't something that can be set here", a.0)
}

// ---------------------------------------------------------------------------
// Reading

/// What text is read for: the document it goes into and where picture paths start.
pub struct Into<'a> {
    pub doc: &'a Doc,
    pub dir: &'a Path,
    pub part: Part,
    /// List of the paragraph it follows, so that items carry on with that list.
    pub near: Option<u32>,
    /// It goes in the middle of that list, so even an item numbered 1 belongs to it.
    pub inside: bool,
}

/// List ids from here on are new; smaller ones are the document's own.
const NEW: u32 = 1 << 30;

struct Reader<'a> {
    to: &'a Into<'a>,
    out: Fragment,
    bullets: Option<u32>,
    /// Numbered lists so far and how far each level has counted, latest last.
    numbers: Vec<(u32, [u32; 9])>,
}

/// Turn text into paragraphs. An error comes with its line, counted from 0.
pub fn parse(text: &str, to: &Into) -> Result<Fragment, (usize, String)> {
    let mut r = Reader { to, out: Fragment::default(), bullets: None, numbers: Vec::new() };
    if let Some((id, l)) = to.near.and_then(|id| Some((id, to.doc.lists.get(&id)?)))
        && l.is_bullet()
    {
        r.bullets = Some(id);
        r.out.lists.insert(id, l.clone());
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let table = |l: &str| l.trim_start().starts_with('|');
        let mut set = Vec::new();
        let mut first = i;
        if let Some((a, "")) = lead(line).map_err(|e| (i, e))?
            && lines.get(i + 1).is_some_and(|l| table(l))
            && a.iter().any(|a| ["widths", "border", "align"].contains(&a.0.as_str()))
        {
            set = a;
            first += 1;
        }
        if table(lines[first]) {
            let rows = lines[first..].iter().take_while(|l| table(l)).count();
            r.table(&lines[first..first + rows], &set).map_err(|(n, e)| (first + n, e))?;
            i = first + rows;
        } else {
            let p = r.line(line).map_err(|e| (i, e))?;
            r.out.paras.push(p);
            i += 1;
        }
    }
    Ok(r.out)
}

/// The `{…}` a line starts with, and the rest.
fn lead(line: &str) -> Result<Option<(Vec<Attr>, &str)>, String> {
    let t = line.trim_start();
    if !t.starts_with('{') || t.starts_with("{page}") || t.starts_with("{pages}") {
        return Ok(None);
    }
    let (inside, rest) = braces(t).ok_or("the closing } is missing")?;
    Ok(Some((attrs(inside)?, rest)))
}

/// Text in the braces `t` starts with, and what follows them.
fn braces(t: &str) -> Option<(&str, &str)> {
    let mut quote = false;
    for (i, c) in t.char_indices() {
        match c {
            '"' => quote = !quote,
            '}' if !quote => return Some((&t[1..i], &t[i + 1..])),
            _ => {}
        }
    }
    None
}

impl Reader<'_> {
    fn line(&mut self, line: &str) -> Result<Para, String> {
        let spaces: usize = line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 2 } else { 1 }).sum();
        let level = (spaces / 2).min(8);
        let (set, rest) = lead(line)?.unwrap_or((Vec::new(), line.trim_start()));
        let doc = self.to.doc;
        let mut style = "Normal";
        let mut list = None;
        let mut text = rest;
        let mut only = None;
        let hashes = rest.chars().take_while(|c| *c == '#').count();
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if (1..=4).contains(&hashes) && rest[hashes..].starts_with(' ') {
            style = ["Heading 1", "Heading 2", "Heading 3", "Heading 4"][hashes - 1];
            text = rest[hashes..].trim_start();
        } else if let Some(t) = rest.strip_prefix("> ") {
            (style, text) = ("Quote", t);
        } else if let Some(t) = rest.strip_prefix("- ").or(rest.strip_prefix("* ")) {
            text = t;
            list = Some((self.bullet(), level as u8));
        } else if (1..=5).contains(&digits) && rest[digits..].starts_with(". ") {
            text = &rest[digits + 2..];
            list = Some((self.number(rest[..digits].parse().unwrap_or(1), level), level as u8));
        } else if rest == "---" || rest == "===" {
            only = Some(rest);
            text = "";
        }
        if let Some(a) = set.iter().find(|a| a.0 == "style") {
            style = &a.1;
        }
        let def = doc.style_id(style).ok_or_else(|| {
            let all: Vec<_> = doc.styles.iter().map(|s| s.name.as_str()).collect();
            format!("there is no style “{style}”. This document has: {}", all.join(", "))
        })?;
        let def = doc.style(&def);
        let mut props = def.para.clone();
        let mut chars = def.chars.clone();
        if let Some((id, level)) = list {
            let l = &self.out.lists[&id].levels;
            let l = &l[(level as usize).min(l.len() - 1)];
            (props.list, props.left, props.first, props.contextual) = (list, l.left, -l.hanging, true);
        }
        if only == Some("---") {
            props.bottom_line = Some([0; 3]);
        }
        for a in set.iter().filter(|a| a.0 != "style") {
            if !para_attr(&mut props, a)? && !char_attr(&mut chars, a)? {
                return Err(unknown(a));
            }
        }
        let mut p = Para::new(props, chars.clone().intern());
        if only == Some("===") {
            p.push_str(&PAGE_BREAK.to_string(), p.end);
        }
        self.inline(text, &chars, &mut p)?;
        Ok(p)
    }

    fn bullet(&mut self) -> u32 {
        let id = *self.bullets.get_or_insert(NEW);
        self.out.lists.entry(id).or_insert_with(|| Arc::new(ListDef::bullets()));
        id
    }

    /// The list that item number `n` belongs to: the latest one where `n` comes next, or a new one.
    fn number(&mut self, n: u32, level: usize) -> u32 {
        let fits = |c: &[u32; 9]| if n == 1 { level > 0 && c[level] == 0 && c[level - 1] > 0 } else { c[level] + 1 == n };
        let i = self.numbers.iter().rposition(|l| fits(&l.1)).unwrap_or_else(|| {
            let doc = self.to.doc;
            let same = n > 1 || level > 0 || self.to.inside;
            let near = self.to.near.filter(|id| same && self.numbers.is_empty() && !doc.lists[id].is_bullet());
            let id = near.unwrap_or(NEW + 1 + self.numbers.len() as u32);
            let def = near.map_or_else(
                || {
                    let mut l = ListDef::numbers();
                    l.levels[level].start = n;
                    Arc::new(l)
                },
                |id| doc.lists[&id].clone(),
            );
            self.out.lists.insert(id, def);
            self.numbers.push((id, [0; 9]));
            self.numbers.len() - 1
        });
        let l = &mut self.numbers[i];
        l.1[level] = n;
        l.1[level + 1..].fill(0);
        l.0
    }

    fn table(&mut self, lines: &[&str], set: &[Attr]) -> Result<(), (usize, String)> {
        let mut rows: Vec<(usize, Vec<String>)> = lines.iter().enumerate().map(|(i, l)| (i, cells(l))).collect();
        // `|---|:-:|` under the first row makes it a header that repeats on every page.
        let rule = |c: &String| c.contains("--") && c.chars().all(|c| "-: ".contains(c));
        let mut aligns = Vec::new();
        let header = rows.len() > 1 && rows[1].1.iter().all(rule);
        if header {
            aligns = rows.remove(1).1.iter().map(|c| match (c.trim().starts_with(':'), c.trim().ends_with(':')) {
                (true, true) => Align::Center,
                (false, true) => Align::Right,
                _ => Align::Left,
            }).collect();
        }
        let n = rows[0].1.len();
        let (at, e) = (rows[0].0, |e: String| (rows[0].0, e));
        let room = self.to.doc.page.text_width();
        let mut t = Table { cols: vec![room / n as f32; n], rows: Vec::new(), border: Some([0; 3]), align: Align::Left };
        for a in set {
            match a.0.as_str() {
                "widths" => {
                    let w: Vec<f32> = a.1.split(',').map(|v| num("widths", v.trim(), 1.0..2000.0)).collect::<Result<_, _>>().map_err(e)?;
                    if w.len() != n {
                        return Err((at, format!("{} widths for {n} columns", w.len())));
                    }
                    t.cols = w;
                }
                "border" => t.border = color(&a.1).map_err(e)?,
                "align" => {
                    let mut p = ParaProps::default();
                    para_attr(&mut p, a).map_err(e)?;
                    t.align = p.align;
                }
                _ => return Err(e(unknown(a))),
            }
        }
        // Word runs two tables that touch together into one.
        if self.out.paras.last().is_some_and(|p| p.props.cell.is_some()) {
            let n = &self.to.doc.styles[0];
            self.out.paras.push(Para::new(n.para.clone(), n.chars.clone().intern()));
        }
        let id = self.out.tables.len() as u32 + 1;
        for (r, (line, row)) in rows.iter().enumerate() {
            if row.len() != n {
                return Err((*line, format!("this row has {} cells, the first one has {n}", row.len())));
            }
            let mut out: Vec<CellProps> = Vec::new();
            for (c, text) in row.iter().enumerate() {
                let e = |e| (*line, e);
                let text = text.trim();
                if text == "<<" {
                    out.last_mut().ok_or_else(|| e("the first cell can't join the one before it".into()))?.span += 1;
                    continue;
                }
                let mut props = CellProps::default();
                let mut base = ParaProps { after: 0.0, line: LineSpacing::Multiple(1.0), ..self.to.doc.styles[0].para.clone() };
                base.align = aligns.get(c).copied().unwrap_or_default();
                base.cell = Some(CellRef { table: id, row: r, cell: out.len() });
                let mut chars = self.to.doc.styles[0].chars.clone();
                chars.bold |= header && r == 0;
                if text == "^^" {
                    props.vmerge = VMerge::Continue;
                    // The cell above starts the join, unless it is part of one already.
                    let up = r.checked_sub(1).and_then(|r| {
                        let mut g = 0;
                        t.rows[r].cells.iter_mut().find(|k| {
                            g += k.span;
                            g > c
                        })
                    });
                    let up = up.ok_or_else(|| e("there is no cell above to join".into()))?;
                    if up.vmerge == VMerge::None {
                        up.vmerge = VMerge::Start;
                    }
                }
                let mut rest = if text == "^^" { "" } else { text };
                if let Some((set, r)) = lead(rest).map_err(e)? {
                    rest = r.trim_start();
                    for a in &set {
                        if a.0 == "shade" {
                            props.shade = color(&a.1).map_err(e)?;
                        } else if !para_attr(&mut base, a).map_err(e)? && !char_attr(&mut chars, a).map_err(e)? {
                            return Err(e(unknown(a)));
                        }
                    }
                }
                out.push(props);
                for part in rest.split("<p>") {
                    let mut p = Para::new(base.clone(), chars.clone().intern());
                    self.inline(part, &chars, &mut p).map_err(e)?;
                    self.out.paras.push(p);
                }
            }
            t.rows.push(Row { cells: out, min_height: 0.0, header: header && r == 0 });
        }
        self.out.tables.insert(id, Arc::new(t));
        Ok(())
    }

    fn inline(&mut self, text: &str, base: &CharStyle, p: &mut Para) -> Result<(), String> {
        let t: Vec<char> = text.chars().collect();
        self.span(&t, base, p)?;
        if let Some(c) = p.chars.last() {
            p.end = c.s.plain().intern();
        }
        Ok(())
    }

    fn span(&mut self, t: &[char], s: &CharStyle, p: &mut Para) -> Result<(), String> {
        let style = s.clone().intern();
        let mut i = 0;
        let starts = |i: usize, w: &str| t[i..].iter().copied().take(w.len()).eq(w.chars());
        'next: while i < t.len() {
            if t[i] == '\\' && i + 1 < t.len() {
                p.chars.push(Ch { c: t[i + 1], s: style });
                i += 2;
                continue;
            }
            for (w, c) in [("<br>", LINE_BREAK), ("<tab>", '\t'), ("<page>", PAGE_BREAK)] {
                if starts(i, w) {
                    p.chars.push(Ch { c, s: style });
                    i += w.len();
                    continue 'next;
                }
            }
            for (w, o) in [("{page}", Obj::PageNumber), ("{pages}", Obj::PageCount)] {
                if starts(i, w) {
                    if self.to.part == Part::Body {
                        return Err(format!("{w} works in the header and footer only (write \\{w} for the word itself)"));
                    }
                    p.chars.push(Ch { c: OBJ, s: CharStyle { obj: Some(o), ..s.clone() }.intern() });
                    i += w.len();
                    continue 'next;
                }
            }
            for w in ["**", "*", "~~", "__"] {
                let n = w.len();
                if starts(i, w) && t.get(i + n).is_some_and(|c| !c.is_whitespace())
                    && let Some(end) = close(t, i + n, w)
                {
                    let mut inner = s.clone();
                    match w {
                        "**" => inner.bold = true,
                        "*" => inner.italic = true,
                        "~~" => inner.strike = true,
                        _ => inner.underline = true,
                    }
                    self.span(&t[i + n..end], &inner, p)?;
                    i = end + n;
                    continue 'next;
                }
            }
            let picture = starts(i, "![");
            if (picture || t[i] == '[')
                && let Some(end) = bracket(t, i + usize::from(picture))
            {
                let inner = &t[i + 1 + usize::from(picture)..end];
                let mut j = end + 1;
                let mut target = None;
                if t.get(j) == Some(&'(')
                    && let Some(k) = (j..t.len()).find(|&k| t[k] == ')')
                {
                    target = Some(t[j + 1..k].iter().collect::<String>());
                    j = k + 1;
                }
                let mut set = Vec::new();
                if t.get(j) == Some(&'{') && !["{page}", "{pages}"].iter().any(|w| starts(j, w)) {
                    let rest: String = t[j..].iter().collect();
                    let (inside, _) = braces(&rest).ok_or("the closing } is missing")?;
                    set = attrs(inside)?;
                    j += inside.chars().count() + 2;
                }
                if target.is_some() || !set.is_empty() {
                    if picture {
                        let from = target.ok_or("a picture needs a file: ![name](file.png)")?;
                        let c = self.picture(&from, &set, s)?;
                        p.chars.push(c);
                    } else {
                        let mut look = s.clone();
                        if let Some(url) = target {
                            (look.link, look.color, look.underline) = (Some(url.as_str().into()), Some(LINK), true);
                        }
                        for a in &set {
                            if !char_attr(&mut look, a)? {
                                return Err(unknown(a));
                            }
                        }
                        self.span(inner, &look, p)?;
                    }
                    i = j;
                    continue;
                }
            }
            p.chars.push(Ch { c: t[i], s: style });
            i += 1;
        }
        Ok(())
    }

    fn picture(&mut self, from: &str, set: &[Attr], s: &CharStyle) -> Result<Ch, String> {
        // `#3` is a picture that is in the document already.
        let img = match from.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
            Some(id) => self.to.doc.images.get(&id).cloned().ok_or_else(|| format!("the document has no picture {from}"))?,
            None => {
                let path = self.to.dir.join(from);
                let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                Arc::new(ImageData::from_bytes(bytes)?)
            }
        };
        let (pw, ph) = ((img.px.0 as f32 * 0.75).max(1.0), (img.px.1 as f32 * 0.75).max(1.0));
        let (mut w, mut h) = (None, None);
        for a in set {
            match a.0.as_str() {
                "width" => w = Some(num("width", &a.1, 1.0..2000.0)?),
                "height" => h = Some(num("height", &a.1, 1.0..2000.0)?),
                _ => return Err(unknown(a)),
            }
        }
        let page = &self.to.doc.page;
        let fit = (page.text_width() / pw).min(page.text_height() * 0.8 / ph).min(1.0);
        let (w, h) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ph / pw),
            (None, Some(h)) => (h * pw / ph, h),
            (None, None) => (pw * fit, ph * fit),
        };
        let id = self.out.images.len() as u32 + 1;
        self.out.images.insert(id, img);
        let size = |v: f32| (v * 20.0).round().max(20.0) as u32;
        Ok(Ch { c: OBJ, s: CharStyle { obj: Some(Obj::Image { id, w: size(w), h: size(h) }), ..s.clone() }.intern() })
    }
}

const LINK: Rgb = [0x05, 0x63, 0xC1];

/// Where the marker `w` that was opened before `from` closes again.
fn close(t: &[char], from: usize, w: &str) -> Option<usize> {
    let c = w.chars().next()?;
    let mut i = from;
    while i < t.len() {
        if t[i] == '\\' {
            i += 2;
            continue;
        }
        if t[i] != c {
            i += 1;
            continue;
        }
        let run = t[i..].iter().take_while(|x| **x == c).count();
        // In `***` the outer marker is the last one.
        let fits = if c == '*' { run >= 3 || run == w.len() } else { run >= 2 };
        if fits && i > from && !t[i - 1].is_whitespace() {
            return Some(i + run - w.len());
        }
        i += run;
    }
    None
}

fn bracket(t: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < t.len() {
        match t[i] {
            '\\' => i += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn cells(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let t = line.trim();
    let mut it = t.strip_prefix('|').unwrap_or(t).chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                out.last_mut().unwrap().push(c);
                out.last_mut().unwrap().extend(it.next());
            }
            '|' => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    if out.len() > 1 && out.last().is_some_and(|c| c.trim().is_empty()) {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// Writing

/// A header, footer or body as text: blocks with the paragraphs they stand for.
pub fn print(doc: &Doc, part: Part) -> Vec<(Range<usize>, String)> {
    let story = doc.story(part);
    let mut out = Vec::new();
    let mut count: BTreeMap<u32, [u32; 9]> = BTreeMap::new();
    let mut i = 0;
    while i < story.paras.len() {
        if let Some(r) = story.table_range(i) {
            out.push((r.clone(), print_table(doc, story, r.clone())));
            i = r.end;
            continue;
        }
        let p = &story.paras[i];
        let number = p.props.list.map(|(id, l)| {
            let c = count.entry(id).or_default();
            let l = (l as usize).min(8);
            let start = doc.lists.get(&id).and_then(|d| d.levels.get(l)).map_or(1, |l| l.start);
            c[l] = if c[l] == 0 { start.max(1) } else { c[l] + 1 };
            c[l + 1..].fill(0);
            c[l]
        });
        out.push((i..i + 1, print_para(doc, p, number)));
        i += 1;
    }
    out
}

fn print_para(doc: &Doc, p: &Para, number: Option<u32>) -> String {
    let def = doc.style(&p.props.style);
    let mut base = def.para.clone();
    let mut set = String::new();
    let mut mark = match def.name.as_str() {
        "Normal" => String::new(),
        "Heading 1" => "# ".into(),
        "Heading 2" => "## ".into(),
        "Heading 3" => "### ".into(),
        "Heading 4" => "#### ".into(),
        "Quote" => "> ".into(),
        n => {
            set = format!(" style={}", quoted(n));
            String::new()
        }
    };
    let mut indent = String::new();
    if let Some((id, level)) = p.props.list
        && let Some(l) = doc.lists.get(&id)
    {
        let bullet = l.levels.get(level as usize).is_none_or(|l| l.fmt == NumFmt::Bullet);
        if !mark.is_empty() {
            set = format!(" style={}", quoted(&def.name));
        }
        mark = if bullet { "- ".into() } else { format!("{}. ", number.unwrap_or(1)) };
        indent = "  ".repeat(level as usize);
        if let Some(l) = l.levels.get(level as usize) {
            (base.left, base.first) = (l.left, -l.hanging);
        }
    }
    let rule = p.is_empty() && p.props.bottom_line == Some([0; 3]) && mark.is_empty();
    if rule {
        base.bottom_line = p.props.bottom_line;
    }
    set += &para_set(&p.props, &base);
    let mut text = inline(doc, p, &def.chars);
    if rule {
        text = "---".into();
    } else if text == "<page>" {
        text = "===".into();
    } else if mark.is_empty() {
        text = guard(text);
    }
    let set = set.trim_start();
    match (set.is_empty(), mark.is_empty() && text.is_empty()) {
        (true, true) => "{}".into(),
        (true, false) => format!("{indent}{mark}{text}"),
        _ => format!("{indent}{{{set}}}{mark}{text}"),
    }
}

/// Keep ordinary text from looking like a heading, list or command.
fn guard(t: String) -> String {
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if t.starts_with(['#', '-', '>', '|', '=', '@', ' ', '\t']) {
        format!("\\{t}")
    } else if digits > 0 && t[digits..].starts_with(". ") {
        format!("{}\\{}", &t[..digits], &t[digits..])
    } else {
        t
    }
}

fn para_set(p: &ParaProps, base: &ParaProps) -> String {
    let mut o = String::new();
    let mut add = |k: &str, v: String| o += &if v.is_empty() { format!(" {k}") } else { format!(" {k}={v}") };
    let col = |c: Option<Rgb>| c.map_or("none".into(), hex);
    let flag = |on: bool| if on { String::new() } else { "off".into() };
    if p.align != base.align {
        add("align", ["left", "center", "right", "justify"][p.align as usize].into());
    }
    for (k, a, b) in [("left", p.left, base.left), ("right", p.right, base.right), ("first", p.first, base.first), ("before", p.before, base.before), ("after", p.after, base.after)] {
        if (a - b).abs() > 0.02 {
            add(k, short(a));
        }
    }
    if p.line != base.line {
        add("line", match p.line {
            LineSpacing::Multiple(v) => short(v),
            LineSpacing::Exact(v) => format!("{}pt", short(v)),
            LineSpacing::AtLeast(v) => format!("{}pt+", short(v)),
        });
    }
    if p.shade != base.shade {
        add("shade", col(p.shade));
    }
    if p.bottom_line != base.bottom_line {
        add("rule", col(p.bottom_line));
    }
    if p.page_break_before != base.page_break_before {
        add("break", flag(p.page_break_before));
    }
    if p.keep_next != base.keep_next {
        add("keep", flag(p.keep_next));
    }
    if p.tabs != base.tabs {
        let one = |t: &Tab| format!("{}{}{}", short(t.pos), ["", "c", "r"][t.kind as usize], if t.dots { "." } else { "" });
        let all: Vec<_> = p.tabs.iter().map(one).collect();
        add("tabs", if all.is_empty() { "off".into() } else { all.join(",") });
    }
    o
}

fn char_set(s: &CharStyle, base: &CharStyle) -> String {
    let mut o = String::new();
    for (k, a, b) in [("b", s.bold, base.bold), ("i", s.italic, base.italic), ("u", s.underline, base.underline), ("s", s.strike, base.strike), ("caps", s.caps, base.caps)] {
        if a != b {
            o += &format!(" {k}{}", if a { "" } else { "=off" });
        }
    }
    if s.vert != base.vert {
        o += match s.vert {
            Vert::Super => " sup",
            Vert::Sub => " sub",
            Vert::Normal => " sup=off",
        };
    }
    if s.color != base.color {
        o += &format!(" color={}", s.color.map_or("auto".into(), hex));
    }
    if s.highlight != base.highlight {
        o += &format!(" mark={}", s.highlight.map_or("none".into(), hex));
    }
    if s.size != base.size {
        o += &format!(" size={}", short(s.points()));
    }
    if s.font != base.font {
        o += &format!(" font={}", quoted(&s.font));
    }
    if s.link != base.link {
        o += &format!(" link={}", quoted(s.link.as_deref().unwrap_or_default()));
    }
    o.trim_start().to_owned()
}

fn inline(doc: &Doc, p: &Para, base: &CharStyle) -> String {
    let mut o = String::new();
    for r in p.runs() {
        let s = p.chars[r.start].s;
        if let Some(Obj::Image { id, w, h }) = s.obj {
            let n = doc.images.get(&id).map_or(String::new(), |i| format!("{} picture", i.ext));
            r.for_each(|_| o += &format!("![{n}](#{id}){{width={} height={}}}", short(w as f32 / 20.0), short(h as f32 / 20.0)));
            continue;
        }
        let mut t = String::new();
        for c in &p.chars[r] {
            match (c.c, s.obj) {
                (_, Some(Obj::PageNumber)) => t += "{page}",
                (_, Some(Obj::PageCount)) => t += "{pages}",
                (LINE_BREAK, _) => t += "<br>",
                (PAGE_BREAK, _) => t += "<page>",
                ('\t', _) => t += "<tab>",
                (c @ ('\\' | '*' | '[' | ']' | '{' | '}' | '<' | '~' | '|'), _) => t.extend(['\\', c]),
                ('_', _) if t.ends_with('_') => t += "\\_",
                (c, _) => t.push(c),
            }
        }
        let linked = s.link.is_some() && !s.link.as_ref().unwrap().contains(')');
        let link_look = CharStyle { link: s.link.clone(), color: Some(LINK), underline: true, ..base.clone() };
        let set = char_set(s, if linked { &link_look } else { base });
        // Short forms, where they can't be mistaken for anything else.
        let clear = !t.starts_with(char::is_whitespace) && !t.ends_with(char::is_whitespace) && !o.ends_with(['*', '~', '_', '\\']);
        o += &match (linked, set.as_str()) {
            (true, "") => format!("[{t}]({})", s.link.as_ref().unwrap()),
            (true, _) => format!("[{t}]({}){{{set}}}", s.link.as_ref().unwrap()),
            (_, "") => t,
            (_, "b") if clear => format!("**{t}**"),
            (_, "i") if clear => format!("*{t}*"),
            _ => format!("[{t}]{{{set}}}"),
        };
    }
    o
}

fn print_table(doc: &Doc, story: &Story, r: Range<usize>) -> String {
    let id = story.paras[r.start].props.cell.unwrap().table;
    let t = &story.tables[&id];
    let widths: Vec<_> = t.cols.iter().map(|w| short(*w)).collect();
    let mut o = format!("{{widths={}", widths.join(","));
    if t.border != Some([0; 3]) {
        o += &format!(" border={}", t.border.map_or("none".into(), hex));
    }
    if t.align != Align::Left {
        o += &format!(" align={}", ["left", "center", "right", "justify"][t.align as usize]);
    }
    o += "}";
    let normal = &doc.styles[0];
    let plain = ParaProps { after: 0.0, line: LineSpacing::Multiple(1.0), ..normal.para.clone() };
    // Under a header row, a column says once how it is aligned.
    let mut count = vec![[0; 3]; t.cols.len()];
    for p in story.paras[r.clone()].iter().filter(|_| t.rows[0].header) {
        let c = p.props.cell.unwrap();
        if let Some(n) = count.get_mut(t.grid_col(c.row, c.cell)).and_then(|n| n.get_mut(p.props.align as usize)) {
            *n += 1;
        }
    }
    let most = |n: [usize; 3]| match n {
        [l, c, r] if r > l && r > c => Align::Right,
        [l, c, _] if c > l => Align::Center,
        _ => Align::Left,
    };
    let aligns: Vec<Align> = count.into_iter().map(most).collect();
    for (ri, row) in t.rows.iter().enumerate() {
        let head = row.header && ri == 0;
        let chars = CharStyle { bold: normal.chars.bold || head, ..normal.chars.clone() };
        o += "\n|";
        for (ci, c) in row.cells.iter().enumerate() {
            let at = Some(CellRef { table: id, row: ri, cell: ci });
            let paras: Vec<_> = story.paras[r.clone()].iter().filter(|p| p.props.cell == at).collect();
            let align = aligns.get(t.grid_col(ri, ci)).copied().unwrap_or_default();
            let base = ParaProps { align, ..plain.clone() };
            let mut set = paras.first().map_or(String::new(), |p| para_set(&ParaProps { shade: None, ..p.props.clone() }, &base));
            if let Some(s) = c.shade {
                set += &format!(" shade={}", hex(s));
            }
            let text: Vec<_> = paras.iter().map(|p| inline(doc, p, &chars)).collect();
            let mut text = text.join("<p>");
            if c.vmerge == VMerge::Continue && text.is_empty() {
                (text, set) = ("^^".into(), String::new());
            }
            let set = set.trim_start();
            o += &if set.is_empty() { format!(" {text} |") } else { format!(" {{{set}}}{text} |") };
            o += &" << |".repeat(c.span - 1);
        }
        if head {
            let mark = |a: &Align| ["---|", ":---:|", "---:|"][*a as usize];
            o += &format!("\n|{}", aligns.iter().map(mark).collect::<String>());
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Editor;

    fn load(text: &str) -> Doc {
        let mut e = Editor::new(Doc::default());
        let to = Into { doc: &e.doc, dir: Path::new("."), part: Part::Body, near: None, inside: false };
        let f = parse(text, &to).unwrap();
        e.replace_paras(0..1, None, &f).unwrap();
        e.doc
    }

    fn show(d: &Doc) -> String {
        print(d, Part::Body).into_iter().map(|b| b.1).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn text_comes_back_the_same() {
        let text = "\
{style=Title align=center}A *fine* **title**
# One
Plain, **bold**, *italic*, [both]{b i}, [big red]{color=#FF0000 size=20 font=\"Courier New\"} end.
See [the site](https://a.b/c?d=1) and H[2]{sub}O<br>next<tab>line.
- a
- b
  - c
1. one
2. two
  1. inner
3. three
1. again
{}
---
\\- not a list, 2 \\* 3, \\[x\\], a\\\\b
3\\. not a number
===
{before=12 after=0 line=1.5 shade=#EEEEEE tabs=100,200c,300r.}Set
{widths=100,200,50 border=#CCCCCC}
| Name | Amount | x |
|---|---:|:---:|
| {align=right}a | {shade=#FFFF00}b\\|c | d<p>e |
| wide | << | ^^ |
> Quoted";
        let d = load(text);
        assert_eq!(show(&d), text);
        let lists: Vec<_> = d.body.paras.iter().filter_map(|p| p.props.list).collect();
        assert_eq!(lists[3].0, lists[6].0, "the inner list doesn't break the outer one");
        assert_ne!(lists[6].0, lists[7].0, "1. starts over");
        // And through a Word file.
        let (back, lost) = crate::docx::read(&crate::docx::write(&d).unwrap()).unwrap();
        assert!(lost.is_empty(), "{lost:?}");
        assert_eq!(show(&back), text);
    }

    #[test]
    fn everything_the_app_can_make_survives() {
        let d = crate::docx::full_example();
        let text = show(&d);
        let mut e = Editor::new(d);
        let n = e.doc.body.paras.len();
        let to = Into { doc: &e.doc, dir: Path::new("."), part: Part::Body, near: None, inside: false };
        let f = parse(&text, &to).unwrap_or_else(|(l, e)| panic!("{}: {e}", text.lines().nth(l).unwrap()));
        e.replace_paras(0..n, None, &f).unwrap();
        let again = show(&e.doc);
        // Pictures get new numbers.
        let strip = |s: &str| s.split("](#").enumerate().map(|(i, p)| if i == 0 { p } else { p.split_once(')').unwrap().1 }).collect::<String>();
        assert_eq!(strip(&again), strip(&text));
    }

    #[test]
    fn page_numbers_in_a_footer() {
        let mut e = Editor::new(Doc::default());
        e.set_part(Part::Footer);
        let to = Into { doc: &e.doc, dir: Path::new("."), part: Part::Footer, near: None, inside: false };
        let f = parse("Page {page} of **{pages}**", &to).unwrap();
        e.replace_paras(0..1, None, &f).unwrap();
        let (back, lost) = crate::docx::read(&crate::docx::write(&e.doc).unwrap()).unwrap();
        assert!(lost.is_empty());
        assert_eq!(print(&back, Part::Footer)[0].1, "Page {page} of **{pages}**");
    }

    #[test]
    fn mistakes_are_explained() {
        let d = Doc::default();
        let to = Into { doc: &d, dir: Path::new("."), part: Part::Body, near: None, inside: false };
        let err = |t: &str| parse(t, &to).err().unwrap_or_else(|| panic!("{t} was accepted"));
        assert_eq!(err("ok\n{colour=red}x").0, 1);
        assert!(err("{style=Fancy}x").1.contains("Heading 1"));
        assert_eq!(err("| a | b |\n| c |").0, 1);
        assert!(err("![x](missing.png)").1.contains("missing.png"));
        for t in ["{size=NaN}x", "{color=#12}x", "{left=1e30}x", "| << |", "| ^^ |", "{font=\"x", "{page}", "{widths=1,2}\n| a |"] {
            err(t);
        }
        // Unfinished markers are just text.
        for t in ["2 * 3 * 4", "a ** b", "[x] y", "**", "*", "[", "\\", "![a", "__init", "~~", "\\{page}"] {
            assert_eq!(parse(t, &to).unwrap().paras.len(), 1, "{t}");
        }
        assert_eq!(parse("2 * 3 * 4", &to).unwrap().paras[0].text(), "2 * 3 * 4");
    }
}
