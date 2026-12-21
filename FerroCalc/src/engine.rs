//! Expression engine: tokenizer, recursive-descent parser and evaluator.
//!
//! The parser builds a [`Node`] tree that is both evaluated and drawn in textbook form.
//!
//! Grammar (lowest to highest precedence):
//!   expr    := term (('+' | '-') term)*
//!   term    := implicit (('*' | '÷') implicit | '/' (bracket-group | implicit))*
//!   implicit := unary (<juxtaposed> power)*   e.g. 2π, 3(4): binds tighter than × ÷ /,
//!                                            so 1÷2π = 1÷(2π) like a Casio
//!   unary   := ('-' | '+') unary | power
//!   power   := postfix ('^' unary)?          right associative, binds tighter than unary minus
//!   postfix := primary ('!' | '%')*
//!   primary := number | constant | func '(' args ')' | '√' unary | '(' expr ')'

use std::f64::consts::{E, PI};

/// Marks the cursor position in text given to [`parse_display`].
pub const CARET: char = '\u{E000}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngleMode {
    Deg,
    Rad,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64, String),
    Ident(String),
    Op(char),
    LParen,
    RParen,
    Comma,
    Caret,
}

pub struct Context {
    pub angle: AngleMode,
    pub ans: f64,
    /// Independent memory (MR inserts the symbol M, so its full precision is used)
    pub mem: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Juxtaposition such as 2π or 3(4)
    Implicit,
    /// Inline division typed as ÷
    Div,
    /// Division typed as / (shown as a stacked fraction)
    Frac,
}

/// Parsed expression tree, kept close to what was typed so it can be drawn in textbook form.
#[derive(Clone, Debug)]
pub enum Node {
    Num(f64, String),
    Const(String),
    Neg(Box<Node>),
    Bin(BinOp, Box<Node>, Box<Node>),
    Pow(Box<Node>, Box<Node>),
    /// Postfix operator: ! % ² ³
    Post(char, Box<Node>),
    /// Prefix root sign: 2 = √, 3 = ∛
    Root(u8, Box<Node>),
    /// Function name, arguments, whether it was written with parentheses
    Func(String, Vec<Node>, bool),
    Paren(Box<Node>),
    /// Empty slot in an unfinished expression (display only)
    Placeholder,
    /// Cursor before (false) or after (true) a node (display only)
    Caret(Box<Node>, bool),
    /// Plain text, e.g. 0°35'54" or 0x2D (display only)
    Label(String),
}

pub fn parse(src: &str) -> Result<Node, String> {
    let toks = tokenize(src, false)?;
    if toks.is_empty() {
        return Err("Empty expression".into());
    }
    let mut p = Parser { toks, pos: 0, depth: 0, tolerant: false };
    let n = p.expr()?;
    if p.pos < p.toks.len() {
        return Err(format!("Unexpected {}", describe(&p.toks[p.pos])));
    }
    Ok(n)
}

/// Lenient parse for drawing while typing: unfinished parts become placeholders and the
/// [`CARET`] character becomes a cursor node. Returns an error if it can't be drawn.
pub fn parse_display(src: &str) -> Result<Node, String> {
    let toks = tokenize(src, true)?;
    if toks.is_empty() {
        return Ok(Node::Placeholder);
    }
    let mut p = Parser { toks, pos: 0, depth: 0, tolerant: true };
    let n = p.expr()?;
    if p.pos < p.toks.len() {
        return Err(format!("Unexpected {}", describe(&p.toks[p.pos])));
    }
    Ok(n)
}

pub fn eval_node(n: &Node, ctx: &Context) -> Result<f64, String> {
    let v = eval(n, ctx)?;
    if v.is_nan() {
        return Err("Math error".into());
    }
    if v.is_infinite() {
        return Err("Overflow".into());
    }
    Ok(clean(v))
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn evaluate(src: &str, ctx: &Context) -> Result<f64, String> {
    eval_node(&parse(src)?, ctx)
}

/// Evaluate a node; any intermediate overflow is an error, like a handheld's Math ERROR,
/// so that e.g. 1/(10^400) doesn't silently become 0.
fn eval(n: &Node, ctx: &Context) -> Result<f64, String> {
    let v = eval_inner(n, ctx)?;
    if v.is_nan() {
        return Err("Math error".into());
    }
    if v.is_infinite() {
        return Err("Overflow".into());
    }
    Ok(v)
}

fn eval_inner(n: &Node, ctx: &Context) -> Result<f64, String> {
    Ok(match n {
        Node::Num(v, _) => *v,
        Node::Const(c) => match c.as_str() {
            "pi" => PI,
            "e" => E,
            "tau" => 2.0 * PI,
            "phi" => (1.0 + 5f64.sqrt()) / 2.0,
            "ans" => ctx.ans,
            "m" => ctx.mem,
            _ => return Err(format!("Unknown constant '{c}'")),
        },
        Node::Neg(x) => -eval(x, ctx)?,
        Node::Paren(x) => eval(x, ctx)?,
        Node::Bin(op, a, b) => {
            let (a, b) = (eval(a, ctx)?, eval(b, ctx)?);
            match op {
                BinOp::Add => cancel(a + b, a, b),
                BinOp::Sub => cancel(a - b, a, b),
                BinOp::Mul | BinOp::Implicit => a * b,
                BinOp::Div | BinOp::Frac => {
                    if b == 0.0 {
                        return Err("Division by zero".into());
                    }
                    a / b
                }
            }
        }
        Node::Pow(b, e) => pow(eval(b, ctx)?, eval(e, ctx)?)?,
        Node::Post(c, x) => {
            let v = eval(x, ctx)?;
            match c {
                '!' => factorial(v)?,
                '%' => v / 100.0,
                '²' => v * v,
                _ => v * v * v,
            }
        }
        Node::Root(k, x) => {
            let v = eval(x, ctx)?;
            if *k == 2 {
                if v < 0.0 {
                    return Err("√ of negative number".into());
                }
                v.sqrt()
            } else {
                v.cbrt()
            }
        }
        Node::Placeholder | Node::Caret(..) | Node::Label(_) => return Err("Incomplete expression".into()),
        Node::Func(name, args, _) => {
            let vals = args.iter().map(|a| eval(a, ctx)).collect::<Result<Vec<_>, _>>()?;
            call(name, &vals, ctx.angle)?
        }
    })
}

/// Snap values that are floating-point noise away from an integer.
fn clean(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v } // normalises -0; other values are left untouched
}

