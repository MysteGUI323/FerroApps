//! `.docx` to document. Whatever FerroDoc can't keep is reported, so nothing disappears silently.

use std::collections::{BTreeSet, HashMap};
use std::io::{Cursor, Read};
use std::sync::Arc;

use roxmltree::{Document, Node};
use zip::ZipArchive;

use super::HIGHLIGHTS;
use crate::model::*;

/// Largest single part we unpack, so a hostile file can't fill the memory.
const MAX_PART: u64 = 512 << 20;
const MAX_DEPTH: usize = 60;

/// Elements that only carry bookkeeping, or that the regenerated file doesn't need.
const HARMLESS: [&str; 52] = [
    "proofErr", "lastRenderedPageBreak", "bookmarkEnd", "commentRangeStart", "commentRangeEnd", "permStart", "permEnd",
    "rPr", "pPr", "tblPr", "tblGrid", "trPr", "tcPr", "tblPrEx", "sdtPr", "sdtEndPr", "smartTagPr", "customXmlPr",
    "annotationRef", "footnoteRef", "endnoteRef", "separator", "continuationSeparator", "bCs", "iCs", "szCs", "lang",
    "noProof", "kern", "rtl", "cs", "webHidden", "specVanish", "keepLines", "widowControl", "suppressLineNumbers",
    "suppressAutoHyphens", "outlineLvl", "adjustRightInd", "snapToGrid", "autoSpaceDE", "autoSpaceDN", "wordWrap",
    "overflowPunct", "topLinePunct", "kinsoku", "cnfStyle", "mirrorIndents", "textAlignment", "divId", "eastAsianLayout",
    "fitText",
];

type Zip<'a> = ZipArchive<Cursor<&'a [u8]>>;

#[derive(Clone)]
struct Rel {
    kind: String,
    target: String,
    external: bool,
}

type Rels = HashMap<String, Rel>;

struct RawStyle<'a> {
    kind: &'a str,
    name: String,
    based_on: Option<&'a str>,
    node: Node<'a, 'a>,
}

#[derive(Default, Clone)]
struct RawLevel {
    level: Option<ListLevel>,
    style: Option<String>,
}

struct Field {
    instr: String,
    /// Past the "separate" mark: we are in the field's shown result.
    result: bool,
    link: Option<Arc<str>>,
    /// Page numbers are live, so their stored result is skipped.
    live: bool,
}

/// Where new paragraphs go.
struct Sink {
    story: Story,
    cell: Option<CellRef>,
    table_style: Option<String>,
    /// Formatting that a table style gives this cell's text.
    cell_look: Vec<String>,
    page_break: bool,
}

struct Reader<'a, 'z> {
    zip: Zip<'z>,
    styles: HashMap<&'a str, RawStyle<'a>>,
    default_style: &'a str,
    defaults: (CharStyle, ParaProps),
    theme: (Option<String>, Option<String>),
    /// List each `numId` maps to.
    nums: HashMap<String, u32>,
    level_styles: HashMap<(u32, String), u8>,
    doc: Doc,
    lost: BTreeSet<String>,
    rels: Rels,
    images: HashMap<String, u32>,
    fields: Vec<Field>,
    part: Part,
    depth: usize,
    resolved: HashMap<(String, Option<String>), (CharStyle, ParaProps)>,
}

pub fn read(bytes: &[u8]) -> Result<(Doc, Vec<String>), String> {
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return Err("This is an old .doc file or a password-protected document. FerroDoc can only open unprotected .docx files.".into());
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| "This isn't a Word document, or the file is damaged.".to_owned())?;
    let root = read_rels(&mut zip, "", "");
    let main = root.values().find(|r| r.kind == "officeDocument").map_or("word/document.xml".to_owned(), |r| r.target.clone());
    let main_xml = text(&mut zip, &main).ok_or("This file has no Word document inside.")?;
    let main_doc = parse(&main_xml)?;
    let base = main.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned());
    let file = main.rsplit('/').next().unwrap_or(&main).to_owned();
    let rels = read_rels(&mut zip, &base, &file);

    let mut part = |kind: &str| rels.values().find(|r| r.kind == kind && !r.external).and_then(|r| text(&mut zip, &r.target));
    let styles_xml = part("styles").unwrap_or_else(|| "<none/>".into());
    let numbering_xml = part("numbering").unwrap_or_else(|| "<none/>".into());
    let theme_xml = part("theme").unwrap_or_else(|| "<none/>".into());
    let settings_xml = part("settings").unwrap_or_else(|| "<none/>".into());
    let styles_doc = parse(&styles_xml)?;
    let numbering_doc = parse(&numbering_xml)?;
    let core = root.values().find(|r| r.kind == "core-properties").and_then(|r| bytes_of(&mut zip, &r.target));

    let mut lost = BTreeSet::new();
    let names: Vec<String> = zip.file_names().flatten().map(|n| n.into_owned()).collect();
    let mut note = |has: bool, what: &str| _ = has && lost.insert(what.to_owned());
    note(names.iter().any(|n| n.ends_with("vbaProject.bin")), "macros");
    note(names.iter().any(|n| n.contains("_xmlsignatures/")), "digital signature");
    let mut settings_even = false;
    if let Ok(s) = parse(&settings_xml) {
        let has = |n: &str| s.root_element().children().any(|c| w(c, n));
        note(has("mailMerge"), "mail merge settings");
        note(has("documentProtection") || has("writeProtection"), "editing restrictions");
        settings_even = has("evenAndOddHeaders");
    }

    let mut r = Reader {
        zip,
        styles: HashMap::new(),
        default_style: "Normal",
        // What Word assumes when a file doesn't say otherwise.
        defaults: (CharStyle { font: "Times New Roman".into(), size: 20, ..Default::default() }, ParaProps::default()),
        theme: theme_fonts(&theme_xml),
        nums: HashMap::new(),
        level_styles: HashMap::new(),
        doc: Doc { core: core.map(Arc::new), ..Doc::default() },
        lost,
        rels,
        images: HashMap::new(),
        fields: Vec::new(),
        part: Part::Body,
        depth: 0,
        resolved: HashMap::new(),
    };
    r.numbering(numbering_doc.root_element());
    r.read_styles(styles_doc.root_element());

    let body = main_doc.root_element().children().find(|n| w(*n, "body")).ok_or("This Word document has no text part.")?;
    if main_doc.root_element().children().any(|n| w(n, "background")) {
        r.lose("page background colour");
    }
    r.doc.body = r.story(body);
    r.sections(body, settings_even);
    Ok((r.doc, r.lost.into_iter().collect()))
}

// ---------------------------------------------------------------------------
// Package

fn bytes_of(zip: &mut Zip, name: &str) -> Option<Vec<u8>> {
    let f = zip.by_name(name.trim_start_matches('/')).ok()?;
    if f.size() > MAX_PART {
        return None;
    }
    let mut out = Vec::new();
    f.take(MAX_PART).read_to_end(&mut out).ok()?;
    Some(out)
}

