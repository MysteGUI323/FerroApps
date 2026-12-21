#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod engine;
mod exact;
mod forms;
mod pretty;

use eframe::egui::{
    self, text::LayoutJob, Align, Color32, CornerRadius, FontId, Key, Layout, Pos2, Rect, RichText,
    Sense, Shape, Stroke, TextFormat, Vec2,
};
use engine::{eval_node, format_number, parse, parse_display, AngleMode, Context, Node, CARET};
use pretty::{fit, Typesetter};
use std::time::Duration;

const CALC_WIDTH: f32 = 760.0;
const CALC_HEIGHT: f32 = 480.0;
const HISTORY_WIDTH: f32 = 250.0;

// Body and keys
const BODY: Color32 = Color32::from_rgb(0x1d, 0x1f, 0x23);
const BODY_EDGE: Color32 = Color32::from_rgb(0x2c, 0x2f, 0x35);
const KEY_MODE: Color32 = Color32::from_rgb(0x3a, 0x3e, 0x46);
const KEY_FN: Color32 = Color32::from_rgb(0x2e, 0x31, 0x37);
const KEY_NUM: Color32 = Color32::from_rgb(0x6c, 0x71, 0x7a);
const KEY_ACCENT: Color32 = Color32::from_rgb(0xd9, 0x62, 0x2b);
const KEY_TEXT: Color32 = Color32::from_rgb(0xf2, 0xf3, 0xf5);
const SHIFT_TEXT: Color32 = Color32::from_rgb(0xe6, 0xb2, 0x3a);
const HYP_TEXT: Color32 = Color32::from_rgb(0x7f, 0xc4, 0xe8);
const BRAND: Color32 = Color32::from_rgb(0xd8, 0xda, 0xde);
const MUTED: Color32 = Color32::from_rgb(0x8b, 0x91, 0x9c);

// LCD
const LCD_BG: Color32 = Color32::from_rgb(0xc4, 0xce, 0xb8);
const LCD_EDGE: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x10);
const LCD_INK: Color32 = Color32::from_rgb(0x1b, 0x24, 0x30);
const LCD_FAINT: Color32 = Color32::from_rgba_premultiplied(0x1b, 0x24, 0x30, 0x60);
const LCD_OFF: Color32 = Color32::from_rgba_premultiplied(0x1b, 0x24, 0x30, 0x18);
const LCD_HEIGHT: f32 = 124.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Mode,
    Func,
    Num,
    Accent,
}