/// A sum or difference within a few ulps of zero relative to its operands is pure binary
/// rounding noise (0.1+0.2-0.3 = 5.55E-17); a decimal calculator gives exactly 0.
fn cancel(r: f64, a: f64, b: f64) -> f64 {
    if r != 0.0 && r.abs() <= 4.0 * f64::EPSILON * a.abs().max(b.abs()) { 0.0 } else { r }
}

/// For functions that need whole numbers: treat a value within a few ulps of an integer as that
/// integer, so binary float noise (0.7*10+0.1*10 = 7.999999999999999) acts like a decimal
/// calculator would. Never used on ordinary results.
fn near_int(x: f64) -> f64 {
    let r = x.round();
    // Relative test only: tiny values like 1E-100 are real, not noise around 0.
    if r != 0.0 && (x - r).abs() <= 4.0 * f64::EPSILON * r.abs() { r } else { x }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(n, _) => format!("number {n}"),
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Op(c) => format!("'{c}'"),
        Tok::LParen => "'('".into(),
        Tok::RParen => "')'".into(),
        Tok::Comma => "','".into(),
        Tok::Caret => "cursor".into(),
    }
}

fn tokenize(src: &str, tolerant: bool) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == CARET {
            out.push(Tok::Caret);
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            // Exponent: 1e5, 2E-3. Lowercase "2e" without digits still means 2·e, but a capital E
            // (the ×10ˣ key) always starts an exponent, so "2E" alone is an error, not 2·e.
            let mut pending_exp = None;
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-' || chars[j] == '−') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                } else if chars[i] == 'E' {
                    if !tolerant {
                        return Err("Missing exponent after ×10".into());
                    }
                    pending_exp = Some(j);
                }
            }
            let text: String = chars[start..i].iter().collect::<String>().replace('−', "-");
            let n: f64 = text.parse().map_err(|_| format!("Bad number '{text}'"))?;
            if let Some(j) = pending_exp {
                // Display only: "2E" / "2E-" while the exponent is still being typed
                let shown = format!("{text}{}", chars[i..j].iter().collect::<String>().replace('−', "-"));
                out.push(Tok::Num(n, shown));
                i = j;
                continue;
            }
            out.push(Tok::Num(n, text));
            continue;
        }
        if c.is_alphabetic() && c != 'π' && c != 'ℯ' && c != CARET {
            let start = i;
            while i < chars.len() && chars[i].is_alphabetic() && !matches!(chars[i], 'π' | 'ℯ' | CARET) {
                i += 1;
            }
            let mut word: String = chars[start..i].iter().collect();
            // log2(...) is the only name containing a digit
            if word.to_lowercase().ends_with("log") && chars.get(i) == Some(&'2') && chars.get(i + 1) == Some(&'(') {
                word.push('2');
                i += 1;
            }
            split_ident(&word, &mut out)?;
            continue;
        }
        let tok = match c {
            'π' => Tok::Ident("pi".into()),
            // The e key inserts ℯ so "2ℯ+1" can never be read as scientific notation 2e+1
            'ℯ' => Tok::Ident("e".into()),
            '+' => Tok::Op('+'),
            '-' | '−' => Tok::Op('-'),
            '*' | '×' | '·' => Tok::Op('*'),
            '/' => Tok::Op('/'),
            '⁄' => Tok::Op('⁄'),
            '÷' => Tok::Op('÷'),
            '^' => Tok::Op('^'),
            '!' | '%' | '√' | '∛' | '²' | '³' => Tok::Op(c),
            '(' | '[' => Tok::LParen,
            ')' | ']' => Tok::RParen,
            ',' | ';' => Tok::Comma,
            _ => return Err(format!("Unknown symbol '{c}'")),
        };
        out.push(tok);
        i += 1;
    }
    // Long left-deep chains (1+1+1+…) recurse in eval and drawing; cap the size.
    if out.len() > MAX_TOKENS {
        return Err("Expression too long".into());
    }
    Ok(out)
}

const MAX_TOKENS: usize = 2000;

const FUNCS: &[&str] = &[
    "asinh", "acosh", "atanh", "asin", "acos", "atan", "sinh", "cosh", "tanh", "sin", "cos",
    "tan", "sqrt", "cbrt", "log2", "log", "ln", "exp", "abs", "floor", "ceil", "round", "root",
    "ncr", "npr", "fact", "gamma", "min", "max", "mod",
];
const CONSTS: &[&str] = &["pi", "ans", "phi", "tau", "e", "m"];

