//! Pure text-editing helpers used by the editor.
//!
//! Every position here is a *char* index (not a byte index), which is how
//! egui's `TextEdit` tracks its cursor. Keeping this logic free of any UI code
//! means it can be unit tested on its own.

/// A selection: `anchor` is where it started, `cursor` is where the caret is.
/// When both are equal there is no selection, only a caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub cursor: usize,
}

impl Sel {
    pub fn new(anchor: usize, cursor: usize) -> Self {
        Self { anchor, cursor }
    }
    pub fn caret(i: usize) -> Self {
        Self { anchor: i, cursor: i }
    }
    pub fn start(&self) -> usize {
        self.anchor.min(self.cursor)
    }
    pub fn end(&self) -> usize {
        self.anchor.max(self.cursor)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.cursor
    }
    fn shifted(self, delta: isize) -> Self {
        let f = |i: usize| (i as isize + delta).max(0) as usize;
        Self::new(f(self.anchor), f(self.cursor))
    }
}

/// Settings that change how typing behaves.
#[derive(Clone, Debug)]
pub struct EditConfig {
    /// Auto-insert closing brackets and quotes.
    pub auto_pair: bool,
    /// Keep the indentation of the previous line when pressing Enter.
    pub auto_indent: bool,
    /// Insert spaces instead of a tab character.
    pub use_spaces: bool,
    pub tab_width: usize,
}

impl Default for EditConfig {
    fn default() -> Self {
        Self { auto_pair: true, auto_indent: true, use_spaces: true, tab_width: 4 }
    }
}

impl EditConfig {
    pub fn indent_unit(&self) -> String {
        if self.use_spaces { " ".repeat(self.tab_width.max(1)) } else { "\t".to_owned() }
    }
}

// ---------------------------------------------------------------------------
// Small string helpers (char-index based)

pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

pub fn byte_idx(s: &str, ci: usize) -> usize {
    s.char_indices().nth(ci).map_or(s.len(), |(b, _)| b)
}

pub fn char_at(s: &str, ci: usize) -> Option<char> {
    s[byte_idx(s, ci)..].chars().next()
}

fn char_before(s: &str, ci: usize) -> Option<char> {
    if ci == 0 { None } else { s[..byte_idx(s, ci)].chars().next_back() }
}

pub fn slice(s: &str, start: usize, end: usize) -> &str {
    let b0 = byte_idx(s, start);
    let b1 = b0 + byte_idx(&s[b0..], end.saturating_sub(start));
    &s[b0..b1]
}

/// Replace the chars in `start..end` with `with`.
pub fn replace_range(text: &mut String, start: usize, end: usize, with: &str) {
    let b0 = byte_idx(text, start);
    let b1 = b0 + byte_idx(&text[b0..], end.saturating_sub(start));
    text.replace_range(b0..b1, with);
}

/// Char index of the start of the line that contains `i`.
pub fn line_start(text: &str, i: usize) -> usize {
    let b = byte_idx(text, i);
    match text[..b].rfind('\n') {
        Some(nl) => char_len(&text[..nl]) + 1,
        None => 0,
    }
}

/// Char index of the end of the line that contains `i` (the position of its `\n`, or text end).
pub fn line_end(text: &str, i: usize) -> usize {
    let b = byte_idx(text, i);
    match text[b..].find('\n') {
        Some(nl) => i + char_len(&text[b..b + nl]),
        None => i + char_len(&text[b..]),
    }
}

/// 1-based (line, column) of a char index.
pub fn line_col(text: &str, i: usize) -> (usize, usize) {
    let b = byte_idx(text, i);
    let before = &text[..b];
    let line = before.matches('\n').count() + 1;
    let col = match before.rfind('\n') {
        Some(nl) => char_len(&before[nl + 1..]) + 1,
        None => char_len(before) + 1,
    };
    (line, col)
}

pub fn line_count(text: &str) -> usize {
    text.matches('\n').count() + 1
}

