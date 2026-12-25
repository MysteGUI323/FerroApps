//! Reading, writing and changing documents from the command line, without a window. It uses the
//! same editor and the same files as the window does.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::app::new_doc;
use crate::edit::{Editor, Fragment, pos};
use crate::fonts::Fonts;
use crate::layout::{Cache, Layout, layout};
use crate::markup::{self, Into};
use crate::model::*;
use crate::{file, pdf};

const HELP: &str = r##"FerroDoc from the command line

  ferrodoc FILE                     open a window
  ferrodoc read FILE [5-20]         show a document (or some paragraphs), with paragraph numbers
  ferrodoc edit FILE [SCRIPT]       change a document, or make it if it doesn't exist
           [-o OTHER.docx]          ... and save the result under another name
           [--accept-loss]          ... even if the file holds things FerroDoc can't keep
  ferrodoc pdf FILE [OUT.pdf]       save as PDF, next to the document unless OUT.pdf is given
  ferrodoc help                     show this text

Without SCRIPT, `edit` reads the script from standard input. Nothing is saved if any part of a
script fails. An open FerroDoc window shows the change by itself.

SCRIPTS
Lines starting with @ are commands; the lines after some of them are text (see TEXT). Paragraph
numbers are the ones `read` shows and stay valid for the whole script, whatever it does before.

  @write                            add the text that follows at the end
  @before 5     @after 5            put the text before or after paragraph 5
  @replace 5    @replace 5-8        put the text in place of paragraphs
  @delete 5     @delete 5-8         remove paragraphs (a table: all of its paragraphs)
  @cell 12 2 3                      put the text in row 2, cell 3 of the table with paragraph 12
  @sub "old" "new"                  replace words everywhere, keeping their formatting
  @style 5-8 Heading 1              give paragraphs a named style
  @format 5-8 align=center b        change formatting; shade= colours cells inside tables
  @format 5 "two words" color=red   ... of these words only
  @header     @footer               put the text in place of the header or footer
  @page size=letter landscape margins=72
                                    page setup; also size=a4, size=500,700, portrait,
                                    margins=top,right,bottom,left, header=36, footer=36
  @new                              throw everything away and start with an empty document