/// Split a run of letters like "pie" into known names (pi, e).
fn split_ident(word: &str, out: &mut Vec<Tok>) -> Result<(), String> {
    let lower = word.to_lowercase();
    let mut rest = lower.as_str();
    while !rest.is_empty() {
        let hit = FUNCS
            .iter()
            .chain(CONSTS.iter())
            .filter(|n| rest.starts_with(**n))
            .max_by_key(|n| n.len());
        match hit {
            Some(n) => {
                out.push(Tok::Ident((*n).to_string()));
                rest = &rest[n.len()..];
            }
            None => return Err(format!("Unknown name '{word}'")),
        }
    }
    Ok(())
}

const MAX_DEPTH: usize = 200;

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    /// Nesting depth, limited so a pasted "((((…" can't overflow the stack
    depth: usize,
    /// Display mode: allow placeholders and cursor tokens
    tolerant: bool,
}

fn bx(n: Node) -> Box<Node> {
    Box::new(n)
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat_op(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Op(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expr(&mut self) -> Result<Node, String> {
        self.depth += 1;
        let r = self.expr_inner();
        self.depth -= 1;
        r
    }

    fn expr_inner(&mut self) -> Result<Node, String> {
        if self.depth > MAX_DEPTH {
            return Err("Expression nested too deeply".into());
        }
        let mut v = self.term()?;
        loop {
            if self.eat_op('+') {
                v = Node::Bin(BinOp::Add, bx(v), bx(self.term()?));
            } else if self.eat_op('-') {
                v = Node::Bin(BinOp::Sub, bx(v), bx(self.term()?));
            } else {
                return Ok(v);
            }
        }
    }

    fn term(&mut self) -> Result<Node, String> {
        let mut v = self.implicit()?;
        loop {
            if self.eat_op('*') {
                v = Node::Bin(BinOp::Mul, bx(v), bx(self.implicit()?));
            } else if self.eat_op('÷') {
                v = Node::Bin(BinOp::Div, bx(v), bx(self.implicit()?));
            } else if self.eat_op('/') || self.eat_op('⁄') {
                // A bracketed denominator is exactly what's inside the brackets (this is how the
                // fraction key's "()/()" stays grouped); otherwise 1/2π = 1/(2π).
                let den = if self.peek() == Some(&Tok::LParen) { self.power()? } else { self.implicit()? };
                v = Node::Bin(BinOp::Frac, bx(v), bx(den));
            } else if self.starts_primary() {
                // Something juxtaposed after a bracketed fraction: (1)/(2)π = ½·π
                v = Node::Bin(BinOp::Implicit, bx(v), bx(self.power()?));
            } else {
                return Ok(v);
            }
        }
    }

    /// Implicit multiplication: 2π, 3(4), (1+2)(3), 2sin(30)
    fn implicit(&mut self) -> Result<Node, String> {
        let mut v = self.unary()?;
        while self.starts_primary() {
            v = Node::Bin(BinOp::Implicit, bx(v), bx(self.power()?));
        }
        Ok(v)
    }

    fn starts_primary(&self) -> bool {
        matches!(
            self.peek(),
            Some(Tok::Num(..)) | Some(Tok::Ident(_)) | Some(Tok::LParen) | Some(Tok::Op('√')) | Some(Tok::Op('∛'))
        )
    }

    fn unary(&mut self) -> Result<Node, String> {
        if self.eat_op('-') {
            self.depth += 1;
            let r = if self.depth > MAX_DEPTH { Err("Expression nested too deeply".into()) } else { self.unary() };
            self.depth -= 1;
            return Ok(Node::Neg(bx(r?)));
        }
        if self.eat_op('+') {
            return self.unary();
        }
        self.power()
    }

    fn power(&mut self) -> Result<Node, String> {
        let base = self.postfix()?;
        if self.eat_op('^') {
            self.depth += 1;
            let exp = if self.depth > MAX_DEPTH { Err("Expression nested too deeply".into()) } else { self.unary() };
            self.depth -= 1;
            return Ok(Node::Pow(bx(base), bx(exp?)));
        }
        Ok(base)
    }

    fn postfix(&mut self) -> Result<Node, String> {
        let mut v = self.primary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(c @ ('!' | '%' | '²' | '³'))) => {
                    self.pos += 1;
                    v = Node::Post(c, bx(v));
                }
                Some(Tok::Caret) if self.tolerant => {
                    self.pos += 1;
                    v = Node::Caret(bx(v), true);
                }
                _ => return Ok(v),
            }
        }
    }

    fn starts_value(&self) -> bool {
        matches!(
            self.peek(),
            Some(Tok::Num(..)) | Some(Tok::Ident(_)) | Some(Tok::LParen) | Some(Tok::Op('√')) | Some(Tok::Op('∛'))
        )
    }

    fn primary(&mut self) -> Result<Node, String> {
        if self.tolerant {
            if self.peek() == Some(&Tok::Caret) {
                self.pos += 1;
                if self.peek().is_none() || !(self.starts_value() || self.peek() == Some(&Tok::Op('-'))) {
                    return Ok(Node::Caret(bx(Node::Placeholder), false));
                }
                return Ok(Node::Caret(bx(self.unary()?), false));
            }
            if !self.starts_value() {
                return Ok(Node::Placeholder);
            }
        }
        let tok = self.peek().cloned().ok_or("Incomplete expression")?;
        self.pos += 1;
        match tok {
            Tok::Num(n, text) => Ok(Node::Num(n, text)),
            Tok::LParen => {
                let group = self.group()?;
                // The fraction key writes "(a)⁄(b)" with the fraction slash U+2044. That is one
                // fraction, so 3÷(1)⁄(2) = 3÷½ and 2^(1)⁄(2) = 2^½, as the stacked display shows.
                // A typed "/" keeps its normal meaning: (5+1)/(5-1)^2 = 6/16.
                if self.peek() == Some(&Tok::Op('⁄')) && self.toks.get(self.pos + 1) == Some(&Tok::LParen) {
                    self.pos += 2;
                    let den = self.group()?;
                    return Ok(Node::Bin(BinOp::Frac, bx(group), bx(den)));
                }
                Ok(group)
            }
            Tok::Op(c @ ('√' | '∛')) => {
                self.depth += 1;
                // √(…) covers just the brackets, so √(4)! = 2! like the √ key's box;
                // without brackets √2^2 = √4 as before.
                let r = if self.depth > MAX_DEPTH {
                    Err("Expression nested too deeply".into())
                } else if self.peek() == Some(&Tok::LParen) {
                    self.primary()
                } else {
                    self.unary_no_implicit()
                };
                self.depth -= 1;
                Ok(Node::Root(if c == '√' { 2 } else { 3 }, bx(r?)))
            }
            Tok::Ident(name) => {
                if CONSTS.contains(&name.as_str()) {
                    return Ok(Node::Const(name));
                }
                let (args, paren) = self.args(&name)?;
                Ok(Node::Func(name, args, paren))
            }
            other => Err(format!("Unexpected {}", describe(&other))),
        }
    }

    /// The inside of a bracket group whose "(" was just consumed, as a Paren node.
    fn group(&mut self) -> Result<Node, String> {
        let v = self.expr()?;
        // Allow a missing final ')' like most calculators do.
        if self.peek() == Some(&Tok::RParen) {
            self.pos += 1;
        } else if self.peek().is_some() {
            return Err("Missing ')'".into());
        }
        Ok(Node::Paren(bx(v)))
    }

    /// Operand for prefix roots: √9, √(2+2), √2^2 = √4.
    fn unary_no_implicit(&mut self) -> Result<Node, String> {
        if self.eat_op('-') {
            return Ok(Node::Neg(bx(self.unary_no_implicit()?)));
        }
        self.power()
    }

    /// Argument written without brackets: "sin 2π" = sin(2π), "sin -30" = sin(-30); stops at the
    /// next function name, so "sin30cos30" stays sin(30)·cos(30).
    fn bare_arg(&mut self) -> Result<Node, String> {
        let mut v = if self.eat_op('-') { Node::Neg(bx(self.power()?)) } else { self.power()? };
        loop {
            let next_is_value = match self.peek() {
                Some(Tok::Num(..)) | Some(Tok::LParen) | Some(Tok::Op('√')) | Some(Tok::Op('∛')) => true,
                Some(Tok::Ident(n)) => CONSTS.contains(&n.as_str()),
                _ => false,
            };
            if !next_is_value {
                return Ok(v);
            }
            v = Node::Bin(BinOp::Implicit, bx(v), bx(self.power()?));
        }
    }

    fn args(&mut self, name: &str) -> Result<(Vec<Node>, bool), String> {
        if self.peek() != Some(&Tok::LParen) {
            // Allow "sin 30" / "ln2" style: single operand without parentheses.
            if self.peek().is_none() {
                if self.tolerant {
                    return Ok((vec![Node::Placeholder], false));
                }
                return Err(format!("{name} needs an argument"));
            }
            return Ok((vec![self.bare_arg()?], false));
        }
        self.pos += 1;
        let mut args = Vec::new();
        if self.peek() == Some(&Tok::RParen) {
            self.pos += 1;
            return Ok((args, true));
        }
        loop {
            args.push(self.expr()?);
            match self.peek() {
                Some(Tok::Comma) => self.pos += 1,
                Some(Tok::RParen) => {
                    self.pos += 1;
                    return Ok((args, true));
                }
                None => return Ok((args, true)), // auto-close
                Some(t) => return Err(format!("Unexpected {}", describe(t))),
            }
        }
    }
}

