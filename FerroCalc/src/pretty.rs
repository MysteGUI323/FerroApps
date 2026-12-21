//! Textbook ("natural") rendering of expression trees: stacked fractions, radicals with
//! an overbar, raised exponents and parentheses that grow with their contents.
//!
//! Every box is measured around a horizontal math axis: `up` is the height above it and
//! `down` the depth below it. Fraction bars sit on the axis.

use crate::engine::{BinOp, Node};
use eframe::egui::{Color32, FontId, Galley, Painter, Pos2, Shape, Stroke, Vec2};
use std::sync::Arc;

const SCRIPT: f32 = 0.62;

enum Item {
    Text(Vec2, Arc<Galley>),
    Line(Vec<Vec2>, f32),
}

pub struct MathBox {
    pub w: f32,
    pub up: f32,
    pub down: f32,
    items: Vec<Item>,
}

impl MathBox {
    fn empty(w: f32) -> Self {
        Self { w, up: 0.0, down: 0.0, items: Vec::new() }
    }

    fn place(&mut self, child: MathBox, dx: f32, dy: f32) {
        let d = Vec2::new(dx, dy);
        for it in child.items {
            self.items.push(match it {
                Item::Text(p, g) => Item::Text(p + d, g),
                Item::Line(pts, w) => Item::Line(pts.into_iter().map(|p| p + d).collect(), w),
            });
        }
    }

    pub fn height(&self) -> f32 {
        self.up + self.down
    }

    /// Paint with the box's left edge and math axis at `origin`.
    pub fn paint(&self, painter: &Painter, origin: Pos2, color: Color32) {
        for it in &self.items {
            match it {
                Item::Text(p, g) => painter.galley(origin + *p, g.clone(), color),
                Item::Line(pts, w) => {
                    painter.add(Shape::line(
                        pts.iter().map(|p| origin + *p).collect(),
                        Stroke::new(*w, color),
                    ));
                }
            }
        }
    }
}

pub struct Typesetter<'a> {
    pub painter: &'a Painter,
    pub color: Color32,
    /// Draw the cursor (it blinks, so this is off half the time)
    pub caret: bool,
}

/// Render at `size`, shrinking until the box fits (or reaches a minimum size).
pub fn fit(make: impl Fn(f32) -> MathBox, size: f32, max_w: f32, max_h: f32) -> MathBox {
    let mut s = size;
    loop {
        let b = make(s);
        if (b.w <= max_w && b.height() <= max_h) || s <= 12.0 {
            return b;
        }
        s -= 1.5;
    }
}

fn strip(n: &Node) -> &Node {
    match n {
        Node::Paren(inner) => inner,
        other => other,
    }
}

fn stroke(size: f32) -> f32 {
    (size / 13.0).max(1.4)
}