fn text(zip: &mut Zip, name: &str) -> Option<String> {
    let b = bytes_of(zip, name)?;
    if b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) {
        let be = b[0] == 0xFE;
        let units = b[2..].as_chunks::<2>().0.iter().map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
        return Some(char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect());
    }
    Some(String::from_utf8_lossy(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&b)).into_owned())
}

fn parse(xml: &str) -> Result<Document<'_>, String> {
    Document::parse(xml).map_err(|e| format!("This Word document is damaged: {e}"))
}

fn read_rels(zip: &mut Zip, base: &str, file: &str) -> Rels {
    let dir = if base.is_empty() { String::new() } else { format!("{base}/") };
    let Some(xml) = text(zip, &format!("{dir}_rels/{file}.rels")) else { return Rels::new() };
    let Ok(doc) = parse(&xml) else { return Rels::new() };
    let rel = |n: Node| {
        let external = n.attribute("TargetMode") == Some("External");
        let target = n.attribute("Target")?;
        let target = if external { target.to_owned() } else { join(base, target) };
        let kind = n.attribute("Type")?.rsplit('/').next()?.to_owned();
        Some((n.attribute("Id")?.to_owned(), Rel { kind, target, external }))
    };
    doc.root_element().children().filter_map(rel).collect()
}

fn join(base: &str, target: &str) -> String {
    if let Some(t) = target.strip_prefix('/') {
        return t.to_owned();
    }
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for s in target.split('/') {
        match s {
            ".." => _ = parts.pop(),
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn theme_fonts(xml: &str) -> (Option<String>, Option<String>) {
    let Ok(doc) = parse(xml) else { return (None, None) };
    let find = |kind: &str| {
        let font = doc.descendants().find(|n| n.tag_name().name() == kind)?;
        let face = font.children().find(|n| n.tag_name().name() == "latin")?.attribute("typeface")?;
        (!face.is_empty()).then(|| face.to_owned())
    };
    (find("majorFont"), find("minorFont"))
}

// ---------------------------------------------------------------------------
// XML helpers

fn w(n: Node, name: &str) -> bool {
    n.tag_name().name() == name && n.tag_name().namespace().is_some_and(|s| s.contains("wordprocessingml"))
}

fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|c| w(*c, name))
}

/// An attribute by local name: Word prefixes them, some other programs don't.
fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

fn val<'a>(n: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    attr(child(n, name)?, "val")
}

fn on(n: Node) -> bool {
    !matches!(attr(n, "val"), Some("0" | "false" | "off" | "none"))
}

/// Twentieths of a point, or a length with a unit, in points.
fn twips(s: &str) -> Option<f32> {
    let units = [("pt", 1.0), ("in", 72.0), ("cm", 72.0 / 2.54), ("mm", 72.0 / 25.4), ("pc", 12.0)];
    for (u, k) in units {
        if let Some(v) = s.strip_suffix(u) {
            return v.trim().parse::<f32>().ok().map(|v| v * k).filter(|v| v.is_finite());
        }
    }
    s.parse::<f32>().ok().map(|v| v.clamp(-40000.0, 40000.0) / 20.0).filter(|v| v.is_finite())
}

fn len(n: Node, names: &[&str]) -> Option<f32> {
    names.iter().find_map(|k| attr(n, k)).and_then(twips)
}

