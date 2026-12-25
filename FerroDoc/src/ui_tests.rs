//! Drives the whole window with keyboard and mouse, without showing it.
//! Set `FERRODOC_SHOTS` to a folder to get pictures of every step.

use std::path::PathBuf;

use eframe::App as _;
use eframe::egui::{self, Event, Key, Modifiers, Pos2, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;

use crate::app::{App, Settings, Theme};
use crate::dialogs::Dialog;
use crate::edit::pos;
use crate::model::*;

type H = Harness<'static, Option<App>>;

const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };

fn window(theme: Theme, dir: Option<PathBuf>) -> H {
    let shots = std::env::var_os("FERRODOC_SHOTS").is_some();
    let mut b = Harness::<Option<App>>::builder().with_size(vec2(1060.0, 700.0)).with_max_steps(40).with_pixels_per_point(1.25);
    if shots {
        b = b.wgpu();
    }
    let ui = move |ui: &mut egui::Ui, app: &mut Option<App>| {
        let app = app.get_or_insert_with(|| App::build(ui.ctx().clone(), Settings { theme, language: "en-US".into(), ..Default::default() }, dir.clone()));
        app.ui(ui, &mut eframe::Frame::_new_kittest());
    };
    let mut h = b.build_ui_state(ui, None);
    h.run_steps(4);
    h
}

fn app(h: &mut H) -> &mut App {
    h.state_mut().as_mut().unwrap()
}

fn shot(h: &mut H, name: &str) {
    if let Some(dir) = std::env::var_os("FERRODOC_SHOTS") {
        h.run_steps(3);
        h.render().unwrap().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
    }
}

fn write(h: &mut H, text: &str) {
    for (i, part) in text.split('\n').enumerate() {
        if i > 0 {
            key(h, Modifiers::NONE, Key::Enter);
        }
        for c in part.chars() {
            h.event(Event::Text(c.to_string()));
        }
        h.run_steps(1);
    }
}

fn key(h: &mut H, m: Modifiers, k: Key) {
    h.key_press_modifiers(m, k);
    h.run_steps(2);
}

fn click(h: &mut H, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

/// Where a place in the document is on screen.
fn place(h: &mut H, para: usize, off: usize) -> Pos2 {
    let a = app(h);
    a.relayout();
    let c = a.layout.caret(a.ed.part, pos(para, off), 0).unwrap();
    let s = a.scale();
    a.view.pages_at + vec2(c.x, c.y + c.h / 2.0) * s + vec2(0.0, c.page as f32 * (a.ed.doc.page.h * s + 18.0))
}

fn mouse(h: &mut H, p: Pos2, down: bool, m: Modifiers) {
    h.event(Event::PointerMoved(p));
    h.event(Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: m });
    h.run_steps(1);
}

fn click_at(h: &mut H, p: Pos2, times: usize) {
    for _ in 0..times {
        mouse(h, p, true, Modifiers::NONE);
        mouse(h, p, false, Modifiers::NONE);
    }
}

fn drag(h: &mut H, a: Pos2, b: Pos2) {
    mouse(h, a, true, Modifiers::NONE);
    h.event(Event::PointerMoved(a.lerp(b, 0.5)));
    h.run_steps(1);
    h.event(Event::PointerMoved(b));
    h.run_steps(1);
    mouse(h, b, false, Modifiers::NONE);
}

fn text(h: &mut H) -> String {
    app(h).ed.doc.body.paras.iter().map(|p| p.text()).collect::<Vec<_>>().join("\n")
}

