use std::io::{Cursor, Write};

use super::*;
use crate::edit::{Editor, pos};
use crate::model::*;

fn zip_of(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (n, d) in parts {
        z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(d.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="r" xmlns:mc="mc" xmlns:wps="wps""#;

fn body(xml: &str) -> (Doc, Vec<String>) {
    read(&zip_of(&[("word/document.xml", &format!("<w:document {W}><w:body>{xml}</w:body></w:document>"))])).unwrap()
}

fn texts(d: &Doc) -> Vec<String> {
    d.body.paras.iter().map(|p| p.text()).collect()
}

/// A document that uses every feature.
pub fn full() -> Doc {
    let mut e = Editor::new(Doc::default());
    e.type_text("Tïtle <&> \"quotes\"");
    e.set_style("Title");
    e.enter();
    e.type_text("Plain bold both\tafter tab");
    e.select(pos(1, 6), pos(1, 10));
    e.format(|s| s.bold = true);
    e.select(pos(1, 11), pos(1, 15));
    e.format(|s| {
        (s.italic, s.underline, s.strike, s.size, s.font) = (true, true, true, 37, "Georgia".into());
        (s.color, s.highlight) = (Some([1, 2, 250]), Some([255, 255, 0]));
    });
    e.go(e.doc_end(), false);
    e.format(|s| {
        (s.vert, s.highlight) = (Vert::Super, Some([1, 2, 3]));
    });
    e.type_text("sup");
    e.line_break();
    e.enter();
    e.format_paras(|p| {
        (p.align, p.before, p.left, p.right, p.first) = (Align::Justify, 12.0, 30.0, 10.0, 20.0);
        (p.line, p.shade, p.bottom_line) = (LineSpacing::Exact(20.0), Some([200, 210, 220]), Some([9, 9, 9]));
        p.tabs = vec![Tab { pos: 100.0, kind: TabKind::Center, dots: false }, Tab { pos: 300.0, kind: TabKind::Right, dots: true }];
    });
    e.type_text("spaced");
    e.enter();
    e.format_paras(|p| *p = Doc::default().styles[0].para.clone());
    e.format(|s| *s = CharStyle::default());
    e.set_link("https://example.com/?a=1&b=2");
    e.enter();
    e.toggle_list(false);
    e.type_text("one\ntwo");
    e.indent(1);
    e.enter();
    e.toggle_list(true);
    e.type_text("dot");
    e.enter();
    e.enter();
    let img = ImageData::from_rgba(3, 2, vec![100; 24]).unwrap();
    e.insert_image(img, (400.0, 600.0));
    e.page_break();
    e.insert_table(3, 3, 450.0);
    e.type_text("cell\nsecond line");
    e.shade_cells(Some([250, 240, 230]));
    e.go(e.doc_end(), false);
    e.type_text("The end 漢字 😀");
    let t = std::sync::Arc::make_mut(e.doc.body.tables.get_mut(&1).unwrap());
    t.rows[0].header = true;
    t.rows[1].min_height = 40.0;
    t.rows[0].cells[2].vmerge = VMerge::Start;
    t.rows[1].cells[2].vmerge = VMerge::Continue;
    t.border = Some([10, 20, 30]);
    t.align = Align::Center;
    e.add_page_numbers(Part::Footer);
    e.set_part(Part::Header);
    e.type_text("My header");
    e.set_page(PageSetup { w: 841.9, h: 595.3, left: 50.0, ..Default::default() });
    e.doc
}

#[test]
fn everything_survives_a_round_trip() {
    let mut doc = full();
    let (mut back, lost) = read(&write(&doc).unwrap()).unwrap();
    assert_eq!(lost, Vec::<String>::new());
    // The picture's id may change; its bytes may not.
    assert_eq!(doc.images.values().collect::<Vec<_>>(), back.images.values().collect::<Vec<_>>());
    for part in [Part::Body, Part::Header, Part::Footer] {
        let (a, b) = (doc.story(part), back.story(part));
        assert_eq!(a.paras.len(), b.paras.len());
        for (a, b) in a.paras.iter().zip(&b.paras) {
            assert_eq!(a.props, b.props, "{}", a.text());
            assert_eq!(a, b);
        }
        assert_eq!(a.tables, b.tables);
    }
    doc.images.clear();
    back.images.clear();
    assert_eq!(doc, back);
}

#[test]
fn unsupported_content_is_named_and_text_kept() {
    let (d, lost) = body(
        r#"<w:p><w:ins><w:r><w:t>new</w:t></w:r></w:ins><w:del><w:r><w:delText>old</w:delText></w:r></w:del>
        <w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:commentReference w:id="1"/></w:r></w:p>
        <w:sdt><w:sdtContent><w:p><w:r><w:t>control</w:t></w:r></w:p></w:sdtContent></w:sdt>
        <w:p><w:r><mc:AlternateContent><mc:Choice><wps:wsp><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></wps:wsp></mc:Choice></mc:AlternateContent></w:r></w:p>
        <w:p><w:somethingNew/><w:proofErr w:type="x"/></w:p>"#,
    );
    assert_eq!(texts(&d), ["new", "control", "boxed", ""]);
    let all = lost.join("|");
    for want in ["tracked changes", "footnotes", "comments", "content controls", "text boxes", "somethingNew"] {
        assert!(all.contains(want), "{want} missing in {all}");
    }
    assert!(!all.contains("proofErr"));
}

#[test]
fn fields_links_and_breaks() {
    let (d, lost) = body(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK "http://x.y" </w:instrText></w:r>
        <w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>link</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
        <w:r><w:br w:type="page"/><w:t>after</w:t></w:r></w:p>"#,
    );
    assert_eq!(texts(&d), ["link\u{c}after"]);
    assert_eq!(d.body.paras[0].chars[0].s.link.as_deref(), Some("http://x.y"));
    assert!(d.body.paras[0].chars[6].s.link.is_none());
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn style_inheritance_theme_and_lists() {
    let styles = format!(
        r#"<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:asciiTheme="minorHAnsi"/><w:sz w:val="24"/></w:rPr></w:rPrDefault></w:docDefaults>
        <w:style w:type="paragraph" w:default="1" w:styleId="Std"><w:name w:val="Normal"/><w:pPr><w:spacing w:after="100"/></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/><w:basedOn w:val="Std"/><w:rPr><w:b/><w:sz w:val="40"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="Em"><w:name w:val="Emphasis"/><w:rPr><w:i/></w:rPr></w:style></w:styles>"#
    );
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="3"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum>
        <w:num w:numId="5"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let theme = r#"<a:theme xmlns:a="a"><a:minorFont><a:latin typeface="Verdana"/></a:minorFont></a:theme>"#;
    let rels = r#"<Relationships><Relationship Id="1" Type="x/styles" Target="styles.xml"/><Relationship Id="2" Type="x/numbering" Target="/word/numbering.xml"/><Relationship Id="3" Type="x/theme" Target="theme.xml"/></Relationships>"#;
    let main = format!(
        r#"<w:document {W}><w:body><w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:rPr><w:rStyle w:val="Em"/><w:b w:val="0"/></w:rPr><w:t>a</w:t></w:r></w:p>
        <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="5"/></w:numPr><w:ind w:left="1000"/></w:pPr></w:p></w:body></w:document>"#
    );
    let parts = [
        ("word/document.xml", main.as_str()),
        ("word/_rels/document.xml.rels", rels),
        ("word/styles.xml", &styles),
        ("word/numbering.xml", &numbering),
        ("word/theme.xml", theme),
    ];
    let (d, lost) = read(&zip_of(&parts)).unwrap();
    assert!(lost.is_empty(), "{lost:?}");
    let s = d.body.paras[0].chars[0].s;
    assert_eq!((&*s.font, s.size, s.bold, s.italic), ("Verdana", 40, false, true));
    assert_eq!(d.body.paras[0].props.after, 5.0);
    assert_eq!(d.style_id("Heading 1").as_deref(), Some("H1"));
    let p = &d.body.paras[1].props;
    assert_eq!((p.left, p.first), (50.0, -18.0));
    assert_eq!(d.lists[&p.list.unwrap().0].levels[0].text, "•");
    // And the localised style ids survive our own writer.
    let (again, _) = read(&write(&d).unwrap()).unwrap();
    assert_eq!(d, again);
}

#[test]
fn odd_tables_become_regular() {
    let cell = |t: &str, pr: &str| format!("<w:tc><w:tcPr>{pr}</w:tcPr><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>");
    let inner = format!("<w:tbl><w:tr>{}</w:tr></w:tbl>", cell("inner", ""));
    let (d, lost) = body(&format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}</w:tr><w:tr><w:tc>{inner}<w:p/></w:tc><w:tc/></w:tr></w:tbl>",
        cell("a", r#"<w:gridSpan w:val="2"/>"#),
        cell("b", ""),
        cell("c", "<w:vMerge/>"),
    ));
    assert_eq!(texts(&d), ["a", "b", "c", "inner", "", "", ""]);
    let t = &d.body.tables[&1];
    assert_eq!(t.cols.len(), 3);
    assert!(t.cols.iter().all(|c| *c >= 20.0));
    assert!(t.rows.iter().all(|r| r.cells.iter().map(|c| c.span).sum::<usize>() == 3));
    assert_eq!(t.rows[1].cells[0].vmerge, VMerge::Start);
    assert!(lost.iter().any(|l| l.contains("tables inside")));
}

#[test]
fn damaged_files_are_errors() {
    for bad in [&b""[..], b"hello", &[0xD0, 0xCF, 0x11, 0xE0, 1, 2]] {
        assert!(read(bad).is_err());
    }
    assert!(read(&zip_of(&[("a.txt", "x")])).is_err());
    assert!(read(&zip_of(&[("word/document.xml", "<w:document")])).is_err());
    assert!(read(&zip_of(&[("word/document.xml", "<x/>")])).is_err());
    // Cut a good file short, or flip bytes in it: errors are fine, crashes are not.
    let good = write(&full()).unwrap();
    for i in (0..good.len()).step_by(37) {
        _ = read(&good[..i]);
        let mut b = good.clone();
        b[i] ^= 0x55;
        _ = read(&b);
    }
}

#[test]
fn deep_nesting_does_not_crash() {
    let n = 3000;
    let xml = format!("{}<w:p/>{}", "<w:sdt><w:sdtContent>".repeat(n), "</w:sdtContent></w:sdt>".repeat(n));
    _ = read(&zip_of(&[("word/document.xml", &format!("<w:document {W}><w:body>{xml}</w:body></w:document>"))]));
}
