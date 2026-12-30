//! Which logins belong to a web page, and saving logins that come from the browser.

use uuid::Uuid;
use zeroize::Zeroize;

use crate::entry::{Entry, VaultData};

/// Lower-case host of an http(s) URL, without port or a leading "www.".
pub fn page_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    // Browsers read `\` as `/`, so what follows it here isn't the host they'd visit.
    if authority.contains('\\') {
        return None;
    }
    let authority = authority.rsplit('@').next()?; // drop user:pass@
    let host = if authority.starts_with('[') {
        authority.split(']').next()?.trim_start_matches('[').to_string()
    } else {
        authority.split(':').next()?.to_string()
    };
    let host = host.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (!host.is_empty()).then_some(host)
}

/// A link with an `@` may hold a name and password, so of that only the host is shown, or nothing.
pub fn without_password(url: &str) -> String {
    let Some((before, after)) = url.rsplit_once('@') else { return url.into() };
    // With one of these before the last `@`, what looks like the host may be part of the name or password.
    let host_follows = before.split_once("://").is_some_and(|(_, user)| !user.contains(['/', '?', '#']));
    let host = if host_follows {
        page_host(url)
    } else if after.contains('.') {
        // Most likely the real host, so what comes before it is a name or password.
        None
    } else {
        plain_host(url)
    };
    host.unwrap_or_default()
}

/// The host of a link whose `@` comes later, as in `https://medium.com/@name`. None unless a plain host name is all
/// there is before the first `/`, `?` or `#`. With a port, `bob.smith:12/3@a.example` would show a user name.
fn plain_host(url: &str) -> Option<String> {
    let only = |s: &str, signs: &[char]| s.chars().all(|c| c.is_ascii_alphanumeric() || signs.contains(&c));
    let (scheme, rest) = url.split_once("://")?;
    let host = &rest[..rest.find(['/', '?', '#'])?];
    let plain = !scheme.is_empty() && only(scheme, &['+', '.', '-']) && only(host, &['.', '-']) && host.contains('.');
    if plain { page_host(&format!("https://{host}")) } else { None }
}

/// Same as `page_host`, but also accepts URLs saved without a scheme ("github.com/login").
pub(crate) fn entry_host(url: &str) -> Option<String> {
    if url.contains("://") { page_host(url) } else { page_host(&format!("https://{url}")) }
}

/// Hosting domains where every subdomain belongs to a different person
/// (alice.github.io and bob.github.io are different sites). Same list as extension/shared.js.
const SHARED_HOSTING: &[&str] = &[
    "github.io",
    "gitlab.io",
    "codeberg.page",
    "vercel.app",
    "netlify.app",
    "pages.dev",
    "workers.dev",
    "web.app",
    "firebaseapp.com",
    "herokuapp.com",
    "appspot.com",
    "blogspot.com",
    "azurewebsites.net",
    "cloudfront.net",
    "onrender.com",
    "glitch.me",
    "repl.co",
    "replit.app",
    "ngrok.io",
    "ngrok-free.app",
    "fly.dev",
    "railway.app",
    "surge.sh",
    "wordpress.com",
    "tumblr.com",
    "neocities.org",
    "itch.io",
    "carrd.co",
    "wixsite.com",
    "weebly.com",
    "myshopify.com",
    "notion.site",
    "s3.amazonaws.com",
    "translate.goog",
    "duckdns.org",
    "no-ip.org",
    "ddns.net",
];

/// "accounts.google.com" -> "google.com", "shop.example.com.ph" -> "example.com.ph",
/// "alice.github.io" -> "alice.github.io".
/// A small built-in rule instead of the full public suffix list: it handles the
/// usual two-part country endings (co.uk, com.ph, ...) and common shared hosting domains.
pub fn registrable_domain(host: &str) -> String {
    if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
        return host.to_string();
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let shared =
        SHARED_HOSTING.iter().find(|s| host == **s || host.ends_with(&format!(".{s}"))).map(|s| s.split('.').count());
    let two_part_suffix = n >= 3
        && labels[n - 1].len() == 2
        && matches!(labels[n - 2], "co" | "com" | "net" | "org" | "edu" | "gov" | "ac" | "or" | "ne" | "go");
    let keep = match shared {
        Some(k) => k + 1,
        None if two_part_suffix => 3,
        None => 2,
    };
    labels[n.saturating_sub(keep)..].join(".")
}