#[test]
fn write_a_document() {
    let mut h = window(Theme::Light, None);
    key(&mut h, Modifiers { alt: true, ..CTRL }, Key::Num1);
    write(&mut h, "Quarterly plan\nOrdinary text that runs long enough to wrap over the edge of the page, so the line breaks and the spacing can be checked. ");
    key(&mut h, CTRL, Key::B);
    write(&mut h, "Bold");
    key(&mut h, CTRL, Key::B);
    write(&mut h, " and normal.\n- first point\nsecond point\n\n1. step one\nstep two\n\nAfter the lists.");
    let d = &app(&mut h).ed.doc;
    let p = &d.body.paras;
    assert_eq!(d.style(&p[0].props.style).name, "Heading 1");
    assert_eq!(d.style(&p[1].props.style).name, "Normal");
    let bold: String = p[1].chars.iter().filter(|c| c.s.bold).map(|c| c.c).collect();
    assert_eq!(bold, "Bold");
    let lists: Vec<bool> = p.iter().map(|p| p.props.list.is_some()).collect();
    assert_eq!(lists, [false, false, true, true, true, true, false], "{}", text(&mut h));
    shot(&mut h, "1-writing");

    // Selecting with the mouse, and the toolbar on the selection.
    let a = place(&mut h, 1, 9);
    let b = place(&mut h, 1, 13);
    drag(&mut h, a, b);
    assert_eq!(app(&mut h).ed.selected_text(), "text");
    click(&mut h, "Italic (Ctrl+I)");
    write(&mut h, "words");
    let p = &app(&mut h).ed.doc.body.paras[1];
    assert!(p.text().starts_with("Ordinary words that") && p.chars[10].s.italic && !p.chars[15].s.italic);

    let w = place(&mut h, 6, 7);
    click_at(&mut h, w, 2);
    assert_eq!(app(&mut h).ed.selected_text().trim(), "the");
    click_at(&mut h, w, 1);
    assert_eq!(app(&mut h).ed.selected_text(), "After the lists.");
    let end = place(&mut h, 6, 16);
    click_at(&mut h, end, 1);
    assert_eq!(app(&mut h).ed.sel.head, pos(6, 16));

    // Undo everything, then redo it.
    let full = text(&mut h);
    (0..60).for_each(|_| key(&mut h, CTRL, Key::Z));
    assert_eq!(text(&mut h), "");
    (0..60).for_each(|_| key(&mut h, CTRL, Key::Y));
    assert_eq!(text(&mut h), full);
}

#[test]
fn long_documents_follow_the_caret() {
    let mut h = window(Theme::Light, None);
    let lines: Vec<String> = (1..=150).map(|i| format!("Line {i}")).collect();
    h.event(Event::Paste(lines.join("\n")));
    h.run_steps(4);
    let seen = |h: &mut H| {
        let at = app(h).ed.sel.head;
        let p = place(h, at.para, at.off);
        assert!(p.y > 90.0 && p.y < 665.0, "{at:?} is at {p:?}");
        at.para
    };
    assert_eq!(seen(&mut h), 149);
    shot(&mut h, "8-long");
    key(&mut h, CTRL, Key::Home);
    h.run_steps(3);
    assert_eq!(seen(&mut h), 0);
    let mut last = 0;
    for _ in 0..4 {
        key(&mut h, Modifiers::NONE, Key::PageDown);
        h.run_steps(3);
        let now = seen(&mut h);
        assert!(now > last + 10, "{last} to {now}");
        last = now;
    }
    for _ in 0..60 {
        key(&mut h, Modifiers::NONE, Key::ArrowDown);
    }
    assert_eq!(seen(&mut h), last + 60);
}