/// Char index where 1-based `line` starts (clamped to the last line).
pub fn line_to_index(text: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    let mut seen = 1;
    for (ci, c) in text.chars().enumerate() {
        if c == '\n' {
            seen += 1;
            if seen == line {
                return ci + 1;
            }
        }
    }
    line_start(text, char_len(text))
}

/// Convert Windows (`\r\n`) and old Mac (`\r`) newlines to `\n`.
pub fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s.to_owned() }
}

// ---------------------------------------------------------------------------
// Bracket / quote pairs

fn closer_for(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '}')
}

/// Auto-pairing for a single typed char. Returns `None` if the char needs no special handling.
fn auto_pair_char(text: &mut String, sel: Sel, c: char) -> Option<Sel> {
    let (start, end) = (sel.start(), sel.end());

    // Wrap the selection: select "word", type ( -> (word)
    if !sel.is_empty() {
        let close = closer_for(c)?;
        let inner = slice(text, start, end).to_owned();
        replace_range(text, start, end, &format!("{c}{inner}{close}"));
        return Some(Sel::new(start + 1, end + 1));
    }

    let next = char_at(text, start);
    let prev = char_before(text, start);

    // Type over a closer that is already there: (|) + ) -> ()|
    if (is_closer(c) || is_quote(c)) && next == Some(c) {
        return Some(Sel::caret(start + 1));
    }

    let close = closer_for(c)?;
    let next_ok = next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | ',' | ';' | ':'));
    let should_pair = if is_quote(c) {
        // Don't pair the apostrophe in "don't", or a quote right after a word or a backslash.
        next_ok && prev.is_none_or(|p| !(p.is_alphanumeric() || p == '_' || p == c || p == '\\'))
    } else {
        next_ok
    };
    if should_pair {
        replace_range(text, start, start, &format!("{c}{close}"));
        return Some(Sel::caret(start + 1));
    }
    None
}

// ---------------------------------------------------------------------------
// Editing operations. Each takes the text and the current selection and
// returns the new selection.

/// Insert text exactly as given, replacing the selection.
pub fn insert_plain(text: &mut String, sel: Sel, s: &str) -> Sel {
    let start = sel.start();
    replace_range(text, start, sel.end(), s);
    Sel::caret(start + char_len(s))
}

/// Insert typed text, applying bracket/quote auto-pairing when enabled.
pub fn type_text(text: &mut String, sel: Sel, s: &str, cfg: &EditConfig) -> Sel {
    if cfg.auto_pair {
        let mut it = s.chars();
        if let (Some(c), None) = (it.next(), it.next())
            && let Some(new_sel) = auto_pair_char(text, sel, c)
        {
            return new_sel;
        }
    }
    insert_plain(text, sel, s)
}

/// Enter: new line, keeping indentation and splitting brackets like `{|}`.
pub fn newline(text: &mut String, sel: Sel, cfg: &EditConfig) -> Sel {
    let start = sel.start();
    replace_range(text, start, sel.end(), "");
    if !cfg.auto_indent {
        return insert_plain(text, Sel::caret(start), "\n");
    }

    let ls = line_start(text, start);
    let indent: String = slice(text, ls, start).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let prev = char_before(text, start);
    let next = char_at(text, start);

    if let Some(p) = prev
        && matches!(p, '(' | '[' | '{')
    {
        let inner = format!("{indent}{}", cfg.indent_unit());
        if next == closer_for(p) {
            replace_range(text, start, start, &format!("\n{inner}\n{indent}"));
        } else {
            replace_range(text, start, start, &format!("\n{inner}"));
        }
        return Sel::caret(start + 1 + char_len(&inner));
    }
    insert_plain(text, Sel::caret(start), &format!("\n{indent}"))
}