fn hex(s: &str) -> Option<Rgb> {
    if s.len() != 6 || !s.is_ascii() {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn shade(n: Node) -> Option<Rgb> {
    if attr(n, "val") == Some("solid") {
        return attr(n, "color").and_then(hex);
    }
    attr(n, "fill").and_then(hex)
}

fn line_color(n: Node) -> Option<Rgb> {
    match attr(n, "val") {
        None | Some("nil" | "none") => None,
        _ => Some(attr(n, "color").and_then(hex).unwrap_or([0; 3])),
    }
}

/// Bullets from Word's symbol fonts, as ordinary characters.
fn plain_bullet(text: &str) -> String {
    let map = |c| match c {
        '\u{F0B7}' | '\u{F09F}' | '\u{B7}' => '•',
        '\u{F0A7}' | '\u{A7}' | '\u{F06E}' => '▪',
        '\u{F0D8}' => '➢',
        '\u{F0FC}' => '✓',
        '\u{F076}' => '❖',
        '\u{F0E0}' => '→',
        '\u{F0A8}' | '\u{F06F}' => '□',
        '\u{F02D}' => '–',
        'o' => '○',
        '\u{F000}'..='\u{F0FF}' => '•',
        c => c,
    };
    if text.chars().count() == 1 { text.chars().map(map).collect() } else { text.to_owned() }
}

// ---------------------------------------------------------------------------

impl<'a> Reader<'a, '_> {
    fn lose(&mut self, what: &str) {
        self.lost.insert(what.to_owned());
    }

    fn unknown(&mut self, n: Node) {
        if n.is_element() && !HARMLESS.contains(&n.tag_name().name()) {
            self.lose(&format!("content of the type \"{}\"", n.tag_name().name()));
        }
    }

    // -- styles and lists ----------------------------------------------------

    fn read_styles(&mut self, root: Node<'a, 'a>) {
        let mut order = Vec::new();
        for s in root.children().filter(|n| w(*n, "style")) {
            let Some(id) = attr(s, "styleId") else { continue };
            let kind = attr(s, "type").unwrap_or("paragraph");
            if kind == "paragraph" {
                if attr(s, "default").is_some_and(|v| v == "1" || v == "true") {
                    self.default_style = id;
                    order.insert(0, id);
                } else {
                    order.push(id);
                }
            }
            let name = val(s, "name").unwrap_or(id).to_owned();
            self.styles.insert(id, RawStyle { kind, name, based_on: val(s, "basedOn"), node: s });
        }
        if let Some(d) = child(root, "docDefaults") {
            let (mut c, mut p) = self.defaults.clone();
            if let Some(n) = child(d, "rPrDefault").and_then(|n| child(n, "rPr")) {
                self.char_props(n, &mut c);
            }
            if let Some(n) = child(d, "pPrDefault").and_then(|n| child(n, "pPr")) {
                self.para_props(n, &mut p, "");
            }
            self.defaults = (c, p);
        }
        if order.is_empty() {
            return; // no styles in the file: keep FerroDoc's own
        }
        let mut defs: Vec<StyleDef> = Vec::new();
        for id in order {
            let (chars, para) = self.resolve(id, None);
            let name = &self.styles[id].name;
            let name = match name.strip_prefix("heading ") {
                Some(n) => format!("Heading {n}"),
                None => name.clone(),
            };
            defs.push(StyleDef { id: id.into(), name, chars, para });
        }
        // Offer the usual headings even if the file doesn't define them, in its own font.
        for mut s in default_styles() {
            if !defs.iter().any(|d| d.name.eq_ignore_ascii_case(&s.name) || d.id == s.id) && &*s.id != "Normal" {
                s.chars.font = defs[0].chars.font.clone();
                defs.push(s);
            }
        }
        self.doc.styles = Arc::new(defs);
    }

    /// A paragraph style with everything it inherits, optionally inside a table style.
    fn resolve(&mut self, id: &str, table: Option<&str>) -> (CharStyle, ParaProps) {
        let key = (id.to_owned(), table.map(str::to_owned));
        if let Some(r) = self.resolved.get(&key) {
            return r.clone();
        }
        let (mut c, mut p) = self.defaults.clone();
        for (id, kind) in table.map(|t| (t, "table")).into_iter().chain([(id, "paragraph")]) {
            for n in self.chain(id, kind) {
                if let Some(x) = child(n, "rPr") {
                    self.char_props(x, &mut c);
                }
                if let Some(x) = child(n, "pPr") {
                    self.para_props(x, &mut p, id);
                }
            }
        }
        p.style = if self.styles.contains_key(id) { id.into() } else { self.default_style.into() };
        self.resolved.insert(key, (c.clone(), p.clone()));
        (c, p)
    }

    /// Definitions a style builds on, furthest ancestor first.
    fn chain(&self, id: &str, kind: &str) -> Vec<Node<'a, 'a>> {
        let mut out = Vec::new();
        let mut at = self.styles.get(id);
        while let Some(s) = at.filter(|s| s.kind == kind && out.len() < 30) {
            out.push(s.node);
            at = s.based_on.and_then(|b| self.styles.get(b));
        }
        out.reverse();
        out
    }

    fn numbering(&mut self, root: Node<'a, 'a>) {
        let mut abstracts: HashMap<&str, Vec<RawLevel>> = HashMap::new();
        for a in root.children().filter(|n| w(*n, "abstractNum")) {
            let mut levels = vec![RawLevel::default(); 9];
            for l in a.children().filter(|n| w(*n, "lvl")) {
                let i = attr(l, "ilvl").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                if i < 9 {
                    levels[i] = RawLevel { level: Some(read_level(l, i)), style: val(l, "pStyle").map(str::to_owned) };
                }
            }
            abstracts.insert(attr(a, "abstractNumId").unwrap_or(""), levels);
        }
        let mut shared: HashMap<&str, u32> = HashMap::new();
        for n in root.children().filter(|n| w(*n, "num")) {
            let (Some(id), Some(abs)) = (attr(n, "numId"), val(n, "abstractNumId")) else { continue };
            let Some(mut levels) = abstracts.get(abs).cloned() else { continue };
            let mut own = false;
            for o in n.children().filter(|n| w(*n, "lvlOverride")) {
                let i = attr(o, "ilvl").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(8);
                if let Some(l) = child(o, "lvl") {
                    levels[i].level = Some(read_level(l, i));
                    own = true;
                }
                if let Some(s) = val(o, "startOverride").and_then(|v| v.parse().ok()) {
                    own = true;
                    if let Some(l) = &mut levels[i].level {
                        l.start = s;
                    }
                }
            }
            // Lists built on the same definition count on together unless one restarts.
            if let Some(&list) = shared.get(abs).filter(|_| !own) {
                self.nums.insert(id.to_owned(), list);
                continue;
            }
            let fallback = ListDef::numbers();
            let def = ListDef {
                levels: levels.iter().enumerate().map(|(i, l)| l.level.clone().unwrap_or(fallback.levels[i].clone())).collect(),
            };
            let list = self.doc.add_list(Arc::new(def));
            for (i, l) in levels.iter().enumerate() {
                if let Some(s) = &l.style {
                    self.level_styles.insert((list, s.clone()), i as u8);
                }
            }
            self.nums.insert(id.to_owned(), list);
            if !own {
                shared.insert(abs, list);
            }
        }
    }

    fn char_props(&mut self, n: Node<'a, 'a>, s: &mut CharStyle) {
        if let Some(id) = val(n, "rStyle") {
            for x in self.chain(id, "character") {
                if let Some(x) = child(x, "rPr") {
                    self.char_props(x, s);
                }
            }
        }
        for p in n.children().filter(Node::is_element) {
            let v = attr(p, "val");
            match p.tag_name().name() {
                "rFonts" => {
                    let theme = attr(p, "asciiTheme").or(attr(p, "hAnsiTheme"));
                    let themed = theme.and_then(|t| if t.starts_with("major") { self.theme.0.as_deref() } else { self.theme.1.as_deref() });
                    if let Some(f) = themed.or(attr(p, "ascii")).or(attr(p, "hAnsi")).filter(|f| !f.is_empty()) {
                        s.font = f.into();
                    }
                }
                "sz" => {
                    if let Some(v) = v.and_then(|v| v.parse::<f32>().ok()).filter(|v| *v >= 1.0) {
                        s.size = v.min(3276.0) as u16;
                    }
                }
                "b" => s.bold = on(p),
                "i" => s.italic = on(p),
                "caps" => s.caps = on(p),
                "strike" => s.strike = on(p),
                "dstrike" => s.strike |= on(p),
                "u" => {
                    s.underline = on(p);
                    if !matches!(v, None | Some("single" | "none" | "words")) {
                        self.lose("special underlines (they become plain ones)");
                    }
                }
                "color" => s.color = v.and_then(hex),
                "highlight" => s.highlight = v.and_then(|v| HIGHLIGHTS.iter().find(|h| h.0 == v)).map(|h| h.1),
                "shd" => s.highlight = shade(p).or(s.highlight.filter(|_| child(n, "highlight").is_some())),
                "vertAlign" => {
                    s.vert = match v {
                        Some("superscript") => Vert::Super,
                        Some("subscript") => Vert::Sub,
                        _ => Vert::Normal,
                    }
                }
                "rStyle" => {}
                "smallCaps" | "spacing" | "w" | "position" | "effect" | "outline" | "shadow" | "emboss" | "imprint" | "bdr" | "em" => {
                    if on(p) && v != Some("100") {
                        self.lose("text effects such as small capitals, shadows or character spacing");
                    }
                }
                "vanish" if on(p) => self.lose("hidden text (it becomes visible)"),
                "vanish" => {}
                "ins" | "del" | "rPrChange" | "moveFrom" | "moveTo" => self.lose("tracked changes (they are accepted)"),
                _ if p.tag_name().namespace().is_some_and(|s| s.contains("microsoft")) => {} // ligature and glow settings
                _ => self.unknown(p),
            }
        }
    }

    fn para_props(&mut self, n: Node<'a, 'a>, p: &mut ParaProps, style: &str) {
        // Indents of a list level come first, the paragraph's own indents override them.
        if let Some(num) = child(n, "numPr") {
            let id = val(num, "numId");
            let list = match id {
                Some(id) => self.nums.get(id).copied(),
                None => p.list.map(|l| l.0),
            };
            if let Some(list) = list {
                let own = self.level_styles.get(&(list, style.to_owned())).copied();
                let level = val(num, "ilvl").and_then(|v| v.parse().ok()).or(own).unwrap_or(0).min(8);
                p.list = Some((list, level));
                let l = &self.doc.lists[&list].levels[level as usize];
                (p.left, p.first) = (l.left, -l.hanging);
            } else if id.is_some() {
                p.list = None;
            }
        }
        for c in n.children().filter(Node::is_element) {
            let v = attr(c, "val");
            match c.tag_name().name() {
                "jc" => {
                    p.align = match v {
                        Some("center") => Align::Center,
                        Some("right" | "end") => Align::Right,
                        Some("both" | "distribute") => Align::Justify,
                        _ => Align::Left,
                    }
                }
                "ind" => {
                    p.left = len(c, &["left", "start"]).unwrap_or(p.left);
                    p.right = len(c, &["right", "end"]).unwrap_or(p.right);
                    if let Some(h) = len(c, &["hanging"]) {
                        p.first = -h;
                    } else if let Some(f) = len(c, &["firstLine"]) {
                        p.first = f;
                    }
                }
                "spacing" => {
                    let auto = |k| matches!(attr(c, k), Some("1" | "true" | "on"));
                    p.before = if auto("beforeAutospacing") { 14.0 } else { len(c, &["before"]).unwrap_or(p.before).max(0.0) };
                    p.after = if auto("afterAutospacing") { 14.0 } else { len(c, &["after"]).unwrap_or(p.after).max(0.0) };
                    if let Some(l) = len(c, &["line"]).filter(|l| *l > 0.0) {
                        p.line = match attr(c, "lineRule") {
                            Some("exact") => LineSpacing::Exact(l),
                            Some("atLeast") => LineSpacing::AtLeast(l),
                            _ => LineSpacing::Multiple((l * 20.0).round() / 240.0),
                        };
                    }
                }
                "pageBreakBefore" => p.page_break_before = on(c),
                "keepNext" => p.keep_next = on(c),
                "contextualSpacing" => p.contextual = on(c),
                "tabs" => {
                    for t in c.children().filter(|t| w(*t, "tab")) {
                        let Some(at) = len(t, &["pos"]) else { continue };
                        p.tabs.retain(|t| (t.pos - at).abs() > 0.5);
                        let kind = match attr(t, "val") {
                            Some("clear" | "bar") => continue,
                            Some("center") => TabKind::Center,
                            Some("right" | "end" | "decimal") => TabKind::Right,
                            _ => TabKind::Left,
                        };
                        let dots = !matches!(attr(t, "leader"), None | Some("none"));
                        p.tabs.push(Tab { pos: at, kind, dots });
                    }
                    p.tabs.sort_by(|a, b| a.pos.total_cmp(&b.pos));
                }
                "shd" => p.shade = shade(c),
                "pBdr" => {
                    for b in c.children().filter(Node::is_element) {
                        match b.tag_name().name() {
                            "bottom" => p.bottom_line = line_color(b),
                            _ if line_color(b).is_some() => self.lose("borders around paragraphs"),
                            _ => {}
                        }
                    }
                }
                "pStyle" | "numPr" | "sectPr" => {}
                "framePr" => self.lose("text frames (their text is kept in line)"),
                "bidi" | "textDirection" if on(c) => self.lose("right-to-left or vertical text layout"),
                "bidi" | "textDirection" => {}
                "pPrChange" => self.lose("tracked changes (they are accepted)"),
                _ => self.unknown(c),
            }
        }
    }

    // -- text ----------------------------------------------------------------

    fn story(&mut self, root: Node<'a, 'a>) -> Story {
        let mut out = Sink { story: Story::default(), cell: None, table_style: None, cell_look: Vec::new(), page_break: false };
        self.fields.clear();
        self.blocks(root, &mut out);
        let n = &self.doc.styles[0];
        let (end, props) = (n.chars.clone().intern(), n.para.clone());
        out.story.tidy(end, &props);
        out.story
    }

    fn blocks(&mut self, root: Node<'a, 'a>, out: &mut Sink) {
        if self.depth > MAX_DEPTH {
            return self.lose("very deeply nested content");
        }
        self.depth += 1;
        for n in root.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "p" if w(n, "p") => self.paragraph(n, out),
                "tbl" if out.cell.is_some() => {
                    self.lose("tables inside tables (their text is kept)");
                    for tc in n.descendants().filter(|c| w(*c, "tc")) {
                        // Deeper tables are reached through their own cells.
                        for p in tc.children().filter(|p| w(*p, "p")) {
                            self.paragraph(p, out);
                        }
                    }
                }
                "tbl" => self.table(n, out),
                "sdt" => {
                    self.lose("content controls (their text is kept)");
                    if let Some(c) = child(n, "sdtContent") {
                        self.blocks(c, out);
                    }
                }
                "customXml" | "smartTag" => self.blocks(n, out),
                "ins" | "moveTo" => {
                    self.lose("tracked changes (they are accepted)");
                    self.blocks(n, out);
                }
                "del" | "moveFrom" => self.lose("tracked changes (they are accepted)"),
                "bookmarkStart" => self.bookmark(n),
                "AlternateContent" => {
                    if let Some(c) = n.children().find(|c| c.tag_name().name() == "Fallback") {
                        self.blocks(c, out);
                    }
                }
                "oMath" | "oMathPara" => self.lose("equations"),
                "sectPr" => {}
                _ => self.unknown(n),
            }
        }
        self.depth -= 1;
    }

    fn bookmark(&mut self, n: Node) {
        // Word adds its own hidden ones, which start with an underscore.
        if !attr(n, "name").unwrap_or("_").starts_with('_') {
            self.lose("bookmarks");
        }
    }

    fn paragraph(&mut self, n: Node<'a, 'a>, out: &mut Sink) {
        let ppr = child(n, "pPr");
        let id = ppr.and_then(|p| val(p, "pStyle")).filter(|s| self.styles.contains_key(s)).unwrap_or(self.default_style);
        let (mut chars, mut props) = if self.styles.contains_key(id) {
            self.resolve(id, out.table_style.as_deref())
        } else {
            let s = &self.doc.styles[0];
            (s.chars.clone(), s.para.clone())
        };
        if !out.cell_look.is_empty()
            && let Some(t) = out.table_style.clone()
        {
            for c in self.table_look(&t, &out.cell_look) {
                if let Some(x) = child(c, "rPr") {
                    self.char_props(x, &mut chars);
                }
                if let Some(x) = child(c, "pPr") {
                    self.para_props(x, &mut props, "");
                }
            }
        }
        if let Some(x) = ppr {
            self.para_props(x, &mut props, id);
        }
        props.cell = out.cell;
        if std::mem::take(&mut out.page_break) {
            props.page_break_before = true;
        }
        let mut end = chars.clone();
        if let Some(x) = ppr.and_then(|p| child(p, "rPr")) {
            self.char_props(x, &mut end);
        }
        let mut p = Para::new(props, end.intern());
        self.inline(n, &mut p, &chars, None);
        if self.part != Part::Body || out.cell.is_some() {
            p.chars.retain(|c| c.c != PAGE_BREAK);
        }
        out.story.paras.push(Arc::new(p));
        if let Some(s) = ppr.and_then(|p| child(p, "sectPr"))
            && val(s, "type") != Some("continuous")
        {
            out.page_break = true;
        }
    }

    fn inline(&mut self, root: Node<'a, 'a>, p: &mut Para, base: &CharStyle, link: Option<&Arc<str>>) {
        if self.depth > MAX_DEPTH {
            return self.lose("very deeply nested content");
        }
        self.depth += 1;
        for n in root.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "r" if w(n, "r") => self.run(n, p, base, link),
                "hyperlink" => {
                    let url = attr(n, "id").and_then(|id| self.rels.get(id)).map(|r| r.target.clone());
                    let target: Option<Arc<str>> = url.map(|mut u| {
                        if let Some(a) = attr(n, "anchor").filter(|_| !u.contains('#')) {
                            u = format!("{u}#{a}");
                        }
                        u.into()
                    });
                    if target.is_none() {
                        self.lose("links to places inside the document (their text is kept)");
                    }
                    self.inline(n, p, base, target.as_ref().or(link));
                }
                "fldSimple" => {
                    let instr = attr(n, "instr").unwrap_or("").to_owned();
                    match self.page_field(&instr) {
                        Some(obj) => {
                            let mut s = base.clone();
                            if let Some(x) = child(n, "r").and_then(|r| child(r, "rPr")) {
                                self.char_props(x, &mut s);
                            }
                            p.chars.push(Ch { c: OBJ, s: CharStyle { obj: Some(obj), ..s }.intern() });
                        }
                        None => {
                            let url = hyperlink_target(&instr);
                            if url.is_none() {
                                self.lose_field(&instr);
                            }
                            self.inline(n, p, base, url.as_ref().or(link));
                        }
                    }
                }
                "sdt" => {
                    self.lose("content controls (their text is kept)");
                    if let Some(c) = child(n, "sdtContent") {
                        self.inline(c, p, base, link);
                    }
                }
                "smartTag" | "customXml" | "dir" | "bdo" => self.inline(n, p, base, link),
                "ins" | "moveTo" => {
                    self.lose("tracked changes (they are accepted)");
                    self.inline(n, p, base, link);
                }
                "del" | "moveFrom" => self.lose("tracked changes (they are accepted)"),
                "moveFromRangeStart" | "moveFromRangeEnd" | "moveToRangeStart" | "moveToRangeEnd" => {}
                "oMath" | "oMathPara" => {
                    self.lose("equations (they become plain text)");
                    let t: String = n.descendants().filter(|t| t.tag_name().name() == "t").filter_map(|t| t.text()).collect();
                    p.push_str(&t, base.clone().intern());
                }
                "bookmarkStart" => self.bookmark(n),
                "AlternateContent" => self.alternate(n, p, base),
                _ => self.unknown(n),
            }
        }
        self.depth -= 1;
    }

    fn page_field(&self, instr: &str) -> Option<Obj> {
        if self.part == Part::Body {
            return None;
        }
        match instr.split_whitespace().next()?.to_ascii_uppercase().as_str() {
            "PAGE" => Some(Obj::PageNumber),
            "NUMPAGES" => Some(Obj::PageCount),
            _ => None,
        }
    }

    fn lose_field(&mut self, instr: &str) {
        let name = instr.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        match name.as_str() {
            "TOC" => self.lose("automatic table of contents (it becomes plain text)"),
            "PAGEREF" | "" => {}
            _ => self.lose("automatic fields such as dates or references (they become plain text)"),
        }
    }

    fn run(&mut self, n: Node<'a, 'a>, p: &mut Para, base: &CharStyle, link: Option<&Arc<str>>) {
        let mut s = base.clone();
        if let Some(x) = child(n, "rPr") {
            self.char_props(x, &mut s);
        }
        s.link = link.cloned().or_else(|| self.fields.iter().rev().find_map(|f| f.link.clone().filter(|_| f.result)));
        let style = s.clone().intern();
        for c in n.children().filter(Node::is_element) {
            let name = c.tag_name().name();
            match name {
                "fldChar" => {
                    match attr(c, "fldCharType") {
                        Some("begin") => self.fields.push(Field { instr: String::new(), result: false, link: None, live: false }),
                        Some("separate") => self.field_ready(p, &s),
                        Some("end") => {
                            // A field without a stored result still has to be looked at.
                            if self.fields.last().is_some_and(|f| !f.result) {
                                self.field_ready(p, &s);
                            }
                            self.fields.pop();
                        }
                        _ => {}
                    }
                    if child(c, "ffData").is_some() {
                        self.lose("form fields");
                    }
                    continue;
                }
                "instrText" => {
                    if let Some(f) = self.fields.last_mut().filter(|f| !f.result) {
                        f.instr.push_str(c.text().unwrap_or(""));
                    }
                    continue;
                }
                _ => {}
            }
            // Inside a field's code, or in the stored result of a live page number.
            if self.fields.iter().any(|f| !f.result || f.live) {
                continue;
            }
            let mut push = |c: char| p.chars.push(Ch { c, s: style });
            match name {
                "t" => c.text().unwrap_or("").chars().filter(|c| !c.is_control() || *c == '\t').for_each(push),
                "tab" | "ptab" => push('\t'),
                "br" => match attr(c, "type") {
                    Some("page" | "column") => push(PAGE_BREAK),
                    _ => push(LINE_BREAK),
                },
                "cr" => push(LINE_BREAK),
                "noBreakHyphen" => push('\u{2011}'),
                "softHyphen" => push('\u{AD}'),
                "sym" => {
                    let ch = attr(c, "char").and_then(|v| u32::from_str_radix(v, 16).ok()).and_then(char::from_u32);
                    let font = attr(c, "font").unwrap_or(&s.font);
                    if let Some(ch) = ch {
                        p.chars.push(Ch { c: ch, s: CharStyle { font: font.into(), ..s.clone() }.intern() });
                    }
                }
                "drawing" => self.drawing(c, p, &s),
                "pict" | "object" => self.vml(c, p, &s),
                "AlternateContent" => self.alternate(c, p, &s),
                "footnoteReference" | "endnoteReference" => self.lose("footnotes and endnotes"),
                "commentReference" => self.lose("comments"),
                "delText" => self.lose("tracked changes (they are accepted)"),
                _ => self.unknown(c),
            }
        }
    }

    /// A field's code is complete: decide what its result becomes.
    fn field_ready(&mut self, p: &mut Para, s: &CharStyle) {
        let Some(instr) = self.fields.last().map(|f| f.instr.clone()) else { return };
        let obj = self.page_field(&instr);
        let link = hyperlink_target(&instr);
        if let Some(o) = obj {
            p.chars.push(Ch { c: OBJ, s: CharStyle { obj: Some(o), ..s.clone() }.intern() });
        } else if link.is_none() {
            self.lose_field(&instr);
        }
        let f = self.fields.last_mut().unwrap();
        (f.result, f.live, f.link) = (true, obj.is_some(), link);
    }

    // -- pictures ------------------------------------------------------------

    fn alternate(&mut self, n: Node<'a, 'a>, p: &mut Para, s: &CharStyle) {
        let pic = |c: &Node| c.descendants().any(|d| d.tag_name().name() == "pic");
        let choice = n.children().find(|c| c.is_element() && pic(c));
        match choice.and_then(|c| c.descendants().find(|d| w(*d, "drawing"))) {
            Some(d) => self.drawing(d, p, s),
            None => self.shape(n, p, s),
        }
    }

    /// Shapes and text boxes: the drawing is lost, but not the words in it.
    fn shape(&mut self, n: Node<'a, 'a>, p: &mut Para, s: &CharStyle) {
        self.lose("shapes and text boxes (their text is kept in line)");
        let Some(content) = n.descendants().find(|d| w(*d, "txbxContent")) else { return };
        for (i, para) in content.children().filter(|c| w(*c, "p")).enumerate() {
            if i > 0 || !p.is_empty() {
                p.chars.push(Ch { c: LINE_BREAK, s: s.clone().intern() });
            }
            self.inline(para, p, s, None);
        }
    }

    fn drawing(&mut self, n: Node<'a, 'a>, p: &mut Para, s: &CharStyle) {
        let find = |name: &str| n.descendants().find(|d| d.tag_name().name() == name);
        let Some(blip) = find("blip") else {
            match find("txbxContent").is_some() || find("wsp").is_some() {
                true => self.shape(n, p, s),
                false => self.lose("charts and diagrams"),
            }
            return;
        };
        if n.descendants().filter(|d| d.tag_name().name() == "blip").count() > 1 {
            self.lose("grouped pictures (only the first is kept)");
        }
        if find("anchor").is_some() {
            self.lose("text flowing around pictures (they are placed in line)");
        }
        let cropped = find("srcRect").is_some_and(|r| r.attributes().any(|a| a.value() != "0"));
        let turned = find("xfrm").is_some_and(|x| ["rot", "flipH", "flipV"].iter().any(|k| attr(x, k).is_some_and(|v| v != "0")));
        if cropped || turned {
            self.lose("cropping or turning of pictures");
        }
        let emu = |k: &str| find("extent").and_then(|e| attr(e, k)).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 12700.0);
        self.picture(attr(blip, "embed"), emu("cx").zip(emu("cy")), p, s);
    }

    fn vml(&mut self, n: Node<'a, 'a>, p: &mut Para, s: &CharStyle) {
        if w(n, "object") {
            self.lose("embedded objects (only their picture is kept)");
        }
        let Some(data) = n.descendants().find(|d| d.tag_name().name() == "imagedata") else {
            return self.shape(n, p, s);
        };
        let css = data.parent().and_then(|s| attr(s, "style")).unwrap_or("");
        let size = |k: &str| {
            let v = css.split(';').find_map(|kv| kv.trim().strip_prefix(k)?.trim().strip_prefix(':'))?.trim();
            twips(v)
        };
        self.picture(attr(data, "id"), size("width").zip(size("height")), p, s);
    }

    fn picture(&mut self, rel: Option<&str>, size: Option<(f32, f32)>, p: &mut Para, s: &CharStyle) {
        let Some(target) = rel.and_then(|r| self.rels.get(r)).filter(|r| !r.external).map(|r| r.target.clone()) else {
            return self.lose("linked pictures that aren't stored in the file");
        };
        let id = match self.images.get(&target) {
            Some(id) => *id,
            None => {
                let Some(bytes) = bytes_of(&mut self.zip, &target) else {
                    return self.lose("pictures missing from the file");
                };
                let ext = target.rsplit('.').next().unwrap_or("bin").to_lowercase();
                // Formats we can't show (EMF, WMF) are still kept and saved.
                let img = ImageData::from_bytes(bytes.clone()).unwrap_or(ImageData { bytes, ext, px: (0, 0) });
                let id = self.doc.add_image(Arc::new(img));
                self.images.insert(target, id);
                id
            }
        };
        let px = self.doc.images[&id].px;
        let (iw, ih) = size.unwrap_or((px.0 as f32 * 0.75, px.1 as f32 * 0.75));
        let fix = |v: f32| (v * 20.0).round().clamp(20.0, 60000.0) as u32;
        let obj = Some(Obj::Image { id, w: fix(iw), h: fix(ih) });
        p.chars.push(Ch { c: OBJ, s: CharStyle { obj, ..s.clone() }.intern() });
    }

    // -- tables --------------------------------------------------------------

    /// Parts of a table style that apply to special rows and columns.
    fn table_look(&self, style: &str, looks: &[String]) -> Vec<Node<'a, 'a>> {
        let chain = self.chain(style, "table");
        let part = |l: &String| {
            let find = |n: &Node<'a, 'a>| n.children().find(|c| w(*c, "tblStylePr") && attr(*c, "type") == Some(l));
            chain.iter().filter_map(find).collect::<Vec<_>>()
        };
        looks.iter().flat_map(part).collect()
    }

    fn table(&mut self, n: Node<'a, 'a>, out: &mut Sink) {
        let pr = child(n, "tblPr");
        let style = pr.and_then(|p| val(p, "tblStyle")).filter(|s| self.styles.contains_key(s)).map(str::to_owned);
        let mut border = None;
        let borders = |pr: Node<'a, 'a>, old: Option<Rgb>| match child(pr, "tblBorders") {
            Some(b) => b.children().filter(Node::is_element).find_map(line_color),
            None => old,
        };
        for s in style.iter().flat_map(|s| self.chain(s, "table")) {
            if let Some(p) = child(s, "tblPr") {
                border = borders(p, border);
            }
        }
        let mut align = Align::Left;
        // Which special rows and columns of the style are switched on.
        let mut look: Box<dyn Fn(&str, u32) -> bool> = Box::new(|_, _| false);
        if let Some(p) = pr {
            border = borders(p, border);
            align = match val(p, "jc") {
                Some("center") => Align::Center,
                Some("right" | "end") => Align::Right,
                _ => Align::Left,
            };
            if child(p, "tblpPr").is_some() {
                self.lose("text flowing around tables");
            }
            if let Some(l) = child(p, "tblLook") {
                let bits = attr(l, "val").and_then(|v| u32::from_str_radix(v, 16).ok());
                look = Box::new(move |name, bit| match attr(l, name) {
                    Some(v) => v == "1" || v == "true",
                    None => bits.is_some_and(|b| b & bit != 0),
                });
            }
        }

        let mut rows = Vec::new();
        collect(n, "tr", &mut rows, 0);
        let mut cols: Vec<f32> = child(n, "tblGrid")
            .map(|g| g.children().filter(|c| w(*c, "gridCol")).map(|c| len(c, &["w"]).unwrap_or(0.0).max(0.0)).collect())
            .unwrap_or_default();

        let id = out.story.next_table_id();
        let mut table = Table { cols: Vec::new(), rows: Vec::new(), border, align };
        let total = rows.len();
        let mut own_borders = false;
        for (ri, tr) in rows.into_iter().enumerate() {
            let r = table.rows.len();
            let mut row = Row::default();
            let trpr = child(tr, "trPr");
            if let Some(p) = trpr {
                row.min_height = child(p, "trHeight").and_then(|h| len(h, &["val"])).unwrap_or(0.0).max(0.0);
                row.header = child(p, "tblHeader").is_some_and(on);
                if child(p, "ins").is_some() || child(p, "del").is_some() {
                    self.lose("tracked changes (they are accepted)");
                }
                if child(p, "del").is_some() {
                    continue;
                }
            }
            let gap = |k| trpr.and_then(|p| val(p, k)).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(60);
            let mut cells = Vec::new();
            collect(tr, "tc", &mut cells, 0);
            if cells.is_empty() {
                continue;
            }
            if gap("gridBefore") > 0 {
                self.filler(out, id, r, &mut row, gap("gridBefore"));
            }
            let count = cells.len();
            for (ci, tc) in cells.into_iter().enumerate() {
                let cell = CellRef { table: id, row: r, cell: row.cells.len() };
                let mut props = CellProps::default();
                let mut looks = Vec::new();
                let first_row = ri == 0 && look("firstRow", 0x20);
                if !look("noHBand", 0x200) {
                    let odd = (ri + usize::from(!look("firstRow", 0x20))) % 2 == 1;
                    looks.push(if odd { "band1Horz" } else { "band2Horz" }.to_owned());
                }
                if ci + 1 == count && look("lastColumn", 0x100) {
                    looks.push("lastCol".to_owned());
                }
                if ci == 0 && look("firstColumn", 0x80) {
                    looks.push("firstCol".to_owned());
                }
                if ri + 1 == total && look("lastRow", 0x40) {
                    looks.push("lastRow".to_owned());
                }
                if first_row {
                    looks = vec!["firstRow".to_owned()];
                }
                if let Some(s) = &style {
                    for part in self.table_look(s, &looks) {
                        if let Some(c) = child(part, "tcPr").and_then(|p| child(p, "shd")).and_then(shade) {
                            props.shade = Some(c);
                        }
                    }
                }
                if let Some(p) = child(tc, "tcPr") {
                    props.span = val(p, "gridSpan").and_then(|v| v.parse().ok()).unwrap_or(1).clamp(1, 63);
                    if let Some(m) = child(p, "vMerge") {
                        props.vmerge = if attr(m, "val") == Some("restart") { VMerge::Start } else { VMerge::Continue };
                    }
                    if let Some(s) = child(p, "shd") {
                        props.shade = shade(s);
                    }
                    if let Some(b) = child(p, "tcBorders") {
                        let mut sides = b.children().filter(Node::is_element).map(line_color);
                        if border.is_none() && sides.clone().any(|s| s.is_some()) && count > 0 {
                            table.border = table.border.or_else(|| sides.clone().flatten().next());
                        }
                        own_borders |= sides.any(|s| s != table.border);
                    }
                    if matches!(val(p, "vAlign"), Some("center" | "bottom" | "both")) {
                        self.lose("vertical alignment in table cells");
                    }
                    if child(p, "textDirection").is_some_and(|d| !matches!(attr(d, "val"), Some("lrTb" | "tb"))) {
                        self.lose("right-to-left or vertical text layout");
                    }
                }
                row.cells.push(props);
                let before = out.story.paras.len();
                let saved = (out.cell, out.table_style.clone(), std::mem::take(&mut out.cell_look));
                (out.cell, out.table_style, out.cell_look) = (Some(cell), style.clone(), looks);
                self.blocks(tc, out);
                if out.story.paras.len() == before {
                    self.blank(out, cell);
                }
                (out.cell, out.table_style, out.cell_look) = saved;
            }
            if gap("gridAfter") > 0 {
                self.filler(out, id, r, &mut row, gap("gridAfter"));
            }
            table.rows.push(row);
        }
        if own_borders {
            self.lose("different borders on single table cells");
        }
        if table.rows.is_empty() {
            return;
        }
        // Make every row cover the same number of grid columns.
        let span = |r: &Row| r.cells.iter().map(|c| c.span).sum::<usize>();
        let widest = table.rows.iter().map(span).max().unwrap_or(1);
        cols.resize(widest, 0.0);
        for r in &mut table.rows {
            let short = widest - span(r);
            r.cells.last_mut().unwrap().span += short;
        }
        let page = self.doc.page.text_width();
        let known: f32 = cols.iter().sum();
        let empty = cols.iter().filter(|c| **c < 1.0).count();
        if empty > 0 {
            let each = ((page - known) / empty as f32).max(20.0);
            cols.iter_mut().filter(|c| **c < 1.0).for_each(|c| *c = each);
        }
        // A continued cell needs a start above it.
        for r in 0..table.rows.len() {
            for c in 0..table.rows[r].cells.len() {
                if table.rows[r].cells[c].vmerge == VMerge::Continue && !merged_above(&table, r, c) {
                    table.rows[r].cells[c].vmerge = VMerge::Start;
                }
            }
        }
        table.cols = cols;
        out.story.tables.insert(id, Arc::new(table));
    }

    fn blank(&mut self, out: &mut Sink, cell: CellRef) {
        let n = &self.doc.styles[0];
        let props = ParaProps { cell: Some(cell), ..n.para.clone() };
        out.story.paras.push(Arc::new(Para::new(props, n.chars.clone().intern())));
    }

    fn filler(&mut self, out: &mut Sink, table: u32, row: usize, r: &mut Row, span: usize) {
        self.blank(out, CellRef { table, row, cell: r.cells.len() });
        r.cells.push(CellProps { span, ..Default::default() });
    }

    // -- page setup ----------------------------------------------------------

    fn sections(&mut self, body: Node<'a, 'a>, even: bool) {
        let all: Vec<Node> = body.descendants().filter(|n| w(*n, "sectPr") && !n.ancestors().skip(1).any(|a| w(a, "sectPrChange"))).collect();
        let Some(last) = all.last().copied() else { return };
        if all.len() > 1 {
            let look = |s: &Node<'a, 'a>| {
                let size = child(*s, "pgSz").map(|z| (attr(z, "w"), attr(z, "h")));
                let margins = child(*s, "pgMar").map(|m| (attr(m, "left"), attr(m, "right"), attr(m, "top"), attr(m, "bottom")));
                (size, margins)
            };
            let refs = |s: &Node| s.children().any(|c| w(c, "headerReference") || w(c, "footerReference"));
            if all.iter().any(|s| look(s) != look(&last)) || all.iter().skip(1).any(refs) {
                self.lose("different page layouts, headers or footers in one document");
            }
        }
        if all.iter().any(|s| child(*s, "cols").and_then(|c| attr(c, "num")).is_some_and(|n| n != "1")) {
            self.lose("text in columns");
        }
        let has = |k: &str| all.iter().any(|s| child(*s, k).is_some());
        if has("pgBorders") {
            self.lose("page borders");
        }
        if has("lnNumType") {
            self.lose("line numbers");
        }
        if all.iter().filter_map(|s| child(*s, "pgNumType")).any(|p| attr(p, "start").is_some_and(|v| v != "1") || attr(p, "fmt").is_some_and(|f| f != "decimal")) {
            self.lose("special page numbering");
        }

        let page = &mut self.doc.page;
        if let Some(z) = child(last, "pgSz") {
            page.w = len(z, &["w"]).unwrap_or(page.w).clamp(72.0, 1600.0);
            page.h = len(z, &["h"]).unwrap_or(page.h).clamp(72.0, 1600.0);
        }
        if let Some(m) = child(last, "pgMar") {
            // Negative top and bottom margins mean "exactly this much", which we always do.
            let get = |k: &[&str], old: f32, max: f32| len(m, k).map_or(old, |v| v.abs().min(max));
            let (w, h) = (page.w * 0.45, page.h * 0.45);
            page.left = get(&["left", "start"], page.left, w);
            page.right = get(&["right", "end"], page.right, w);
            page.top = get(&["top"], page.top, h);
            page.bottom = get(&["bottom"], page.bottom, h);
            page.header = get(&["header"], page.header, h);
            page.footer = get(&["footer"], page.footer, h);
        }

        // Later sections inherit headers they don't replace.
        let mut found: HashMap<(&str, &str), String> = HashMap::new();
        for s in &all {
            for r in s.children().filter(|c| w(*c, "headerReference") || w(*c, "footerReference")) {
                if let Some(rel) = attr(r, "id").and_then(|id| self.rels.get(id)) {
                    found.insert((r.tag_name().name(), attr(r, "type").unwrap_or("default")), rel.target.clone());
                }
            }
        }
        let first = all.iter().any(|s| child(*s, "titlePg").is_some_and(on));
        if (first && found.keys().any(|k| k.1 == "first")) || (even && found.keys().any(|k| k.1 == "even")) {
            self.lose("separate headers or footers for the first or even pages");
        } else if first {
            self.lose("first page without header and footer");
        }
        for (key, part) in [("headerReference", Part::Header), ("footerReference", Part::Footer)] {
            if let Some(target) = found.get(&(key, "default")).cloned() {
                self.edge(&target, part);
            }
        }
    }

    fn edge(&mut self, target: &str, part: Part) {
        let Some(xml) = text(&mut self.zip, target) else { return };
        // Styles borrow from the main documents, so this part has to live as long as they do.
        let xml: &'static str = Box::leak(xml.into_boxed_str());
        let Ok(doc) = parse(xml) else { return self.lose("a damaged header or footer") };
        let doc: &'static Document<'static> = Box::leak(Box::new(doc));
        let (dir, file) = target.rsplit_once('/').unwrap_or(("", target));
        let rels = read_rels(&mut self.zip, dir, file);
        let old = std::mem::replace(&mut self.rels, rels);
        self.part = part;
        let story = self.story(doc.root_element());
        *self.doc.story_mut(part) = story;
        self.part = Part::Body;
        self.rels = old;
    }
}

