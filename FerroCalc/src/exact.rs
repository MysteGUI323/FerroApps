//! Recognise "nice" exact forms of a decimal result: fractions, surds and multiples of π.
//! Used for the textbook (S) display, e.g. 0.7071067811865476 -> √2/2.

use crate::engine::{BinOp, Node};
use std::f64::consts::PI;

const MAX_NUM: i64 = 999_999;
const MAX_DEN: i64 = 9_999;

pub fn exact_form(v: f64) -> Option<Node> {
    if !v.is_finite() || v == 0.0 || (v == v.round() && v.abs() < 1e15) {
        return None; // integers are already exact
    }
    let neg = v < 0.0;
    let a = v.abs();
    let node = find(a)?;
    Some(if neg { Node::Neg(Box::new(node)) } else { node })
}

/// The value as an exact fraction p/q (sign, p, q), if it is one (same rule as the exact display).
pub fn fraction_parts(v: f64) -> Option<(bool, i64, i64)> {
    if !v.is_finite() || v == 0.0 || (v == v.round() && v.abs() < 1e15) {
        return None;
    }
    let (p, q) = rational(v.abs(), MAX_DEN)?;
    (p.to_string().len() + q.to_string().len() <= 7).then_some((v < 0.0, p, q))
}

/// Closest fraction with denominator ≤ `max_den` (best convergent), as (p, q) with sign on p.
pub fn approx_fraction(v: f64, max_den: i64) -> Option<(i64, i64)> {
    if !v.is_finite() || v.abs() > 1e9 {
        return None;
    }
    let x = v.abs();
    let (mut h0, mut h1, mut k0, mut k1) = (0i64, 1i64, 1i64, 0i64);
    let mut r = x;
    let mut best = None;
    for _ in 0..40 {
        let a = r.floor();
        let a = a as i64;
        let (h2, k2) = (a.checked_mul(h1)?.checked_add(h0)?, a.checked_mul(k1)?.checked_add(k0)?);
        if k2 > max_den {
            break;
        }
        best = Some((h2, k2));
        (h0, h1, k0, k1) = (h1, h2, k1, k2);
        let f = r - a as f64;
        if f < 1e-12 {
            break;
        }
        r = 1.0 / f;
    }
    best.map(|(p, q)| (if v < 0.0 { -p } else { p }, q))
}

fn find(a: f64) -> Option<Node> {
    if let Some((p, q)) = rational(a, MAX_DEN) {
        // Keep fractions short like a handheld (about 7 digits in total)
        if p.to_string().len() + q.to_string().len() <= 7 {
            return Some(over(num(p), q));
        }
        return None;
    }
    for b in (2..=200).filter(|&b| squarefree(b)) {
        if let Some((p, q)) = rational(a / (b as f64).sqrt(), 999).filter(|&(p, _)| p <= 999) {
            let root = Node::Root(2, Box::new(num(b)));
            let top = if p == 1 { root } else { implicit(num(p), root) };
            return Some(over(top, q));
        }
    }
    if let Some((p, q)) = rational(a / PI, 99) {
        let pi = Node::Const("pi".into());
        let top = if p == 1 { pi } else { implicit(num(p), pi) };
        return Some(over(top, q));
    }
    None
}

fn num(n: i64) -> Node {
    Node::Num(n as f64, n.to_string())
}

fn implicit(a: Node, b: Node) -> Node {
    Node::Bin(BinOp::Implicit, Box::new(a), Box::new(b))
}

fn over(top: Node, q: i64) -> Node {
    if q == 1 {
        top
    } else {
        Node::Bin(BinOp::Frac, Box::new(top), Box::new(num(q)))
    }
}

fn squarefree(n: i64) -> bool {
    let mut k = 2;
    while k * k <= n {
        if n % (k * k) == 0 {
            return false;
        }
        k += 1;
    }
    true
}

/// Best rational p/q (continued fractions) matching x to ~14 significant digits: only a few
/// ulps of rounding noise, so a value that merely agrees to 12 digits is not called exact.
fn rational(x: f64, max_den: i64) -> Option<(i64, i64)> {
    let tol = 1e-14 * x.abs(); // relative, so tiny values like 1/7000 aren't matched loosely
    let (mut h0, mut h1) = (0i64, 1i64);
    let (mut k0, mut k1) = (1i64, 0i64);
    let mut r = x;
    for _ in 0..40 {
        let a = r.floor();
        if a > 1e12 {
            return None;
        }
        let a = a as i64;
        let h2 = a.checked_mul(h1)?.checked_add(h0)?;
        let k2 = a.checked_mul(k1)?.checked_add(k0)?;
        if k2 > max_den || h2 > MAX_NUM {
            return None;
        }
        (h0, h1, k0, k1) = (h1, h2, k1, k2);
        if (h2 as f64 / k2 as f64 - x).abs() <= tol {
            return if h2 == 0 { None } else { Some((h2, k2)) };
        }
        let f = r - a as f64;
        if f < 1e-15 {
            return None;
        }
        r = 1.0 / f;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{evaluate, AngleMode, Context};

    fn show(n: &Node) -> String {
        match n {
            Node::Num(_, s) => s.clone(),
            Node::Const(_) => "π".into(),
            Node::Neg(x) => format!("-{}", show(x)),
            Node::Root(_, x) => format!("√{}", show(x)),
            Node::Bin(BinOp::Implicit, a, b) => format!("{}{}", show(a), show(b)),
            Node::Bin(BinOp::Frac, a, b) => format!("{}/{}", show(a), show(b)),
            _ => "?".into(),
        }
    }

    fn ex(src: &str) -> Option<String> {
        let v = evaluate(src, &Context { angle: AngleMode::Deg, ans: 0.0, mem: 0.0 }).unwrap();
        exact_form(v).map(|n| show(&n))
    }

    #[test]
    fn recognises_forms() {
        assert_eq!(ex("1/3").as_deref(), Some("1/3"));
        assert_eq!(ex("0.75").as_deref(), Some("3/4"));
        assert_eq!(ex("-5/6").as_deref(), Some("-5/6"));
        assert_eq!(ex("sin(45)").as_deref(), Some("√2/2"));
        assert_eq!(ex("2√3/3+6/(3√3)").as_deref(), Some("4√3/3"));
        assert_eq!(ex("√8").as_deref(), Some("2√2"));
        assert_eq!(ex("pi/4").as_deref(), Some("π/4"));
        assert_eq!(ex("3").as_deref(), None);
        assert_eq!(ex("ln(2)").as_deref(), None);
        assert_eq!(ex("e").as_deref(), None);
        assert_eq!(ex("165+1.5e-3").as_deref(), None);
        assert_eq!(ex("0.333333333333").as_deref(), None);
        assert_eq!(ex("0.000142857142859").as_deref(), None);
        assert_eq!(ex("1/7000").as_deref(), Some("1/7000"));
        assert_eq!(ex("1/7+2/9").as_deref(), Some("23/63"));
        assert_eq!(ex("cos(30)*4").as_deref(), Some("2√3"));
    }
}