TEXT
Each line is a paragraph. Empty lines are skipped; {} is an empty paragraph.

  # Heading   ## to ####            headings 1 to 4
  - item      1. item               lists; two more spaces in front for each level deeper
  > quote     ---     ===           quotation, line across the page, page break
  **bold** *italic* __underline__ ~~strike~~ [words](https://address)
  [words]{color=#C00000 size=14}    formatting for some words
  {align=center before=12}Text      formatting for the paragraph; goes in front of the line
  ![name](picture.png){width=200}   picture, relative to the script
  <br>  <tab>  <page>               line break, tab, page break inside a paragraph
  {page}  {pages}                   page number and count, in the header and footer
  \                                 the next character is just a character

  Words:       b i u s caps sup sub color= mark= size= font= link=     (b=off turns bold off)
  Paragraphs:  style= align=left|center|right|justify left= right= first= before= after=
               line=1.5 (or 14pt, or 14pt+ for at least) shade= rule= (line below) keep
               break (start a new page) tabs=100,200c,300r. (centre, right, dotted)
  Sizes are in points (72 to an inch). Colours are #RRGGBB or names like red.

  {widths=100,200 border=#CCCCCC align=center}     optional line above a table
  | Name | Amount |                 table row
  |:-----|-------:|                 under the first row: makes it a header row; colons align
  | {shade=#EEEEEE}a | b<p>c |      cell formatting; <p> starts a new paragraph
  | wide | << |                     << joins the cell to the left, ^^ the one above
"##;

/// Runs a command. `None`: there is none, so open a window.
pub fn main() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if !["read", "edit", "pdf", "help", "--help", "-h", "/?"].iter().any(|c| args.first().is_some_and(|a| a == c)) {
        return None;
    }
    console();
    let read_stdin = || {
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b).map_err(|e| format!("Could not read the script: {e}"))?;
        Ok(b)
    };
    Some(match run(&args, read_stdin) {
        // The reader of a pipe may stop early; that's not our problem.
        Ok(out) => {
            _ = std::io::stdout().write_all(out.as_bytes());
            0
        }
        Err(e) => {
            _ = writeln!(std::io::stderr(), "{e}");
            1
        }
    })
}

/// A program with windows starts without a console: borrow the one it was started from.
#[cfg(windows)]
fn console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: no pointers involved. It fails if there is no console, or if output already goes to one.
    _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(not(windows))]
fn console() {}

fn run(args: &[OsString], stdin: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<String, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let (mut out, mut accept) = (None, false);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        if a == "-o" {
            out = Some(PathBuf::from(it.next().ok_or("-o needs a file name")?));
        } else if a == "--accept-loss" {
            accept = true;
        } else if a != "-" && a.to_string_lossy().starts_with('-') {
            return Err(format!("There is no option {}. See: ferrodoc help", a.to_string_lossy()));
        } else {
            files.push(a.into());
        }
    }
    let command = args[0].to_string_lossy();
    let most = match &*command {
        "read" | "edit" | "pdf" => 2,
        _ => return Ok(HELP.into()),
    };
    if files.len() > most || (command != "edit" && (out.is_some() || accept)) {
        return Err(format!("That's more than `{command}` takes. See: ferrodoc help"));
    }
    let path = files.first().ok_or_else(|| format!("Which file? See: ferrodoc help ({command})"))?;
    match &*command {
        "read" => {
            let o = file::open(path)?;
            let only = files.get(1).map(|r| range(&r.to_string_lossy())).transpose()?;
            Ok(show(path, &o.doc, &o.lost, only))
        }
        "pdf" => {
            let to = files.get(1).cloned().unwrap_or_else(|| path.with_extension("pdf"));
            if to == *path {
                return Err("That would overwrite the document itself.".into());
            }
            let doc = file::open(path)?.doc;
            let (l, fonts) = pages(&doc);
            let title = path.file_stem().unwrap_or_default().to_string_lossy();
            let bytes = pdf::export(&doc, &l, &fonts, &title)?;
            file::write_atomic(&to, &bytes).map_err(|e| format!("Could not save {}:\n{e}", to.display()))?;
            Ok(format!("Saved {} ({})\n", to.display(), count(l.pages.len(), "page")))
        }
        _ => {
            let script = files.get(1).filter(|s| *s != Path::new("-"));
            let (text, dir) = match script {
                Some(s) => (
                    std::fs::read(s).map_err(|e| format!("Could not open {}:\n{e}", s.display()))?,
                    s.parent().unwrap_or(Path::new("")).to_path_buf(),
                ),
                None => (stdin()?, PathBuf::new()),
            };
            let text = String::from_utf8(text).map_err(|_| "The script isn't UTF-8 text.")?;
            let exists = path.exists();
            let to = out.as_ref().unwrap_or(path);
            if to.extension().is_none_or(|e| !e.eq_ignore_ascii_case("docx")) {
                return Err(format!("{} can't be written: FerroDoc saves .docx files. Give one with -o.", to.display()));
            }
            let mut doc = new_doc();
            if exists {
                let o = file::open(path)?;
                if !o.lost.is_empty() && to == path && !accept {
                    let lost = o.lost.join("\n  ");
                    return Err(format!("Nothing was changed. Saving would lose:\n  {lost}\nUse -o to save a copy, or --accept-loss."));
                }
                doc = o.doc;
            }
            let doc = edit(doc, text.trim_start_matches('\u{FEFF}'), &dir)?;
            file::save(to, &doc)?;
            let n = pages(&doc).0.pages.len();
            Ok(format!("Saved {} ({}, {})\n", to.display(), count(n, "page"), count(doc.word_count(), "word")))
        }
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn pages(doc: &Doc) -> (Layout, Fonts) {
    let mut fonts = Fonts::load();
    let l = layout(doc, &mut fonts, &mut Cache::default());
    (l, fonts)
}

fn show(path: &Path, doc: &Doc, lost: &[String], only: Option<(usize, usize)>) -> String {
    let p = &doc.page;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut o = format!(
        "{name}: {}, {}, paper {:.0} x {:.0}, margins {:.0},{:.0},{:.0},{:.0}\n",
        count(pages(doc).0.pages.len(), "page"), count(doc.word_count(), "word"), p.w, p.h, p.top, p.right, p.bottom, p.left,
    );
    for l in lost {
        o += &format!("not kept: {l}\n");
    }
    for (part, title) in [(Part::Header, "@header"), (Part::Body, ""), (Part::Footer, "@footer")] {
        if part != Part::Body && (doc.story(part).is_blank() || only.is_some()) {
            continue;
        }
        if !title.is_empty() {
            o += &format!("{title}\n");
        }
        for (r, text) in markup::print(doc, part) {
            if part != Part::Body {
                o += &format!("{text}\n");
            } else if only.is_none_or(|(a, b)| r.start < b && r.end >= a) {
                let n = if r.len() == 1 { r.end.to_string() } else { format!("{}-{}", r.start + 1, r.end) };
                o += &format!("{n}\t{}\n", text.replace('\n', "\n\t"));
            }
        }
    }
    o
}

/// `5` or `5-8`.
fn range(t: &str) -> Result<(usize, usize), String> {
    let (a, b) = t.split_once('-').unwrap_or((t, t));
    match (a.parse(), b.parse()) {
        (Ok(a), Ok(b)) if 1 <= a && a <= b => Ok((a, b)),
        _ => Err(format!("“{t}” isn't a paragraph number or a range like 5-8")),
    }
}

// ---------------------------------------------------------------------------
// Scripts

struct Script<'a> {
    ed: Editor,
    dir: &'a Path,
    /// The number each paragraph had when the script started; new ones have none.
    numbers: Vec<Option<usize>>,
}

/// Run a script on a document. Mistakes come with the line they are in.
fn edit(doc: Doc, script: &str, dir: &Path) -> Result<Doc, String> {
    let numbers = (1..=doc.body.paras.len()).map(Some).collect();
    let mut s = Script { ed: Editor::new(doc), dir, numbers };
    let lines: Vec<&str> = script.lines().collect();
    let command = |l: &&str| l.starts_with('@');
    let mut i = lines.iter().take_while(|l| l.trim().is_empty()).count();
    if i == lines.len() {
        return Err("The script is empty.".into());
    }
    if !command(&lines[i]) {
        return Err(format!("Line {}: a script starts with a command such as @write", i + 1));
    }
    while i < lines.len() {
        let n = lines[i + 1..].iter().take_while(|l| !command(l)).count();
        let text = lines[i + 1..i + 1 + n].join("\n");
        s.command(lines[i], &text).map_err(|(at, e)| format!("Line {}: {e}", i + 1 + at))?;
        i += n + 1;
    }
    Ok(s.ed.doc)
}

/// The line within the command, counted from its first, and what is wrong.
type Mistake = (usize, String);

impl Script<'_> {
    fn command(&mut self, line: &str, text: &str) -> Result<(), Mistake> {
        let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let here = |e: String| (0, e);
        let takes_text = ["@write", "@before", "@after", "@replace", "@cell", "@header", "@footer"].contains(&name);
        if !takes_text && !text.trim().is_empty() {
            return Err((1, format!("{name} doesn't take text; put @write or another command before it")));
        }
        if takes_text && text.trim().is_empty() && !["@cell", "@header", "@footer"].contains(&name) {
            return Err(here(format!("there is no text after {name}")));
        }
        let paras = &self.ed.doc.body.paras;
        match name {
            "@new" => {
                self.ed = Editor::new(new_doc());
                self.numbers = vec![Some(1)];
            }
            "@write" => {
                let n = paras.len();
                // The empty paragraph a new document or a table ends with makes way.
                let spare = paras[n - 1].is_empty() && (n == 1 || paras[n - 2].props.cell.is_some());
                self.put(if spare { n - 1..n } else { n..n }, None, text)?;
            }
            "@before" | "@after" => {
                let r = self.find(rest).map_err(here)?;
                // Next to a cell's paragraph means in that cell, except at the table's edges.
                let at = if name == "@before" { r.start } else { r.end };
                let body = &self.ed.doc.body;
                let edge = body.table_range(r.start).is_some_and(|t| at == t.start || at == t.end);
                let cell = body.paras[r.start].props.cell.filter(|_| !edge);
                self.put(at..at, cell, text)?;
            }
            "@replace" => {
                let r = self.find(rest).map_err(here)?;
                self.put(r, None, text)?;
            }
            "@delete" => {
                let r = self.find(rest).map_err(here)?;
                self.swap(r, None, &Fragment::default()).map_err(here)?;
            }
            "@cell" => {
                let v: Vec<&str> = rest.split_whitespace().collect();
                let &[at, row, cell] = v.as_slice() else {
                    return Err(here("@cell takes a paragraph of the table, a row and a cell, like @cell 12 2 3".into()));
                };
                let at = self.find(at).map_err(here)?.start;
                let body = &self.ed.doc.body;
                let t = body.table_range(at).ok_or_else(|| here(format!("paragraph {} isn't in a table", v[0])))?;
                let want = (row.parse().unwrap_or(0), cell.parse().unwrap_or(0));
                let hit = |i: &usize| body.paras[*i].props.cell.is_some_and(|c| (c.row + 1, c.cell + 1) == want);
                let first = t.clone().find(hit).ok_or_else(|| here(format!("the table has no row {row} with a cell {cell}")))?;
                self.put(body.cell_range(first), None, text)?;
            }
            "@sub" => {
                let v = words(rest).map_err(here)?;
                let [old, new] = v.as_slice() else { return Err(here("@sub takes two texts in quotes: \"old\" \"new\"".into())) };
                let mut n = 0;
                for part in [Part::Header, Part::Footer, Part::Body] {
                    self.ed.set_part(part);
                    n += self.ed.replace_all(old, new, true);
                }
                if n == 0 {
                    return Err(here(format!("“{old}” isn't in the document")));
                }
            }
            "@style" => {
                let (r, style) = rest.split_once(' ').ok_or_else(|| here("@style takes paragraphs and a style, like @style 5 Heading 1".into()))?;
                let r = self.find(r).map_err(here)?;
                let id = self.ed.doc.style_id(style.trim()).ok_or_else(|| {
                    let all: Vec<_> = self.ed.doc.styles.iter().map(|s| s.name.as_str()).collect();
                    here(format!("there is no style “{}”. This document has: {}", style.trim(), all.join(", ")))
                })?;
                self.select(&r);
                self.ed.set_style(&id);
            }
            "@format" => {
                let (r, set) = rest.split_once(' ').ok_or_else(|| here("@format takes paragraphs and what to change".into()))?;
                let r = self.find(r).map_err(here)?;
                self.format(r, set.trim()).map_err(here)?;
            }
            "@header" | "@footer" => {
                let part = if name == "@header" { Part::Header } else { Part::Footer };
                let blank = Doc::default().header;
                let to = Into { doc: &self.ed.doc, dir: self.dir, part, near: None, inside: false };
                let mut f = markup::parse(text, &to).map_err(|(l, e)| (l + 1, e))?;
                // Headers are set tighter than ordinary text.
                let normal = &self.ed.doc.styles[0].para;
                for p in f.paras.iter_mut().filter(|p| p.props.cell.is_none() && &*p.props.style == "Normal") {
                    let q = &mut p.props;
                    q.after = if q.after == normal.after { 0.0 } else { q.after };
                    q.line = if q.line == normal.line { LineSpacing::Multiple(1.0) } else { q.line };
                }
                self.ed.set_part(part);
                let n = self.ed.story().paras.len();
                self.ed.replace_paras(0..n, None, &f).map_err(here)?;
                if f.paras.is_empty() {
                    *self.ed.doc.story_mut(part) = blank;
                }
                self.ed.set_part(Part::Body);
            }
            "@page" => self.page(rest).map_err(here)?,
            _ => return Err(here(format!("there is no command {name} (for text starting with @, write \\@)"))),
        }
        Ok(())
    }

    /// Paragraphs by the numbers they had at the start.
    fn find(&self, t: &str) -> Result<Range<usize>, String> {
        let (a, b) = range(t)?;
        let at = |n: usize| {
            let gone = || format!("there is no paragraph {n}, or this script removed or replaced it already");
            self.numbers.iter().position(|x| *x == Some(n)).ok_or_else(gone)
        };
        Ok(at(a)?..at(b)? + 1)
    }

    fn put(&mut self, mut r: Range<usize>, cell: Option<CellRef>, text: &str) -> Result<(), Mistake> {
        let paras = &self.ed.doc.body.paras;
        let list = |i: usize| paras.get(i).and_then(|p| p.props.list).map(|l| l.0);
        let above = r.start.checked_sub(1).and_then(list);
        let own = if r.is_empty() { list(r.end).filter(|l| Some(*l) == above) } else { list(r.start) };
        let to = Into { doc: &self.ed.doc, dir: self.dir, part: Part::Body, near: own.or(above), inside: own.is_some() };
        let mut f = markup::parse(text, &to).map_err(|(l, e)| (l + 1, e))?;
        // An empty paragraph between two tables has to stay, or they become one.
        let paras = &self.ed.doc.body.paras;
        let table = |i: usize| paras.get(i).is_some_and(|p| p.props.cell.is_some());
        let first = f.paras.first().is_some_and(|p| p.props.cell.is_some());
        if first && r.start > 0 && table(r.start - 1) && !table(r.start) {
            if r.len() == 1 && paras[r.start].is_empty() {
                r.start += 1;
            } else {
                let n = &self.ed.doc.styles[0];
                f.paras.insert(0, Para::new(n.para.clone(), n.chars.clone().intern()));
            }
        }
        let cell = if r.is_empty() { cell } else { self.ed.doc.body.paras[r.start].props.cell };
        if cell.is_some() {
            // Text in cells is set tighter, like the rest of the table, and aligned like what it replaces.
            let normal = &self.ed.doc.styles[0].para;
            let align = if r.is_empty() { normal.align } else { self.ed.doc.body.paras[r.start].props.align };
            for p in f.paras.iter_mut().filter(|p| &*p.props.style == "Normal") {
                let q = &mut p.props;
                q.align = if q.align == normal.align { align } else { q.align };
                q.after = if q.after == normal.after { 0.0 } else { q.after };
                q.line = if q.line == normal.line { LineSpacing::Multiple(1.0) } else { q.line };
            }
        }
        self.swap(r, cell, &f).map_err(|e| (0, e))
    }

    fn swap(&mut self, r: Range<usize>, cell: Option<CellRef>, f: &Fragment) -> Result<(), String> {
        self.ed.set_part(Part::Body);
        let n = self.ed.replace_paras(r.clone(), cell, f)?;
        // One for one: the numbers still make sense.
        let new: Vec<_> = if n == r.len() { self.numbers[r.clone()].to_vec() } else { vec![None; n] };
        self.numbers.splice(r, new);
        self.numbers.resize(self.ed.doc.body.paras.len(), None);
        Ok(())
    }

    fn select(&mut self, r: &Range<usize>) {
        self.ed.set_part(Part::Body);
        let end = self.ed.para(r.end - 1).len();
        self.ed.select(pos(r.start, 0), pos(r.end - 1, end));
    }

    fn format(&mut self, r: Range<usize>, set: &str) -> Result<(), String> {
        let (only, set) = match set.strip_prefix('"') {
            Some(t) => {
                let (w, rest) = t.split_once('"').ok_or("the closing quote is missing")?;
                (Some(w), rest)
            }
            None => (None, set),
        };
        let set = markup::attrs(set)?;
        if set.is_empty() {
            return Err("@format needs something to change, like align=center or b".into());
        }
        let (mut chars, mut paras) = (Vec::new(), Vec::new());
        for a in set {
            let table = self.ed.doc.body.paras[r.start].props.cell.is_some();
            if a.0 == "shade" && table && only.is_none() {
                let mut p = ParaProps::default();
                markup::para_attr(&mut p, &a)?;
                self.select(&r);
                self.ed.shade_cells(p.shade);
            } else if markup::char_attr(&mut CharStyle::default(), &a)? {
                chars.push(a);
            } else if only.is_none() && markup::para_attr(&mut ParaProps::default(), &a)? {
                paras.push(a);
            } else if a.0 == "style" {
                return Err("use @style to change the style".into());
            } else {
                return Err(format!("“{}” isn't something @format can set{}", a.0, if only.is_some() { " for words" } else { "" }));
            }
        }
        if !paras.is_empty() {
            self.select(&r);
            self.ed.format_paras(|p| paras.iter().for_each(|a| _ = markup::para_attr(p, a)));
        }
        if chars.is_empty() {
            return Ok(());
        }
        let spots = match only {
            None => r.map(|i| (pos(i, 0), pos(i, self.ed.para(i).len()))).collect(),
            Some(w) => {
                let all: Vec<_> = self.ed.find_all(w, true).into_iter().filter(|(a, _)| r.contains(&a.para)).collect();
                if all.is_empty() {
                    return Err(format!("“{w}” isn't in there"));
                }
                all
            }
        };
        for (a, b) in spots {
            self.ed.select(a, b);
            for a in &chars {
                match a.0.as_str() {
                    "link" => self.ed.set_link(&a.1),
                    _ => self.ed.format(|s| _ = markup::char_attr(s, a)),
                }
            }
        }
        Ok(())
    }

    fn page(&mut self, set: &str) -> Result<(), String> {
        let mut p = self.ed.doc.page;
        let list = |k: &str, v: &str| -> Result<Vec<f32>, String> {
            let one = |t: &str| t.trim().parse::<f32>().ok().filter(|n| (0.0..=3000.0).contains(n));
            v.split(',').map(|t| one(t).ok_or_else(|| format!("{k}={v}: use points, from 0 to 3000"))).collect()
        };
        let set = markup::attrs(set)?;
        if set.is_empty() {
            return Err("@page needs something to change, like landscape or margins=72".into());
        }
        for (k, v) in &set {
            match (k.as_str(), v.as_str()) {
                ("size", s) => {
                    let wide = p.w > p.h;
                    (p.w, p.h) = match s {
                        "letter" => LETTER,
                        "a4" => A4,
                        _ => match list(k, v)?[..] {
                            [w, h] => (w, h),
                            _ => return Err(format!("size={v}: use letter, a4 or width,height")),
                        },
                    };
                    if wide && !v.contains(',') {
                        (p.w, p.h) = (p.h, p.w);
                    }
                }
                ("landscape", "") => (p.w, p.h) = (p.w.max(p.h), p.w.min(p.h)),
                ("portrait", "") => (p.w, p.h) = (p.w.min(p.h), p.w.max(p.h)),
                ("margins", _) => match list(k, v)?[..] {
                    [m] => (p.top, p.right, p.bottom, p.left) = (m, m, m, m),
                    [t, r, b, l] => (p.top, p.right, p.bottom, p.left) = (t, r, b, l),
                    _ => return Err(format!("margins={v}: use one number, or top,right,bottom,left")),
                },
                ("header", _) => p.header = list(k, v)?[0],
                ("footer", _) => p.footer = list(k, v)?[0],
                _ => return Err(format!("“{k}” isn't something @page can set")),
            }
        }
        if p.w - p.left - p.right < 36.0 || p.h - p.top - p.bottom < 36.0 {
            return Err("that leaves no room for text on the page".into());
        }
        self.ed.set_page(p);
        Ok(())
    }
}

