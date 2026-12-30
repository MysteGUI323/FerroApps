//! Which logins belong to the window that is in focus.

use regex::{Regex, RegexBuilder};
use uuid::Uuid;

use crate::entry::{Entry, MatchRule};
use crate::site::entry_host;

/// Programs that show every site, so linking one to a login would offer it everywhere.
const BROWSERS: [&str; 21] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "zen.exe",
    "librewolf.exe",
    "chromium.exe",
    "arc.exe",
    "waterfox.exe",
    "thorium.exe",
    "floorp.exe",
    "helium.exe",
    "mullvadbrowser.exe",
    "palemoon.exe",
    "seamonkey.exe",
    "maxthon.exe",
    "iexplore.exe",
    "browser.exe",
];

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub id: Uuid,
    pub score: u32,
    /// True when a rule we fully understand matched (not a URL/title guess, or a rule from a newer version).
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

fn title_regex(pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern).case_insensitive(true).build()
}

fn title_matches(rule_title: &str, title: &str) -> bool {
    if let Some(pat) = rule_title.strip_prefix("re:") {
        title_regex(pat).map(|re| re.is_match(title)).unwrap_or(false)
    } else {
        title.to_lowercase().contains(&rule_title.to_lowercase())
    }
}

/// A blank part would match anything, or a program with no name.
fn is_blank(rule: &MatchRule) -> bool {
    let exe = |e: &String| e.trim().to_lowercase().trim_end_matches(".exe").trim().is_empty();
    let title = |t: &String| t.strip_prefix("re:").unwrap_or(t).trim().is_empty();
    rule.exe.as_ref().is_some_and(exe) || rule.title.as_ref().is_some_and(title)
}

/// Why a rule can never match. The messages don't quote the rule.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum RuleError {
    #[error("a rule needs a program, a window title, or both, and neither may be blank")]
    Blank,
    #[error("the window title in a rule isn't a valid regular expression")]
    BadRegex,
}

/// Ask before saving a new rule.
pub fn check_rule(rule: &MatchRule) -> Result<(), RuleError> {
    if is_blank(rule) || (rule.exe.is_none() && rule.title.is_none()) {
        return Err(RuleError::Blank);
    }
    match rule.title.as_ref().and_then(|t| t.strip_prefix("re:")) {
        Some(pattern) => title_regex(pattern).map(|_| ()).map_err(|_| RuleError::BadRegex),
        None => Ok(()),
    }
}