#[derive(Clone, Copy, PartialEq)]
enum Lbl {
    None,
    T(&'static str),
    /// base + raised text, e.g. x^-1
    Sup(&'static str, &'static str),
    /// small raised text before the base, e.g. ³√
    Pre(&'static str, &'static str),
    Left,
    Right,
    FracIcon,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// Insert text; `true` when it continues the previous value (operators, postfix)
    Ins(&'static str, bool),
    Trig(&'static str),
    /// Fraction key: empty template, or makes the previous value the numerator
    Frac,
    /// ×10ˣ key: "E" after a number, otherwise ×10^( )
    Exp,
    Hyp,
    Shift,
    Angle,
    Left,
    Right,
    Del,
    Clear,
    Eval,
    /// S-D: next / previous form of the answer
    NextForm,
    PrevForm,
    /// SHIFT+S-D: panel listing every form
    FormsPanel,
    Hist,
    HistClear,
    MemRecall,
    MemClear,
    MemAdd(f64),
}

struct KeyDef {
    main: Lbl,
    alt: Lbl,
    kind: Kind,
    act: Act,
    alt_act: Option<Act>,
}

const fn k(main: Lbl, alt: Lbl, kind: Kind, act: Act, alt_act: Option<Act>) -> KeyDef {
    KeyDef { main, alt, kind, act, alt_act }
}

use Act::*;
use Kind::*;
use Lbl::{FracIcon, Pre, Sup, T};

const MODE_ROW: [KeyDef; 6] = [
    k(T("SHIFT"), Lbl::None, Mode, Shift, None),
    k(T("DRG"), Lbl::None, Mode, Angle, None),
    k(Lbl::Left, Lbl::None, Mode, Left, None),
    k(Lbl::Right, Lbl::None, Mode, Right, None),
    k(T("S-D"), T("FORMS"), Mode, NextForm, Some(FormsPanel)),
    k(T("HIST"), T("CLR"), Mode, Hist, Some(HistClear)),
];

const FN_ROWS: [[KeyDef; 6]; 3] = [
    [
        k(FracIcon, T("|x|"), Func, Frac, Some(Ins("abs(", false))),
        k(T("√"), Pre("3", "√"), Func, Ins("√(", false), Some(Ins("∛(", false))),
        k(Sup("x", "2"), Sup("x", "3"), Func, Ins("²", true), Some(Ins("³", true))),
        k(Sup("x", "y"), Pre("y", "√x"), Func, Ins("^(", true), Some(Ins("root(", false))),
        k(T("log"), Sup("10", "x"), Func, Ins("log(", false), Some(Ins("10^(", false))),
        k(T("ln"), Sup("e", "x"), Func, Ins("ln(", false), Some(Ins("e^(", false))),
    ],
    [
        k(T("(-)"), Lbl::None, Func, Ins("-", false), None),
        k(Sup("x", "-1"), T("x!"), Func, Ins("^(-1)", true), Some(Ins("!", true))),
        k(T("hyp"), Lbl::None, Func, Hyp, None),
        k(T("sin"), Sup("sin", "-1"), Func, Trig("sin"), None),
        k(T("cos"), Sup("cos", "-1"), Func, Trig("cos"), None),
        k(T("tan"), Sup("tan", "-1"), Func, Trig("tan"), None),
    ],
    [
        k(T("MR"), T("MC"), Func, MemRecall, Some(MemClear)),
        k(T("M+"), T("M-"), Func, MemAdd(1.0), Some(MemAdd(-1.0))),
        k(T("("), T("%"), Func, Ins("(", false), Some(Ins("%", true))),
        k(T(")"), T(","), Func, Ins(")", true), Some(Ins(",", true))),
        k(T("π"), T("e"), Func, Ins("π", false), Some(Ins("ℯ", false))),
        k(T("mod"), T("round"), Func, Ins("mod(", false), Some(Ins("round(", false))),
    ],
];

const NUM_ROWS: [[KeyDef; 5]; 4] = [
    [
        k(T("7"), Lbl::None, Num, Ins("7", false), None),
        k(T("8"), Lbl::None, Num, Ins("8", false), None),
        k(T("9"), Lbl::None, Num, Ins("9", false), None),
        k(T("DEL"), Lbl::None, Accent, Del, None),
        k(T("AC"), Lbl::None, Accent, Clear, None),
    ],
    [
        k(T("4"), Lbl::None, Num, Ins("4", false), None),
        k(T("5"), Lbl::None, Num, Ins("5", false), None),
        k(T("6"), Lbl::None, Num, Ins("6", false), None),
        k(T("×"), T("nPr"), Num, Ins("×", true), Some(Ins("nPr(", false))),
        k(T("÷"), T("nCr"), Num, Ins("÷", true), Some(Ins("nCr(", false))),
    ],
    [
        k(T("1"), Lbl::None, Num, Ins("1", false), None),
        k(T("2"), Lbl::None, Num, Ins("2", false), None),
        k(T("3"), Lbl::None, Num, Ins("3", false), None),
        k(T("+"), Lbl::None, Num, Ins("+", true), None),
        k(T("-"), Lbl::None, Num, Ins("-", true), None),
    ],
    [
        k(T("0"), Lbl::None, Num, Ins("0", false), None),
        k(T("."), Lbl::None, Num, Ins(".", false), None),
        k(Sup("×10", "x"), Lbl::None, Num, Exp, None),
        k(T("Ans"), Lbl::None, Num, Ins("Ans", false), None),
        k(T("="), Lbl::None, Num, Eval, None),
    ],
];

/// Ctrl (Cmd on macOS) shortcuts: key, needs Shift, action, label shown in key tooltips.
const SHORTCUTS: &[(Key, bool, Act, &str)] = &[
    (Key::F, false, Frac, "Ctrl+F"),
    (Key::R, false, Ins("√(", false), "Ctrl+R"),
    (Key::R, true, Ins("∛(", false), "Ctrl+Shift+R"),
    (Key::S, false, Ins("²", true), "Ctrl+S"),
    (Key::S, true, Ins("³", true), "Ctrl+Shift+S"),
    (Key::I, false, Ins("^(-1)", true), "Ctrl+I"),
    (Key::P, false, Ins("π", false), "Ctrl+P"),
    (Key::L, false, Ins("log(", false), "Ctrl+L"),
    (Key::N, false, Ins("ln(", false), "Ctrl+N"),
    (Key::D, false, Angle, "Ctrl+D"),
    (Key::T, false, NextForm, "Ctrl+T"),
    (Key::T, true, PrevForm, "Ctrl+Shift+T"),
    (Key::F, true, FormsPanel, "Ctrl+Shift+F"),
    (Key::H, false, Hist, "Ctrl+H"),
];

/// Plain-text form for labels: ℯ (the constant) becomes "e", with a "·" after a digit so
/// "2ℯ+1" reads "2·e+1" and can't be mistaken for 2e+1 = 20; the fraction slash becomes "/".
fn readable(s: &str) -> String {
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        match c {
            'ℯ' => {
                if prev.is_some_and(|p| p.is_ascii_digit() || p == '.') {
                    out.push('·');
                }
                out.push('e');
            }
            '⁄' => out.push('/'),
            c => out.push(c),
        }
        prev = Some(c);
    }
    out
}

fn shortcut_for(act: Act) -> Option<&'static str> {
    SHORTCUTS.iter().find(|s| s.2 == act).map(|s| s.3)
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    None,
    History,
    Forms,
}

enum Outcome {
    Value(f64),
    SyntaxError(String),
    MathError(String),
}

struct FerroCalc {
    input: String,
    /// Cursor position as a character index into `input`
    cursor: usize,
    /// Time of the last edit, so the cursor stays solid while typing
    last_edit: f64,
    ans: f64,
    outcome: Option<Outcome>,
    /// The expression that produced the result currently on screen
    shown_expr: String,
    /// The Ans and M values that expression was evaluated with (for re-evaluating on DEG/RAD)
    shown_ans: f64,
    shown_mem: f64,
    just_evaluated: bool,
    /// All forms of the answer on screen, and which one is shown
    forms: Vec<forms::Form>,
    form_idx: usize,
    history: Vec<(String, String)>,
    hist_idx: Option<usize>,
    memory: f64,
    angle: AngleMode,
    shift: bool,
    hyp: bool,
    panel: Panel,
    /// Set when opening the panel widened the window: (moved left by, resulting width)
    panel_grew: Option<(f32, f32)>,
}

impl FerroCalc {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BODY;
        style.visuals.selection.bg_fill = Color32::from_rgba_premultiplied(0x1b, 0x24, 0x30, 0x50);
        style.visuals.text_cursor.stroke = Stroke::new(2.0, LCD_INK);
        style.spacing.item_spacing = Vec2::new(7.0, 6.0);
        cc.egui_ctx.set_global_style(style);
        Self::blank()
    }

    fn blank() -> Self {
        Self {
            input: String::new(),
            cursor: 0,
            last_edit: 0.0,
            ans: 0.0,
            outcome: None,
            shown_expr: String::new(),
            shown_ans: 0.0,
            shown_mem: 0.0,
            just_evaluated: false,
            forms: Vec::new(),
            form_idx: 0,
            history: Vec::new(),
            hist_idx: None,
            memory: 0.0,
            angle: AngleMode::Deg,
            shift: false,
            hyp: false,
            panel: Panel::None,
            panel_grew: None,
        }
    }

    fn ctx(&self) -> Context {
        Context { angle: self.angle, ans: self.ans, mem: self.memory }
    }

    fn char_len(&self) -> usize {
        self.input.chars().count()
    }

    fn set_cursor(&mut self, at: usize) {
        self.cursor = at.min(self.char_len());
    }

    /// Leave the result screen and go back to editing the expression.
    fn edit_mode(&mut self, cursor_at_end: bool) {
        self.just_evaluated = false;
        self.outcome = None;
        let at = if cursor_at_end { self.char_len() } else { 0 };
        self.set_cursor(at);
    }

    fn insert(&mut self, text: &str, continues: bool) {
        if self.just_evaluated {
            self.input = if continues { "Ans".into() } else { String::new() };
            self.just_evaluated = false;
            self.cursor = self.char_len();
        }
        self.outcome = None;
        self.hist_idx = None;
        let at = self.cursor.min(self.char_len());
        let next = self.input.chars().nth(at);
        // Typing ")" in front of an auto-inserted ")" just steps over it.
        if text == ")" && next == Some(')') {
            self.set_cursor(at + 1);
            return;
        }
        // A ")" with no open "(" before it wraps everything typed so far: 2/3 ) x² → (2/3)²
        if text == ")" {
            let before: String = self.input.chars().take(at).collect();
            let open = before.matches('(').count() as i64 - before.matches(')').count() as i64;
            if open <= 0 && !before.is_empty() {
                let byte = self.input.char_indices().nth(at).map_or(self.input.len(), |(i, _)| i);
                self.input.insert(byte, ')');
                self.input.insert(0, '(');
                self.set_cursor(at + 2);
                return;
            }
        }
        // Opening brackets get their closing partner, so ▶ steps out of √( ), sin( ), x^( ) etc.
        let pair = text.ends_with('(') && next.is_none_or(|c| ")+-×÷*/^,−".contains(c));
        let full = if pair { format!("{text})") } else { text.to_string() };
        let byte = self.input.char_indices().nth(at).map_or(self.input.len(), |(i, _)| i);
        self.input.insert_str(byte, &full);
        self.set_cursor(at + text.chars().count());
    }