#[cfg(windows)]
#[test]
fn spelling() {
    let mut h = window(Theme::Light, None);
    write(&mut h, "This sentense has has two mistakes.\nAnd anothr");
    let settled = |h: &mut H| {
        for _ in 0..400 {
            h.run_steps(1);
            let paras = app(h).ed.doc.body.paras.clone();
            if paras.iter().all(|p| app(h).speller.misses(p).is_some()) {
                return h.run_steps(1);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the spell checker didn't answer");
    };
    let suggested = |h: &mut H, word: &str| {
        for _ in 0..400 {
            h.run_steps(1);
            if app(h).speller.suggestions(word).is_some() {
                return h.run_steps(3);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("no suggestions came");
    };
    settled(&mut h);
    shot(&mut h, "9-spelling");

    // Right-click the first mistake and take the suggestion.
    let p = place(&mut h, 0, 8);
    for pressed in [true, false] {
        h.event(Event::PointerMoved(p));
        h.event(Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    suggested(&mut h, "sentense");
    shot(&mut h, "10-suggestions");
    click(&mut h, "sentence");
    assert_eq!(text(&mut h), "This sentence has has two mistakes.\nAnd anothr");
    key(&mut h, CTRL, Key::Z);
    assert!(text(&mut h).contains("sentense"), "one undo brings it back");
    key(&mut h, CTRL, Key::Y);

    // F7 walks through the rest.
    key(&mut h, CTRL, Key::Home);
    key(&mut h, Modifiers::NONE, Key::F7);
    assert_eq!(app(&mut h).ed.selected_text(), "has");
    click(&mut h, "Delete one");
    assert!(text(&mut h).starts_with("This sentence has two mistakes."));
    assert_eq!(app(&mut h).ed.selected_text(), "anothr");
    suggested(&mut h, "anothr");
    shot(&mut h, "11-f7");
    click(&mut h, "Ignore All");
    h.get_by_label("No mistakes found.");
    click(&mut h, "Close Spelling");
    write(&mut h, "x");
    assert!(text(&mut h).ends_with('x'), "typing goes to the page again");

    click(&mut h, "Spelling");
    shot(&mut h, "menu-Spelling");
}

#[test]
fn alt_gr_types_instead_of_running_shortcuts() {
    let mut h = window(Theme::Light, None);
    h.key_press_modifiers(Modifiers { alt: true, ..CTRL }, Key::E);
    h.event(Event::Text("€".into()));
    h.run_steps(2);
    let p = &app(&mut h).ed.doc.body.paras[0];
    assert_eq!((p.text().as_str(), p.props.align), ("€", Align::Left));
}

#[test]
fn pictures_tables_and_headers() {
    let mut h = window(Theme::Dark, None);
    write(&mut h, "Before\n");
    let rgba = (0..200 * 100).flat_map(|i| [(i % 200) as u8, (i / 200) as u8 * 2, 160, 255]).collect();
    app(&mut h).insert_picture(ImageData::from_rgba(200, 100, rgba).unwrap());
    h.run_steps(2);
    // Click the picture, then drag its bottom right corner.
    let left = place(&mut h, 1, 0);
    let s = app(&mut h).scale();
    let size = |h: &mut H| {
        let d = &app(h).ed.doc;
        let c = d.body.paras.iter().flat_map(|p| &p.chars).find_map(|c| match &c.s.obj {
            Some(Obj::Image { w, h, .. }) => Some((*w as f32 / 20.0, *h as f32 / 20.0)),
            _ => None,
        });
        c.unwrap()
    };
    let (w, ht) = size(&mut h);
    let l = place(&mut h, 1, 0);
    // The caret stands beside the picture, which reaches from the top of the line to the baseline.
    let line = app(&mut h).layout.pages[0].body.lines.iter().find(|l| l.para == 1).map(|l| (l.x, l.y, l.line.clone())).unwrap();
    let img = &line.2.images[0];
    let min = app(&mut h).view.pages_at + vec2(line.0 + img.x, line.1 + img.y) * s;
    let r = Rect::from_min_size(min, vec2(img.w, img.h) * s);
    assert!((l.x - left.x).abs() < 1.0);
    click_at(&mut h, r.center(), 1);
    assert_eq!(app(&mut h).ed.sel.range(), (pos(1, 0), pos(1, 1)));
    shot(&mut h, "2-picture");
    drag(&mut h, r.max, r.min + r.size() * 0.5);
    let (w2, h2) = size(&mut h);
    assert!((w2 - w / 2.0).abs() < 2.0 && (h2 - ht / 2.0).abs() < 2.0, "{w}x{ht} became {w2}x{h2}");

    key(&mut h, CTRL, Key::End);
    write(&mut h, "\n");
    let width = app(&mut h).ed.doc.page.text_width();
    app(&mut h).ed.insert_table(2, 3, width);
    h.run_steps(2);
    for (i, c) in ["Name", "Amount", "Note", "Tea", "3", "green"].iter().enumerate() {
        if i > 0 {
            key(&mut h, Modifiers::NONE, Key::Tab);
        }
        write(&mut h, c);
    }
    assert_eq!(text(&mut h).split('\n').skip(2).take(6).collect::<Vec<_>>().join(","), "Name,Amount,Note,Tea,3,green");
    // Drag the border after the first column.
    let cell = app(&mut h).layout.pages[0].body.cells[0];
    let at = app(&mut h).view.pages_at + vec2(cell.x + cell.w, cell.y + cell.h / 2.0) * s;
    drag(&mut h, at, at + vec2(40.0, 0.0));
    h.run_steps(1);
    let now = app(&mut h).layout.pages[0].body.cells[0].w;
    assert!((now - cell.w - 40.0 / s).abs() < 1.0, "{} became {now}", cell.w);
    shot(&mut h, "3-table");

    // Double-click the top margin to edit the header, Escape to leave.
    let top = app(&mut h).view.pages_at + vec2(200.0, 30.0) * s;
    click_at(&mut h, top, 2);
    assert!(app(&mut h).ed.part == Part::Header);
    write(&mut h, "Secret report");
    shot(&mut h, "4-header");
    key(&mut h, Modifiers::NONE, Key::Escape);
    let a = app(&mut h);
    assert!(a.ed.part == Part::Body);
    assert_eq!(a.ed.doc.header.paras[0].text(), "Secret report");
}

#[test]
fn copy_find_and_replace() {
    let mut h = window(Theme::Light, None);
    write(&mut h, "one two one two");
    key(&mut h, CTRL, Key::A);
    key(&mut h, CTRL, Key::B);
    h.event(Event::Copy);
    h.run_steps(1);
    key(&mut h, CTRL, Key::End);
    key(&mut h, Modifiers::NONE, Key::Enter);
    h.event(Event::Paste("one two one two".into()));
    h.run_steps(1);
    let p = &app(&mut h).ed.doc.body.paras[1];
    assert!(p.text() == "one two one two" && p.chars.iter().all(|c| c.s.bold), "formatting comes along");
    h.event(Event::Paste(" plain\r\nother".into()));
    h.run_steps(1);
    assert!(text(&mut h).ends_with("two plain\nother"));

    key(&mut h, CTRL, Key::H);
    h.run_steps(2);
    for c in "two".chars() {
        h.event(Event::Text(c.to_string()));
    }
    h.run_steps(3);
    assert_eq!(app(&mut h).ed.selected_text(), "two");
    shot(&mut h, "5-find");
    click(&mut h, "Replace All");
    assert_eq!(text(&mut h), "one  one \none  one  plain\nother");
    click(&mut h, "Close");
    write(&mut h, "x");
    assert!(text(&mut h).contains('x'), "typing goes to the page again");
}

#[test]
fn asks_before_losing_anything() {
    let dir = std::env::temp_dir().join(format!("ferrodoc-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = window(Theme::Light, Some(dir.join("recovery")));
    write(&mut h, "unsaved");
    key(&mut h, CTRL, Key::N);
    assert!(matches!(app(&mut h).dialog, Dialog::Confirm(_)));
    shot(&mut h, "6-confirm");
    write(&mut h, "zzz");
    click(&mut h, "Cancel");
    assert_eq!(text(&mut h), "unsaved");
    key(&mut h, CTRL, Key::N);
    click(&mut h, "Don't Save");
    assert_eq!(text(&mut h), "");

    // A file with something in it that FerroDoc can't keep.
    let file = dir.join("theirs.docx");
    crate::file::save(&file, &crate::docx::full_example()).unwrap();
    app(&mut h).open_path(&file);
    app(&mut h).lost = vec!["2 comments".into()];
    app(&mut h).show_lost = true;
    h.run_steps(2);
    let before = std::fs::read(&file).unwrap();
    write(&mut h, "changed ");
    key(&mut h, CTRL, Key::S);
    assert!(matches!(app(&mut h).dialog, Dialog::Lost));
    assert_eq!(std::fs::read(&file).unwrap(), before, "not touched without a yes");
    shot(&mut h, "7-lost");
    click(&mut h, "Save Anyway");
    assert!(!app(&mut h).dirty() && !app(&mut h).dialog_open());
    assert!(crate::file::open(&file).unwrap().doc.body.paras[0].text().starts_with("changed "));

    app(&mut h).open_path(&dir.join("missing.docx"));
    h.run_steps(2);
    assert!(matches!(app(&mut h).dialog, Dialog::Error(_)));
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn offers_work_from_a_crashed_session() {
    let dir = std::env::temp_dir().join(format!("ferrodoc-ui-crash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    crate::file::save(&dir.join("1-1.docx"), &crate::docx::full_example()).unwrap();
    std::fs::write(dir.join("1-1.json"), r#"{"path":null,"lost":[]}"#).unwrap();
    std::fs::write(dir.join("1-1.lock"), "").unwrap();
    let mut h = window(Theme::Light, Some(dir.clone()));
    click(&mut h, "Open");
    assert!(app(&mut h).ed.doc.body.paras.len() > 3 && !app(&mut h).dialog_open());
    assert!(app(&mut h).dirty(), "still needs saving");
    // The old copy is gone, but this window made its own.
    assert!(!dir.join("1-1.docx").exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn every_menu_and_dialog_opens() {
    let mut h = window(Theme::Dark, None);
    write(&mut h, "Some words");
    for m in ["File", "Edit", "Insert", "Format", "View", "Help"] {
        click(&mut h, m);
        shot(&mut h, &format!("menu-{m}"));
        key(&mut h, Modifiers::NONE, Key::Escape);
    }
    for (menu, item, name) in [
        ("File", "Page Setup…", "page"),
        ("Format", "Paragraph…", "paragraph"),
        ("Help", "Keyboard Shortcuts", "keys"),
        ("Help", "About FerroDoc", "about"),
    ] {
        click(&mut h, menu);
        click(&mut h, item);
        assert!(app(&mut h).dialog_open(), "{item}");
        shot(&mut h, &format!("dialog-{name}"));
        key(&mut h, Modifiers::NONE, Key::Escape);
        assert!(!app(&mut h).dialog_open(), "{item}");
    }
    for list in ["Paragraph style", "Font"] {
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, list).click();
        h.run_steps(4);
        shot(&mut h, &format!("list-{list}"));
        key(&mut h, Modifiers::NONE, Key::Escape);
    }
    click(&mut h, "Text colour");
    shot(&mut h, "colours");
    assert_eq!(text(&mut h), "Some words");
}

#[test]
fn follows_changes_from_outside() {
    let dir = std::env::temp_dir().join(format!("ferrodoc-watch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Shared notes.docx");
    let store = |t: &str| {
        let mut e = crate::edit::Editor::new(Doc::default());
        e.type_text(t);
        crate::file::save(&path, &e.doc).unwrap();
    };
    let until = |h: &mut H, what: &str, f: &dyn Fn(&mut App) -> bool| {
        let start = std::time::Instant::now();
        while !f(app(h)) {
            assert!(start.elapsed().as_secs() < 10, "{what}: {}", text(h));
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.run_steps(1);
        }
        h.run_steps(2);
    };
    let has = |t: &'static str| move |a: &mut App| a.ed.doc.body.paras[0].text() == t;

    store("first");
    let mut h = window(Theme::Light, None);
    app(&mut h).open_path(&path);
    h.run_steps(2);
    // Nothing unsaved here: the new version just appears, and Undo knows the old one.
    store("second version");
    until(&mut h, "reload", &has("second version"));
    assert!(!app(&mut h).dirty() && !app(&mut h).outside);
    key(&mut h, CTRL, Key::Z);
    assert!(text(&mut h) == "first" && app(&mut h).dirty());
    key(&mut h, CTRL, Key::Y);
    assert!(!app(&mut h).dirty());

    // Unsaved work stays until the user decides.
    write(&mut h, "Mine ");
    store("third");
    until(&mut h, "bar", &|a| a.outside);
    assert!(text(&mut h).contains("Mine "));
    shot(&mut h, "outside-bar");
    key(&mut h, CTRL, Key::S);
    assert!(matches!(app(&mut h).dialog, Dialog::Outside));
    shot(&mut h, "outside-dialog");
    click(&mut h, "Cancel");
    assert_eq!(crate::file::open(&path).unwrap().doc.body.paras[0].text(), "third");
    click(&mut h, "Load That Version");
    assert_eq!(text(&mut h), "third");

    // Saving right after an outside change notices it without waiting.
    write(&mut h, "Mine ");
    store("fourth");
    key(&mut h, CTRL, Key::S);
    click(&mut h, "Save Over It");
    let mine = text(&mut h);
    assert!(mine.contains("Mine ") && !app(&mut h).dirty());
    assert_eq!(crate::file::open(&path).unwrap().doc.body.paras[0].text(), mine);

    // A damaged file isn't loaded, and our own saves don't count as outside changes.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    h.run_steps(2);
    assert!(!app(&mut h).outside);
    std::fs::write(&path, "nonsense").unwrap();
    until(&mut h, "damaged", &|a| a.outside);
    assert_eq!(text(&mut h), mine);
    click(&mut h, "Load That Version");
    assert!(matches!(app(&mut h).dialog, Dialog::Error(_)));
    std::fs::remove_dir_all(dir).unwrap();
}
