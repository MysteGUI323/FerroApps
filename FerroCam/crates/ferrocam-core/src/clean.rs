//! Cleans up a webcam's picture: the squares and drifting blotches its
//! compression leaves behind, then a light sharpen.

use crate::frame::Frame;
use crate::wide::wide;

/// Levels are kept in 1/16ths, so repeated blending doesn't lose shades.
const ONE: i16 = 16;
/// The smoothing is worked out for cells of this many pixels each way.
const CELL: usize = 4;
/// Webcams compress in blocks this big.
const BLOCK: usize = 8;
/// Variations up to about this many levels are blotches, not detail.
const BLOTCH: f32 = 3.0;
/// A still area takes this share of each new frame.
const STILL: f32 = 1.0 / 8.0;
/// An area changing by less than the first (levels) is still, by more than
/// the second is moving.
const AREA_MOVES: (f32, f32) = (1.5, 4.0);
/// The same for a single pixel, which is noisier.
const PIXEL_MOVES: (f32, f32) = (4.0, 10.0);
/// Smaller pictures have nothing to work with.
const SMALLEST: usize = 16;

/// Cleans successive frames of one webcam. Works on brightness only; colours
/// follow it.
#[derive(Default)]
pub struct Cleaner {
    size: (usize, usize),
    /// This frame's brightness.
    luma: Vec<i16>,
    /// The brightness given out last time; empty before the first frame.
    shown: Vec<i16>,
    cells: Cells,
}

/// One value per cell, `wide` by `high`.
#[derive(Default)]
struct Cells {
    wide: usize,
    high: usize,
    mean: Vec<f32>,
    square: Vec<f32>,
    change: Vec<f32>,
    scratch: Vec<f32>,
}

impl Cleaner {
    /// Clean `f` in place, using what earlier frames showed.
    pub fn clean(&mut self, f: &mut Frame) {
        let size = (f.width as usize, f.height as usize);
        let (w, h) = size;
        if w.min(h) < SMALLEST || f.data.len() < w * h * 4 {
            return;
        }
        let first = self.size != size;
        if first {
            *self = Cleaner {
                size,
                luma: vec![0; w * h],
                shown: vec![0; w * h],
                cells: Cells::new(w, h),
            };
        }
        read_luma(f, &mut self.luma);
        soften_squares(&mut self.luma, w);
        measure(&self.luma, &self.shown, w, &mut self.cells);
        self.cells.plan(first);
        smooth(&self.luma, &mut self.shown, w, &self.cells);
        write_luma(f, &self.shown);
    }
}

impl Cells {
    fn new(w: usize, h: usize) -> Cells {
        let (wide, high) = (w.div_ceil(CELL), h.div_ceil(CELL));
        let plane = || vec![0.0; wide * high];
        Cells {
            wide,
            high,
            mean: plane(),
            square: plane(),
            change: plane(),
            scratch: plane(),
        }
    }

    /// Turn the measurements into a recipe per cell: afterwards a pixel `p`
    /// becomes `square * p + mean`, and `change` is the share of it to take.
    fn plan(&mut self, first: bool) {
        for (plane, reach) in [
            (&mut self.mean, 2),
            (&mut self.square, 2),
            (&mut self.change, 1),
        ] {
            box_blur(plane, &mut self.scratch, self.wide, reach);
        }
        let blotch = (BLOTCH * ONE as f32).powi(2);
        for (m, s) in self.mean.iter_mut().zip(&mut self.square) {
            let variance = (*s - *m * *m).max(0.0);
            // Near 1 where there is detail to keep, near 0 on flat areas.
            let keep = variance / (variance + blotch);
            (*s, *m) = (keep, *m * (1.0 - keep));
        }
        for plane in [&mut self.mean, &mut self.square] {
            box_blur(plane, &mut self.scratch, self.wide, 2);
        }
        let (still, moving) = AREA_MOVES;
        for c in &mut self.change {
            let moved = (c.abs() / ONE as f32 - still) / (moving - still);
            *c = if first { 1.0 } else { moved.clamp(STILL, 1.0) };
        }
    }
}