impl Typesetter<'_> {
    pub fn text(&self, s: &str, size: f32) -> MathBox {
        let g = self.painter.layout_no_wrap(s.to_string(), FontId::monospace(size), self.color);
        let sz = g.size();
        MathBox {
            w: sz.x,
            up: sz.y * 0.5,
            down: sz.y * 0.5,
            items: vec![Item::Text(Vec2::new(0.0, -sz.y * 0.5), g)],
        }
    }

    fn hcat(&self, parts: Vec<MathBox>) -> MathBox {
        let mut out = MathBox::empty(0.0);
        for p in parts {
            out.up = out.up.max(p.up);
            out.down = out.down.max(p.down);
            let x = out.w;
            out.w += p.w;
            out.place(p, x, 0.0);
        }
        out
    }

    fn frac(&self, num: MathBox, den: MathBox, size: f32) -> MathBox {
        let pad = size * 0.12;
        let gap = size * 0.14;
        let lw = num.w.max(den.w) + 2.0 * pad;
        let mut out = MathBox::empty(lw + 4.0);
        out.up = gap + num.down + num.up;
        out.down = gap + den.up + den.down;
        out.items.push(Item::Line(vec![Vec2::new(2.0, 0.0), Vec2::new(2.0 + lw, 0.0)], stroke(size)));
        let (nw, nd) = (num.w, num.down);
        let (dw, du) = (den.w, den.up);
        out.place(num, 2.0 + (lw - nw) / 2.0, -(gap + nd));
        out.place(den, 2.0 + (lw - dw) / 2.0, gap + du);
        out
    }

    fn sup(&self, base: MathBox, exp: MathBox) -> MathBox {
        let dy = -(base.up * 0.45) - exp.down;
        let mut out = MathBox::empty(base.w + exp.w + 1.0);
        out.up = base.up.max(-dy + exp.up);
        out.down = base.down.max(dy + exp.down);
        let bw = base.w;
        out.place(base, 0.0, 0.0);
        out.place(exp, bw + 1.0, dy);
        out
    }

    fn sub(&self, base: MathBox, idx: MathBox) -> MathBox {
        let dy = base.down * 0.45 + idx.up;
        let mut out = MathBox::empty(base.w + idx.w + 1.0);
        out.up = base.up.max(idx.up - dy);
        out.down = base.down.max(dy + idx.down);
        let bw = base.w;
        out.place(base, 0.0, 0.0);
        out.place(idx, bw + 1.0, dy);
        out
    }

    fn radical(&self, content: MathBox, index: Option<MathBox>, size: f32) -> MathBox {
        let sw = size * 0.55;
        let st = stroke(size);
        let top = -(content.up + 2.0 + st);
        let bot = content.down;
        let lerp = |t: f32| top + (bot - top) * t;
        let lead = index.as_ref().map_or(0.0, |i| (i.w - sw * 0.45).max(0.0));
        let mut out = MathBox::empty(lead + sw + 3.0 + content.w + 2.0);
        out.up = -top + st;
        out.down = bot + 1.0;
        out.items.push(Item::Line(
            vec![
                Vec2::new(lead, lerp(0.62)),
                Vec2::new(lead + sw * 0.28, lerp(0.54)),
                Vec2::new(lead + sw * 0.6, bot),
                Vec2::new(lead + sw, top),
                Vec2::new(out.w, top),
            ],
            st,
        ));
        if let Some(i) = index {
            let dy = lerp(0.54) - 2.0 - i.down;
            out.up = out.up.max(-dy + i.up);
            let iw = i.w;
            out.place(i, lead + sw * 0.45 - iw, dy);
        }
        out.place(content, lead + sw + 3.0, 0.0);
        out
    }

    fn paren(&self, content: MathBox, size: f32) -> MathBox {
        let min_half = size * 0.6;
        let top = -content.up.max(min_half) - 1.0;
        let bot = content.down.max(min_half) + 1.0;
        let pw = size * 0.36;
        let curve = |right: bool, x0: f32| -> Vec<Vec2> {
            (0..=12)
                .map(|k| {
                    let t = k as f32 / 12.0;
                    let bulge = pw * (0.2 + 0.6 * (2.0 * t - 1.0).powi(2));
                    let x = if right { x0 + pw - bulge } else { x0 + bulge };
                    Vec2::new(x, top + (bot - top) * t)
                })
                .collect()
        };
        let mut out = MathBox::empty(pw * 2.0 + content.w + 2.0);
        out.up = -top;
        out.down = bot;
        let st = stroke(size);
        out.items.push(Item::Line(curve(false, 0.0), st));
        out.items.push(Item::Line(curve(true, pw + content.w + 2.0), st));
        out.place(content, pw + 1.0, 0.0);
        out
    }

    fn bars(&self, content: MathBox, size: f32) -> MathBox {
        let top = -content.up - 1.0;
        let bot = content.down + 1.0;
        let pad = size * 0.2;
        let mut out = MathBox::empty(content.w + 2.0 * pad + 2.0);
        out.up = -top;
        out.down = bot;
        let st = stroke(size);
        out.items.push(Item::Line(vec![Vec2::new(1.0, top), Vec2::new(1.0, bot)], st));
        out.items.push(Item::Line(vec![Vec2::new(out.w - 1.0, top), Vec2::new(out.w - 1.0, bot)], st));
        out.place(content, pad + 1.0, 0.0);
        out
    }

    fn number(&self, src: &str, size: f32) -> MathBox {
        if let Some(pos) = src.find(['e', 'E']) {
            let (mant, exp) = (&src[..pos], &src[pos + 1..]);
            let exp = exp.trim_start_matches('+');
            let small = size * SCRIPT;
            // Exponent still being typed: show an empty box (after any minus sign)
            let exp_box = match exp {
                "" => self.placeholder(small),
                "-" => self.hcat(vec![self.text("-", small), self.placeholder(small)]),
                e => self.text(e, small),
            };
            let ten = self.sup(self.text("×10", size), exp_box);
            if mant.is_empty() {
                return ten;
            }
            return self.hcat(vec![self.text(mant, size), ten]);
        }
        self.text(src, size)
    }

    fn func_name(&self, name: &str, size: f32) -> MathBox {
        if let Some(base) = name.strip_prefix('a').filter(|b| b.starts_with(['s', 'c', 't'])) {
            return self.sup(self.text(base, size), self.text("-1", size * SCRIPT));
        }
        let shown = match name {
            "ncr" => "nCr",
            "npr" => "nPr",
            other => other,
        };
        self.text(shown, size)
    }

    fn args(&self, args: &[Node], size: f32) -> MathBox {
        let mut parts = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                parts.push(self.text(",", size));
            }
            parts.push(self.render(a, size));
        }
        self.hcat(parts)
    }

    fn placeholder(&self, size: f32) -> MathBox {
        let (w, h) = (size * 0.5, size * 0.72);
        let mut out = MathBox::empty(w + 4.0);
        out.up = h * 0.5 + 1.0;
        out.down = h * 0.5 + 1.0;
        let (l, r, t, b) = (2.0, 2.0 + w, -h * 0.5, h * 0.5);
        out.items.push(Item::Line(
            vec![Vec2::new(l, t), Vec2::new(r, t), Vec2::new(r, b), Vec2::new(l, b), Vec2::new(l, t)],
            1.0,
        ));
        out
    }

    fn with_caret(&self, mut b: MathBox, after: bool, size: f32) -> MathBox {
        if self.caret {
            let half = size * 0.58;
            let x = if after { b.w } else { 0.0 };
            let (t, d) = (-b.up.max(half), b.down.max(half));
            b.items.push(Item::Line(vec![Vec2::new(x, t), Vec2::new(x, d)], (size / 11.0).max(1.8)));
        }
        b
    }

    /// Plain one-line text with a cursor, used when the input can't be drawn as math.
    pub fn linear(&self, before: &str, after: &str, size: f32) -> MathBox {
        let a = self.text(before, size);
        let a = self.with_caret(a, true, size);
        self.hcat(vec![a, self.text(after, size)])
    }

    /// Base of a power: a fraction gets brackets, so (½)² never looks like 1/2².
    fn base(&self, node: &Node, size: f32) -> MathBox {
        match node {
            Node::Bin(BinOp::Frac, ..) => self.paren(self.render(node, size), size),
            _ => self.render(node, size),
        }
    }

    pub fn render(&self, node: &Node, size: f32) -> MathBox {
        let small = size * SCRIPT;
        match node {
            Node::Placeholder => self.placeholder(size),
            Node::Label(t) => self.text(t, size),
            Node::Caret(inner, after) => {
                let b = self.render(inner, size);
                self.with_caret(b, *after, size)
            }
            Node::Num(_, src) => self.number(src, size),
            Node::Const(c) => self.text(
                match c.as_str() {
                    "pi" => "π",
                    "ans" => "Ans",
                    "m" => "M",
                    "phi" => "φ",
                    "tau" => "τ",
                    other => other,
                },
                size,
            ),
            Node::Neg(x) => self.hcat(vec![self.text("-", size), self.render(x, size)]),
            Node::Paren(x) => self.paren(self.render(x, size), size),
            Node::Bin(op, a, b) => {
                let sym = match op {
                    BinOp::Frac => {
                        return self.frac(self.render(strip(a), size), self.render(strip(b), size), size)
                    }
                    BinOp::Implicit => {
                        return self.hcat(vec![self.render(a, size), MathBox::empty(1.5), self.render(b, size)])
                    }
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "×",
                    BinOp::Div => "÷",
                };
                self.hcat(vec![self.render(a, size), self.text(sym, size), self.render(b, size)])
            }
            Node::Pow(b, e) => self.sup(self.base(b, size), self.render(strip(e), small)),
            Node::Post(c, x) => match c {
                '²' => self.sup(self.base(x, size), self.text("2", small)),
                '³' => self.sup(self.base(x, size), self.text("3", small)),
                c => self.hcat(vec![self.render(x, size), self.text(&c.to_string(), size)]),
            },
            Node::Root(k, x) => {
                let idx = (*k == 3).then(|| self.text("3", small * 0.9));
                self.radical(self.render(strip(x), size), idx, size)
            }
            Node::Func(name, args, paren) => {
                let one = args.len() == 1;
                match name.as_str() {
                    "sqrt" if one => return self.radical(self.render(strip(&args[0]), size), None, size),
                    "cbrt" if one => {
                        return self.radical(self.render(strip(&args[0]), size), Some(self.text("3", small * 0.9)), size)
                    }
                    "root" if args.len() == 2 => {
                        // root(n, x): index first
                        return self.radical(
                            self.render(strip(&args[1]), size),
                            Some(self.render(strip(&args[0]), small * 0.9)),
                            size,
                        )
                    }
                    "abs" if one => return self.bars(self.render(strip(&args[0]), size), size),
                    "exp" if one => return self.sup(self.text("e", size), self.render(strip(&args[0]), small)),
                    "log" if args.len() == 2 => {
                        // log(b, x): base first, drawn as log_b(x)
                        let head = self.sub(self.text("log", size), self.render(strip(&args[0]), small));
                        return self.hcat(vec![head, self.paren(self.render(&args[1], size), size)]);
                    }
                    _ => {}
                }
                let head = self.func_name(name, size);
                if *paren {
                    self.hcat(vec![head, self.paren(self.args(args, size), size)])
                } else {
                    self.hcat(vec![head, MathBox::empty(size * 0.25), self.args(args, size)])
                }
            }
        }
    }
}