fn is_http(url: &str) -> bool {
    url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
}
fn is_https(url: &str) -> bool {
    url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

/// How well a login fits a page: 100 = same host, 60 = same site (e.g. a subdomain), 0 = no.
/// A login saved for an https:// site never matches the same site over plain http://.
pub fn url_score(e: &Entry, page_url: &str) -> u32 {
    let Some(page) = page_host(page_url) else { return 0 };
    let page_site = registrable_domain(&page);
    let page_insecure = is_http(page_url);
    e.urls
        .iter()
        .filter(|u| !(page_insecure && is_https(u)))
        .filter_map(|u| entry_host(u))
        .map(|h| {
            // With a trailing dot the "site" would be just the last label ("com."), shared by strangers.
            let dotted = h.ends_with('.') || page.ends_with('.');
            if h == page {
                100
            } else if !dotted && registrable_domain(&h) == page_site {
                60
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
}

/// The logins for a page, best first.
fn ranked<'a>(entries: &'a [Entry], page_url: &str) -> Vec<&'a Entry> {
    let mut v: Vec<(&Entry, u32)> =
        entries.iter().map(|e| (e, url_score(e, page_url))).filter(|(_, s)| *s > 0).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase())));
    v.into_iter().map(|(e, _)| e).collect()
}

/// Ids of the logins for a page, best first.
pub fn for_url(entries: &[Entry], page_url: &str) -> Vec<Uuid> {
    ranked(entries, page_url).iter().map(|e| e.id).collect()
}

#[derive(Debug, PartialEq)]
pub enum LoginState {
    /// No saved login for this site and username.
    New,
    /// Saved, but with a different password.
    Changed(Uuid),
    Same(Uuid),
}

fn same_name(e: &Entry, username: &str) -> bool {
    let u = username.trim().to_lowercase();
    !u.is_empty() && (e.username.to_lowercase() == u || e.email.to_lowercase() == u)
}

/// Is this (site, username, password) already in the vault?
pub fn login_state(d: &VaultData, url: &str, username: &str, password: &str) -> LoginState {
    let mut matches = ranked(&d.entries, url);
    // A login with no username (password-only form) matches a single entry for the site.
    if username.trim().is_empty() {
        if matches.len() != 1 {
            return LoginState::New;
        }
    } else {
        matches.retain(|e| same_name(e, username));
    }
    match matches.first() {
        Some(e) if e.password == password => LoginState::Same(e.id),
        Some(e) => LoginState::Changed(e.id),
        None => LoginState::New,
    }
}

#[derive(Debug, PartialEq)]
pub enum Upsert {
    Added(Uuid),
    Updated(Uuid),
    Unchanged(Uuid),
}

/// Save a login from the browser: update the password of the matching login, or add a new one
/// (which gets the id `new_id`, so it can be undone). None = not a web page.
pub fn upsert(d: &mut VaultData, url: &str, username: &str, password: &str, new_id: Uuid, now: i64) -> Option<Upsert> {
    let host = page_host(url)?;
    match login_state(d, url, username, password) {
        LoginState::Same(id) => Some(Upsert::Unchanged(id)),
        LoginState::Changed(id) => {
            let e = d.entries.iter_mut().find(|e| e.id == id)?;
            e.password.zeroize();
            e.password = password.to_string();
            e.touch(now);
            Some(Upsert::Updated(id))
        }
        LoginState::New => {
            let mut e = Entry::new(title_for(&host), now);
            e.id = new_id;
            let user = username.trim();
            if user.contains('@') && !user.contains(' ') {
                e.email = user.to_string();
            } else {
                e.username = user.to_string();
            }
            e.password = password.to_string();
            e.urls = vec![origin(url).unwrap_or_else(|| format!("https://{host}"))];
            d.entries.push(e);
            Some(Upsert::Added(new_id))
        }
    }
}

/// Take back a login that was just added from the browser. False if it's gone, or was edited, linked to a program
/// or given its own sequence since (the last two don't move `modified`).
/// It leaves a deletion record, as the phone may already have the login.
pub fn undo_added(d: &mut VaultData, id: Uuid, now: i64) -> bool {
    let untouched = d.get(id).is_some_and(|e| e.modified == e.created && e.rules.is_empty() && e.sequence.is_none());
    untouched && d.remove(id, now)
}

