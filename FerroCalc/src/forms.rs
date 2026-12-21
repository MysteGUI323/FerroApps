//! Different forms of an answer: exact, mixed number, decimal, nearest fraction, scientific,
//! engineering, percent, degrees-minutes-seconds and, for whole numbers, prime factors,
//! binary and hex. Each form has a drawable node (for the screen) and plain text (for copying).

use crate::engine::{format_number, BinOp, Node};
use crate::exact::{approx_fraction, exact_form, fraction_parts};

pub struct Form {
    pub name: &'static str,
    pub node: Node,
    pub text: String,
}

fn num(n: i64) -> Node {
    Node::Num(n as f64, n.to_string())
}

fn bx(n: Node) -> Box<Node> {
    Box::new(n)
}

fn label(t: impl Into<String>) -> Node {
    Node::Label(t.into())
}

pub fn forms(v: f64) -> Vec<Form> {
    let mut out = Vec::new();
    if !v.is_finite() {
        return out;
    }
    let is_int = v == v.round() && v.abs() < 1e15;
    let decimal = format_number(v);

    if let Some(node) = exact_form(v) {
        out.push(Form { name: "Exact", text: plain(&node), node });
    }

    // Mixed number, e.g. 7/3 = 2 1/3
    if let Some((neg, p, q)) = fraction_parts(v) {
        if p > q {
            let (whole, rest) = (p / q, p % q);
            let body = Node::Bin(BinOp::Implicit, bx(num(whole)), bx(Node::Bin(BinOp::Frac, bx(num(rest)), bx(num(q)))));
            let node = if neg { Node::Neg(bx(body)) } else { body };
            let text = format!("{}{whole} {rest}/{q}", if neg { "-" } else { "" });
            out.push(Form { name: "Mixed number", node, text });
        }
    }

    out.push(Form { name: "Decimal", node: Node::Num(v, decimal.clone()), text: decimal.clone() });

    // Nearest simple fraction when the answer isn't exactly a fraction (π ≈ 355/113)
    if !is_int && fraction_parts(v).is_none() {
        if let Some((p, q)) = approx_fraction(v, 1000).filter(|&(_, q)| q > 1) {
            let frac = Node::Bin(BinOp::Frac, bx(num(p.abs())), bx(num(q)));
            let frac = if p < 0 { Node::Neg(bx(frac)) } else { frac };
            let node = Node::Bin(BinOp::Implicit, bx(label("≈ ")), bx(frac));
            out.push(Form { name: "Nearest fraction", node, text: format!("≈ {p}/{q}") });
        }
    }

    if v != 0.0 {
        let (sci, eng) = sci_eng(v);
        out.push(Form { name: "Scientific", node: Node::Num(v, sci.clone()), text: sci.clone() });
        if eng != sci {
            out.push(Form { name: "Engineering", node: Node::Num(v, eng.clone()), text: eng });
        }
    }

    let pct = format!("{}%", format_number(v * 100.0));
    out.push(Form { name: "Percent", node: label(pct.clone()), text: pct });

    if v.abs() < 1e7 && !is_int {
        let d = dms(v);
        out.push(Form { name: "Degrees° minutes′ seconds″", node: label(d.clone()), text: d });
    }

    if is_int && v.abs() >= 2.0 && v.abs() <= 1e12 {
        let (node, text) = factors(v as i64);
        out.push(Form { name: "Prime factors", node, text });
    }
    if is_int && v >= 0.0 && v <= 9_007_199_254_740_992.0 {
        let n = v as u64;
        let b = format!("{n:b}");
        let b = format!("0b{}", group(&b, 4));
        out.push(Form { name: "Binary", node: label(b.clone()), text: b });
        let h = format!("0x{n:X}");
        out.push(Form { name: "Hex", node: label(h.clone()), text: h });
    }
    out
}

/// Scientific (d.ddd×10ⁿ) and engineering (exponent a multiple of 3) notation, 12 significant
/// digits, built from the decimal digits so no extra rounding happens.
fn sci_eng(v: f64) -> (String, String) {
    let s = format!("{:.11e}", v);
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    let sci_m = trim(&format!("{}.{}", &digits[..1], &digits[1..]));
    let sci = format!("{sign}{sci_m}E{exp}");
    let e3 = exp - exp.rem_euclid(3);
    let shift = (exp - e3) as usize + 1;
    let eng_m = trim(&format!("{}.{}", &digits[..shift], &digits[shift..]));
    let eng = format!("{sign}{eng_m}E{e3}");
    (sci, eng)
}