fn pow(base: f64, exp: f64) -> Result<f64, String> {
    if base == 0.0 && exp < 0.0 {
        return Err("Division by zero".into());
    }
    if base == 0.0 && exp == 0.0 {
        return Err("0^0 is undefined".into());
    }
    if base < 0.0 && exp.fract() != 0.0 {
        // Real roots of negatives when the exponent is p/q with q odd:
        // (-8)^(1/3) = -2, (-8)^(2/3) = 4, (-32)^(3/5) = -8
        if let Some((p, q)) = small_fraction(exp) {
            if q % 2 == 1 {
                let mag = (-base).powf(exp);
                return Ok(if p % 2 != 0 { -mag } else { mag });
            }
        }
        return Err("Complex result".into());
    }
    Ok(base.powf(exp))
}

/// p/q with q ≤ 999 that matches x to ~12 significant digits (continued fractions).
fn small_fraction(x: f64) -> Option<(i64, i64)> {
    let tol = 1e-12 * x.abs(); // relative, so a tiny exponent is never mistaken for 0
    let (mut h0, mut h1, mut k0, mut k1) = (0i64, 1i64, 1i64, 0i64);
    let mut r = x;
    for _ in 0..32 {
        let a = r.floor();
        if a.abs() > 1e9 {
            return None;
        }
        let a = a as i64;
        let (h2, k2) = (a * h1 + h0, a * k1 + k0);
        if k2 > 999 {
            return None;
        }
        (h0, h1, k0, k1) = (h1, h2, k1, k2);
        if (h2 as f64 / k2 as f64 - x).abs() <= tol {
            return Some((h2, k2));
        }
        let f = r - a as f64;
        if f < 1e-15 {
            return None;
        }
        r = 1.0 / f;
    }
    None
}

