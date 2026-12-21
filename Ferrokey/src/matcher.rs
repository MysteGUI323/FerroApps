//! Decides which entries belong to the window that is in focus.

use regex::RegexBuilder;

use crate::entry::{Entry, MatchRule};

#[derive(Debug, Clone, Default)]
pub struct WindowInfo {
    pub title: String,
    /// Full path of the process executable, e.g. C:\...\Discord.exe
    pub exe_path: String,
}

impl WindowInfo {
    pub fn exe_name(&self) -> &str {
        self.exe_path.rsplit(['\\', '/']).next().unwrap_or(&self.exe_path)
    }
}

#[derive(Debug)]
pub struct Candidate {
    pub index: usize,
    pub score: u32,
    /// True when an explicit rule matched (not just a URL/title guess).
    pub explicit: bool,
}

fn exe_matches(rule_exe: &str, win: &WindowInfo) -> bool {
    let r = rule_exe.to_lowercase();
    if r.contains(['\\', '/']) {
        win.exe_path.to_lowercase() == r
    } else {
        let name = win.exe_name().to_lowercase();
        name == r || name.trim_end_matches(".exe") == r.trim_end_matches(".exe")
    }
}

fn title_matches(rule_title: &str, title: &str) -> bool {
    if let Some(pat) = rule_title.strip_prefix("re:") {
        RegexBuilder::new(pat)
            .case_insensitive(true)
            .build()
            .map(|re| re.is_match(title))
            .unwrap_or(false)
    } else {
        title.to_lowercase().contains(&rule_title.to_lowercase())
    }
}

/// Score of a single rule (0 = no match). An exe match is worth more than a title match,
/// and a rule that pins both is the strongest.
pub fn rule_score(rule: &MatchRule, win: &WindowInfo) -> u32 {
    if rule.exe.is_none() && rule.title.is_none() {
        return 0;
    }
    let mut score = 0;
    if let Some(exe) = &rule.exe {
        if !exe_matches(exe, win) {
            return 0;
        }
        score += 100;
    }
    if let Some(t) = &rule.title {
        if !title_matches(t, &win.title) {
            return 0;
        }
        score += 60;
    }
    score
}

/// Host of a URL without scheme, path, port or "www."
pub fn url_host(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?.split(':').next()?.to_lowercase();
    let host = host.trim_start_matches("www.").to_string();
    if host.contains('.') { Some(host) } else { None }
}

/// The "name" part of a domain: accounts.google.com -> google, bbc.co.uk -> bbc.
fn site_label(host: &str) -> Option<&str> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let sld_suffix = matches!(parts[parts.len() - 2], "co" | "com" | "net" | "org" | "edu" | "gov" | "ac");
    let idx = if sld_suffix && parts.len() >= 3 { parts.len() - 3 } else { parts.len() - 2 };
    parts.get(idx).copied().filter(|l| l.len() >= 3)
}

/// Fallback for entries without rules (e.g. fresh Proton Pass imports):
/// browser window titles usually contain the site name.
fn implicit_score(entry: &Entry, win: &WindowInfo) -> u32 {
    let title = strip_browser_suffix(&win.title.to_lowercase());
    let mut best = 0;
    for url in &entry.urls {
        if let Some(host) = url_host(url) {
            if title.contains(&host) {
                best = best.max(40);
            } else if let Some(label) = site_label(&host)
                && contains_word(&title, label) {
                    best = best.max(25);
                }
        }
    }
    let et = entry.title.to_lowercase();
    if et.len() >= 3 && contains_word(&title, &et) {
        best = best.max(20);
    }
    best
}