wide! {
fn read_luma(f: &Frame, luma: &mut [i16]) {
    for (l, &[b, g, r, _]) in luma.iter_mut().zip(f.data.as_chunks::<4>().0) {
        *l = brightness(b, g, r);
    }
}
}

/// BT.709 brightness, in 1/16ths of a level.
#[inline(always)]
pub(crate) fn brightness(b: u8, g: u8, r: u8) -> i16 {
    ((19 * b as u16 + 183 * g as u16 + 54 * r as u16) >> 4) as i16
}

/// How far to move the two pixels each side of a block's edge to hide a step
/// there: zero where the step is too big, or the surroundings too busy, to be
/// the compression's doing. `p` runs across the edge.
#[inline(always)]
fn soften(p: [i16; 4]) -> [i16; 2] {
    let step = p[2] - p[1];
    let flat =
        step.abs() < 6 * ONE && (p[1] - p[0]).abs() < 3 * ONE && (p[3] - p[2]).abs() < 3 * ONE;
    let step = if flat { step } else { 0 };
    // About a third for the nearest pixel, an eighth for the next.
    [(step * 5) >> 4, step >> 3]
}

wide! {
/// Smooth away the steps on the webcam's compression grid.
fn soften_squares(luma: &mut [i16], w: usize) {
    for row in luma.chunks_exact_mut(w) {
        for x in (BLOCK..w - 1).step_by(BLOCK) {
            let p = &mut row[x - 2..x + 2];
            let [near, far] = soften([p[0], p[1], p[2], p[3]]);
            p[0] += far;
            p[1] += near;
            p[2] -= near;
            p[3] -= far;
        }
    }
    let h = luma.len() / w;
    for y in (BLOCK..h - 1).step_by(BLOCK) {
        let rows = &mut luma[(y - 2) * w..(y + 2) * w];
        let (above, below) = rows.split_at_mut(2 * w);
        let ((a, b), (c, d)) = (above.split_at_mut(w), below.split_at_mut(w));
        for (((a, b), c), d) in a.iter_mut().zip(b).zip(c).zip(d) {
            let [near, far] = soften([*a, *b, *c, *d]);
            *a += far;
            *b += near;
            *c -= near;
            *d -= far;
        }
    }
}
}

wide! {
/// Each cell's average brightness, average square, and change since `shown`.
fn measure(luma: &[i16], shown: &[i16], w: usize, cells: &mut Cells) {
    let mut sums = vec![[0i32; 3]; cells.wide];
    let rows = luma.chunks(w * CELL).zip(shown.chunks(w * CELL));
    for (cy, (now, before)) in rows.enumerate() {
        sums.fill([0; 3]);
        let add = |sum: &mut [i32; 3], now: &[i16], before: &[i16]| {
            for (&n, &b) in now.iter().zip(before) {
                let (n, b) = (n as i32, b as i32);
                sum[0] += n;
                sum[1] += n * n;
                sum[2] += n - b;
            }
        };
        for (now, before) in now.chunks_exact(w).zip(before.chunks_exact(w)) {
            let (now, now_rest) = now.as_chunks::<CELL>();
            let (before, before_rest) = before.as_chunks::<CELL>();
            for ((sum, n), b) in sums.iter_mut().zip(now).zip(before) {
                add(sum, n, b);
            }
            if !now_rest.is_empty() {
                add(&mut sums[now.len()], now_rest, before_rest);
            }
        }
        let high = now.len() / w;
        let at = cy * cells.wide;
        for (cx, sum) in sums.iter().enumerate() {
            let share = 1.0 / (high * CELL.min(w - cx * CELL)) as f32;
            cells.mean[at + cx] = sum[0] as f32 * share;
            cells.square[at + cx] = sum[1] as f32 * share;
            cells.change[at + cx] = sum[2] as f32 * share;
        }
    }
}
}