fn factorial(n: f64) -> Result<f64, String> {
    let n = near_int(n);
    if n < 0.0 && n.fract() == 0.0 {
        return Err("Factorial of negative integer".into());
    }
    if n.fract() == 0.0 {
        if n > 170.0 {
            return Err("Overflow".into());
        }
        let mut r = 1.0;
        for i in 2..=(n as u32) {
            r *= i as f64;
        }
        return Ok(r);
    }
    Ok(gamma(n + 1.0))
}

/// Lanczos approximation of the gamma function.
fn gamma(x: f64) -> f64 {
    if x < 0.5 {
        return PI / ((PI * x).sin() * gamma(1.0 - x));
    }
    const G: f64 = 7.0;
    const C: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    let x = x - 1.0;
    let mut a = C[0];
    let t = x + G + 0.5;
    for (i, c) in C.iter().enumerate().skip(1) {
        a += c / (x + i as f64);
    }
    // Split t^(x+½) so it doesn't overflow before exp(-t) scales it down (e.g. 170.5!)
    let half = t.powf((x + 0.5) / 2.0);
    (2.0 * PI).sqrt() * half * ((-t).exp() * half) * a
}


fn from_rad(x: f64, m: AngleMode) -> f64 {
    match m {
        AngleMode::Deg => x.to_degrees(),
        AngleMode::Rad => x,
    }
}

/// Exact results for degree inputs that are multiples of 30/45, which floats get slightly wrong.
fn trig_deg_exact(name: &str, deg: f64) -> Option<Result<f64, String>> {
    let d = deg.rem_euclid(360.0);
    if d.fract() != 0.0 {
        return None;
    }
    let d = d as i64;
    let h = 0.5;
    let r2 = std::f64::consts::FRAC_1_SQRT_2;
    let r3 = 3f64.sqrt() / 2.0;
    let (s, c) = match d {
        0 => (0.0, 1.0),
        30 => (h, r3),
        45 => (r2, r2),
        60 => (r3, h),
        90 => (1.0, 0.0),
        120 => (r3, -h),
        135 => (r2, -r2),
        150 => (h, -r3),
        180 => (0.0, -1.0),
        210 => (-h, -r3),
        225 => (-r2, -r2),
        240 => (-r3, -h),
        270 => (-1.0, 0.0),
        300 => (-r3, h),
        315 => (-r2, r2),
        330 => (-h, r3),
        _ => return None,
    };
    Some(match name {
        "sin" => Ok(s),
        "cos" => Ok(c),
        "tan" => {
            if c == 0.0 {
                Err("tan undefined here".into())
            } else {
                Ok(s / c)
            }
        }
        _ => return None,
    })
}

