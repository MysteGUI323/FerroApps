//! Document to `.docx`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::sync::Arc;

use zip::write::SimpleFileOptions;

use super::HIGHLIGHTS;
use crate::model::*;

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#
);
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";

/// One XML part under construction, with the links and pictures it refers to.
struct Out<'a> {
    doc: &'a Doc,
    xml: String,
    rels: Vec<(String, String, bool)>,
    images: &'a mut BTreeSet<u32>,
    /// Pictures need numbers that are unique in the whole document.
    drawings: &'a mut u32,
}

pub fn write(doc: &Doc) -> Result<Vec<u8>, String> {
    let mut images = BTreeSet::new();
    let mut drawings = 0;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut types = String::new();
    let mut rels: Vec<(String, String, bool)> = ["styles", "numbering", "settings"]
        .map(|k| (k.to_owned(), format!("{k}.xml"), false))
        .into();

    let mut edges = String::new();
    for (story, tag, name) in [(&doc.header, "hdr", "header"), (&doc.footer, "ftr", "footer")] {
        if story.is_blank() {
            continue;
        }
        let mut o = Out { doc, xml: String::new(), rels: Vec::new(), images: &mut images, drawings: &mut drawings };
        o.story(story);
        files.push((format!("word/{name}1.xml"), format!("{HEAD}<w:{tag} {NS}>{}</w:{tag}>", o.xml).into()));
        if !o.rels.is_empty() {
            files.push((format!("word/_rels/{name}1.xml.rels"), rels_xml(&o.rels).into()));
        }
        rels.push((name.to_owned(), format!("{name}1.xml"), false));
        _ = write!(edges, r#"<w:{name}Reference w:type="default" r:id="rId{}"/>"#, rels.len());
        _ = write!(types, r#"<Override PartName="/word/{name}1.xml" ContentType="{TYPE}.{name}+xml"/>"#);
    }

    let mut o = Out { doc, xml: String::new(), rels, images: &mut images, drawings: &mut drawings };
    o.story(&doc.body);
    let p = &doc.page;
    let orient = if p.w > p.h { r#" w:orient="landscape""# } else { "" };
    _ = write!(
        o.xml,
        r#"<w:sectPr>{edges}<w:pgSz w:w="{}" w:h="{}"{orient}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="{}" w:footer="{}" w:gutter="0"/></w:sectPr>"#,
        tw(p.w), tw(p.h), tw(p.top), tw(p.right), tw(p.bottom), tw(p.left), tw(p.header), tw(p.footer)
    );
    files.push(("word/document.xml".into(), format!("{HEAD}<w:document {NS}><w:body>{}</w:body></w:document>", o.xml).into()));
    files.push(("word/_rels/document.xml.rels".into(), rels_xml(&o.rels).into()));
    files.push(("word/styles.xml".into(), styles(doc).into()));
    files.push(("word/numbering.xml".into(), numbering(doc).into()));
    let settings = format!(
        r#"{HEAD}<w:settings {NS}><w:defaultTabStop w:val="720"/><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#
    );
    files.push(("word/settings.xml".into(), settings.into()));

    let mut exts = BTreeSet::new();
    for id in images {
        let img = &doc.images[&id];
        exts.insert(img.ext.as_str());
        files.push((format!("word/media/image{id}.{}", img.ext), img.bytes.clone()));
    }
    for e in exts {
        let mime = match e {
            "emf" => "image/x-emf",
            "wmf" => "image/x-wmf",
            "svg" => "image/svg+xml",
            _ => &format!("image/{e}"),
        };
        _ = write!(types, r#"<Default Extension="{}" ContentType="{}"/>"#, esc(e), esc(mime));
    }
    let mut root = vec![("officeDocument".to_owned(), "word/document.xml".to_owned(), false)];
    let mut root_rels = String::new();
    if let Some(core) = &doc.core {
        files.push(("docProps/core.xml".into(), core.to_vec()));
        types += r#"<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>"#;
        root_rels = r#"<Relationship Id="rIdCore" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#.into();
    }
    let root = rels_xml(&std::mem::take(&mut root)).replace("</Relationships>", &format!("{root_rels}</Relationships>"));
    files.insert(0, ("_rels/.rels".into(), root.into()));
    let content = format!(
        r#"{HEAD}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{TYPE}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{TYPE}.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="{TYPE}.numbering+xml"/><Override PartName="/word/settings.xml" ContentType="{TYPE}.settings+xml"/>{types}</Types>"#
    );
    files.insert(0, ("[Content_Types].xml".into(), content.into()));

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let fail = |e: &dyn std::fmt::Display| format!("The document could not be written: {e}");
    for (name, data) in files {
        zip.start_file(name, SimpleFileOptions::default()).map_err(|e| fail(&e))?;
        zip.write_all(&data).map_err(|e| fail(&e))?;
    }
    Ok(zip.finish().map_err(|e| fail(&e))?.into_inner())
}

fn rels_xml(rels: &[(String, String, bool)]) -> String {
    let mut s = format!(r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#);
    for (i, (kind, target, external)) in rels.iter().enumerate() {
        let mode = if *external { r#" TargetMode="External""# } else { "" };
        _ = write!(s, r#"<Relationship Id="rId{}" Type="{REL}/{kind}" Target="{}"{mode}/>"#, i + 1, esc(target));
    }
    s + "</Relationships>"
}

/// Points to twentieths of a point.
fn tw(v: f32) -> i32 {
    (v * 20.0).round() as i32
}

fn hex(c: Rgb) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            // Not allowed in XML at all.
            '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Character properties that differ from `base`.
fn char_props(s: &CharStyle, base: &CharStyle) -> String {
    let mut x = String::new();
    let flag = |x: &mut String, name: &str, v: bool, b: bool| {
        if v != b {
            *x += &if v { format!("<w:{name}/>") } else { format!(r#"<w:{name} w:val="0"/>"#) };
        }
    };
    if s.font != base.font {
        let f = esc(&s.font);
        _ = write!(x, r#"<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>"#);
    }
    flag(&mut x, "b", s.bold, base.bold);
    flag(&mut x, "i", s.italic, base.italic);
    flag(&mut x, "caps", s.caps, base.caps);
    flag(&mut x, "strike", s.strike, base.strike);
    if s.color != base.color {
        _ = write!(x, r#"<w:color w:val="{}"/>"#, s.color.map_or("auto".into(), hex));
    }
    if s.size != base.size {
        _ = write!(x, r#"<w:sz w:val="{0}"/><w:szCs w:val="{0}"/>"#, s.size);
    }
    let named = s.highlight.and_then(|c| HIGHLIGHTS.iter().find(|h| h.1 == c));
    if s.highlight != base.highlight {
        if let Some((name, _)) = named {
            _ = write!(x, r#"<w:highlight w:val="{name}"/>"#);
        } else if s.highlight.is_none() {
            x += r#"<w:highlight w:val="none"/>"#;
        }
    }
    if s.underline != base.underline {
        _ = write!(x, r#"<w:u w:val="{}"/>"#, if s.underline { "single" } else { "none" });
    }
    if s.highlight != base.highlight && named.is_none() {
        _ = write!(x, r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#, s.highlight.map_or("auto".into(), hex));
    }
    if s.vert != base.vert {
        let v = match s.vert {
            Vert::Normal => "baseline",
            Vert::Super => "superscript",
            Vert::Sub => "subscript",
        };
        _ = write!(x, r#"<w:vertAlign w:val="{v}"/>"#);
    }
    x
}

/// Paragraph properties that differ from `base`, in the order the format requires.
fn para_props(p: &ParaProps, base: &ParaProps) -> String {
    let mut x = String::new();
    let flag = |x: &mut String, name: &str, v: bool, b: bool| {
        if v != b {
            *x += &if v { format!("<w:{name}/>") } else { format!(r#"<w:{name} w:val="0"/>"#) };
        }
    };
    flag(&mut x, "keepNext", p.keep_next, base.keep_next);
    flag(&mut x, "pageBreakBefore", p.page_break_before, base.page_break_before);
    if p.list != base.list {
        let (id, level) = p.list.unwrap_or((0, 0));
        _ = write!(x, r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{id}"/></w:numPr>"#);
    }
    if p.bottom_line != base.bottom_line {
        let line = p.bottom_line.map_or(r#"<w:bottom w:val="nil"/>"#.into(), |c| {
            format!(r#"<w:bottom w:val="single" w:sz="6" w:space="1" w:color="{}"/>"#, hex(c))
        });
        _ = write!(x, "<w:pBdr>{line}</w:pBdr>");
    }
    if p.shade != base.shade {
        _ = write!(x, r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#, p.shade.map_or("auto".into(), hex));
    }
    if p.tabs != base.tabs {
        x += "<w:tabs>";
        for t in base.tabs.iter().filter(|b| !p.tabs.iter().any(|t| tw(t.pos) == tw(b.pos))) {
            _ = write!(x, r#"<w:tab w:val="clear" w:pos="{}"/>"#, tw(t.pos));
        }
        for t in &p.tabs {
            let kind = match t.kind {
                TabKind::Left => "left",
                TabKind::Center => "center",
                TabKind::Right => "right",
            };
            let dots = if t.dots { r#" w:leader="dot""# } else { "" };
            _ = write!(x, r#"<w:tab w:val="{kind}"{dots} w:pos="{}"/>"#, tw(t.pos));
        }
        x += "</w:tabs>";
    }
    if (p.before, p.after, p.line) != (base.before, base.after, base.line) {
        let (line, rule) = match p.line {
            LineSpacing::Multiple(m) => ((m * 240.0).round() as i32, "auto"),
            LineSpacing::Exact(v) => (tw(v), "exact"),
            LineSpacing::AtLeast(v) => (tw(v), "atLeast"),
        };
        _ = write!(
            x,
            r#"<w:spacing w:before="{}" w:after="{}" w:line="{line}" w:lineRule="{rule}"/>"#,
            tw(p.before),
            tw(p.after)
        );
    }
    // A list level brings its own indents, so list items always state theirs.
    if (p.left, p.right, p.first) != (base.left, base.right, base.first) || p.list != base.list {
        let first = if p.first < 0.0 { format!(r#"w:hanging="{}""#, tw(-p.first)) } else { format!(r#"w:firstLine="{}""#, tw(p.first)) };
        _ = write!(x, r#"<w:ind w:left="{}" w:right="{}" {first}/>"#, tw(p.left), tw(p.right));
    }
    flag(&mut x, "contextualSpacing", p.contextual, base.contextual);
    if p.align != base.align {
        _ = write!(x, r#"<w:jc w:val="{}"/>"#, align(p.align));
    }
    x
}

fn align(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "both",
    }
}

fn styles(doc: &Doc) -> String {
    let word = CharStyle { font: "Times New Roman".into(), size: 20, ..Default::default() };
    let mut s = format!("{HEAD}<w:styles {NS}><w:docDefaults><w:rPrDefault><w:rPr/></w:rPrDefault><w:pPrDefault><w:pPr/></w:pPrDefault></w:docDefaults>");
    let normal = &doc.styles[0];
    for (i, d) in doc.styles.iter().enumerate() {
        let name = d.name.strip_prefix("Heading ").map_or(d.name.clone(), |n| format!("heading {n}"));
        let (base, ch, pa) = if i == 0 {
            (r#" w:default="1""#.to_owned(), &word, &ParaProps::default())
        } else {
            (String::new(), &normal.chars, &normal.para)
        };
        _ = write!(s, r#"<w:style w:type="paragraph"{base} w:styleId="{}"><w:name w:val="{}"/>"#, esc(&d.id), esc(&name));
        if i > 0 {
            _ = write!(s, r#"<w:basedOn w:val="{}"/><w:next w:val="{0}"/>"#, esc(&normal.id));
        }
        s += "<w:qFormat/>";
        let level = name.strip_prefix("heading ").and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=9).contains(n));
        let outline = level.map_or(String::new(), |n| format!(r#"<w:outlineLvl w:val="{}"/>"#, n - 1));
        _ = write!(s, "<w:pPr>{}{outline}</w:pPr><w:rPr>{}</w:rPr></w:style>", para_props(&d.para, pa), char_props(&d.chars, ch));
    }
    s + "</w:styles>"
}

fn numbering(doc: &Doc) -> String {
    let mut s = format!("{HEAD}<w:numbering {NS}>");
    for (id, l) in &doc.lists {
        _ = write!(s, r#"<w:abstractNum w:abstractNumId="{id}"><w:multiLevelType w:val="hybridMultilevel"/>"#);
        for (i, v) in l.levels.iter().enumerate() {
            let fmt = match v.fmt {
                NumFmt::Bullet => "bullet",
                NumFmt::Decimal => "decimal",
                NumFmt::LowerLetter => "lowerLetter",
                NumFmt::UpperLetter => "upperLetter",
                NumFmt::LowerRoman => "lowerRoman",
                NumFmt::UpperRoman => "upperRoman",
                NumFmt::None => "none",
            };
            let hang = if v.hanging < 0.0 { format!(r#"w:firstLine="{}""#, tw(-v.hanging)) } else { format!(r#"w:hanging="{}""#, tw(v.hanging)) };
            _ = write!(
                s,
                r#"<w:lvl w:ilvl="{i}"><w:start w:val="{}"/><w:numFmt w:val="{fmt}"/><w:lvlText w:val="{}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" {hang}/></w:pPr></w:lvl>"#,
                v.start,
                esc(&v.text),
                tw(v.left)
            );
        }
        s += "</w:abstractNum>";
    }
    for id in doc.lists.keys() {
        _ = write!(s, r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{id}"/></w:num>"#);
    }
    s + "</w:numbering>"
}

impl Out<'_> {
    fn story(&mut self, story: &Story) {
        let mut i = 0;
        while i < story.paras.len() {
            match story.table_range(i) {
                Some(r) => {
                    let id = story.paras[i].props.cell.unwrap().table;
                    self.table(&story.tables[&id], &story.paras[r.clone()]);
                    i = r.end;
                    // Word joins tables that touch, so keep neighbours apart.
                    if story.paras.get(i).is_some_and(|p| p.props.cell.is_some()) {
                        self.xml += "<w:p/>";
                    }
                }
                None => {
                    self.para(&story.paras[i]);
                    i += 1;
                }
            }
        }
    }

    fn table(&mut self, t: &Table, paras: &[Arc<Para>]) {
        let mut cells: BTreeMap<(usize, usize), Vec<&Arc<Para>>> = BTreeMap::new();
        for p in paras {
            let c = p.props.cell.unwrap();
            cells.entry((c.row, c.cell)).or_default().push(p);
        }
        _ = write!(self.xml, r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/>"#, tw(t.width()));
        if t.align != Align::Left {
            _ = write!(self.xml, r#"<w:jc w:val="{}"/>"#, align(t.align));
        }
        if let Some(c) = t.border {
            self.xml += "<w:tblBorders>";
            for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
                _ = write!(self.xml, r#"<w:{side} w:val="single" w:sz="4" w:space="0" w:color="{}"/>"#, hex(c));
            }
            self.xml += "</w:tblBorders>";
        }
        self.xml += r#"<w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="108" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid>"#;
        for c in &t.cols {
            _ = write!(self.xml, r#"<w:gridCol w:w="{}"/>"#, tw(*c));
        }
        self.xml += "</w:tblGrid>";
        for (r, row) in t.rows.iter().enumerate() {
            self.xml += "<w:tr><w:trPr>";
            if row.min_height > 0.0 {
                _ = write!(self.xml, r#"<w:trHeight w:val="{}"/>"#, tw(row.min_height));
            }
            if row.header {
                self.xml += "<w:tblHeader/>";
            }
            self.xml += "</w:trPr>";
            for (c, cell) in row.cells.iter().enumerate() {
                _ = write!(self.xml, r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>"#, tw(t.cell_x(r, c).1));
                if cell.span > 1 {
                    _ = write!(self.xml, r#"<w:gridSpan w:val="{}"/>"#, cell.span);
                }
                match cell.vmerge {
                    VMerge::None => {}
                    VMerge::Start => self.xml += r#"<w:vMerge w:val="restart"/>"#,
                    VMerge::Continue => self.xml += "<w:vMerge/>",
                }
                if let Some(s) = cell.shade {
                    _ = write!(self.xml, r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#, hex(s));
                }
                self.xml += "</w:tcPr>";
                for p in cells.remove(&(r, c)).unwrap_or_default() {
                    self.para(p);
                }
                self.xml += "</w:tc>";
            }
            self.xml += "</w:tr>";
        }
        self.xml += "</w:tbl>";
    }

    fn para(&mut self, p: &Para) {
        let style = self.doc.style(&p.props.style);
        let base = &style.chars;
        self.xml += "<w:p><w:pPr>";
        if style.id != self.doc.styles[0].id {
            _ = write!(self.xml, r#"<w:pStyle w:val="{}"/>"#, esc(&style.id));
        }
        self.xml += &para_props(&p.props, &style.para);
        let mark = char_props(p.end, base);
        if !mark.is_empty() {
            _ = write!(self.xml, "<w:rPr>{mark}</w:rPr>");
        }
        self.xml += "</w:pPr>";

        let mut link: Option<&Arc<str>> = None;
        for r in p.runs() {
            let s = p.chars[r.start].s;
            if s.link.as_ref() != link {
                if link.is_some() {
                    self.xml += "</w:hyperlink>";
                }
                if let Some(url) = &s.link {
                    let id = self.rel("hyperlink", url, true);
                    _ = write!(self.xml, r#"<w:hyperlink r:id="rId{id}">"#);
                }
                link = s.link.as_ref();
            }
            let props = char_props(s, base);
            let props = if props.is_empty() { props } else { format!("<w:rPr>{props}</w:rPr>") };
            match s.obj {
                None => self.text(&p.chars[r], &props),
                // Two equal pictures side by side share a style, but each is its own drawing.
                Some(o) => r.for_each(|_| self.object(o, &props)),
            }
        }
        if link.is_some() {
            self.xml += "</w:hyperlink>";
        }
        self.xml += "</w:p>";
    }

    fn text(&mut self, chars: &[Ch], props: &str) {
        _ = write!(self.xml, "<w:r>{props}");
        let mut run = String::new();
        let flush = |run: &mut String, xml: &mut String| {
            if !run.is_empty() {
                _ = write!(xml, r#"<w:t xml:space="preserve">{}</w:t>"#, esc(run));
                run.clear();
            }
        };
        for c in chars {
            let tag = match c.c {
                '\t' => "<w:tab/>",
                LINE_BREAK => "<w:br/>",
                PAGE_BREAK => r#"<w:br w:type="page"/>"#,
                '\u{2011}' => "<w:noBreakHyphen/>",
                '\u{AD}' => "<w:softHyphen/>",
                OBJ => "",
                c => {
                    run.push(c);
                    continue;
                }
            };
            flush(&mut run, &mut self.xml);
            self.xml += tag;
        }
        flush(&mut run, &mut self.xml);
        self.xml += "</w:r>";
    }

    fn object(&mut self, o: Obj, props: &str) {
        let field = |name: &str| format!(r#"<w:fldSimple w:instr=" {name} "><w:r>{props}<w:t>1</w:t></w:r></w:fldSimple>"#);
        match o {
            Obj::PageNumber => self.xml += &field("PAGE"),
            Obj::PageCount => self.xml += &field("NUMPAGES"),
            Obj::Image { id, w, h } => {
                let Some(img) = self.doc.images.get(&id) else { return };
                self.images.insert(id);
                let rel = self.rel("image", &format!("media/image{id}.{}", img.ext), false);
                *self.drawings += 1;
                let (n, cx, cy) = (*self.drawings, w as u64 * 635, h as u64 * 635);
                _ = write!(
                    self.xml,
                    r#"<w:r>{props}<w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{n}" name="Picture {n}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{n}" name="Picture {n}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId{rel}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
                );
            }
        }
    }

    fn rel(&mut self, kind: &str, target: &str, external: bool) -> usize {
        if let Some(i) = self.rels.iter().position(|r| r.0 == kind && r.1 == target) {
            return i + 1;
        }
        self.rels.push((kind.to_owned(), target.to_owned(), external));
        self.rels.len()
    }
}