/// Rows or cells, also when wrapped in content controls or tracked insertions.
fn collect<'a>(n: Node<'a, 'a>, name: &str, out: &mut Vec<Node<'a, 'a>>, depth: usize) {
    for c in n.children().filter(Node::is_element) {
        if w(c, name) {
            out.push(c);
        } else if depth < MAX_DEPTH && ["sdt", "sdtContent", "ins", "customXml", "moveTo"].contains(&c.tag_name().name()) {
            collect(c, name, out, depth + 1);
        }
    }
}

fn merged_above(t: &Table, r: usize, c: usize) -> bool {
    let g = t.grid_col(r, c);
    let Some(above) = r.checked_sub(1).map(|r| &t.rows[r]) else { return false };
    let mut x = 0;
    above.cells.iter().any(|a| {
        x += a.span;
        x - a.span == g && a.span == t.rows[r].cells[c].span && a.vmerge != VMerge::None
    })
}

fn read_level<'a>(l: Node<'a, 'a>, i: usize) -> ListLevel {
    let fmt = match val(l, "numFmt") {
        Some("bullet") => NumFmt::Bullet,
        Some("lowerLetter") => NumFmt::LowerLetter,
        Some("upperLetter") => NumFmt::UpperLetter,
        Some("lowerRoman") => NumFmt::LowerRoman,
        Some("upperRoman") => NumFmt::UpperRoman,
        Some("none") => NumFmt::None,
        _ => NumFmt::Decimal,
    };
    let text = val(l, "lvlText").unwrap_or("");
    let ind = child(l, "pPr").and_then(|p| child(p, "ind"));
    let left = ind.and_then(|n| len(n, &["left", "start"])).unwrap_or(36.0 * (i + 1) as f32);
    let hanging = match ind {
        Some(n) => len(n, &["hanging"]).or_else(|| len(n, &["firstLine"]).map(|v| -v)).unwrap_or(0.0),
        None => 18.0,
    };
    ListLevel {
        fmt,
        text: if fmt == NumFmt::Bullet { if text.is_empty() { "•".into() } else { plain_bullet(text) } } else { text.to_owned() },
        left,
        hanging,
        start: val(l, "start").and_then(|v| v.parse().ok()).unwrap_or(1),
    }
}

/// The address in a `HYPERLINK "..."` field.
fn hyperlink_target(instr: &str) -> Option<Arc<str>> {
    let rest = instr.trim_start().strip_prefix("HYPERLINK")?.trim_start();
    if rest.starts_with('\\') {
        return None;
    }
    let url = match rest.strip_prefix('"') {
        Some(q) => q.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    (!url.is_empty()).then(|| url.into())
}