/// Backspace, also removing an empty auto-pair `(|)` and a whole soft tab of spaces.
pub fn backspace(text: &mut String, sel: Sel, cfg: &EditConfig) -> Sel {
    if !sel.is_empty() {
        return insert_plain(text, sel, "");
    }
    let i = sel.cursor;
    if i == 0 {
        return sel;
    }
    let prev = char_before(text, i);
    let next = char_at(text, i);

    if cfg.auto_pair && prev.and_then(closer_for).is_some() && next == prev.and_then(closer_for) {
        replace_range(text, i - 1, i + 1, "");
        return Sel::caret(i - 1);
    }

    if cfg.use_spaces && prev == Some(' ') {
        let ls = line_start(text, i);
        let before = slice(text, ls, i);
        if !before.is_empty() && before.chars().all(|c| c == ' ') {
            let w = cfg.tab_width.max(1);
            let n = (char_len(before) - 1) % w + 1;
            replace_range(text, i - n, i, "");
            return Sel::caret(i - n);
        }
    }

    replace_range(text, i - 1, i, "");
    Sel::caret(i - 1)
}

/// The Delete key.
pub fn delete_forward(text: &mut String, sel: Sel) -> Sel {
    if !sel.is_empty() {
        return insert_plain(text, sel, "");
    }
    if sel.cursor < char_len(text) {
        replace_range(text, sel.cursor, sel.cursor + 1, "");
    }
    sel
}

/// Start of the first and end of the last line touched by the selection.
fn line_span(text: &str, sel: Sel) -> (usize, usize) {
    let start = sel.start();
    let mut end = sel.end();
    // A selection that ends at column 0 does not include that line.
    if end > start && end == line_start(text, end) {
        end -= 1;
    }
    (line_start(text, start), line_end(text, end))
}

/// Tab: indents every selected line if the selection covers several lines,
/// otherwise inserts a tab (or spaces up to the next tab stop).
pub fn tab(text: &mut String, sel: Sel, cfg: &EditConfig) -> Sel {
    if slice(text, sel.start(), sel.end()).contains('\n') {
        return indent_lines(text, sel, cfg);
    }
    let unit = if cfg.use_spaces {
        let w = cfg.tab_width.max(1);
        let col = sel.start() - line_start(text, sel.start());
        " ".repeat(w - col % w)
    } else {
        "\t".to_owned()
    };
    insert_plain(text, sel, &unit)
}

fn indent_lines(text: &mut String, sel: Sel, cfg: &EditConfig) -> Sel {
    let (s, e) = line_span(text, sel);
    let unit = cfg.indent_unit();
    let block: Vec<String> = slice(text, s, e)
        .split('\n')
        .map(|l| if l.trim().is_empty() { l.to_owned() } else { format!("{unit}{l}") })
        .collect();
    let new_block = block.join("\n");
    replace_range(text, s, e, &new_block);
    Sel::new(s, s + char_len(&new_block))
}

/// Shift+Tab: remove one level of indentation from each touched line.
pub fn outdent(text: &mut String, sel: Sel, cfg: &EditConfig) -> Sel {
    let (s, e) = line_span(text, sel);
    let w = cfg.tab_width.max(1);
    let multi = slice(text, s, e).contains('\n');
    let mut removed_first = 0;
    let block: Vec<String> = slice(text, s, e)
        .split('\n')
        .enumerate()
        .map(|(n, l)| {
            let cut = if l.starts_with('\t') { 1 } else { l.chars().take(w).take_while(|c| *c == ' ').count() };
            if n == 0 {
                removed_first = cut;
            }
            l.chars().skip(cut).collect()
        })
        .collect();
    let new_block = block.join("\n");
    replace_range(text, s, e, &new_block);
    if multi {
        Sel::new(s, s + char_len(&new_block))
    } else {
        let f = |i: usize| s + (i - s).saturating_sub(removed_first);
        Sel::new(f(sel.anchor), f(sel.cursor))
    }
}

/// Duplicate the current line(s) below.
pub fn duplicate_lines(text: &mut String, sel: Sel) -> Sel {
    let (s, e) = line_span(text, sel);
    let block = slice(text, s, e).to_owned();
    replace_range(text, e, e, &format!("\n{block}"));
    sel.shifted(char_len(&block) as isize + 1)
}