fn call(name: &str, a: &[f64], m: AngleMode) -> Result<f64, String> {
    let want = |n: usize| -> Result<(), String> {
        if a.len() == n {
            Ok(())
        } else {
            Err(format!("{name} takes {n} argument{}", if n == 1 { "" } else { "s" }))
        }
    };
    let x = a.first().copied().unwrap_or(f64::NAN);
    let domain = |ok: bool, msg: &str| if ok { Ok(()) } else { Err(msg.to_string()) };
    match name {
        "sin" | "cos" | "tan" => {
            want(1)?;
            if m == AngleMode::Deg {
                if let Some(r) = trig_deg_exact(name, x) {
                    return r;
                }
            }
            // Reduce degrees exactly (fmod is exact) before converting, so large angles stay accurate.
            let r = match m {
                AngleMode::Deg => {
                    let d = x.rem_euclid(360.0);
                    // A tiny negative angle rounds up to exactly 360; keep it as itself
                    (if d >= 360.0 { x } else { d }).to_radians()
                }
                AngleMode::Rad => x,
            };
            // Values this close to 0 at a non-tiny angle are rounding noise at a multiple of π/2.
            // The bound follows the rounding error of r itself (sin(30π) is noise, sin(1E15) is not
            // noise because no multiple of π is representable that precisely up there).
            let noise = |v: f64| (1.0..=1e10).contains(&r.abs()) && v.abs() <= 4.0 * f64::EPSILON * r.abs();
            let v = match name {
                "sin" => r.sin(),
                "cos" => r.cos(),
                _ => {
                    if noise(r.cos()) {
                        return Err("tan undefined here".into());
                    }
                    r.tan()
                }
            };
            Ok(if noise(v) { 0.0 } else { v })
        }
        "asin" | "acos" => {
            want(1)?;
            // 1.0000000000000002 from rounding (e.g. sin(45)×√2) counts as 1
            let x = if x.abs() > 1.0 && x.abs() - 1.0 <= 4.0 * f64::EPSILON { x.signum() } else { x };
            domain((-1.0..=1.0).contains(&x), "Input must be between -1 and 1")?;
            Ok(from_rad(if name == "asin" { x.asin() } else { x.acos() }, m))
        }
        "atan" => {
            want(1)?;
            Ok(from_rad(x.atan(), m))
        }
        "sinh" => { want(1)?; Ok(x.sinh()) }
        "cosh" => { want(1)?; Ok(x.cosh()) }
        "tanh" => { want(1)?; Ok(x.tanh()) }
        "asinh" => { want(1)?; Ok(x.asinh()) }
        "acosh" => {
            want(1)?;
            let x = if x < 1.0 && 1.0 - x <= 4.0 * f64::EPSILON { 1.0 } else { x };
            domain(x >= 1.0, "acosh needs x ≥ 1")?;
            Ok(x.acosh())
        }
        "atanh" => {
            want(1)?;
            domain(x > -1.0 && x < 1.0, "atanh needs -1 < x < 1")?;
            Ok(x.atanh())
        }
        "sqrt" => {
            want(1)?;
            domain(x >= 0.0, "√ of negative number")?;
            Ok(x.sqrt())
        }
        "cbrt" => { want(1)?; Ok(x.cbrt()) }
        "root" => {
            // root(n, x) = n-th root of x (index first, like the ⁿ√x key)
            want(2)?;
            let (n, x) = (a[0], a[1]);
            domain(n != 0.0, "0th root is undefined")?;
            pow(x, 1.0 / n)
        }
        "ln" => {
            want(1)?;
            domain(x > 0.0, "log needs a positive number")?;
            Ok(x.ln())
        }
        "log" => {
            // log(x) = base 10; log(b, x) = log base b of x (base first, like logₐb)
            match a.len() {
                1 => {
                    domain(x > 0.0, "log needs a positive number")?;
                    Ok(x.log10())
                }
                2 => {
                    let (b, x) = (a[0], a[1]);
                    domain(x > 0.0, "log needs a positive number")?;
                    domain(b > 0.0 && b != 1.0, "Invalid log base")?;
                    Ok(x.ln() / b.ln())
                }
                _ => Err("log takes 1 or 2 arguments".into()),
            }
        }
        "log2" => {
            want(1)?;
            domain(x > 0.0, "log needs a positive number")?;
            Ok(x.log2())
        }
        "exp" => { want(1)?; Ok(x.exp()) }
        "abs" => { want(1)?; Ok(x.abs()) }
        "floor" => { want(1)?; Ok(near_int(x).floor()) }
        "ceil" => { want(1)?; Ok(near_int(x).ceil()) }
        "round" => { want(1)?; Ok(near_int(x).round()) }
        "fact" => { want(1)?; factorial(x) }
        "gamma" => {
            want(1)?;
            let n = near_int(x);
            domain(!(n <= 0.0 && n.fract() == 0.0), "gamma is undefined at 0 and negative integers")?;
            Ok(gamma(x))
        }
        "ncr" | "npr" => {
            want(2)?;
            let (n, r) = (near_int(x), near_int(a[1]));
            domain(
                n.fract() == 0.0 && r.fract() == 0.0 && n >= 0.0 && r >= 0.0 && r <= n,
                "Needs whole numbers with 0 ≤ r ≤ n",
            )?;
            let k = if name == "ncr" { r.min(n - r) } else { r };
            // Bound the loop: nPr ≥ r! overflows past r = 170, and nCr ≥ 2^k overflows past k = 1030.
            if (name == "npr" && k > 170.0) || k > 1030.0 {
                return Err("Overflow".into());
            }
            let mut v = 1.0;
            for i in 0..(k as u64) {
                v *= (n - i as f64) / if name == "ncr" { (i + 1) as f64 } else { 1.0 };
            }
            Ok(v.round())
        }
        "min" | "max" => {
            if a.is_empty() {
                return Err(format!("{name} needs arguments"));
            }
            let it = a.iter().copied();
            Ok(if name == "min" { it.fold(f64::INFINITY, f64::min) } else { it.fold(f64::NEG_INFINITY, f64::max) })
        }
        "mod" => {
            want(2)?;
            let b = a[1];
            domain(b != 0.0, "Division by zero")?;
            // Floored modulo: the result takes the divisor's sign (mod(-7,3) = 2, mod(7,-3) = -2)
            let q = near_int(x / b).floor();
            Ok(cancel(x - b * q, x, b * q))
        }
        _ => Err(format!("Unknown function '{name}'")),
    }
}

/// Format a result for display: exactly 12 significant digits (correctly rounded), switching to
/// scientific notation below 1E-4 or from 1E12 up, so no digit beyond f64 precision is shown.
pub fn format_number(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    // Round to 12 significant digits first; the exponent then reflects any carry (9.99…95 -> 10).
    let sci = format!("{:.11e}", v);
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..12).contains(&exp) {
        return format!("{}E{}", trim_zeros(mant), exp);
    }
    let decimals = (11 - exp) as usize;
    trim_zeros(&format!("{:.*}", decimals, v))
}

