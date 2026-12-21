# FerroCalc

A desktop scientific calculator written in Rust with [egui](https://github.com/emilk/egui).

## Features

- Styled like a handheld scientific calculator: LCD screen, SHIFT functions printed above the keys, hyp key, cursor keys
- Natural display: the expression is drawn in textbook form as you type (stacked fractions, root signs, raised powers), with empty boxes for parts not filled in yet
- Fraction key: on its own it opens an empty fraction (▶ moves from numerator to denominator); after a number it makes that number the numerator
- Exact answers where possible (`sin(45)` gives √2/2, `0.75` gives 3/4)
- Answer forms: S-D cycles through exact, mixed number, decimal, nearest fraction, scientific, engineering, percent, degrees-minutes-seconds and (for whole numbers) prime factors, binary and hex; SHIFT+S-D lists them all in a side panel
- Type expressions freely or use the keypad; a faint preview shows the answer as you type
- Trig (sin, cos, tan and inverses) in DEG or RAD, hyperbolic functions and their inverses
- ln, log (base 10, or `log(base, x)` base first like logₐb), log2, e^x, 10^x, √, cbrt, `root(n, x)` (index first), x², x³, x^y, 1/x
- n! (gamma for non-integers), nCr, nPr, %, mod, abs, floor, ceil, round, min, max
- Constants π, e, phi, tau, `Ans` for the last result and `M` for memory (MR inserts M, at full precision)
- Implicit multiplication (`2π`, `3(4+1)`, `2sin(30)`) binds tighter than × and ÷, like a Casio: `1÷2π` = 1÷(2π)
- Scientific notation (`1.5E-3`, or the ×10ˣ key)
- Unclosed brackets are closed for you: `sin(30` works
- Typing `^` opens an exponent box like the xʸ key, so `4^5/2` typed in a row is 4^(5/2) = 32; press → or `)` to leave the exponent
- Brackets pair up as you type; `)` steps over a closing bracket, and a `)` with nothing open wraps everything before it, so `2/3` `)` `x²` gives (2/3)²
- Powers after a fraction made with the fraction key apply to the whole fraction (drawn with brackets)
- Memory keys (MC, MR, M+, M−) and a clickable history panel
- After `=`, pressing an operator continues from `Ans`; pressing a digit starts fresh

## Keyboard

| Key | Action |
| --- | --- |
| Enter or `=` | Evaluate |
| Esc | Clear |
| ← / → | Leave the answer screen and edit the expression |
| ↑ / ↓ | Recall earlier expressions |
| Ctrl+F | Fraction |
| Ctrl+R / Ctrl+Shift+R | Square root / cube root |
| Ctrl+S / Ctrl+Shift+S | Squared / cubed |
| Ctrl+I | Reciprocal (x⁻¹) |
| Ctrl+P | π |
| Ctrl+L / Ctrl+N | log / ln |
| Ctrl+D | Switch DEG / RAD |
| Ctrl+T / Ctrl+Shift+T | Next / previous form of the answer (S-D) |
| Ctrl+Shift+F | Panel with every form of the answer |
| Ctrl+H | Toggle history |
| Ctrl+C | Copy the expression, or the answer in the form shown after `=` |

Hover over a key to see its shortcut.

## Build

Download `FerroCalc.exe` from the [Releases page](../../../releases) of the FerroApps repo, or build it:

```
cargo build --release
```

The program is `target\release\ferrocalc.exe`. It runs on any Windows PC without extra installs
(`.cargo/config.toml` links the C runtime into the exe).

Run the tests with `cargo test`.

## Accuracy notes

Numbers are 64-bit floats (about 15–16 significant digits); answers are shown rounded to 12.
Like a decimal handheld, FerroCalc hides binary rounding noise: `0.1+0.2-0.3` is exactly 0,
`floor(0.7×10+0.1×10)` is 8, and `asin(sin(45)×√2)` is 90. An overflow anywhere in a calculation
is an error rather than a silent 0, and fractions/roots are only shown when they equal the
answer to about 14 digits.