wide! {
/// Average each value with its neighbours up to `reach` away, both ways.
fn box_blur(plane: &mut [f32], scratch: &mut [f32], w: usize, reach: usize) {
    let h = plane.len() / w;
    let share = 1.0 / (2 * reach + 1) as f32;
    for (y, out) in scratch.chunks_exact_mut(w).enumerate() {
        out.fill(0.0);
        for dy in 0..=2 * reach {
            let from = (y + dy).saturating_sub(reach).min(h - 1);
            for (o, &p) in out.iter_mut().zip(&plane[from * w..][..w]) {
                *o += p * share;
            }
        }
    }
    let mut padded = vec![0.0; w + 2 * reach];
    for (row, out) in scratch.chunks_exact(w).zip(plane.chunks_exact_mut(w)) {
        padded[..reach].fill(row[0]);
        padded[reach..reach + w].copy_from_slice(row);
        padded[reach + w..].fill(row[w - 1]);
        out.fill(0.0);
        for dx in 0..=2 * reach {
            for (o, &p) in out.iter_mut().zip(&padded[dx..]) {
                *o += p * share;
            }
        }
    }
}
}

/// Spread one row of a cell plane over the pixels, blending sideways between
/// cell centres. The end cells stand in for the neighbours they don't have.
#[inline(always)]
fn spread(cells: &[f32], padded: &mut [f32], out: &mut [f32]) {
    const BEFORE: [f32; CELL] = [0.375, 0.125, 0.0, 0.0];
    const HERE: [f32; CELL] = [0.625, 0.875, 0.875, 0.625];
    const AFTER: [f32; CELL] = [0.0, 0.0, 0.125, 0.375];
    let n = cells.len();
    padded[0] = cells[0];
    padded[1..=n].copy_from_slice(cells);
    padded[n + 1] = cells[n - 1];
    let around = padded.windows(3);
    for (out, c) in out.as_chunks_mut::<CELL>().0.iter_mut().zip(around) {
        for i in 0..CELL {
            out[i] = c[0] * BEFORE[i] + c[1] * HERE[i] + c[2] * AFTER[i];
        }
    }
}

wide! {
/// Smooth `luma` by each cell's recipe and blend it into `shown`.
fn smooth(luma: &[i16], shown: &mut [i16], w: usize, cells: &Cells) {
    let mut padded = vec![0.0; cells.wide + 2];
    let planes = [&cells.square, &cells.mean, &cells.change];
    // The recipe at the cell centres above and below the current pixel row.
    let row = || vec![0.0f32; cells.wide * CELL];
    let mut above = [row(), row(), row()];
    let mut below = [row(), row(), row()];
    let mut here = [row(), row(), row()];
    let mut fill = |to: &mut [Vec<f32>; 3], cy: usize| {
        let at = cy.min(cells.high - 1) * cells.wide;
        for (to, plane) in to.iter_mut().zip(planes) {
            spread(&plane[at..][..cells.wide], &mut padded, to);
        }
    };
    fill(&mut above, 0);
    fill(&mut below, 0);

    let rows = luma.chunks_exact(w).zip(shown.chunks_exact_mut(w));
    for (y, (now, shown)) in rows.enumerate() {
        // Cell `cy`'s centre lies between its second and third pixel rows.
        if y % CELL == CELL / 2 {
            std::mem::swap(&mut above, &mut below);
            fill(&mut below, y / CELL + 1);
        }
        let t = (((y + CELL / 2) % CELL) as f32 + 0.5) / CELL as f32;
        for ((here, a), b) in here.iter_mut().zip(&above).zip(&below) {
            for ((h, &a), &b) in here.iter_mut().zip(a).zip(b) {
                *h = a + (b - a) * t;
            }
        }
        let [keep, base, share] = &here;
        blend(shown, now, keep, base, share);
    }
}
}

/// Move one row of `shown` towards the smoothed `now`.
#[inline(always)]
fn blend(shown: &mut [i16], now: &[i16], keep: &[f32], base: &[f32], share: &[f32]) {
    // Adding this leaves the nearest whole number in a float's lowest bits.
    // `as` would check every value for overflow, at three times the cost.
    const WHOLE: f32 = 1.5 * (1 << 23) as f32;
    let (still, moving) = PIXEL_MOVES;
    let slope = 1.0 / ((moving - still) * ONE as f32);
    let offset = still / (moving - still);
    let w = shown.len();
    let (now, keep, base, share) = (&now[..w], &keep[..w], &base[..w], &share[..w]);
    for i in 0..w {
        let was = shown[i] as f32;
        let change = keep[i] * now[i] as f32 + base[i] - was;
        let share = share[i].max(change.abs() * slope - offset).min(1.0);
        shown[i] = (was + change * share + WHOLE).to_bits() as i16;
    }
}