fn trim_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(s: &str) -> f64 {
        evaluate(s, &Context { angle: AngleMode::Deg, ans: 7.0, mem: 0.0 }).unwrap()
    }
    fn evr(s: &str) -> f64 {
        evaluate(s, &Context { angle: AngleMode::Rad, ans: 0.0, mem: 0.0 }).unwrap()
    }
    fn err_r(s: &str) -> bool {
        evaluate(s, &Context { angle: AngleMode::Rad, ans: 0.0, mem: 0.0 }).is_err()
    }
    fn err(s: &str) -> bool {
        evaluate(s, &Context { angle: AngleMode::Deg, ans: 0.0, mem: 0.0 }).is_err()
    }
    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9 * b.abs().max(1.0)
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(ev("1+2*3"), 7.0);
        assert_eq!(ev("(1+2)*3"), 9.0);
        assert_eq!(ev("10/4"), 2.5);
        assert_eq!(ev("2^3^2"), 512.0);
        assert_eq!(ev("-2^2"), -4.0);
        assert_eq!(ev("2^-1"), 0.5);
        assert_eq!(ev("8−3×2÷4"), 6.5);
        assert_eq!(format_number(ev("0.1+0.2")), "0.3");
    }

    #[test]
    fn implicit_multiplication_and_constants() {
        assert!(close(ev("2π"), 2.0 * PI));
        assert_eq!(ev("3(4)"), 12.0);
        assert_eq!(ev("(1+2)(3+4)"), 21.0);
        assert!(close(ev("2e"), 2.0 * E));
        assert_eq!(ev("2sin(30)"), 1.0);
        assert_eq!(ev("ans*2"), 14.0);
        assert_eq!(ev("Ans"), 7.0);
    }

    #[test]
    fn scientific_notation() {
        assert_eq!(ev("1e3"), 1000.0);
        assert_eq!(ev("2.5E-2"), 0.025);
        assert!(err("2E"));
        assert!(err("2E-"));
        assert!(close(ev("2e"), 2.0 * E));
        assert!(parse_display("2E").is_ok());
    }

    #[test]
    fn implicit_binds_tighter_like_casio() {
        assert!(close(ev("1÷2π"), 1.0 / (2.0 * PI)));
        assert!(close(ev("1/2π"), 1.0 / (2.0 * PI)));
        assert_eq!(ev("6÷2(1+2)"), 1.0);
        assert!(close(ev("(1)/(2)π"), PI / 2.0));
        assert!(close(ev("2π/3"), 2.0 * PI / 3.0));
        assert_eq!(ev("2×3(4)"), 24.0);
        assert_eq!(ev("12/3×2"), 8.0);
        assert_eq!(ev("12÷3÷2"), 2.0);
        assert_eq!(ev("-2(3)"), -6.0);
        assert!(close(ev("1/2sin(30)"), 1.0));
    }

    #[test]
    fn trig() {
        assert_eq!(ev("sin(30)"), 0.5);
        assert_eq!(ev("cos(90)"), 0.0);
        assert_eq!(ev("sin(180)"), 0.0);
        assert_eq!(ev("tan(45)"), 1.0);
        assert!(err("tan(90)"));
        assert!(close(ev("asin(1)"), 90.0));
        assert!(close(evr("sin(pi/2)"), 1.0));
        assert_eq!(evr("cos(pi)"), -1.0);
        assert!(close(ev("sin 30"), 0.5));
        assert_eq!(evr("sin(pi)"), 0.0);
        assert_eq!(evr("sin(1E-20)"), 1e-20);
        assert_eq!(ev("sin(810000000)"), 0.0);
        assert!(close(ev("sin(59700000000)"), (59700000000f64 % 360.0).to_radians().sin()));
        assert_eq!(ev("log2(8)"), 3.0);
        assert_eq!(ev("sin30"), 0.5);
    }

    #[test]
    fn functions() {
        assert_eq!(ev("sqrt(16)"), 4.0);
        assert_eq!(ev("√9"), 3.0);
        assert_eq!(ev("√(9+16)"), 5.0);
        assert_eq!(ev("2√9"), 6.0);
        assert_eq!(ev("∛27"), 3.0);
        assert_eq!(ev("log(1000)"), 3.0);
        assert_eq!(ev("log(2,8)"), 3.0);
        assert!(close(ev("ln(e^2)"), 2.0));
        assert_eq!(ev("5!"), 120.0);
        assert!(close(ev("0.5!"), PI.sqrt() / 2.0));
        assert_eq!(ev("ncr(5,2)"), 10.0);
        assert_eq!(ev("npr(5,2)"), 20.0);
        assert_eq!(ev("50%"), 0.5);
        assert_eq!(ev("root(5,32)"), 2.0);
        assert_eq!(ev("(-8)^(1/3)"), -2.0);
        assert!(close(ev("(-8)^(2/3)"), 4.0));
        assert!(close(ev("(-32)^(3/5)"), -8.0));
        assert!(err("(-2)^(1/2)"));
        assert!(err("(-3)^(0.00000001)"));
        assert!(err("(-0.5)^(1E-16)"));
        assert_eq!(ev("3²"), 9.0);
        assert_eq!(ev("2²^(-1)"), 0.25);
        assert_eq!(ev("-3²"), -9.0);
        assert_eq!(ev("2³!"), 40320.0);
        assert_eq!(ev("abs(-3)"), 3.0);
        assert_eq!(ev("floor(0.7*10+0.1*10)"), 8.0);
        assert_eq!(ev("floor(7.5)"), 7.0);
        assert_eq!(ev("ceil(1E-100)"), 1.0);
        assert_eq!(ev("floor(-1E-100)"), -1.0);
        assert_eq!(ev("ncr(0.1*30,2)"), 3.0);
        assert_eq!(ev("(0.1*30)!"), 6.0);
    }

    #[test]
    fn errors() {
        assert!(err("1/0"));
        assert!(err("sqrt(-1)"));
        assert!(err("ln(0)"));
        assert!(err("2+"));
        assert!(err("foo(2)"));
        assert!(err("(-1)^0.5"));
        assert!(err("171!"));
        assert!(err("1/(10^400)"));
        assert!(err("atan(10^400)"));
        assert!(err("(10^200)^2-1"));
        assert!(err("ncr(10^15, 5*10^14)"));
        assert!(err("npr(10^6, 1000)"));
        assert!(err(&"(".repeat(100_000)));
        assert!(err(&format!("{}5", "-".repeat(100_000))));
        assert!(err(&format!("2{}", "^2".repeat(100_000))));
        assert!(err(&"√".repeat(100_000)));
        assert!(parse_display(&"(".repeat(100_000)).is_err());
        assert!(err(&format!("{}1", "1+".repeat(100_000))));
        assert_eq!(ev(&format!("{}1", "1+".repeat(500))), 501.0);
    }

    #[test]
    fn auto_close_parens() {
        assert_eq!(ev("(1+2"), 3.0);
        assert_eq!(ev("sin(30"), 0.5);
    }

    #[test]
    fn display_parse() {
        let c = CARET;
        for src in [
            format!("1/2{c}"),
            format!("1/{c}"),
            format!("{c}"),
            format!("√({c}"),
            format!("2^{c}"),
            format!("sin({c}30)"),
            format!("{c}-3"),
            format!("1{c}2"),
            format!("/{c}"),
            format!("log(8,{c}"),
            format!("sin"),
            format!("2+{c}+3"),
        ] {
            assert!(parse_display(&src).is_ok(), "{src:?}");
        }
        assert!(parse(&format!("1/2")).is_ok());
        assert!(parse("1/").is_err());
    }

    #[test]
    fn review_round_two() {
        // ℯ key can't become scientific notation; typed 2e+1 still can
        assert!(close(ev("2ℯ+1"), 2.0 * E + 1.0));
        assert!(close(ev("2ℯ3"), 6.0 * E));
        assert_eq!(ev("2e+1"), 20.0);
        // memory symbol at full precision
        let c = Context { angle: AngleMode::Deg, ans: 0.0, mem: 1.0 / 3.0 };
        assert_eq!(evaluate("M×3", &c).unwrap(), 1.0);
        assert_eq!(evaluate("3M", &c).unwrap(), 1.0);
        // cancellation noise
        assert_eq!(ev("0.1+0.2-0.3"), 0.0);
        assert_eq!(ev("1.1×1.1-1.21"), 0.0);
        assert_eq!(ev("(√2)^2-2"), 0.0);
        assert_eq!(ev("sin(45)^2-0.5"), 0.0);
        assert_eq!(evr("sin(π/6)-0.5"), 0.0);
        assert_eq!(ev("1-1E-16"), 1.0 - 1e-16); // genuine tiny difference... is below precision anyway
        assert!(close(ev("1E-20-3E-20") * 1e20, -2.0)); // genuine tiny results are kept
        // domains at the edge
        assert!(close(ev("asin(sin(45)×√2)"), 90.0));
        assert_eq!(ev("√(0.3-0.1-0.2)"), 0.0);
        assert!(err("1/(0.3-0.1-0.2)"));
        // fraction template is atomic after ÷ ^ /
        assert_eq!(ev("3÷(1)⁄(2)"), 6.0);
        assert!(close(ev("2^(1)⁄(2)"), 2f64.sqrt()));
        assert_eq!(ev("1/(1)⁄(4)"), 4.0);
        assert_eq!(ev("(1)⁄(2)+(1)⁄(3)×6"), 2.5);
        // …while a typed "/" keeps its ordinary meaning
        assert_eq!(ev("(5+1)/(5-1)^2"), 0.375);
        assert_eq!(ev("√(9)/(4)"), 0.75);
        assert_eq!(ev("10^(3)/(5)"), 200.0);
        assert_eq!(ev("(1)/(2)/(4)"), 0.125);
        assert_eq!(ev("(8)/(2)/(2)"), 2.0);
        assert_eq!(ev("3÷(1)/(2)"), 1.5);
        // postfix after √( )
        assert_eq!(ev("√(4)!"), 2.0);
        assert!(close(ev("√(16)%"), 0.04));
        assert!(close(ev("∛(8)!"), 2.0));
        assert_eq!(ev("√2^2"), 2.0f64.sqrt().powi(0) * 2.0);
        // functions without brackets
        assert_eq!(evr("sin 2π"), 0.0);
        assert!(close(ev("sin -30"), -0.5));
        assert!(close(ev("sin30cos60"), 0.25));
        // gamma
        assert!(err("gamma(-1)"));
        assert!(err("gamma(0)"));
        assert!(close(ev("170.5!"), 9.483367566824795e307));
        // trig edges
        assert!(close(evr("sin(1E15)"), 0.8582727931702359));
        assert_eq!(evr("sin(30π)"), 0.0);
        assert_eq!(evr("cos(24.5π)"), 0.0);
        assert!(err_r("tan(40π+π/2)"));
        assert!(close(ev("sin(-1E-14)"), -1.7453292519943295e-16));
        // mod and 0^0
        assert_eq!(ev("mod(-7,3)"), 2.0);
        assert_eq!(ev("mod(7,-3)"), -2.0);
        assert_eq!(ev("mod(-7,-3)"), -1.0);
        assert_eq!(ev("mod(5.5,2)"), 1.5);
        assert!(err("0^0"));
    }

    #[test]
    fn formatting() {
        assert_eq!(format_number(1.0 / 3.0), "0.333333333333");
        assert_eq!(format_number(1e20), "1E20");
        assert_eq!(format_number(-2.5), "-2.5");
        assert_eq!(format_number(1234567.0), "1234567");
        assert_eq!(format_number(0.30000000000000004), "0.3");
        assert_eq!(format_number(ev("7599886902274.996")), "7.59988690227E12");
        assert_eq!(format_number(1.5e-12), "1.5E-12");
        assert_eq!(format_number(1.4192441255598065e-07), "1.41924412556E-7");
        assert_eq!(format_number(4.7722513921431874e-05), "4.77225139214E-5");
        assert_eq!(format_number(0.000123456789012345), "0.000123456789012");
        assert_eq!(format_number(-409128120962535.94), "-4.09128120963E14");
        assert_eq!(format_number(123456789012.345), "123456789012");
        assert_eq!(format_number(9.9999999999995), "10");
        assert_eq!(format_number(999999999999.5), "1E12");
        assert_eq!(format_number(355687428096000.0), "3.55687428096E14");
    }
}
