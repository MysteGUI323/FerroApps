//! Which saved logins may go to which page. A wrong score here leaks a password; the phone app shares this table.

use ferrokey_core::entry::Entry;
use ferrokey_core::site::url_score;

// saved URL, page URL, score
const CASES: &[(&str, &str, u32)] = &[
    ("https://github.com/login", "https://github.com/x", 100),
    ("https://accounts.google.com", "https://mail.google.com", 60),
    ("https://github.com", "https://github.com.evil.test", 0),
    ("https://github.com", "https://evil.test/?u=https://github.com", 0),
    ("https://github.com", "https://github.com@evil.test/", 0),
    ("https://bank.com", "http://bank.com", 0),
    ("https://alice.github.io", "https://bob.github.io", 0),
    ("https://a.com.ph", "https://b.com.ph", 0),
    ("github.com/login", "https://github.com", 100),
    ("https://github.com", "file:///github.com", 0),
    // Added after the first table. Browsers read `\` as `/`, so these pages are on evil.test.
    ("https://github.com", r"https://evil.test\@github.com/", 0),
    ("https://github.com", r"https://evil.test\.github.com/", 0),
    // A name ending in a dot has no "same site": it would be the last label alone.
    ("https://bank.com.", "https://evil.com./", 0),
    ("https://10.0.0.4.", "https://9.9.9.4.", 0),
    ("https://bank.com", "https://bank.com./", 0),
];

#[test]
fn every_case_scores_as_listed() {
    for &(saved, page, score) in CASES {
        let mut e = Entry::new("A", 0);
        e.urls.push(saved.into());
        assert_eq!(url_score(&e, page), score, "saved {saved}, page {page}");
    }
}