/// Move the current line(s) up or down by one line. Returns `None` at the edge.
pub fn move_lines(text: &mut String, sel: Sel, up: bool) -> Option<Sel> {
    let (s, e) = line_span(text, sel);
    let block = slice(text, s, e).to_owned();
    if up {
        if s == 0 {
            return None;
        }
        let ps = line_start(text, s - 1);
        let prev = slice(text, ps, s - 1).to_owned();
        replace_range(text, ps, e, &format!("{block}\n{prev}"));
        Some(sel.shifted(-(char_len(&prev) as isize + 1)))
    } else {
        if e >= char_len(text) {
            return None;
        }
        let ne = line_end(text, e + 1);
        let next = slice(text, e + 1, ne).to_owned();
        replace_range(text, s, ne, &format!("{next}\n{block}"));
        Some(sel.shifted(char_len(&next) as isize + 1))
    }
}

// ---------------------------------------------------------------------------
// Find & replace

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Find `needle` starting at char index `from`. Forward searches return the first
/// match at or after `from`; backward searches the last match starting before `from`.
pub fn find(text: &str, needle: &str, from: usize, forward: bool, match_case: bool, wrap: bool) -> Option<(usize, usize)> {
    let h: Vec<char> = text.chars().collect();
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    let eq = |a: char, b: char| a == b || (!match_case && lower(a) == lower(b));
    let hit = |i: usize| (0..n.len()).all(|k| eq(h[i + k], n[k]));
    let last = h.len() - n.len();
    let from = from.min(last + 1);
    let found = if forward {
        (from..=last).find(|&i| hit(i)).or_else(|| if wrap { (0..from).find(|&i| hit(i)) } else { None })
    } else {
        (0..from).rev().find(|&i| hit(i)).or_else(|| if wrap { (from..=last).rev().find(|&i| hit(i)) } else { None })
    };
    found.map(|i| (i, i + n.len()))
}

/// Does the selected text equal the needle (respecting `match_case`)?
pub fn selection_matches(text: &str, sel: Sel, needle: &str, match_case: bool) -> bool {
    let s = slice(text, sel.start(), sel.end());
    if match_case { s == needle } else { s.chars().map(lower).eq(needle.chars().map(lower)) }
}

/// Replace every match. Returns the number of replacements.
pub fn replace_all(text: &mut String, needle: &str, replacement: &str, match_case: bool) -> usize {
    let mut count = 0;
    let mut pos = 0;
    let repl_len = char_len(replacement);
    while let Some((s, e)) = find(text, needle, pos, true, match_case, false) {
        replace_range(text, s, e, replacement);
        pos = s + repl_len;
        count += 1;
    }
    count
}

// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> EditConfig {
        EditConfig::default()
    }

    /// Run `f` on text where `|` marks the caret (or `[`...`]` a selection
    /// with the caret at the end) and render the result the same way.
    fn run(input: &str, f: impl FnOnce(&mut String, Sel) -> Sel) -> String {
        let sel = if let Some(c) = input.find('|') {
            Sel::caret(char_len(&input[..c]))
        } else {
            let a = char_len(&input[..input.find('«').unwrap()]);
            let b = char_len(&input[..input.find('»').unwrap()]) - 1;
            Sel::new(a, b)
        };
        let mut text: String = input.chars().filter(|c| !matches!(c, '|' | '«' | '»')).collect();
        let s = f(&mut text, sel);
        render(&text, s)
    }

    fn render(text: &str, s: Sel) -> String {
        let mut out = String::new();
        for (i, c) in text.chars().enumerate() {
            if s.is_empty() && i == s.cursor {
                out.push('|');
            } else if !s.is_empty() && i == s.start() {
                out.push('«');
            } else if !s.is_empty() && i == s.end() {
                out.push('»');
            }
            out.push(c);
        }
        let n = char_len(text);
        if s.is_empty() && s.cursor == n {
            out.push('|');
        } else if !s.is_empty() && s.end() == n {
            out.push('»');
        }
        out
    }

    #[test]
    fn pairs_brackets_and_quotes() {
        assert_eq!(run("foo|", |t, s| type_text(t, s, "(", &cfg())), "foo(|)");
        assert_eq!(run("|", |t, s| type_text(t, s, "{", &cfg())), "{|}");
        assert_eq!(run("x = |", |t, s| type_text(t, s, "\"", &cfg())), "x = \"|\"");
        assert_eq!(run("a |b", |t, s| type_text(t, s, "[", &cfg())), "a [|b");
    }

    #[test]
    fn no_pair_for_apostrophe_in_words() {
        assert_eq!(run("don|", |t, s| type_text(t, s, "'", &cfg())), "don'|");
    }

    #[test]
    fn types_over_closers() {
        assert_eq!(run("f(x|)", |t, s| type_text(t, s, ")", &cfg())), "f(x)|");
        assert_eq!(run("\"hi|\"", |t, s| type_text(t, s, "\"", &cfg())), "\"hi\"|");
    }

    #[test]
    fn wraps_selection() {
        assert_eq!(run("say «hi»", |t, s| type_text(t, s, "\"", &cfg())), "say \"«hi»\"");
        assert_eq!(run("«abc»", |t, s| type_text(t, s, "(", &cfg())), "(«abc»)");
    }

    #[test]
    fn auto_pair_can_be_turned_off() {
        let c = EditConfig { auto_pair: false, ..cfg() };
        assert_eq!(run("|", |t, s| type_text(t, s, "(", &c)), "(|");
    }

    #[test]
    fn backspace_removes_empty_pair() {
        assert_eq!(run("(|)", |t, s| backspace(t, s, &cfg())), "|");
        assert_eq!(run("ab|", |t, s| backspace(t, s, &cfg())), "a|");
        assert_eq!(run("        |x", |t, s| backspace(t, s, &cfg())), "    |x");
    }

    #[test]
    fn enter_keeps_indent_and_splits_braces() {
        assert_eq!(run("    foo|", |t, s| newline(t, s, &cfg())), "    foo\n    |");
        assert_eq!(run("fn x() {|}", |t, s| newline(t, s, &cfg())), "fn x() {\n    |\n}");
        assert_eq!(run("  if (|", |t, s| newline(t, s, &cfg())), "  if (\n      |");
    }

    #[test]
    fn tab_and_outdent() {
        assert_eq!(run("ab|", |t, s| tab(t, s, &cfg())), "ab  |");
        assert_eq!(run("«a\nb»", |t, s| tab(t, s, &cfg())), "«    a\n    b»");
        assert_eq!(run("    x|", |t, s| outdent(t, s, &cfg())), "x|");
        assert_eq!(run("«    a\n\tb»", |t, s| outdent(t, s, &cfg())), "«a\nb»");
    }

    #[test]
    fn duplicate_and_move() {
        assert_eq!(run("one\ntw|o", duplicate_lines), "one\ntwo\ntw|o");
        assert_eq!(run("one\ntw|o", |t, s| move_lines(t, s, true).unwrap()), "tw|o\none");
        assert_eq!(run("o|ne\ntwo", |t, s| move_lines(t, s, false).unwrap()), "two\no|ne");
        assert!(move_lines(&mut "a".to_owned(), Sel::caret(0), true).is_none());
    }

    #[test]
    fn find_and_replace() {
        let t = "Hello hello HELLO";
        assert_eq!(find(t, "hello", 0, true, false, true), Some((0, 5)));
        assert_eq!(find(t, "hello", 1, true, true, true), Some((6, 11)));
        assert_eq!(find(t, "hello", 12, true, true, true), Some((6, 11)));
        assert_eq!(find(t, "hello", 12, true, true, false), None);
        assert_eq!(find(t, "hello", 12, false, false, true), Some((6, 11)));
        let mut s = t.to_owned();
        assert_eq!(replace_all(&mut s, "hello", "bye", false), 3);
        assert_eq!(s, "bye bye bye");
    }

    #[test]
    fn unicode_positions() {
        let t = "héllo\nwörld";
        assert_eq!(line_col(t, 8), (2, 3));
        assert_eq!(line_to_index(t, 2), 6);
        assert_eq!(run("ñ|", |t, s| type_text(t, s, "(", &cfg())), "ñ(|)");
    }
}