    fn evaluate(&mut self) {
        self.evaluate_with(false);
    }

    /// `redo`: re-evaluating the result on screen (DEG/RAD switch) with the same Ans it used,
    /// replacing its history entry instead of adding one.
    fn evaluate_with(&mut self, redo: bool) {
        let expr = self.input.trim().to_string();
        if expr.is_empty() {
            return;
        }
        let node = match parse(&expr) {
            Ok(n) => n,
            Err(e) => {
                self.outcome = Some(Outcome::SyntaxError(e));
                return;
            }
        };
        let (used_ans, used_mem) = if redo { (self.shown_ans, self.shown_mem) } else { (self.ans, self.memory) };
        let ctx = Context { ans: used_ans, mem: used_mem, ..self.ctx() };
        match eval_node(&node, &ctx) {
            Ok(v) => {
                self.ans = v;
                let shown = format_number(v);
                if redo && !self.history.is_empty() {
                    self.history.pop();
                }
                if self.history.last() != Some(&(expr.clone(), shown.clone())) {
                    self.history.push((expr.clone(), shown));
                }
                self.shown_expr = expr;
                self.shown_ans = used_ans;
                self.shown_mem = used_mem;
                self.outcome = Some(Outcome::Value(v));
                self.just_evaluated = true;
                // Keep showing the same kind of form after a DEG/RAD redo, else start at the first
                let keep = if redo { self.forms.get(self.form_idx).map(|f| f.name) } else { None };
                self.forms = forms::forms(v);
                self.form_idx = keep.and_then(|n| self.forms.iter().position(|f| f.name == n)).unwrap_or(0);
                self.hist_idx = None;
            }
            Err(e) => {
                // Show the error on the edit screen; Ans goes back to what it was before this result
                if redo {
                    self.ans = self.shown_ans;
                }
                self.just_evaluated = false;
                self.outcome = Some(Outcome::MathError(e));
            }
        }
    }

    fn current_value(&self) -> Option<f64> {
        if self.just_evaluated {
            Some(self.ans)
        } else {
            parse(&self.input).and_then(|n| eval_node(&n, &self.ctx())).ok()
        }
    }

    fn recall_history(&mut self, older: bool) {
        if self.history.is_empty() {
            return;
        }
        let last = self.history.len() - 1;
        let idx = match (self.hist_idx, older) {
            (None, true) => Some(last),
            (None, false) => return,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i < last => Some(i + 1),
            (Some(_), false) => None,
        };
        self.hist_idx = idx;
        self.input = idx.map(|i| self.history[i].0.clone()).unwrap_or_default();
        self.just_evaluated = false;
        self.outcome = None;
        self.set_cursor(usize::MAX);
    }

    fn run(&mut self, act: Act, ctx: &egui::Context) {
        let (shifted, hyp) = (self.shift, self.hyp);
        if !matches!(act, Shift | Hyp | Angle) {
            self.shift = false;
            self.hyp = false;
        }
        match act {
            Ins(t, cont) => {
                let prev = self.cursor.checked_sub(1).and_then(|i| self.input.chars().nth(i));
                let after_number = !self.just_evaluated && prev.is_some_and(|c| c.is_ascii_digit() || c == '.');
                if t.starts_with(|c: char| c.is_ascii_digit()) && t.len() > 1 && after_number {
                    self.insert(&format!("×{t}"), cont); // 10^( after 2 → 2×10^( )
                } else {
                    self.insert(t, cont);
                }
            }
            Trig(base) => {
                let name = format!("{}{base}{}(", if shifted { "a" } else { "" }, if hyp { "h" } else { "" });
                self.insert(&name, false);
            }
            Frac => {
                let chars: Vec<char> = self.input.chars().collect();
                let prev = self.cursor.checked_sub(1).and_then(|i| chars.get(i)).copied();
                let needs_template = !self.just_evaluated
                    && prev.is_none_or(|c| "+-×÷*/^(,−".contains(c) || c == '√' || c == '∛');
                if needs_template {
                    // "(|)/()": type the numerator, then ▶ jumps to the denominator
                    let at = self.cursor;
                    self.insert("()⁄()", false); // ⁄ = fraction slash: groups as one fraction
                    self.set_cursor(at + 1);
                } else {
                    self.insert("/", true);
                }
            }
            Exp => {
                let prev = self.cursor.checked_sub(1).and_then(|i| self.input.chars().nth(i));
                if self.just_evaluated {
                    self.insert("×10^(", true); // Ans×10^( )
                } else if prev.is_some_and(|c| c.is_ascii_digit() || c == '.') {
                    self.insert("E", true);
                } else if prev.is_none_or(|c| "+-×÷*/^(,−".contains(c)) {
                    self.insert("1×10^(", false); // no number typed yet: 1×10^( ) like a handheld
                } else {
                    self.insert("×10^(", true); // after π, ), Ans…
                }
            }
            Hyp => self.hyp = !self.hyp,
            Shift => self.shift = !self.shift,
            Angle => {
                self.angle = match self.angle {
                    AngleMode::Deg => AngleMode::Rad,
                    AngleMode::Rad => AngleMode::Deg,
                };
                if self.just_evaluated {
                    self.evaluate_with(true);
                }
            }
            Left => {
                if self.just_evaluated {
                    self.edit_mode(true);
                } else if self.cursor > 0 {
                    // Hop from a denominator straight back into its numerator: ")⁄(" is one step
                    let c: Vec<char> = self.input.chars().collect();
                    let i = self.cursor;
                    let jump = i >= 3 && c[i - 1] == '(' && c[i - 2] == '⁄' && c[i - 3] == ')';
                    self.set_cursor(if jump { i - 3 } else { i - 1 });
                }
            }
            Right => {
                if self.just_evaluated {
                    self.edit_mode(false);
                } else if self.cursor < self.char_len() {
                    let c: Vec<char> = self.input.chars().collect();
                    let i = self.cursor;
                    let jump = c[i] == ')' && c.get(i + 1) == Some(&'⁄') && c.get(i + 2) == Some(&'(');
                    self.set_cursor(if jump { i + 3 } else { i + 1 });
                }
            }
            Del => {
                if self.just_evaluated {
                    self.edit_mode(true);
                    return;
                }
                self.outcome = None;
                let at = self.cursor.min(self.char_len());
                if at > 0 {
                    let mut chars: Vec<char> = self.input.chars().collect();
                    // Deleting into an empty "()" removes both brackets
                    if chars[at - 1] == '(' && chars.get(at) == Some(&')') {
                        chars.remove(at);
                    }
                    chars.remove(at - 1);
                    self.input = chars.into_iter().collect();
                    self.set_cursor(at - 1);
                }
            }
            Clear => {
                self.input.clear();
                self.outcome = None;
                self.just_evaluated = false;
                self.hist_idx = None;
                self.set_cursor(0);
            }
            Eval => self.evaluate(),
            NextForm | PrevForm => {
                let n = self.forms.len();
                if self.just_evaluated && n > 0 {
                    self.form_idx = if act == NextForm { (self.form_idx + 1) % n } else { (self.form_idx + n - 1) % n };
                }
            }
            FormsPanel => self.set_panel(Panel::Forms, ctx),
            Hist => self.set_panel(Panel::History, ctx),
            HistClear => self.history.clear(),
            // M is a symbol like Ans: full precision, and 3M means 3×M
            MemRecall => self.insert("M", false),
            MemClear => self.memory = 0.0,
            MemAdd(sign) => {
                if let Some(v) = self.current_value() {
                    self.memory += sign * v;
                }
            }
        }
        ctx.request_repaint();
    }