fn trim(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// Degrees, minutes, seconds (seconds to 12 significant digits of the whole value).
fn dms(v: f64) -> String {
    let neg = v < 0.0;
    let total = v.abs();
    let mut d = total.trunc();
    let mut m = ((total - d) * 60.0).trunc();
    let mut s = ((total - d) * 60.0 - m) * 60.0;
    // Round seconds to 6 decimals and carry, so 59.9999999 doesn't show as 60
    s = (s * 1e6).round() / 1e6;
    if s >= 60.0 {
        s -= 60.0;
        m += 1.0;
    }
    if m >= 60.0 {
        m -= 60.0;
        d += 1.0;
    }
    format!("{}{}°{}'{}\"", if neg { "-" } else { "" }, d, m, format_number(s))
}

fn factors(n: i64) -> (Node, String) {
    let mut x = n.unsigned_abs();
    let mut parts: Vec<(u64, u32)> = Vec::new();
    let mut p = 2u64;
    while p * p <= x {
        let mut k = 0;
        while x % p == 0 {
            x /= p;
            k += 1;
        }
        if k > 0 {
            parts.push((p, k));
        }
        p += if p == 2 { 1 } else { 2 };
    }
    if x > 1 {
        parts.push((x, 1));
    }
    if parts.len() == 1 && parts[0].1 == 1 {
        let t = format!("{} is prime", n.unsigned_abs());
        return (label(t.clone()), t);
    }
    let term = |&(p, k): &(u64, u32)| -> Node {
        let b = Node::Num(p as f64, p.to_string());
        if k == 1 { b } else { Node::Pow(bx(b), bx(Node::Num(k as f64, k.to_string()))) }
    };
    let mut node = term(&parts[0]);
    for f in &parts[1..] {
        node = Node::Bin(BinOp::Mul, bx(node), bx(term(f)));
    }
    let mut text: Vec<String> = parts.iter().map(|&(p, k)| if k == 1 { p.to_string() } else { format!("{p}^{k}") }).collect();
    if n < 0 {
        node = Node::Neg(bx(node));
        text.insert(0, "-1".into());
    }
    (node, text.join("×"))
}

fn group(bits: &str, n: usize) -> String {
    let lead = bits.len() % n;
    let mut out = String::new();
    for (i, c) in bits.chars().enumerate() {
        if i > 0 && (i + n - lead) % n == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Plain text for an exact-form node (copying): -4π/21, √2/2, 2√3, 5/6.
pub fn plain(n: &Node) -> String {
    match n {
        Node::Num(_, s) => s.clone(),
        Node::Const(c) => if c == "pi" { "π".into() } else { c.clone() },
        Node::Neg(x) => format!("-{}", plain(x)),
        Node::Root(_, x) => format!("√{}", plain(x)),
        Node::Bin(BinOp::Implicit, a, b) => format!("{}{}", plain(a), plain(b)),
        Node::Bin(BinOp::Frac, a, b) => format!("{}/{}", plain(a), plain(b)),
        Node::Label(t) => t.clone(),
        _ => "?".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{evaluate, AngleMode, Context};

    fn get(src: &str) -> Vec<(String, String)> {
        let v = evaluate(src, &Context { angle: AngleMode::Deg, ans: 0.0, mem: 0.0 }).unwrap();
        forms(v).into_iter().map(|f| (f.name.to_string(), f.text)).collect()
    }
    fn find(src: &str, name: &str) -> Option<String> {
        get(src).into_iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    #[test]
    fn users_example() {
        let f = get("π(1^7/7-1^3/3)");
        assert_eq!(f[0], ("Exact".into(), "-4π/21".into()));
        assert_eq!(find("π(1^7/7-1^3/3)", "Decimal").unwrap(), "-0.598398600684");
        assert_eq!(find("π(1^7/7-1^3/3)", "Scientific").unwrap(), "-5.98398600684E-1");
        assert_eq!(find("π(1^7/7-1^3/3)", "Engineering").unwrap(), "-598.398600684E-3");
        assert_eq!(find("π(1^7/7-1^3/3)", "Percent").unwrap(), "-59.8398600684%");
        assert!(find("π(1^7/7-1^3/3)", "Nearest fraction").unwrap().starts_with("≈ -"));
    }

    #[test]
    fn fractions_and_mixed() {
        assert_eq!(find("7/3", "Exact").unwrap(), "7/3");
        assert_eq!(find("7/3", "Mixed number").unwrap(), "2 1/3");
        assert_eq!(find("-7/3", "Mixed number").unwrap(), "-2 1/3");
        assert!(find("1/3", "Mixed number").is_none());
        assert!(find("1/3", "Nearest fraction").is_none()); // already exact
        assert_eq!(find("π", "Nearest fraction").unwrap(), "≈ 355/113");
    }

    #[test]
    fn notation_forms() {
        assert_eq!(find("123456", "Scientific").unwrap(), "1.23456E5");
        assert_eq!(find("123456", "Engineering").unwrap(), "123.456E3");
        assert!(find("1000", "Engineering").is_none()); // same as scientific
        assert_eq!(find("0.07", "Percent").unwrap(), "7%");
        assert_eq!(find("30.5", "Degrees° minutes′ seconds″").unwrap(), "30°30'0\"");
        assert_eq!(find("1/3", "Degrees° minutes′ seconds″").unwrap(), "0°20'0\"");
        assert_eq!(find("-2.2575", "Degrees° minutes′ seconds″").unwrap(), "-2°15'27\"");
    }

    #[test]
    fn whole_numbers() {
        assert_eq!(find("360", "Prime factors").unwrap(), "2^3×3^2×5");
        assert_eq!(find("97", "Prime factors").unwrap(), "97 is prime");
        assert_eq!(find("-12", "Prime factors").unwrap(), "-1×2^2×3");
        assert_eq!(find("45", "Binary").unwrap(), "0b10 1101");
        assert_eq!(find("255", "Hex").unwrap(), "0xFF");
        assert!(find("2.5", "Binary").is_none());
        assert!(find("5", "Exact").is_none());
    }
}