wide! {
/// Give the frame the cleaned brightness, lightly sharpened.
fn write_luma(f: &mut Frame, shown: &[i16]) {
    let (w, h) = (f.width as usize, f.height as usize);
    let mut lines = vec![0i16; w + 2];
    let mut delta = vec![0i16; w];
    for (y, row) in f.data.chunks_exact_mut(w * 4).take(h).enumerate() {
        let line = |y: usize| &shown[y * w..][..w];
        let (above, here, below) = (line(y.saturating_sub(1)), line(y), line((y + 1).min(h - 1)));
        for (((l, &a), &m), &b) in lines[1..].iter_mut().zip(above).zip(here).zip(below) {
            *l = (a + 2 * m + b + 2) >> 2;
        }
        lines[0] = lines[1];
        lines[w + 1] = lines[w];
        let px = row.as_chunks_mut::<4>().0;
        let around = lines.iter().zip(&lines[1..]).zip(&lines[2..]);
        for (((d, &s), ((&l, &m), &r)), &[b, g, r8, _]) in
            delta.iter_mut().zip(here).zip(around).zip(px.iter())
        {
            let detail = s - ((l + 2 * m + r + 2) >> 2);
            // Leave the faintest detail alone: it is mostly noise.
            let beyond = detail - detail.clamp(-ONE, ONE);
            let sharper = (beyond >> 1).clamp(-8 * ONE, 8 * ONE);
            *d = (s + sharper - brightness(b, g, r8) + ONE / 2) >> 4;
        }
        for (p, &d) in px.iter_mut().zip(&delta) {
            let add = |c: u8| (c as i16 + d).clamp(0, 255) as u8;
            *p = [add(p[0]), add(p[1]), add(p[2]), 255];
        }
    }
}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, level: impl Fn(u32, u32) -> u8) -> Frame {
        let mut f = Frame::new(w, h);
        for (i, p) in f.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = level(i as u32 % w, i as u32 / w);
            *p = [v, v, v, 255];
        }
        f
    }

    fn at(f: &Frame, x: u32, y: u32) -> i32 {
        f.data[((y * f.width + x) * 4) as usize] as i32
    }

    /// Repeatable noise from -reach to +reach.
    fn noise(x: u32, y: u32, t: u32, reach: i32) -> i32 {
        let mut n =
            x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA6B) ^ t.wrapping_mul(0x27D4_EB2F);
        n = (n ^ (n >> 15)).wrapping_mul(0x2C1B_3C6D);
        n = (n ^ (n >> 12)).wrapping_mul(0x297A_2D39);
        ((n ^ (n >> 15)) % (2 * reach as u32 + 1)) as i32 - reach
    }

    fn spread_of(f: &Frame) -> f64 {
        let v: Vec<f64> = f.data.iter().step_by(4).map(|&v| v as f64).collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        (v.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    }

    #[test]
    fn compression_squares_fade() {
        // Neighbouring squares four levels apart, like a checkerboard.
        let mut f = picture(64, 64, |x, y| 100 + 4 * ((x / 8 + y / 8) % 2) as u8);
        Cleaner::default().clean(&mut f);
        let worst = (1..64)
            .map(|x| (at(&f, x, 20) - at(&f, x - 1, 20)).abs())
            .max();
        assert!(worst <= Some(1), "a step of {worst:?} is left");
    }

    #[test]
    fn noise_on_a_wall_calms_down() {
        let mut c = Cleaner::default();
        let mut last = Frame::new(0, 0);
        let mut before = 0.0;
        for t in 0..20 {
            last = picture(96, 64, |x, y| (110 + noise(x, y, t, 4)) as u8);
            before = spread_of(&last);
            c.clean(&mut last);
        }
        let after = spread_of(&last);
        assert!(after < before / 4.0, "{before} -> {after}");
    }

    #[test]
    fn a_real_edge_stays_sharp() {
        for edge in [30, 32] {
            let mut c = Cleaner::default();
            let mut f = Frame::new(0, 0);
            for _ in 0..5 {
                f = picture(64, 64, |x, _| if x < edge { 60 } else { 160 });
                c.clean(&mut f);
            }
            let step = at(&f, edge, 30) - at(&f, edge - 1, 30);
            assert!(step >= 95, "edge at {edge}: {step} of 100 left");
            assert!((at(&f, 5, 30) - 60).abs() <= 1 && (at(&f, 60, 30) - 160).abs() <= 1);
        }
    }

    #[test]
    fn a_moving_thing_leaves_no_trail() {
        let mut c = Cleaner::default();
        let mut f = Frame::new(0, 0);
        let mut left = 0;
        for t in 0..10 {
            left = 10 + t * 8;
            f = picture(128, 64, |x, y| {
                let inside = (left..left + 20).contains(&x) && (20..44).contains(&y);
                if inside { 170 } else { 80 }
            });
            c.clean(&mut f);
        }
        for x in 0..left - 2 {
            assert!(
                (at(&f, x, 32) - 80).abs() <= 3,
                "{} left at {x}",
                at(&f, x, 32)
            );
        }
        assert!((at(&f, left + 10, 32) - 170).abs() <= 2);
    }

    #[test]
    fn moving_stripes_do_not_blur_together() {
        // Their average never changes, only the pixels do.
        let mut c = Cleaner::default();
        let mut f = Frame::new(0, 0);
        for t in 0..10 {
            f = picture(64, 64, |x, _| if (x + t) % 6 < 3 { 60 } else { 120 });
            c.clean(&mut f);
        }
        let row: Vec<i32> = (20..44).map(|x| at(&f, x, 32)).collect();
        let swing = row.iter().max().unwrap() - row.iter().min().unwrap();
        assert!(swing >= 55, "{row:?}");
    }

    #[test]
    fn a_gentle_slope_is_kept() {
        let mut f = picture(128, 32, |x, _| 40 + x as u8);
        Cleaner::default().clean(&mut f);
        for x in 12..116 {
            assert!((at(&f, x, 16) - 40 - x as i32).abs() <= 1, "at {x}");
        }
    }

    #[test]
    fn colours_and_opacity_are_kept() {
        let mut f = Frame::new(32, 32);
        for p in f.data.as_chunks_mut::<4>().0 {
            *p = [40, 90, 200, 255];
        }
        let before = f.clone();
        Cleaner::default().clean(&mut f);
        assert_eq!(f, before);
    }

    #[test]
    fn a_new_size_starts_afresh() {
        let mut c = Cleaner::default();
        c.clean(&mut picture(64, 64, |_, _| 200));
        let mut f = picture(48, 80, |_, _| 50);
        c.clean(&mut f);
        assert!(f.data.iter().step_by(4).all(|&v| v == 50));
    }

    #[test]
    fn a_new_scene_shows_at_once() {
        let mut c = Cleaner::default();
        c.clean(&mut picture(64, 64, |_, _| 200));
        let mut f = picture(64, 64, |_, _| 50);
        c.clean(&mut f);
        assert_eq!(at(&f, 30, 30), 50);
    }

    #[test]
    fn odd_and_tiny_sizes_are_fine() {
        for (w, h) in [
            (0, 0),
            (1, 1),
            (15, 40),
            (16, 16),
            (17, 19),
            (33, 18),
            (642, 361),
        ] {
            let mut c = Cleaner::default();
            for _ in 0..2 {
                let mut f = picture(w, h, |_, _| 90);
                c.clean(&mut f);
                assert_eq!(f, picture(w, h, |_, _| 90), "{w}x{h}");
            }
        }
    }

    #[test]
    fn black_and_white_stay_put() {
        for v in [0, 255] {
            let mut f = picture(32, 32, |_, _| v);
            Cleaner::default().clean(&mut f);
            assert!(f.data.iter().step_by(4).all(|&p| p == v));
        }
    }
}