    /// Open a side panel, switch to it, or close it if it's already open.
    /// The window only widens when the extra width fits on screen (moving left if needed);
    /// when maximized or out of room, the panel takes space inside the window instead.
    fn set_panel(&mut self, want: Panel, ctx: &egui::Context) {
        let next = if self.panel == want { Panel::None } else { want };
        let opening = self.panel == Panel::None && next != Panel::None;
        let closing = self.panel != Panel::None && next == Panel::None;
        self.panel = next;
        let size = ctx.content_rect().size();

        if opening {
            let (maxed, outer, monitor) = ctx.input(|i| {
                let v = i.viewport();
                (v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false), v.outer_rect, v.monitor_size)
            });
            self.panel_grew = None;
            if let (false, Some(outer), Some(mon)) = (maxed, outer, monitor) {
                let on_primary = outer.left() >= 0.0 && outer.left() < mon.x;
                let overflow = outer.right() + HISTORY_WIDTH - mon.x;
                let shift = overflow.max(0.0);
                if on_primary && outer.left() - shift >= 0.0 {
                    if shift > 0.0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(outer.min - Vec2::new(shift, 0.0)));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(size.x + HISTORY_WIDTH, size.y)));
                    self.panel_grew = Some((shift, size.x + HISTORY_WIDTH));
                }
            }
        } else if closing {
            // Undo exactly what opening did (nothing, if the panel was squeezed in)
            let maxed = ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false));
            // Only undo it if the window is still the size we made it (not resized or maximized since)
            if let Some((shift, _)) = self.panel_grew.take().filter(|&(_, w)| !maxed && (size.x - w).abs() < 2.0) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(size.x - HISTORY_WIDTH, size.y)));
                if shift > 0.0 {
                    if let Some(outer) = ctx.input(|i| i.viewport().outer_rect) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(outer.min + Vec2::new(shift, 0.0)));
                    }
                }
            }
        }
    }

    /// Text typed (or pasted) on the physical keyboard.
    fn type_text(&mut self, t: &str, ctx: &egui::Context) {
        if t.contains('=') {
            let rest = t.replace('=', "");
            if !rest.is_empty() {
                self.insert(&rest, false);
            }
            self.run(Eval, ctx);
        } else if t == "^" {
            // Like the xʸ key: open an exponent box, so 4^5/2 typed in a row gives 4^(5/2);
            // → or ")" leaves the box.
            self.insert("^(", true);
        } else {
            let first = t.chars().next().unwrap();
            self.insert(t, "+-*/^!%×÷−²³)".contains(first));
        }
    }

    /// Physical keyboard: typing, editing keys and shortcuts.
    fn keyboard(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        let mut edited = false;
        for e in events {
            match e {
                egui::Event::Text(t) | egui::Event::Paste(t) => {
                    let t: String = t.chars().filter(|c| !c.is_control()).collect();
                    if t.is_empty() {
                        continue;
                    }
                    edited = true;
                    self.type_text(&t, ctx);
                }
                egui::Event::Copy | egui::Event::Cut => {
                    // Copied as-is, so pasting it back gives exactly the same calculation
                    // After "=" the form on screen is copied (e.g. -4π/21 or the decimal)
                    let text = match self.forms.get(self.form_idx) {
                        Some(f) if self.just_evaluated => f.text.clone(),
                        _ if self.just_evaluated => format_number(self.ans),
                        _ => self.input.clone(),
                    };
                    ctx.copy_text(text);
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    edited = true;
                    if modifiers.command {
                        if let Some(sc) = SHORTCUTS.iter().find(|s| s.0 == key && s.1 == modifiers.shift) {
                            self.run(sc.2, ctx);
                        } else {
                            edited = false;
                        }
                        continue;
                    }
                    match key {
                        Key::Enter => self.run(Eval, ctx),
                        Key::Escape => self.run(Clear, ctx),
                        Key::Backspace => self.run(Del, ctx),
                        Key::ArrowLeft => self.run(Left, ctx),
                        Key::ArrowRight => self.run(Right, ctx),
                        Key::Home => {
                            self.edit_mode(false);
                        }
                        Key::End => {
                            self.edit_mode(true);
                        }
                        Key::Delete => {
                            if !self.just_evaluated && self.cursor < self.char_len() {
                                let mut chars: Vec<char> = self.input.chars().collect();
                                chars.remove(self.cursor);
                                self.input = chars.into_iter().collect();
                                self.outcome = None;
                            }
                        }
                        Key::ArrowUp => self.recall_history(true),
                        Key::ArrowDown => self.recall_history(false),
                        _ => edited = false,
                    }
                }
                _ => {}
            }
        }
        if edited {
            self.last_edit = ctx.input(|i| i.time);
        }
    }

    // ----------------------------------------------------------------- drawing

    fn brand(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("FerroCalc").size(20.0).strong().color(BRAND));
            ui.label(RichText::new("FC-1 · natural display").size(11.0).italics().color(MUTED));
        });
    }

    fn lcd(&mut self, ui: &mut egui::Ui) {
        // Bezel
        egui::Frame::new()
            .fill(LCD_EDGE)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(7))
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(LCD_BG)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(LCD_HEIGHT);
                        self.indicators(ui);
                        if self.just_evaluated {
                            self.lcd_result(ui);
                        } else {
                            self.lcd_edit(ui);
                        }
                    });
            });
    }

    fn indicators(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let ind = |ui: &mut egui::Ui, t: &str, on: bool| {
                ui.label(RichText::new(t).size(11.0).strong().color(if on { LCD_INK } else { LCD_OFF }));
            };
            ind(ui, "S", self.shift);
            ind(ui, "hyp", self.hyp);
            ind(ui, "M", self.memory != 0.0);
            ind(ui, if self.angle == AngleMode::Deg { "D" } else { "R" }, true);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match self.forms.get(self.form_idx) {
                    Some(f) if self.just_evaluated && self.forms.len() > 1 => {
                        ind(ui, &format!("{}  {}/{}", f.name, self.form_idx + 1, self.forms.len()), true);
                    }
                    _ => ind(ui, "Math", true),
                }
                if self.hist_idx.is_some() {
                    ind(ui, "▲▼", true);
                }
            });
        });
    }

    fn lcd_edit(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let painter = ui.painter_at(area);
        // Blink the cursor, but keep it solid for a moment after each key press.
        let t = ui.input(|i| i.time);
        let caret = t - self.last_edit < 0.6 || ((t - self.last_edit) * 1.8) as i64 % 2 == 0;
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        let ts = Typesetter { painter: &painter, color: LCD_INK, caret };

        // Draw the expression in textbook form with the cursor inside it.
        let at = self.cursor.min(self.char_len());
        let byte = self.input.char_indices().nth(at).map_or(self.input.len(), |(i, _)| i);
        let mut marked = self.input.clone();
        marked.insert(byte, CARET);
        let (max_w, max_h) = (area.width() - 4.0, area.height() * 0.66);
        let b = match parse_display(&marked) {
            Ok(node) => fit(|s| ts.render(&node, s), 22.0, max_w, max_h),
            Err(_) => fit(
                |s| ts.linear(&readable(&self.input[..byte]), &readable(&self.input[byte..]), s),
                22.0,
                max_w,
                max_h,
            ),
        };
        let mut origin = area.left_top() + Vec2::new(1.0, b.up + 2.0);
        if b.w > max_w {
            origin.x = area.right() - b.w - 2.0; // keep the end (usually the cursor) visible
        }
        b.paint(&painter, origin, LCD_INK);

        let right = area.right_bottom() + Vec2::new(-2.0, -4.0);
        match &self.outcome {
            Some(Outcome::SyntaxError(e)) | Some(Outcome::MathError(e)) => {
                let title = if matches!(self.outcome, Some(Outcome::SyntaxError(_))) {
                    "Syntax ERROR"
                } else {
                    "Math ERROR"
                };
                painter.text(right + Vec2::new(0.0, -16.0), egui::Align2::RIGHT_BOTTOM, title, FontId::monospace(20.0), LCD_INK);
                painter.text(right, egui::Align2::RIGHT_BOTTOM, e, FontId::proportional(12.0), LCD_INK);
            }
            _ => {
                // Faint live preview of the answer
                if let Some(v) = parse(&self.input).ok().and_then(|n| eval_node(&n, &self.ctx()).ok()) {
                    painter.text(right, egui::Align2::RIGHT_BOTTOM, format_number(v), FontId::monospace(18.0), LCD_FAINT);
                }
            }
        }
    }

    fn lcd_result(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        // Clicking the screen goes back to editing, like pressing ◀.
        let resp = ui.interact(area, ui.scope_id().with("lcd_click"), Sense::click());
        if resp.clicked() {
            self.edit_mode(true);
            return;
        }
        let painter = ui.painter_at(area);
        let ts = Typesetter { painter: &painter, color: LCD_INK, caret: false };

        // Expression, top-left
        if let Ok(node) = parse(&self.shown_expr) {
            let b = fit(|s| ts.render(&node, s), 22.0, area.width() - 4.0, area.height() * 0.66);
            b.paint(&painter, area.left_top() + Vec2::new(0.0, b.up + 2.0), LCD_INK);
        }

        // Result, bottom-right
        let Some(Outcome::Value(v)) = self.outcome else { return };
        let node = match self.forms.get(self.form_idx) {
            Some(f) => f.node.clone(),
            None => Node::Num(v, format_number(v)),
        };
        let b = fit(|s| ts.render(&node, s), 28.0, area.width() * 0.6, area.height() * 0.62);
        let origin = Pos2::new(area.right() - b.w - 2.0, area.bottom() - b.down - 4.0);
        b.paint(&painter, origin, LCD_INK);
    }

    /// Landscape keypad: function keys on the left, number pad on the right.
    /// Both blocks have four rows, so key height follows the window height.
    fn keypad(&mut self, ui: &mut egui::Ui) {
        const ALT_H: f32 = 14.0;
        let mut clicked: Option<Act> = None;
        let gap = ui.spacing().item_spacing.x;
        let vgap = ui.spacing().item_spacing.y;
        let middle = 18.0;
        let full_w = ui.available_width();
        let full_h = ui.available_height();
        let key_h = ((full_h - 3.0 * vgap) / 4.0 - ALT_H).clamp(26.0, 160.0);
        let left_w = ((full_w - middle) * 0.55).floor();
        let right_w = full_w - middle - left_w;

        let row = |ui: &mut egui::Ui, keys: &[KeyDef], width: f32, clicked: &mut Option<Act>| {
            let n = keys.len() as f32;
            let w = ((width - gap * (n - 1.0)) / n).floor();
            ui.horizontal(|ui| {
                for key in keys {
                    if self.key(ui, key, Vec2::new(w, key_h)).clicked() {
                        let act = if self.shift { key.alt_act.unwrap_or(key.act) } else { key.act };
                        *clicked = Some(act);
                    }
                }
            });
        };

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(left_w, full_h), Layout::top_down(Align::Min), |ui| {
                row(ui, &MODE_ROW, left_w, &mut clicked);
                for r in &FN_ROWS {
                    row(ui, r, left_w, &mut clicked);
                }
            });
            ui.add_space(middle - gap);
            ui.allocate_ui_with_layout(Vec2::new(right_w, full_h), Layout::top_down(Align::Min), |ui| {
                for r in &NUM_ROWS {
                    row(ui, r, right_w, &mut clicked);
                }
            });
        });
        if let Some(act) = clicked {
            self.last_edit = ui.input(|i| i.time);
            self.run(act, ui.ctx());
        }
    }

    fn key(&self, ui: &mut egui::Ui, key: &KeyDef, size: Vec2) -> egui::Response {
        const ALT_H: f32 = 14.0;
        let (cell, _) = ui.allocate_exact_size(Vec2::new(size.x, size.y + ALT_H), Sense::hover());
        let rect = Rect::from_min_size(cell.min + Vec2::new(0.0, ALT_H), size);
        let resp = ui.interact(rect, ui.scope_id().with(cell.min.x as i32).with(cell.min.y as i32), Sense::click());
        let painter = ui.painter();

        // Shifted function printed above the key
        if key.alt != Lbl::None {
            let alt_color = if self.shift { SHIFT_TEXT } else { SHIFT_TEXT.gamma_multiply(0.75) };
            self.paint_label(painter, key.alt, Pos2::new(cell.center().x, cell.top() + ALT_H * 0.5), 11.0, alt_color);
        }

        let mut fill = match key.kind {
            Mode => KEY_MODE,
            Func => KEY_FN,
            Num => KEY_NUM,
            Accent => KEY_ACCENT,
        };
        if key.act == Shift && self.shift {
            fill = Color32::from_rgb(0x8a, 0x6a, 0x1c);
        }
        if key.act == Hyp && self.hyp {
            fill = Color32::from_rgb(0x2f, 0x5d, 0x78);
        }
        let pressed = resp.is_pointer_button_down_on();
        if pressed {
            fill = fill.gamma_multiply(0.75);
        } else if resp.hovered() {
            fill = fill.linear_multiply(1.15);
        }
        let radius = if key.kind == Num || key.kind == Accent { 9 } else { 7 };
        let offset = if pressed { Vec2::new(0.0, 1.5) } else { Vec2::ZERO };
        // Key shadow, then key cap
        painter.rect_filled(rect.translate(Vec2::new(0.0, 2.5)), CornerRadius::same(radius), Color32::from_black_alpha(140));
        painter.rect_filled(rect.translate(offset), CornerRadius::same(radius), fill);
        painter.rect_stroke(
            rect.translate(offset).shrink(0.5),
            CornerRadius::same(radius),
            Stroke::new(1.0, Color32::from_white_alpha(18)),
            egui::StrokeKind::Inside,
        );

        let scale = (size.y / 44.0).clamp(0.85, 1.5);
        let text_size = scale
            * match key.kind {
                Num | Accent => 22.0,
                Mode => 13.0,
                Func => 17.0,
            };
        let text_color = if key.act == Shift { SHIFT_TEXT } else if key.act == Hyp { HYP_TEXT } else { KEY_TEXT };
        self.paint_label(painter, key.main, rect.translate(offset).center(), text_size, text_color);
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let tips: Vec<String> = [
            shortcut_for(key.act).map(|s| s.to_string()),
            key.alt_act.and_then(shortcut_for).map(|s| format!("SHIFT: {s}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if tips.is_empty() {
            resp
        } else {
            resp.on_hover_text(tips.join("\n"))
        }
    }

    fn paint_label(&self, painter: &egui::Painter, lbl: Lbl, center: Pos2, size: f32, color: Color32) {
        let fmt = |s: f32, top: bool| TextFormat {
            font_id: FontId::proportional(s),
            color,
            valign: if top { Align::TOP } else { Align::BOTTOM },
            ..Default::default()
        };
        let job = match lbl {
            Lbl::None => return,
            T(t) => {
                let mut j = LayoutJob::default();
                j.append(t, 0.0, fmt(size, false));
                j
            }
            Sup(base, sup) => {
                let mut j = LayoutJob::default();
                j.append(base, 0.0, fmt(size, false));
                j.append(sup, 0.5, fmt(size * 0.62, true));
                j
            }
            Pre(pre, base) => {
                let mut j = LayoutJob::default();
                j.append(pre, 0.0, fmt(size * 0.62, true));
                j.append(base, 0.5, fmt(size, false));
                j
            }
            Lbl::Left | Lbl::Right => {
                let s = size * 0.45;
                let dir = if lbl == Lbl::Left { -1.0 } else { 1.0 };
                let pts = vec![
                    center + Vec2::new(dir * s, 0.0),
                    center + Vec2::new(-dir * s * 0.7, -s * 0.8),
                    center + Vec2::new(-dir * s * 0.7, s * 0.8),
                ];
                painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
                return;
            }
            FracIcon => {
                let s = size * 0.3;
                let top = Rect::from_center_size(center + Vec2::new(0.0, -s * 1.25), Vec2::splat(s * 1.4));
                let bot = Rect::from_center_size(center + Vec2::new(0.0, s * 1.25), Vec2::splat(s * 1.4));
                painter.rect_filled(top, CornerRadius::ZERO, color);
                painter.rect_stroke(bot, CornerRadius::ZERO, Stroke::new(1.3, color), egui::StrokeKind::Inside);
                painter.line_segment(
                    [center + Vec2::new(-s * 1.3, 0.0), center + Vec2::new(s * 1.3, 0.0)],
                    Stroke::new(1.5, color),
                );
                return;
            }
        };
        let g = painter.layout_job(job);
        let pos = center - g.size() * 0.5;
        painter.galley(pos, g, color);
    }

    fn forms_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Forms of the answer").size(15.0).color(BRAND));
        });
        ui.separator();
        if !self.just_evaluated || self.forms.is_empty() {
            ui.label(RichText::new("Press = to see the answer in different forms.").color(MUTED));
            return;
        }
        let mut pick = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, f) in self.forms.iter().enumerate() {
                let selected = i == self.form_idx;
                let resp = egui::Frame::new()
                    .fill(LCD_BG.gamma_multiply(if selected { 1.0 } else { 0.85 }))
                    .stroke(Stroke::new(2.0, if selected { KEY_ACCENT } else { Color32::TRANSPARENT }))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(f.name).size(11.0).color(LCD_INK.gamma_multiply(0.75)));
                        // Draw the form the same way the screen does
                        let w = ui.available_width();
                        let probe = Typesetter { painter: ui.painter(), color: LCD_INK, caret: false };
                        let b = fit(|s| probe.render(&f.node, s), 18.0, w - 4.0, 80.0);
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, b.height() + 4.0), Sense::hover());
                        b.paint(ui.painter(), Pos2::new(rect.right() - b.w - 2.0, rect.top() + 2.0 + b.up), LCD_INK);
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Show this form on the screen");
                if resp.clicked() {
                    pick = Some(i);
                }
            }
        });
        if let Some(i) = pick {
            self.form_idx = i;
        }
    }

    fn history_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("History").size(15.0).color(BRAND));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Clear").size(12.0).color(MUTED)).frame(false)).clicked() {
                    self.history.clear();
                }
            });
        });
        ui.separator();
        if self.history.is_empty() {
            ui.label(RichText::new("Nothing yet").color(MUTED));
            return;
        }
        let mut pick = None;
        egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            for (i, (expr, res)) in self.history.iter().enumerate() {
                let resp = egui::Frame::new()
                    .fill(LCD_BG.gamma_multiply(0.9))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                            ui.add(egui::Label::new(RichText::new(readable(expr)).monospace().color(LCD_INK.gamma_multiply(0.7))).wrap());
                            ui.label(RichText::new(res).monospace().size(17.0).color(LCD_INK));
                        });
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Click to reuse");
                if resp.clicked() {
                    pick = Some(i);
                }
            }
        });
        if let Some(i) = pick {
            self.input = self.history[i].0.clone();
            self.just_evaluated = false;
            self.outcome = None;
            self.set_cursor(usize::MAX);
        }
    }
}