/// "GitHub - Google Chrome" -> "github", so the browser's own name doesn't match entries.
fn strip_browser_suffix(title: &str) -> String {
    const SUFFIXES: [&str; 8] = [
        " - google chrome", " - mozilla firefox", " — mozilla firefox", " - brave",
        " - opera", " - vivaldi", " - chromium", " - zen browser",
    ];
    let mut t = title.trim().to_string();
    // Edge uses "and N more pages - Profile 1 - Microsoft Edge"; just cut at its name.
    if let Some(i) = t.find(" - microsoft\u{200b} edge").or_else(|| t.find(" - microsoft edge")) {
        t.truncate(i);
    }
    for s in SUFFIXES {
        if let Some(stripped) = t.strip_suffix(s) {
            t = stripped.to_string();
        }
    }
    t
}

/// Substring match that respects word boundaries, so "x" or "git" don't match everything.
fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(i, _)| {
        let before = haystack[..i].chars().next_back();
        let after = haystack[i + needle.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric()) && !after.is_some_and(|c| c.is_alphanumeric())
    })
}

/// All entries that fit the window, best first.
pub fn find_candidates(entries: &[Entry], win: &WindowInfo) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, e)| {
            let explicit = e.rules.iter().map(|r| rule_score(r, win)).max().unwrap_or(0);
            if explicit > 0 {
                return Some(Candidate { index, score: explicit, explicit: true });
            }
            if e.rules.is_empty() {
                let s = implicit_score(e, win);
                if s > 0 {
                    return Some(Candidate { index, score: s, explicit: false });
                }
            }
            None
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.score));
    out
}

/// Auto-type straight away only when there is a single clear winner from an explicit rule.
/// Anything else (guesses, ties) should go through the picker.
pub fn clear_winner(c: &[Candidate]) -> Option<usize> {
    match c {
        [only] if only.explicit => Some(only.index),
        [first, second, ..] if first.explicit && first.score > second.score => Some(first.index),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(title: &str, exe: &str) -> WindowInfo {
        WindowInfo { title: title.into(), exe_path: exe.into() }
    }

    #[test]
    fn exe_rule_beats_url_guess() {
        let mut discord = Entry::new("Discord");
        discord.rules.push(MatchRule { exe: Some("discord.exe".into()), title: None });
        let mut web = Entry::new("Discord web");
        web.urls.push("https://discord.com/login".into());
        let entries = vec![web, discord];
        let w = win("Discord", r"C:\Users\me\AppData\Local\Discord\app-1.0\Discord.exe");
        let c = find_candidates(&entries, &w);
        assert_eq!(c[0].index, 1);
        assert_eq!(clear_winner(&c), Some(1));
    }

    #[test]
    fn browser_title_uses_url() {
        let mut gh = Entry::new("GitHub");
        gh.urls.push("https://github.com/login".into());
        let mut g = Entry::new("Google");
        g.urls.push("https://accounts.google.com/".into());
        let entries = vec![gh, g];
        let w = win("Sign in to GitHub · GitHub - Google Chrome", r"C:\Program Files\Google\Chrome\chrome.exe");
        let c = find_candidates(&entries, &w);
        // "Google Chrome" is stripped, so only GitHub fits. It's still a guess,
        // so nothing gets typed without confirming.
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].index, 0);
        assert_eq!(clear_winner(&c), None);
    }

    #[test]
    fn combined_rule_needs_both() {
        let r = MatchRule { exe: Some("chrome.exe".into()), title: Some("re:^Roblox".into()) };
        assert!(rule_score(&r, &win("Roblox - Chrome", r"C:\x\chrome.exe")) > 0);
        assert_eq!(rule_score(&r, &win("Roblox", r"C:\x\firefox.exe")), 0);
        assert_eq!(rule_score(&r, &win("Play Roblox", r"C:\x\chrome.exe")), 0);
    }

    #[test]
    fn hosts_and_labels() {
        assert_eq!(url_host("https://www.Example.com:8080/a?b").as_deref(), Some("example.com"));
        assert_eq!(site_label("bbc.co.uk"), Some("bbc"));
        assert_eq!(site_label("accounts.google.com"), Some("google"));
        assert!(contains_word("login - steam", "steam"));
        assert!(!contains_word("steamy", "steam"));
    }
}
