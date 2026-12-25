//! Matching vault entries to web pages, and saving logins coming from the browser.

use crate::entry::Entry;
use crate::vault::VaultData;
use uuid::Uuid;

/// Lower-case host of an http(s) URL, without port or a leading "www.".
pub fn page_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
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

/// Same as `page_host`, but also accepts entries saved without a scheme ("github.com/login").
fn entry_host(url: &str) -> Option<String> {
    if url.contains("://") { page_host(url) } else { page_host(&format!("https://{url}")) }
}

/// Hosting domains where every subdomain belongs to a different person
/// (alice.github.io and bob.github.io are different sites). Same list as extension/shared.js.
pub const SHARED_HOSTING: &[&str] = &[
    "github.io", "gitlab.io", "codeberg.page", "vercel.app", "netlify.app", "pages.dev", "workers.dev",
    "web.app", "firebaseapp.com", "herokuapp.com", "appspot.com", "blogspot.com", "azurewebsites.net",
    "cloudfront.net", "onrender.com", "glitch.me", "repl.co", "replit.app", "ngrok.io", "ngrok-free.app",
    "fly.dev", "railway.app", "surge.sh", "wordpress.com", "tumblr.com", "neocities.org", "itch.io",
    "carrd.co", "wixsite.com", "weebly.com", "myshopify.com", "notion.site", "s3.amazonaws.com",
    "translate.goog", "duckdns.org", "no-ip.org", "ddns.net",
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
    let shared = SHARED_HOSTING
        .iter()
        .find(|s| host == **s || host.ends_with(&format!(".{s}")))
        .map(|s| s.split('.').count());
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

/// How well an entry fits a page: 100 = same host, 60 = same site (e.g. a subdomain), 0 = no.
/// A login saved for an https:// site never matches the same site over plain http://.
pub fn url_score(entry: &Entry, page_url: &str) -> u32 {
    let Some(page) = page_host(page_url) else { return 0 };
    let page_site = registrable_domain(&page);
    let page_insecure = is_http(page_url);
    entry
        .urls
        .iter()
        .filter(|u| !(page_insecure && is_https(u)))
        .filter_map(|u| entry_host(u))
        .map(|h| {
            if h == page {
                100
            } else if registrable_domain(&h) == page_site {
                60
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
}

/// Entries for a page, best first.
pub fn find_for_url(entries: &[Entry], page_url: &str) -> Vec<usize> {
    let mut v: Vec<(usize, u32)> =
        entries.iter().enumerate().map(|(i, e)| (i, url_score(e, page_url))).filter(|(_, s)| *s > 0).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| entries[a.0].title.to_lowercase().cmp(&entries[b.0].title.to_lowercase())));
    v.into_iter().map(|(i, _)| i).collect()
}

#[derive(Debug, PartialEq)]
pub enum LoginState {
    /// No saved login for this site and username.
    New,
    /// Saved, but with a different password.
    Changed(usize),
    Same(usize),
}

fn same_name(e: &Entry, username: &str) -> bool {
    let u = username.trim().to_lowercase();
    !u.is_empty() && (e.username.to_lowercase() == u || e.email.to_lowercase() == u)
}

/// Is this (site, username, password) already in the vault?
pub fn login_state(data: &VaultData, page_url: &str, username: &str, password: &str) -> LoginState {
    let mut site_matches = find_for_url(&data.entries, page_url);
    // A login with no username (password-only form) matches a single entry for the site.
    if username.trim().is_empty() {
        if site_matches.len() == 1 {
            let i = site_matches[0];
            return if data.entries[i].password == password { LoginState::Same(i) } else { LoginState::Changed(i) };
        }
        return LoginState::New;
    }
    site_matches.retain(|&i| same_name(&data.entries[i], username));
    match site_matches.first() {
        Some(&i) if data.entries[i].password == password => LoginState::Same(i),
        Some(&i) => LoginState::Changed(i),
        None => LoginState::New,
    }
}

#[derive(Debug, PartialEq)]
pub enum Upsert {
    Added(usize),
    Updated(usize),
    Unchanged(usize),
}

/// Save a login from the browser: update the password of the matching entry, or add a new one
/// (which gets the id `new_id`, so it can be undone).
pub fn upsert_login(
    data: &mut VaultData,
    page_url: &str,
    username: &str,
    password: &str,
    new_id: Uuid,
) -> Option<Upsert> {
    let host = page_host(page_url)?;
    match login_state(data, page_url, username, password) {
        LoginState::Same(i) => Some(Upsert::Unchanged(i)),
        LoginState::Changed(i) => {
            let e = &mut data.entries[i];
            e.password = password.to_string();
            e.touch();
            Some(Upsert::Updated(i))
        }
        LoginState::New => {
            let mut e = Entry::new(title_for(&host));
            e.id = new_id;
            let user = username.trim();
            if user.contains('@') && !user.contains(' ') {
                e.email = user.to_string();
            } else {
                e.username = user.to_string();
            }
            e.password = password.to_string();
            e.urls = vec![origin(page_url).unwrap_or_else(|| format!("https://{host}"))];
            data.entries.push(e);
            Some(Upsert::Added(data.entries.len() - 1))
        }
    }
}

/// Take back a login that was just added from the browser. False if it's gone or was edited since.
pub fn undo_added(data: &mut VaultData, id: Uuid) -> bool {
    let untouched = data.entries.iter().any(|e| e.id == id && e.modified == e.created);
    if untouched {
        data.remove(id);
    }
    untouched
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

    fn entry(title: &str, url: &str, user: &str, pw: &str) -> Entry {
        let mut e = Entry::new(title);
        e.urls.push(url.into());
        e.username = user.into();
        e.password = pw.into();
        e
    }

    #[test]
    fn hosts_and_sites() {
        assert_eq!(page_host("https://www.GitHub.com:443/login?x=1").as_deref(), Some("github.com"));
        assert_eq!(page_host("http://user:pw@example.org/").as_deref(), Some("example.org"));
        assert_eq!(page_host("chrome://settings"), None);
        assert_eq!(page_host("javascript:alert(1)"), None);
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
        assert_eq!(find_for_url(&entries, "https://github.com/session"), vec![0]);
        assert_eq!(find_for_url(&entries, "https://mail.google.com/"), vec![1]);
        assert_eq!(url_score(&entries[1], "https://accounts.google.com/x"), 100);
        // Look-alike domains never match.
        assert!(find_for_url(&entries, "https://github.com.evil.io.attacker.net/").is_empty());
        assert!(find_for_url(&entries, "https://notgithub.com/").is_empty());
        // https logins don't fill on plain http.
        assert!(find_for_url(&entries, "http://github.com/login").is_empty());
    }

    #[test]
    fn shared_hosting_sites_are_separate() {
        assert_eq!(registrable_domain("alice.github.io"), "alice.github.io");
        assert_eq!(registrable_domain("docs.alice.github.io"), "alice.github.io");
        assert_eq!(registrable_domain("my-app.web.app"), "my-app.web.app");
        assert_eq!(registrable_domain("bucket.s3.amazonaws.com"), "bucket.s3.amazonaws.com");
        let entries = vec![entry("Alice", "https://alice.github.io", "a", "x")];
        assert!(find_for_url(&entries, "https://bob.github.io/").is_empty());
        assert_eq!(find_for_url(&entries, "https://alice.github.io/login"), vec![0]);
    }

    #[test]
    fn save_flow() {
        let mut data = VaultData::default();
        data.entries.push(entry("GitHub", "https://github.com", "me", "old"));
        let u = "https://github.com/login";
        assert_eq!(login_state(&data, u, "me", "old"), LoginState::Same(0));
        assert_eq!(login_state(&data, u, "ME", "new"), LoginState::Changed(0));
        assert_eq!(login_state(&data, u, "other", "x"), LoginState::New);

        assert_eq!(upsert_login(&mut data, u, "me", "new", Uuid::new_v4()), Some(Upsert::Updated(0)));
        assert_eq!(data.entries[0].password, "new");
        assert_eq!(upsert_login(&mut data, "https://www.reddit.com/login", "me@x.com", "pw", Uuid::new_v4()), Some(Upsert::Added(1)));
        let r = &data.entries[1];
        assert_eq!((r.title.as_str(), r.email.as_str(), r.urls[0].as_str()), ("Reddit", "me@x.com", "https://www.reddit.com"));
        assert_eq!(upsert_login(&mut data, "chrome://x", "a", "b", Uuid::new_v4()), None);
    }

    #[test]
    fn undo_only_takes_back_an_untouched_new_login() {
        let mut data = VaultData::default();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        upsert_login(&mut data, "https://a.com", "me", "x", a);
        upsert_login(&mut data, "https://b.com", "me", "y", b);
        assert!(undo_added(&mut data, a));
        assert_eq!((data.entries.len(), data.deleted.len()), (1, 1)); // the phone hears about it
        assert!(!undo_added(&mut data, a));
        data.entries[0].touch(); // edited since
        assert!(!undo_added(&mut data, b));
        assert_eq!(data.entries.len(), 1);
    }
}
