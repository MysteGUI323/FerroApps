//! Spell checking with the checker built into Windows. It runs on its own thread, so a slow
//! dictionary never holds up typing. On other systems nothing is ever marked.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::model::Para;

/// A misspelled word, as character positions in its paragraph.
#[derive(Clone, Debug, PartialEq)]
pub struct Miss {
    pub start: usize,
    pub end: usize,
    /// The word itself is fine but stands there twice.
    pub repeated: bool,
}

pub type Misses = Arc<Vec<Miss>>;

enum Job {
    Check(u32, Arc<Para>),
    Suggest(String),
    /// Accept a word: for good (the user's Windows dictionary), or until the program closes.
    Accept(String, bool),
    Language(String),
}

enum Reply {
    Checked(u32, Arc<Para>, Vec<Miss>),
    Suggested(String, Vec<String>),
    /// Languages with a dictionary (tag, name), and the one in use.
    Languages(Vec<(String, String)>, String),
}

pub struct Speller {
    jobs: Sender<Job>,
    replies: Receiver<Reply>,
    /// Results by paragraph. Holding the paragraph keeps its address from being reused.
    known: HashMap<*const Para, (Arc<Para>, Option<Misses>)>,
    waiting: usize,
    /// Goes up when old results stop counting.
    round: u32,
    suggested: Option<(String, Option<Vec<String>>)>,
    pub languages: Vec<(String, String)>,
    pub language: String,
}

impl Speller {
    /// `language` is a tag such as `en-GB`; empty means the one Windows is set to.
    pub fn new(ctx: egui::Context, language: &str) -> Self {
        let (jobs, work) = channel();
        let (out, replies) = channel();
        _ = jobs.send(Job::Language(language.to_owned()));
        std::thread::spawn(move || {
            sys::run(&work, &|r| {
                _ = out.send(r);
                ctx.request_repaint();
            });
        });
        Self {
            jobs,
            replies,
            known: HashMap::new(),
            waiting: 0,
            round: 0,
            suggested: None,
            languages: Vec::new(),
            language: String::new(),
        }
    }

    fn take(&mut self, r: Reply) {
        match r {
            Reply::Checked(round, p, m) if round == self.round => {
                self.waiting = self.waiting.saturating_sub(1);
                if let Some(k) = self.known.get_mut(&Arc::as_ptr(&p)) {
                    k.1 = Some(Arc::new(m));
                }
            }
            Reply::Checked(..) => {}
            Reply::Suggested(w, list) => {
                if let Some(s) = self.suggested.as_mut().filter(|s| s.0 == w) {
                    s.1 = Some(list);
                }
            }
            Reply::Languages(all, now) => (self.languages, self.language) = (all, now),
        }
    }

    /// Collect finished work, waiting a moment for what was just asked. Most answers arrive
    /// within that moment, so marks don't flicker while typing.
    pub fn settle(&mut self, wait: Duration) {
        let end = Instant::now() + wait;
        while let Ok(r) = self.replies.try_recv() {
            self.take(r);
        }
        while self.waiting > 0 {
            let Ok(r) = self.replies.recv_timeout(end.saturating_duration_since(Instant::now())) else { return };
            self.take(r);
        }
    }

    /// Mistakes in a paragraph, or `None` while it is still being checked.
    pub fn misses(&mut self, p: &Arc<Para>) -> Option<Misses> {
        if p.chars.is_empty() {
            return Some(Misses::default());
        }
        if let Some(k) = self.known.get(&Arc::as_ptr(p)) {
            return k.1.clone();
        }
        if self.known.len() > 20_000 {
            self.forget();
        }
        self.known.insert(Arc::as_ptr(p), (p.clone(), None));
        self.waiting += 1;
        _ = self.jobs.send(Job::Check(self.round, p.clone()));
        None
    }

    fn forget(&mut self) {
        self.known.clear();
        self.waiting = 0;
        self.round += 1;
    }

    /// Suggestions for a word, or `None` until they are ready.
    pub fn suggestions(&mut self, word: &str) -> Option<Vec<String>> {
        if self.suggested.as_ref().is_none_or(|s| s.0 != word) {
            self.suggested = Some((word.to_owned(), None));
            _ = self.jobs.send(Job::Suggest(word.to_owned()));
        }
        self.settle(Duration::ZERO);
        self.suggested.as_ref().and_then(|s| s.1.clone())
    }

    pub fn accept(&mut self, word: &str, for_good: bool) {
        _ = self.jobs.send(Job::Accept(word.to_owned(), for_good));
        self.forget();
    }