impl eframe::App for FerroCalc {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.keyboard(&ctx);

        if self.panel != Panel::None {
            egui::Panel::right("side_panel")
                .exact_size(HISTORY_WIDTH - 20.0)
                .resizable(false)
                .frame(egui::Frame::new().fill(Color32::from_rgb(0x14, 0x15, 0x18)).inner_margin(10))
                .show(ui, |ui| {
                    if self.panel == Panel::History {
                        self.history_panel(ui)
                    } else {
                        self.forms_panel(ui)
                    }
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BODY)
                    .stroke(Stroke::new(1.0, BODY_EDGE))
                    .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 14 }),
            )
            .show(ui, |ui| {
                self.brand(ui);
                self.lcd(ui);
                ui.add_space(12.0);
                self.keypad(ui);
            });
    }
}

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FerroCalc")
            .with_inner_size([CALC_WIDTH, CALC_HEIGHT])
            .with_min_inner_size([620.0, 400.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native("FerroCalc", options, Box::new(|cc| Ok(Box::new(FerroCalc::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc() -> (FerroCalc, egui::Context) {
        (FerroCalc::blank(), egui::Context::default())
    }

    fn press(c: &mut FerroCalc, ctx: &egui::Context, acts: &[Act]) {
        for a in acts {
            c.run(*a, ctx);
        }
    }

    fn result(c: &FerroCalc) -> f64 {
        match c.outcome {
            Some(Outcome::Value(v)) => v,
            Some(Outcome::SyntaxError(ref e)) | Some(Outcome::MathError(ref e)) => panic!("error: {e} for {:?}", c.input),
            None => panic!("no result for {:?}", c.input),
        }
    }

    #[test]
    fn fraction_template_and_cursor_jumps() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Frac, Ins("1", false), Ins("+", true), Ins("2", false), Right, Ins("4", false), Right, Ins("+", true), Ins("1", false), Eval]);
        assert_eq!(c.input, "(1+2)⁄(4)+1");
        assert_eq!(result(&c), 1.75);
        // ◀ from the start of the denominator goes back into the numerator in one step
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Frac, Ins("3", false), Right, Left, Ins("1", false)]);
        assert_eq!(c.input, "(31)⁄()");
    }

    #[test]
    fn fraction_after_a_number_uses_it_as_numerator() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("3", false), Frac, Ins("4", false), Eval]);
        assert_eq!(result(&c), 0.75);
    }

    #[test]
    fn brackets_pair_and_step_over() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("√(", false), Ins("9", false), Right, Ins("+", true), Ins("1", false), Eval]);
        assert_eq!(c.input, "√(9)+1");
        assert_eq!(result(&c), 4.0);
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("sin(", false), Ins("3", false), Ins("0", false), Ins(")", true), Ins("×", true), Ins("2", false), Eval]);
        assert_eq!(c.input, "sin(30)×2");
        assert_eq!(result(&c), 1.0);
        // DEL into an empty pair removes both brackets
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("(", false), Del]);
        assert_eq!(c.input, "");
    }

    #[test]
    fn continuing_from_ans() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("6", false), Ins("×", true), Ins("7", false), Eval, Ins("+", true), Ins("1", false), Eval]);
        assert_eq!(result(&c), 43.0);
        press(&mut c, &ctx, &[Ins("5", false), Eval]); // a digit starts fresh
        assert_eq!(result(&c), 5.0);
    }

    #[test]
    fn exp_key() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Exp, Ins("3", false), Eval]);
        assert_eq!(c.input, "2E3");
        assert_eq!(result(&c), 2000.0);
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Exp, Ins("3", false), Eval]);
        assert_eq!(result(&c), 1000.0);
        // After a result: Ans×10^( ), never Ans·e
        press(&mut c, &ctx, &[Exp, Ins("2", false), Eval]);
        assert_eq!(result(&c), 100000.0);
        // ×10 with no exponent is an error, not 2·e
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Exp, Eval]);
        assert!(matches!(c.outcome, Some(Outcome::SyntaxError(_))));
    }

    #[test]
    fn shift_and_hyp_trig() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Shift, Trig("sin"), Ins("1", false), Eval]);
        assert_eq!(c.input, "asin(1)");
        assert!((result(&c) - 90.0).abs() < 1e-12);
        assert!(!c.shift);
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Hyp, Shift, Trig("cos"), Ins("1", false), Eval]);
        assert_eq!(c.input, "acosh(1)");
        assert_eq!(result(&c), 0.0);
    }

    #[test]
    fn memory_keys() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("5", false), Eval, MemAdd(-1.0), MemAdd(-1.0), Clear, MemRecall, Ins("×", true), Ins("2", false), Eval]);
        assert_eq!(c.input, "M×2");
        assert_eq!(result(&c), -20.0);
        press(&mut c, &ctx, &[MemClear]);
        assert_eq!(c.memory, 0.0);
    }

    #[test]
    fn angle_toggle_reevaluates() {
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Trig("cos"), Ins("π", false), Right, Eval]);
        assert!((result(&c) - 0.99849714986386).abs() < 1e-12); // cos(π°)
        press(&mut c, &ctx, &[Angle]);
        assert_eq!(result(&c), -1.0); // cos(π rad)
    }

    #[test]
    fn review_round_two_keys() {
        // e key then +1: 2ℯ+1, not 2×10^1
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Shift, Ins("π", false)]); // shift+π → ℯ
        let (mut c2, ctx2) = calc();
        press(&mut c2, &ctx2, &[Ins("2", false)]);
        c2.run(FN_ROWS[2][4].alt_act.unwrap(), &ctx2);
        press(&mut c2, &ctx2, &[Ins("+", true), Ins("1", false), Eval]);
        assert!((result(&c2) - (2.0 * std::f64::consts::E + 1.0)).abs() < 1e-12);
        let _ = &mut c;
        // 2, 10ˣ, 3 = 2×10³
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Ins("10^(", false), Ins("3", false), Eval]);
        assert_eq!(result(&c), 2000.0);
        // 3, MR with M = 4 → 12; memory keeps full precision
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("4", false), Eval, MemAdd(1.0), Ins("3", false), MemRecall, Eval]);
        assert_eq!(result(&c), 12.0);
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("1", false), Ins("÷", true), Ins("3", false), Eval, MemClear, MemAdd(1.0), MemRecall, Ins("×", true), Ins("3", false), Eval]);
        assert_eq!(result(&c), 1.0);
        // DRG keeps the chain: 5 = , +3 = 8, DRG → still 8, one history entry
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("5", false), Eval, Ins("+", true), Ins("3", false), Eval, Angle]);
        assert_eq!(result(&c), 8.0);
        assert_eq!(c.history.len(), 2);
        // DRG re-evaluation that fails shows the error and restores Ans
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Angle, Ins("7", false), Eval, Ins("tan(", false), Ins("9", false), Ins("0", false), Right, Eval]);
        let ans_before = c.shown_ans;
        press(&mut c, &ctx, &[Angle]);
        assert!(matches!(c.outcome, Some(Outcome::MathError(_))));
        assert!(!c.just_evaluated);
        assert_eq!(c.ans, ans_before);
    }

    #[test]
    fn review_round_three() {
        // fraction key after ÷ and inside a power stays one fraction
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("3", false), Ins("÷", true), Frac, Ins("1", false), Right, Ins("2", false), Eval]);
        assert_eq!(result(&c), 6.0);
        // √9 ▶ then fraction key after ")" is an ordinary "/": √(9)/(4) = 0.75
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("√(", false), Ins("9", false), Right, Frac, Ins("(", false), Ins("4", false), Eval]);
        assert_eq!(result(&c), 0.75);
        // DRG redo keeps the M it used
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("5", false), Eval, MemAdd(1.0), MemRecall, Ins("×", true), Ins("2", false), Eval, MemAdd(1.0), Angle]);
        assert_eq!(result(&c), 10.0);
        // labels can't be misread
        assert_eq!(readable("2ℯ+1"), "2·e+1");
        assert_eq!(readable("(1)⁄(2)"), "(1)/(2)");
    }

    #[test]
    fn brackets_around_fractions() {
        // fraction key, 2 ▶ 3 ▶ x² = (2/3)², not 2/3²
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Frac, Ins("2", false), Right, Ins("3", false), Right, Ins("²", true), Eval]);
        assert!((result(&c) - 4.0 / 9.0).abs() < 1e-15);
        // ( fraction 2 ▶ 3 ▶ ) ^ 2
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("(", false), Frac, Ins("2", false), Right, Ins("3", false), Right, Ins(")", true), Ins("^(", true), Ins("2", false), Eval]);
        assert!((result(&c) - 4.0 / 9.0).abs() < 1e-15);
        // typed 2/3 then a ")" with nothing open wraps it: (2/3)²
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Ins("/", true), Ins("3", false), Ins(")", true), Ins("²", true), Eval]);
        assert_eq!(c.input, "(2/3)²");
        assert!((result(&c) - 4.0 / 9.0).abs() < 1e-15);
        // keyboard style "(2/3)^2" with auto-paired brackets
        let (mut c, ctx) = calc();
        for t in ["(", "2", "/", "3", ")", "^", "2"] {
            c.insert(t, "+-*/^!%×÷−²³)".contains(t));
        }
        c.run(Eval, &ctx);
        assert_eq!(c.input, "(2/3)^2");
        assert!((result(&c) - 4.0 / 9.0).abs() < 1e-15);
        // …and a plain 2/3² still means 2/9
        let (mut c, ctx) = calc();
        press(&mut c, &ctx, &[Ins("2", false), Ins("/", true), Ins("3", false), Ins("²", true), Eval]);
        assert!((result(&c) - 2.0 / 9.0).abs() < 1e-15);
        // a ")" right after a result: (Ans)
        press(&mut c, &ctx, &[Ins(")", true), Ins("²", true), Eval]);
        assert!((result(&c) - 4.0 / 81.0).abs() < 1e-15);
    }

    #[test]
    fn forms_cycle() {
        let (mut c, ctx) = calc();
        c.insert("π(1^7/7-1^3/3)", false);
        c.run(Eval, &ctx);
        assert_eq!(c.forms[c.form_idx].text, "-4π/21");
        press(&mut c, &ctx, &[NextForm]);
        assert_eq!(c.forms[c.form_idx].name, "Decimal");
        press(&mut c, &ctx, &[PrevForm, PrevForm]);
        assert_eq!(c.forms[c.form_idx].name, c.forms.last().unwrap().name);
        // DRG redo keeps the chosen kind of form
        press(&mut c, &ctx, &[NextForm, NextForm, NextForm]);
        let name = c.forms[c.form_idx].name;
        press(&mut c, &ctx, &[Angle]);
        assert_eq!(c.forms[c.form_idx].name, name);
    }

    #[test]
    fn keyboard_caret_opens_exponent_box() {
        let typed = |keys: &[&str], acts: &[Act]| {
            let (mut c, ctx) = calc();
            for k in keys {
                c.type_text(k, &ctx);
            }
            press(&mut c, &ctx, acts);
            c.run(Eval, &ctx);
            (c.input.clone(), result(&c))
        };
        // 4^5/2 typed in a row = 4^(5/2) = 32
        assert_eq!(typed(&["4", "^", "5", "/", "2"], &[]), ("4^(5/2)".into(), 32.0));
        // leave the exponent with → (or by typing ")")
        assert_eq!(typed(&["2", "^", "3"], &[Right, Ins("+", true), Ins("1", false)]).1, 9.0);
        assert_eq!(typed(&["2", "^", "3", ")", "+", "1"], &[]), ("2^(3)+1".into(), 9.0));
        // typing the brackets yourself still works
        assert_eq!(typed(&["2", "^", "(", "1", "/", "2", ")", ")"], &[]).1, 2f64.sqrt());
        // (4^5)/2 when you want it
        assert_eq!(typed(&["4", "^", "5", ")", "/", "2"], &[]).1, 512.0);
    }

    #[test]
    fn errors_are_reported_not_answered() {
        for src in ["1/0", "sqrt(-4)", "ln(0)", "tan(90)", "2+", "(", "10^400"] {
            let (mut c, ctx) = calc();
            c.insert(src, false);
            c.run(Eval, &ctx);
            assert!(!matches!(c.outcome, Some(Outcome::Value(_))), "{src} gave a value");
        }
    }
}