/// "https://accounts.example.com/login?x" -> "https://accounts.example.com"
fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    Some(format!("{}://{}", scheme.to_lowercase(), authority.to_lowercase()))
}

/// "accounts.github.com" -> "Github"
fn title_for(host: &str) -> String {
    let site = registrable_domain(host);
    let name = site.split('.').next().unwrap_or(&site);
    let mut c = name.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => host.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Fields, put};
    use crate::entry::MatchRule;

    fn entry(title: &str, url: &str, user: &str, pw: &str) -> Entry {
        let mut e = Entry::new(title, 10);
        e.urls.push(url.into());
        e.username = user.into();
        e.password = pw.into();
        e
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn hosts_and_sites() {
        assert_eq!(page_host("https://www.GitHub.com:443/login?x=1").as_deref(), Some("github.com"));
        assert_eq!(page_host("http://user:pw@example.org/").as_deref(), Some("example.org"));
        assert_eq!(page_host("chrome://settings"), None);
        assert_eq!(page_host("javascript:alert(1)"), None);
        // A backslash before the path: the browser goes somewhere else than this would read.
        assert_eq!(page_host(r"https://evil.test\@github.com/"), None);
        assert_eq!(page_host(r"https://evil.test\.github.com/"), None);
        assert_eq!(page_host(r"https://github.com/a\b").as_deref(), Some("github.com"));
        assert_eq!(page_host(r"https://github.com?a\b").as_deref(), Some("github.com"));
        assert_eq!(registrable_domain("accounts.google.com"), "google.com");
        assert_eq!(registrable_domain("shop.example.com.ph"), "example.com.ph");
        assert_eq!(registrable_domain("bbc.co.uk"), "bbc.co.uk");
        assert_eq!(registrable_domain("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn matching() {
        let entries = vec![
            entry("GitHub", "https://github.com/login", "me", "a"),
            entry("Google", "accounts.google.com", "me@gmail.com", "b"),
            entry("Evil", "https://github.com.evil.io", "me", "c"),
        ];
        assert_eq!(for_url(&entries, "https://github.com/session"), [entries[0].id]);
        assert_eq!(for_url(&entries, "https://mail.google.com/"), [entries[1].id]);
        assert_eq!(url_score(&entries[1], "https://accounts.google.com/x"), 100);
        // Look-alike domains never match.
        assert!(for_url(&entries, "https://github.com.evil.io.attacker.net/").is_empty());
        assert!(for_url(&entries, "https://notgithub.com/").is_empty());
        // https logins don't fill on plain http.
        assert!(for_url(&entries, "http://github.com/login").is_empty());
    }

    #[test]
    fn a_trailing_dot_only_matches_the_same_host() {
        let dotted = entry("A", "https://bank.com.", "", "");
        assert_eq!(url_score(&dotted, "https://bank.com./"), 100);
        assert_eq!(url_score(&dotted, "https://www.bank.com./"), 100);
        assert_eq!(url_score(&dotted, "https://a.bank.com./"), 0);
        assert_eq!(url_score(&dotted, "https://bank.com/"), 0);
        assert_eq!(url_score(&entry("A", "https://a.bank.com", "", ""), "https://bank.com./"), 0);
    }

    #[test]
    fn best_score_comes_first_then_title() {
        let entries = vec![
            entry("b sub", "https://x.a.com", "", ""),
            entry("Z exact", "https://a.com", "", ""),
            entry("A sub", "https://y.a.com", "", ""),
        ];
        assert_eq!(for_url(&entries, "https://a.com"), [entries[1].id, entries[2].id, entries[0].id]);
    }

    #[test]
    fn shared_hosting_sites_are_separate() {
        assert_eq!(registrable_domain("alice.github.io"), "alice.github.io");
        assert_eq!(registrable_domain("docs.alice.github.io"), "alice.github.io");
        assert_eq!(registrable_domain("my-app.web.app"), "my-app.web.app");
        assert_eq!(registrable_domain("bucket.s3.amazonaws.com"), "bucket.s3.amazonaws.com");
        let entries = vec![entry("Alice", "https://alice.github.io", "a", "x")];
        assert!(for_url(&entries, "https://bob.github.io/").is_empty());
        assert_eq!(for_url(&entries, "https://alice.github.io/login"), [entries[0].id]);
    }

    #[test]
    fn save_flow() {
        let mut data = VaultData::default();
        data.entries.push(entry("GitHub", "https://github.com", "me", "old"));
        let gh = data.entries[0].id;
        let u = "https://github.com/login";
        assert_eq!(login_state(&data, u, "me", "old"), LoginState::Same(gh));
        assert_eq!(login_state(&data, u, "ME", "new"), LoginState::Changed(gh));
        assert_eq!(login_state(&data, u, "other", "x"), LoginState::New);

        assert_eq!(upsert(&mut data, u, "me", "old", id(1), 50), Some(Upsert::Unchanged(gh)));
        assert_eq!(data.entries[0].modified, 10);
        assert_eq!(upsert(&mut data, u, "me", "new", id(1), 50), Some(Upsert::Updated(gh)));
        let g = &data.entries[0];
        assert_eq!((g.password.as_str(), g.created, g.modified), ("new", 10, 50));
        assert_eq!(
            upsert(&mut data, "https://www.reddit.com/login", "me@x.com", "pw", id(2), 60),
            Some(Upsert::Added(id(2)))
        );
        let r = &data.entries[1];
        assert_eq!(
            (r.title.as_str(), r.email.as_str(), r.urls[0].as_str()),
            ("Reddit", "me@x.com", "https://www.reddit.com")
        );
        assert_eq!((r.id, r.username.as_str(), r.password.as_str(), r.created, r.modified), (id(2), "", "pw", 60, 60));
        assert_eq!(upsert(&mut data, "chrome://x", "a", "b", id(3), 60), None);
        assert_eq!(data.entries.len(), 2);
    }

    #[test]
    fn an_update_moves_forward_when_the_clock_goes_back() {
        let mut data = VaultData { entries: vec![entry("A", "https://a.com", "me", "old")], ..Default::default() };
        upsert(&mut data, "https://a.com", "me", "new", id(1), 3);
        assert_eq!(data.entries[0].modified, 11);
    }

    #[test]
    fn without_a_username_only_a_lone_login_for_the_site_counts() {
        let mut data = VaultData { entries: vec![entry("A", "https://a.com", "me", "x")], ..Default::default() };
        let a = data.entries[0].id;
        assert_eq!(login_state(&data, "https://a.com", " ", "x"), LoginState::Same(a));
        assert_eq!(login_state(&data, "https://a.com", "", "y"), LoginState::Changed(a));
        data.entries.push(entry("B", "https://a.com", "you", "x"));
        assert_eq!(login_state(&data, "https://a.com", "", "x"), LoginState::New);
    }

    #[test]
    fn undo_only_takes_back_an_untouched_new_login() {
        let mut data = VaultData::default();
        let (a, b) = (id(1), id(2));
        upsert(&mut data, "https://a.com", "me", "x", a, 10);
        upsert(&mut data, "https://b.com", "me", "y", b, 10);
        assert!(undo_added(&mut data, a, 20));
        // The phone hears about it.
        assert_eq!((data.entries.len(), data.deleted.len()), (1, 1));
        assert_eq!((data.deleted[0].id, data.deleted[0].time), (a, 20));
        assert!(!undo_added(&mut data, a, 20));
        data.entries[0].touch(10); // edited since
        assert!(!undo_added(&mut data, b, 20));
        assert_eq!(data.entries.len(), 1);
    }

    #[test]
    fn undo_keeps_a_login_that_was_linked_or_given_a_sequence() {
        let link = |f: &mut Fields| f.rules.push(MatchRule { exe: Some("a.exe".into()), ..Default::default() });
        let sequence = |f: &mut Fields| f.sequence = Some("{PASSWORD}".into());
        for change in [link as fn(&mut Fields), sequence] {
            let mut data = VaultData::default();
            upsert(&mut data, "https://a.com", "me", "x", id(1), 10);
            let before = Fields::from(data.get(id(1)).unwrap());
            let mut after = before.clone();
            change(&mut after);
            put(&mut data, id(1), Some(&before), &after, 20);
            assert!(!undo_added(&mut data, id(1), 30));
            assert_eq!((data.entries.len(), data.deleted.len()), (1, 0));
        }
    }
}