/// Score of the parts of a rule that we understand (0 = no match). An exe match is worth more than a title match,
/// and a rule that pins both is the strongest.
fn rule_score(rule: &MatchRule, win: &WindowInfo) -> u32 {
    if is_blank(rule) || (rule.exe.is_none() && rule.title.is_none()) {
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

/// The site a saved URL names, for finding it in a window title. It needs a dot.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // "user@" and "[...]" never named a site here, and reading them now would match new windows.
    if rest.split(['/', '?', '#']).next()?.contains(['@', '[']) {
        return None;
    }
    // Only web addresses: "androidapp://" and "ftp://" ones give no guess.
    let host = entry_host(url)?;
    let host = host.trim_start_matches("www.");
    host.contains('.').then(|| host.to_string())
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

/// Fallback for logins without rules (e.g. fresh Proton Pass imports):
/// browser window titles usually contain the site name.
fn implicit_score(entry: &Entry, win: &WindowInfo) -> u32 {
    let title = strip_browser_suffix(&win.title.to_lowercase());
    let mut best = 0;
    for url in &entry.urls {
        if let Some(host) = url_host(url) {
            if title.contains(&host) {
                best = best.max(40);
            } else if let Some(label) = site_label(&host)
                && contains_word(&title, label)
            {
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

/// "GitHub - Google Chrome" -> "github", so the browser's own name doesn't match logins.
fn strip_browser_suffix(title: &str) -> String {
    const SUFFIXES: [&str; 8] = [
        " - google chrome",
        " - mozilla firefox",
        " — mozilla firefox",
        " - brave",
        " - opera",
        " - vivaldi",
        " - chromium",
        " - zen browser",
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

/// All logins that fit the window, best first.
pub fn candidates(entries: &[Entry], w: &WindowInfo) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = entries
        .iter()
        .filter_map(|e| {
            // Unknown fields come from a newer version and may narrow a rule in a way we can't check,
            // so such a rule can get a login offered, but not typed.
            let (mut sure, mut unsure) = (0, 0);
            for r in &e.rules {
                let best = if r.extra.is_empty() { &mut sure } else { &mut unsure };
                *best = rule_score(r, w).max(*best);
            }
            let score = sure.max(unsure);
            if score > 0 {
                return Some(Candidate { id: e.id, score, explicit: sure == score });
            }
            if e.rules.is_empty() {
                let s = implicit_score(e, w);
                if s > 0 {
                    return Some(Candidate { id: e.id, score: s, explicit: false });
                }
            }
            None
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.score));
    out
}

/// Auto-type straight away only when there is a single clear winner from an explicit rule.
/// Anything else (guesses, ties, a newer version's rule scoring as high) should go through the picker.
pub fn clear_winner(c: &[Candidate]) -> Option<Uuid> {
    let best = c.iter().filter(|c| c.explicit).max_by_key(|c| c.score)?;
    c.iter().all(|o| std::ptr::eq(o, best) || o.score < best.score).then_some(best.id)
}

/// The rule that would link a login to this window (its exe).
/// None for browsers: they host every site, and page titles are too generic
/// ("Sign in") to link safely. Browser tabs are matched by the login's URLs instead.
pub fn suggested_rule(w: &WindowInfo) -> Option<MatchRule> {
    let exe = w.exe_name();
    if exe.is_empty() || BROWSERS.contains(&exe.to_lowercase().as_str()) {
        return None;
    }
    Some(MatchRule { exe: Some(exe.to_string()), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(title: &str, exe: &str) -> WindowInfo {
        WindowInfo { title: title.into(), exe_path: exe.into() }
    }

    fn exe_rule(exe: &str) -> MatchRule {
        MatchRule { exe: Some(exe.into()), ..Default::default() }
    }

    fn title_rule(title: &str) -> MatchRule {
        MatchRule { title: Some(title.into()), ..Default::default() }
    }

    fn with_url(title: &str, url: &str) -> Entry {
        let mut e = Entry::new(title, 0);
        e.urls.push(url.into());
        e
    }

    #[test]
    fn exe_rule_beats_url_guess() {
        let mut discord = Entry::new("Discord", 0);
        discord.rules.push(exe_rule("discord.exe"));
        let web = with_url("Discord web", "https://discord.com/login");
        let entries = vec![web, discord];
        let w = win("Discord", r"C:\Users\me\AppData\Local\Discord\app-1.0\Discord.exe");
        let c = candidates(&entries, &w);
        assert_eq!(c[0].id, entries[1].id);
        assert_eq!(clear_winner(&c), Some(entries[1].id));
    }

    #[test]
    fn browser_title_uses_url() {
        let gh = with_url("GitHub", "https://github.com/login");
        let g = with_url("Google", "https://accounts.google.com/");
        let entries = vec![gh, g];
        let w = win("Sign in to GitHub · GitHub - Google Chrome", r"C:\Program Files\Google\Chrome\chrome.exe");
        let c = candidates(&entries, &w);
        // "Google Chrome" is stripped, so only GitHub fits. It's still a guess,
        // so nothing gets typed without confirming.
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, entries[0].id);
        assert_eq!(clear_winner(&c), None);
    }

    #[test]
    fn combined_rule_needs_both() {
        let r = MatchRule { exe: Some("chrome.exe".into()), title: Some("re:^Roblox".into()), ..Default::default() };
        assert_eq!(rule_score(&r, &win("Roblox - Chrome", r"C:\x\chrome.exe")), 160);
        assert_eq!(rule_score(&r, &win("Roblox", r"C:\x\firefox.exe")), 0);
        assert_eq!(rule_score(&r, &win("Play Roblox", r"C:\x\chrome.exe")), 0);
    }

    #[test]
    fn hosts_and_labels() {
        assert_eq!(url_host("https://www.Example.com:8080/a?b").as_deref(), Some("example.com"));
        assert_eq!(url_host("example.com/@me").as_deref(), Some("example.com"));
        assert_eq!(url_host("http://localhost:3000"), None);
        assert_eq!(site_label("bbc.co.uk"), Some("bbc"));
        assert_eq!(site_label("accounts.google.com"), Some("google"));
        assert!(contains_word("login - steam", "steam"));
        assert!(!contains_word("steamy", "steam"));
    }

    /// The old window parser read none of these as a site, so reading one now would offer a password somewhere new.
    #[test]
    fn saved_urls_that_never_matched_a_window_still_do_not() {
        for url in [
            "https://user:pw@example.com",
            "https://other.net@example.com",
            "https://[::ffff:1.2.3.4]/",
            "https://[example.com]/",
            "www.www.com",
        ] {
            let entries = vec![with_url("zz", url)];
            let w = win("example www 1.2.3.4 ::ffff:1.2.3.4 example.com www.com", r"C:\x\a.exe");
            assert!(candidates(&entries, &w).is_empty(), "{url}");
        }
    }

    fn linked(rule: MatchRule) -> Entry {
        let mut e = Entry::new("A", 0);
        e.rules.push(rule);
        e
    }

    /// As a newer version might write it.
    fn newer(mut rule: MatchRule) -> MatchRule {
        rule.extra.insert("class".into(), "x".into());
        rule
    }

    fn found(entries: &[Entry]) -> (Vec<(u32, bool)>, Option<Uuid>) {
        let c = candidates(entries, &win("Steam", r"C:\x\steam.exe"));
        (c.iter().map(|c| (c.score, c.explicit)).collect(), clear_winner(&c))
    }

    fn both() -> MatchRule {
        MatchRule { exe: Some("steam.exe".into()), title: Some("Steam".into()), ..Default::default() }
    }

    #[test]
    fn a_rule_from_a_newer_version_is_offered_but_never_typed_unasked() {
        for r in [exe_rule("steam.exe"), title_rule("Steam"), both()] {
            let score = rule_score(&r, &win("Steam", r"C:\x\steam.exe"));
            assert!(score > 0);
            assert_eq!(found(&[linked(newer(r))]), (vec![(score, false)], None));
        }
        // Its known parts still have to match, and it never falls back to guessing from the URL.
        let mut e = with_url("Steam", "https://steam.com");
        e.rules.push(newer(exe_rule("other.exe")));
        assert_eq!(found(&[e]), (vec![], None));
        assert_eq!(found(&[linked(newer(MatchRule::default()))]), (vec![], None));
    }

    #[test]
    fn a_newer_rule_stops_another_login_being_typed_unless_that_one_is_clearly_ahead() {
        let plain = linked(exe_rule("steam.exe"));
        let unsure = linked(newer(exe_rule("steam.exe")));
        assert_eq!(found(&[plain.clone(), unsure.clone()]).1, None);
        assert_eq!(found(&[unsure.clone(), plain.clone()]).1, None);
        assert_eq!(found(&[plain.clone(), linked(newer(both()))]).1, None);
        let strong = linked(both());
        assert_eq!(found(&[unsure, strong.clone()]).1, Some(strong.id));
    }

    #[test]
    fn one_login_with_both_kinds_of_rule() {
        let mut e = linked(exe_rule("steam.exe"));
        e.rules.push(newer(exe_rule("steam.exe")));
        assert_eq!(found(std::slice::from_ref(&e)), (vec![(100, true)], Some(e.id)));
        // The newer rule would rank it higher than we can vouch for, so ask.
        e.rules.push(newer(both()));
        assert_eq!(found(&[e]), (vec![(160, false)], None));
    }

    #[test]
    fn rules_that_can_never_match_are_told_apart() {
        for good in [exe_rule("a.exe"), title_rule("(Steam"), title_rule("re:^(Steam|Epic)$")] {
            assert_eq!(check_rule(&good), Ok(()), "{good}");
        }
        for bad in [
            MatchRule::default(),
            exe_rule(" "),
            title_rule("re:"),
            MatchRule { title: Some("A".into()), ..exe_rule("") },
        ] {
            assert_eq!(check_rule(&bad), Err(RuleError::Blank), "{bad}");
        }
        assert_eq!(check_rule(&title_rule("re:(zebra")), Err(RuleError::BadRegex));
        assert!(!RuleError::BadRegex.to_string().contains("zebra"));
    }

    #[test]
    fn blank_rules_never_match() {
        let w = win("Steam  Sign In", "");
        let exe_w = win("Steam  Sign In", r"C:\x\steam.exe");
        for blank in ["", " ", "\t", ".exe", ".EXE", " .exe ", ".exe.exe"] {
            for w in [&w, &exe_w] {
                assert_eq!(rule_score(&exe_rule(blank), w), 0, "{blank:?}");
                let with_title = MatchRule { title: Some("Steam".into()), ..exe_rule(blank) };
                assert_eq!(rule_score(&with_title, w), 0, "{blank:?}");
            }
        }
        for blank in ["", " ", "  ", "re:", "re: ", "re:  "] {
            assert_eq!(rule_score(&title_rule(blank), &exe_w), 0, "{blank:?}");
            let with_exe = MatchRule { exe: Some("steam.exe".into()), ..title_rule(blank) };
            assert_eq!(rule_score(&with_exe, &exe_w), 0, "{blank:?}");
        }
    }

    /// The old parser did read these. Reading hosts the same way as for pages gives that up.
    #[test]
    fn saved_urls_that_are_not_web_pages_give_no_title_guess() {
        for url in ["androidapp://com.example.app", "ftp://example.com"] {
            let w = win("example example.com com.example.app", r"C:\x\a.exe");
            assert!(candidates(&[with_url("zz", url)], &w).is_empty(), "{url}");
        }
    }

    #[test]
    fn exe_rules_take_a_name_or_a_full_path() {
        let w = win("", r"C:\Apps\Steam.exe");
        for exe in ["steam", "STEAM.EXE", r"c:\apps\steam.exe"] {
            assert_eq!(rule_score(&exe_rule(exe), &w), 100, "{exe}");
        }
        for exe in [r"C:\Other\Steam.exe", r"apps\steam.exe", "steamx.exe", "tea"] {
            assert_eq!(rule_score(&exe_rule(exe), &w), 0, "{exe}");
        }
        assert_eq!(rule_score(&MatchRule::default(), &w), 0);
    }

    #[test]
    fn title_rules_are_plain_text_or_a_regex() {
        let w = win("Steam Sign In", "");
        assert_eq!(rule_score(&title_rule("sign in"), &w), 60);
        assert_eq!(rule_score(&title_rule("re:^steam .* in$"), &w), 60);
        assert_eq!(rule_score(&title_rule("^steam"), &w), 0);
        // A broken or oversized pattern matches nothing.
        assert_eq!(rule_score(&title_rule("re:("), &w), 0);
        assert_eq!(rule_score(&title_rule(r"re:\w{1000}{1000}|Steam"), &w), 0);
    }

    #[test]
    fn a_tie_or_a_guess_is_never_typed_straight_away() {
        let c = |n: u128, score, explicit| Candidate { id: Uuid::from_u128(n), score, explicit };
        assert_eq!(clear_winner(&[]), None);
        assert_eq!(clear_winner(&[c(1, 40, false)]), None);
        assert_eq!(clear_winner(&[c(1, 100, true), c(2, 100, true)]), None);
        assert_eq!(clear_winner(&[c(1, 160, true), c(2, 100, true)]), Some(Uuid::from_u128(1)));
    }

    #[test]
    fn linked_browsers_keep_matching() {
        let r = MatchRule { exe: Some("chrome.exe".into()), title: Some("Steam".into()), ..Default::default() };
        let e = linked(r);
        let c = candidates(std::slice::from_ref(&e), &win("Steam - Google Chrome", r"C:\x\chrome.exe"));
        assert_eq!(clear_winner(&c), Some(e.id));
    }

    #[test]
    fn browsers_are_never_linked() {
        for b in ["chromium", "arc", "waterfox", "thorium", "zen", "librewolf", "floorp", "firefox", "msedge", "helium"]
        {
            assert_eq!(suggested_rule(&win("Sign in", &format!(r"C:\x\{b}.exe"))), None, "{b}");
        }
        assert_eq!(suggested_rule(&win("Steam", r"C:\x\Steam.exe")), Some(exe_rule("Steam.exe")));
        for b in BROWSERS {
            assert_eq!(suggested_rule(&win("Sign in", &format!(r"C:\x\{}", b.to_uppercase()))), None, "{b}");
        }
        assert_eq!(suggested_rule(&win("Sign in", "")), None);
    }
}