/// Texts in quotes; `\"` is a quote inside one.
fn words(t: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut it = t.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                let mut w = String::new();
                loop {
                    match it.next().ok_or("the closing quote is missing")? {
                        '"' => break,
                        '\\' => w.extend(it.next()),
                        c => w.push(c),
                    }
                }
                out.push(w);
            }
            c if c.is_whitespace() => {}
            _ => return Err("put the texts in quotes".into()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(doc: &Doc, script: &str) -> Result<Doc, String> {
        edit(doc.clone(), script, Path::new("."))
    }

    fn text(d: &Doc) -> Vec<String> {
        markup::print(d, Part::Body).into_iter().map(|b| b.1).collect()
    }

    #[test]
    fn numbers_stay_valid_through_a_script() {
        let d = go(&new_doc(), "@write\n# T\none\ntwo\nthree\nfour").unwrap();
        let e = go(&d, "@delete 1\n@after 2\nnew\nnewer\n@replace 4\n**3**\n@format 4 align=center\n@before 5\nx\n@style 5 Heading 2").unwrap();
        assert_eq!(text(&e), ["one", "new", "newer", "two", "{align=center}**3**", "x", "## four"]);
        assert_eq!(go(&d, "@delete 2\n@replace 2\nx").unwrap_err().split(':').next(), Some("Line 2"));
        // Deleting everything leaves an empty paragraph, and writing continues there.
        assert_eq!(text(&go(&d, "@delete 1-5\n@write\nz").unwrap()), ["z"]);
    }

    #[test]
    fn lists_carry_on() {
        let d = go(&new_doc(), "@write\n1. a\n2. b\n3. c").unwrap();
        let e = go(&d, "@replace 1\n1. A\n@after 1\n2. new\n@write\n5. e\n1. other").unwrap();
        assert_eq!(text(&e), ["1. A", "2. new", "3. b", "4. c", "5. e", "1. other"]);
        assert_eq!(e.lists.len(), 2);
    }

    #[test]
    fn tables() {
        let d = go(&new_doc(), "@write\nabove\n| a | b |\n| c | d |\n@write\nbelow").unwrap();
        assert_eq!((d.body.paras.len(), d.body.paras[5].text().as_str()), (6, "below"));
        let e = go(&d, "@cell 2 2 1\nC\nC2\n@format 3 shade=#FF0000\n@after 5\nD2\n@sub \"below\" \"under\"").unwrap();
        let t = text(&e);
        assert!(t[1].ends_with("| a | {shade=#FF0000}b |\n| C<p>C2 | d |"), "{}", t[1]);
        assert_eq!(&t[2..], ["D2", "under"]);
        assert!(go(&d, "@delete 2-3").unwrap_err().contains("part of the table"));
        assert!(go(&d, "@cell 2 1 1\n| x |").unwrap_err().contains("inside a table"));
        assert_eq!(text(&go(&d, "@delete 2-5").unwrap()), ["above", "below"]);
        assert!(text(&go(&d, "@cell 3 1 2").unwrap())[1].contains("| a |  |"));
        // New text in a cell is aligned like the old.
        let c = go(&go(&d, "@format 5 align=right").unwrap(), "@cell 2 2 2\nnew").unwrap();
        assert_eq!((c.body.paras[4].text().as_str(), c.body.paras[4].props.align), ("new", Align::Right));
        // Tables written one after the other stay two tables.
        let two = go(&d, "@delete 6\n@write\n| x |").unwrap();
        assert_eq!(two.body.tables.len(), 2);
        assert!(two.body.paras[5].props.cell.is_none());
        let after = go(&d, "@after 5\n| x |").unwrap();
        assert!(after.body.paras[5].props.cell.is_none() && after.body.paras[6].props.cell.is_some());
    }

    #[test]
    fn words_header_and_page() {
        let s = "@page size=a4 landscape margins=50\n@header\nTop\n@footer\n{align=center}{page}/{pages}\n@write\nred and blue\n@sub \"Top\" \"To\\\"p\"\n@format 1 \"red\" color=red b link=https://x.y";
        let e = go(&new_doc(), s).unwrap();
        assert!(e.page.w > e.page.h && e.page.left == 50.0);
        assert_eq!(e.header.paras[0].text(), "To\"p");
        assert_eq!(e.header.paras[0].props.after, 0.0);
        assert_eq!(e.footer.paras.len(), 1);
        assert_eq!(text(&e), ["[red](https://x.y){b} and blue"]);
        assert!(go(&e, "@footer").unwrap().footer.is_blank());
    }

    #[test]
    fn mistakes_name_their_line() {
        let d = new_doc();
        for (s, line) in [
            ("hello", 1), ("@write\nok\n{oops}x", 3), ("@write", 1), ("\n@bogus", 2), ("@delete 9", 1), ("@delete 0", 1),
            ("@new\nx", 2), ("@page margins=400", 1), ("@format 1 zoom=2", 1), ("@format 1 \"x\" b", 1), ("@sub \"q\" \"r\"", 1),
            ("@sub q r", 1), ("@style 1 Nope", 1), ("@cell 1 1 1\nx", 1), ("@page size=5", 1),
        ] {
            let e = go(&d, s).unwrap_err();
            assert!(e.starts_with(&format!("Line {line}:")), "{s}: {e}");
        }
        assert!(go(&d, " \n").is_err());
    }

    #[test]
    fn files() {
        let dir = std::env::temp_dir().join(format!("ferrodoc-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.docx");
        let run = |args: &[&std::ffi::OsStr], input: &str| {
            let args: Vec<OsString> = args.iter().map(|a| a.into()).collect();
            run(&args, || Ok(input.as_bytes().to_vec()))
        };
        let s = |t: &'static str| std::ffi::OsStr::new(t);
        assert!(run(&[s("edit"), f.as_ref()], "@write\nHello *you*").unwrap().contains("(1 page, 2 words)"));
        assert!(run(&[s("read"), f.as_ref()], "").unwrap().ends_with("\n1\tHello *you*\n"));
        let before = std::fs::read(&f).unwrap();
        assert!(run(&[s("edit"), f.as_ref()], "@write\nmore\n@delete 50").is_err());
        assert_eq!(std::fs::read(&f).unwrap(), before, "a failed script changes nothing");
        assert!(run(&[s("pdf"), f.as_ref()], "").is_ok() && dir.join("a.pdf").exists());
        assert!(run(&[s("pdf"), f.as_ref(), f.as_ref()], "").is_err());
        let txt = dir.join("t.txt");
        std::fs::write(&txt, "plain").unwrap();
        assert!(run(&[s("edit"), txt.as_ref()], "@write\nx").unwrap_err().contains("-o"));
        assert!(run(&[s("edit"), txt.as_ref(), s("-o"), dir.join("t.docx").as_ref()], "@write\nx").is_ok());
        assert_eq!(std::fs::read_to_string(&txt).unwrap(), "plain");
        assert!(run(&[s("read")], "").is_err() && run(&[s("read"), s("--what")], "").is_err());
        assert!(run(&[s("help")], "").unwrap().contains("@write"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