    pub fn set_language(&mut self, tag: &str) {
        _ = self.jobs.send(Job::Language(tag.to_owned()));
        self.suggested = None;
        self.forget();
    }
}

#[cfg(windows)]
mod sys {
    use std::sync::mpsc::Receiver;

    use windows::Win32::Globalization::{
        CORRECTIVE_ACTION_DELETE, GetLocaleInfoEx, GetUserDefaultLocaleName, ISpellChecker, ISpellCheckerFactory,
        LOCALE_SLOCALIZEDDISPLAYNAME,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IEnumString,
    };
    use windows::core::{GUID, HSTRING, PWSTR};

    use super::{Job, Miss, Reply};
    use crate::model::Para;

    /// `SpellCheckerFactory`, the class Windows' spell checker is created from.
    const FACTORY: GUID = GUID::from_u128(0x7ab36653_1796_484b_bdfa_e74f1db7c1dc);

    pub fn run(jobs: &Receiver<Job>, reply: &dyn Fn(Reply)) {
        // SAFETY: COM is set up and used on this thread only.
        let factory: Option<ISpellCheckerFactory> = unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&FACTORY, None, CLSCTX_INPROC_SERVER).ok()
        };
        // SAFETY: a plain call on a valid object.
        let tags = factory.as_ref().and_then(|f| unsafe { f.SupportedLanguages() }.ok()).map(list).unwrap_or_default();
        let mut checker: Option<ISpellChecker> = None;
        // Words to skip; also remembered here so they survive a change of language.
        let mut ignored: Vec<String> = Vec::new();
        for job in jobs {
            match job {
                Job::Language(want) => {
                    let tag = choose(&tags, &want);
                    // SAFETY: as above.
                    checker = factory.as_ref().and_then(|f| unsafe { f.CreateSpellChecker(&HSTRING::from(&tag)) }.ok());
                    if let Some(c) = &checker {
                        ignored.iter().for_each(|w| _ = unsafe { c.Ignore(&HSTRING::from(w)) });
                    }
                    let mut all: Vec<_> = tags.iter().map(|t| (t.clone(), name(t))).collect();
                    all.sort_by(|a, b| a.1.cmp(&b.1));
                    reply(Reply::Languages(all, if checker.is_some() { tag } else { String::new() }));
                }
                Job::Check(round, p) => {
                    let found = checker.as_ref().map(|c| check(c, &p)).unwrap_or_default();
                    reply(Reply::Checked(round, p, found));
                }
                Job::Suggest(w) => {
                    // SAFETY: as above.
                    let found = checker.as_ref().and_then(|c| unsafe { c.Suggest(&HSTRING::from(&w)) }.ok()).map(list);
                    reply(Reply::Suggested(w, found.unwrap_or_default()));
                }
                Job::Accept(w, for_good) => {
                    if let Some(c) = &checker {
                        let h = HSTRING::from(&w);
                        // SAFETY: as above.
                        _ = unsafe { if for_good { c.Add(&h) } else { c.Ignore(&h) } };
                    }
                    if !for_good {
                        ignored.push(w);
                    }
                }
            }
        }
    }

    fn check(c: &ISpellChecker, p: &Para) -> Vec<Miss> {
        let mut text: Vec<u16> = Vec::with_capacity(p.len());
        // Which character each UTF-16 unit belongs to.
        let mut at: Vec<usize> = Vec::with_capacity(p.len() + 1);
        for (i, ch) in p.chars.iter().enumerate() {
            // Pictures, fields and breaks separate words.
            let shown = if ch.s.obj.is_some() || ch.c.is_control() { ' ' } else { ch.c };
            text.extend_from_slice(shown.encode_utf16(&mut [0; 2]));
            at.resize(text.len(), i);
        }
        at.push(p.len());
        let mut out = Vec::new();
        // SAFETY: valid objects; `Next` leaves `None` behind at the end.
        unsafe {
            let Ok(errors) = c.Check(&HSTRING::from_wide(&text)) else { return out };
            loop {
                let mut e = None;
                _ = errors.Next(&mut e);
                let Some(e) = e else { return out };
                let (Ok(start), Ok(len)) = (e.StartIndex(), e.Length()) else { return out };
                let last = at.len() - 1;
                let (start, end) = (at[(start as usize).min(last)], at[((start + len) as usize).min(last)]);
                // Web addresses aren't words.
                if start < end && p.chars[start..end].iter().all(|c| c.s.link.is_none()) {
                    out.push(Miss { start, end, repeated: e.CorrectiveAction() == Ok(CORRECTIVE_ACTION_DELETE) });
                }
            }
        }
    }

    fn list(e: IEnumString) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let mut s = [PWSTR::null()];
            // SAFETY: one slot is offered; a string that comes back is ours to free.
            unsafe {
                _ = e.Next(&mut s, None);
                if s[0].is_null() {
                    return out;
                }
                out.extend(s[0].to_string());
                CoTaskMemFree(Some(s[0].as_ptr().cast()));
            }
        }
    }

    /// The wanted language, else Windows' own, else a relative of it, else English.
    fn choose(tags: &[String], want: &str) -> String {
        let mut buf = [0u16; 85];
        // SAFETY: the buffer is as long as Windows asks for.
        let n = unsafe { GetUserDefaultLocaleName(&mut buf) }.max(1) as usize - 1;
        let own = String::from_utf16_lossy(&buf[..n]);
        let base = |t: &str| t.split('-').next().unwrap_or_default().to_lowercase();
        let exact = |w: &str| tags.iter().find(|t| t.eq_ignore_ascii_case(w));
        exact(want)
            .or_else(|| exact(&own))
            .or_else(|| tags.iter().find(|t| base(t) == base(&own)))
            .or_else(|| exact("en-US"))
            .or(tags.first())
            .cloned()
            .unwrap_or_default()
    }

    fn name(tag: &str) -> String {
        let mut buf = [0u16; 128];
        // SAFETY: the buffer is passed with its length.
        let n = unsafe { GetLocaleInfoEx(&HSTRING::from(tag), LOCALE_SLOCALIZEDDISPLAYNAME, Some(&mut buf)) };
        if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { tag.to_owned() }
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{Job, Reply};

    pub fn run(jobs: &std::sync::mpsc::Receiver<Job>, reply: &dyn Fn(Reply)) {
        for job in jobs {
            match job {
                Job::Check(round, p) => reply(Reply::Checked(round, p, Vec::new())),
                Job::Suggest(w) => reply(Reply::Suggested(w, Vec::new())),
                Job::Accept(..) => {}
                Job::Language(_) => reply(Reply::Languages(Vec::new(), String::new())),
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::model::{Ch, CharStyle, Doc, Obj};

    fn check(s: &mut Speller, p: &Arc<Para>) -> Vec<Miss> {
        s.misses(p);
        s.settle(Duration::from_secs(20));
        s.misses(p).unwrap().to_vec()
    }

    fn para(t: &str) -> Arc<Para> {
        let mut p = Doc::default().body.paras[0].as_ref().clone();
        p.push_str(t, CharStyle::default().intern());
        Arc::new(p)
    }

    #[test]
    fn finds_and_accepts_words() {
        let mut s = Speller::new(egui::Context::default(), "en-US");
        // The emoji takes two UTF-16 units, so it shifts everything after it.
        let p = para("😀 This sentense is is fine, don't wory.");
        let found: Vec<_> = check(&mut s, &p).iter().map(|m| (p.text().chars().skip(m.start).take(m.end - m.start).collect::<String>(), m.repeated)).collect();
        assert_eq!(found, [("sentense".into(), false), ("is".into(), true), ("wory".into(), false)]);
        assert_eq!(s.language, "en-US");
        assert!(s.languages.iter().any(|l| l.0 == "en-US"));

        while s.suggestions("sentense").is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(s.suggestions("sentense").unwrap().contains(&"sentence".to_owned()));

        s.accept("sentense", false);
        assert_eq!(check(&mut s, &p).len(), 2);
        s.set_language("en-US");
        assert_eq!(check(&mut s, &p).len(), 2, "still ignored");
    }

    #[test]
    fn skips_addresses_and_pictures() {
        let mut s = Speller::new(egui::Context::default(), "en-US");
        assert_eq!(check(&mut s, &para("Write to qwzx@exmple.com or see https://exmple.com/qwzxv today.")), []);
        let mut p = Doc::default().body.paras[0].as_ref().clone();
        p.push_str("zzkq", CharStyle { link: Some("https://a.b".into()), ..Default::default() }.intern());
        p.chars.push(Ch { c: crate::model::OBJ, s: CharStyle { obj: Some(Obj::PageNumber), ..Default::default() }.intern() });
        p.push_str("word", CharStyle::default().intern());
        assert_eq!(check(&mut s, &Arc::new(p)), []);
        assert_eq!(check(&mut s, &para("")), []);
    }
}
