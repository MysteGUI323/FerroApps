//! Auto light: brings a dull or dark picture up gently. It works on brightness
//! and strengthens colours only a little: pushed as hard as the light, they
//! turn garish and show the webcam's patches of false colour.

use std::time::Duration;

use crate::clean::brightness;
use crate::frame::Frame;
use crate::wide::wide;

/// Where the middle of the picture should end up, as a share of white.
const MIDDLE: f32 = 0.42;
/// The most the shadows are lifted: 1 doubles the darkest ones.
const MOST_LIFT: f32 = 1.0;
/// Haze up to this level is taken as black.
const MOST_BLACK: f32 = 48.0;
/// The brightest parts go up to here, if they are at least `LEAST_WHITE`.
const WHITE: f32 = 245.0;
const LEAST_WHITE: f32 = 170.0;
/// A picture whose brightest parts are below the first is as good as black
/// and left alone; from the second on it gets the full treatment.
const TOO_DARK: (f32, f32) = (30.0, 90.0);
/// About how long a change of light takes to settle, in seconds.
const SETTLE: f32 = 0.8;

/// What to do to every level: stretch it, then lift the shadows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Curve {
    black: f32,
    stretch: f32,
    lift: f32,
}

const PLAIN: Curve = Curve {
    black: 0.0,
    stretch: 1.0,
    lift: 0.0,
};

/// Adjusts successive frames of one webcam.
#[derive(Default)]
pub struct AutoLight {
    /// The curve in use, and when it was last moved.
    now: Option<(Curve, Duration)>,
}

impl AutoLight {
    /// Adjust `f` in place, shown at `now` on any steady clock.
    pub fn apply(&mut self, f: &mut Frame, now: Duration) {
        let Some(want) = wanted(f) else { return };
        let curve = match self.now {
            Some((c, then)) => {
                let passed = now.saturating_sub(then).as_secs_f32();
                c.towards(want, 1.0 - (-passed / SETTLE).exp())
            }
            None => want,
        };
        self.now = Some((curve, now));
        if curve != PLAIN {
            curve.apply(f);
        }
    }
}

impl Curve {
    fn towards(self, to: Curve, share: f32) -> Curve {
        let mix = |a: f32, b: f32| a + (b - a) * share;
        Curve {
            black: mix(self.black, to.black),
            stretch: mix(self.stretch, to.stretch),
            lift: mix(self.lift, to.lift),
        }
    }

    fn apply(self, f: &mut Frame) {
        // See `bend` for the units; the clamps only guard the 16-bit limits.
        let stretch = (self.stretch * 4096.0).clamp(0.0, 32767.0) as u16;
        let black = (self.black * self.stretch * 16.0).clamp(0.0, 4080.0) as i16;
        let lift = (self.lift * 16384.0).clamp(0.0, 16384.0) as i16;
        let colour = self.stretch.sqrt() * (1.0 + 0.3 * self.lift);
        let colour = (colour * 8192.0).clamp(0.0, 32767.0) as i16;
        bend(f, stretch, black, lift, colour);
    }
}

/// The curve that suits this picture, or None if there is nothing in it.
fn wanted(f: &Frame) -> Option<Curve> {
    let w = f.width as usize;
    if w == 0 {
        return None;
    }
    // A pixel in sixteen is plenty. The middle, where people sit, counts triple.
    let mut count = [0u32; 256];
    for row in f.data.chunks_exact(w * 4).step_by(4) {
        for (x, &[b, g, r, _]) in row.as_chunks::<4>().0.iter().enumerate().step_by(4) {
            let level = (19 * b as u32 + 183 * g as u32 + 54 * r as u32) >> 8;
            let middle = (w / 4..w - w / 4).contains(&x);
            count[level as usize] += if middle { 3 } else { 1 };
        }
    }
    let total: u32 = count.iter().sum();
    if total == 0 {
        return None;
    }
    let level_at = |share: f32| {
        let mut left = (total as f32 * share) as u32;
        let found = count.iter().position(|&n| {
            let here = left < n;
            left = left.saturating_sub(n);
            here
        });
        found.unwrap_or(255) as f32
    };
    let (dark, middle, bright) = (level_at(0.01), level_at(0.5), level_at(0.99));

    let black = dark.min(MOST_BLACK);
    let stretch = WHITE.max(bright) / (bright.max(LEAST_WHITE) - black);
    let m = ((middle - black) * stretch / 255.0).clamp(0.01, 0.99);
    let lift = ((MIDDLE - m) / (m * (1.0 - m))).clamp(0.0, MOST_LIFT);
    let ideal = Curve {
        black,
        stretch,
        lift,
    };
    let (none, full) = TOO_DARK;
    Some(PLAIN.towards(ideal, ((bright - none) / (full - none)).clamp(0.0, 1.0)))
}

/// The top half of a product, which the CPU does for many pixels at once.
#[inline(always)]
fn times(a: i16, b: i16) -> i16 {
    ((a as i32 * b as i32) >> 16) as i16
}

wide! {
/// Levels are worked on in 1/16ths: `stretch` is in 1/4096ths, `black` in
/// 1/16ths, `lift` in 1/16384ths and `colour` in 1/8192ths.
fn bend(f: &mut Frame, stretch: u16, black: i16, lift: i16, colour: i16) {
    const TOP: i16 = 255 * 16;
    let w = f.width as usize;
    let mut light = vec![[0i16; 2]; w];
    for row in f.data.chunks_exact_mut(w * 4) {
        let px = row.as_chunks_mut::<4>().0;
        for (l, &[b, g, r, _]) in light.iter_mut().zip(px.iter()) {
            let was = brightness(b, g, r);
            let wide = (((was as u16) << 4) as u32 * stretch as u32) >> 16;
            let x = (wide as i16 - black).clamp(0, TOP);
            // Most lift in the shadows, none at black or white.
            *l = [was, x + times(times(x << 3, (TOP - x) << 3), lift)];
        }
        for (p, &[was, now]) in px.iter_mut().zip(&light) {
            let bent = |c: u8| {
                let tint = times((((c as i16) << 4) - was) << 3, colour);
                ((now + tint + 8) >> 4).clamp(0, 255) as u8
            };
            *p = [bent(p[0]), bent(p[1]), bent(p[2]), 255];
        }
    }
}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture whose levels run evenly from `low` to `high`.
    fn ramp(low: u8, high: u8) -> Frame {
        let mut f = Frame::new(256, 64);
        for (i, p) in f.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = low as usize + (high - low) as usize * (i % 256) / 255;
            *p = [v as u8, v as u8, v as u8, 255];
        }
        f
    }

    fn levels(f: &Frame) -> Vec<u8> {
        f.data[..256 * 4].iter().step_by(4).copied().collect()
    }

    fn lit(mut f: Frame) -> Vec<u8> {
        AutoLight::default().apply(&mut f, Duration::ZERO);
        assert!(f.data.iter().skip(3).step_by(4).all(|&a| a == 255));
        levels(&f)
    }

    #[test]
    fn a_dull_picture_gains_range() {
        let v = lit(ramp(28, 150));
        assert!(v[0] <= 5 && v[255] >= 200, "{} to {}", v[0], v[255]);
        assert!(v[128] >= 100, "the middle is {}", v[128]);
    }

    #[test]
    fn a_good_picture_barely_changes() {
        for (before, after) in levels(&ramp(0, 250)).iter().zip(lit(ramp(0, 250))) {
            assert!(before.abs_diff(after) <= 3, "{before} -> {after}");
        }
    }

    #[test]
    fn levels_keep_their_order() {
        for (low, high) in [(0, 255), (28, 150), (0, 60), (90, 110), (200, 255)] {
            assert!(lit(ramp(low, high)).is_sorted(), "{low} to {high}");
        }
    }

    #[test]
    fn a_covered_lens_stays_dark() {
        assert_eq!(lit(ramp(0, 20)), levels(&ramp(0, 20)));
    }

    #[test]
    fn plain_white_stays_white() {
        assert!(lit(ramp(255, 255)).iter().all(|&v| v >= 250));
    }

    #[test]
    fn a_change_of_light_settles_gradually() {
        let mut a = AutoLight::default();
        let middle = |a: &mut AutoLight, ms: u64| {
            let mut f = ramp(0, 120);
            a.apply(&mut f, Duration::from_millis(ms));
            levels(&f)[128]
        };
        a.apply(&mut ramp(0, 250), Duration::ZERO);
        let first = middle(&mut a, 33);
        assert!(first.abs_diff(60) <= 6, "jumped to {first}");
        let mut last = first;
        for i in 2..150 {
            let v = middle(&mut a, i * 33);
            assert!(v >= last && v - last <= 6, "{last} -> {v}");
            last = v;
        }
        assert!(last >= 90, "settled at {last}");
    }

    #[test]
    fn an_empty_picture_is_fine() {
        AutoLight::default().apply(&mut Frame::new(0, 0), Duration::ZERO);
        AutoLight::default().apply(&mut Frame::new(1, 1), Duration::ZERO);
    }

    #[test]
    fn the_quick_sums_match_the_formula() {
        for (black, stretch, lift) in [(0.0, 1.0, 0.0), (28.0, 1.7, 0.6), (48.0, 2.1, 1.0)] {
            let curve = Curve {
                black,
                stretch,
                lift,
            };
            let mut f = ramp(0, 255);
            curve.apply(&mut f);
            for (level, got) in levels(&f).into_iter().enumerate() {
                let x = ((level as f32 - black) * stretch / 255.0).clamp(0.0, 1.0);
                let want = (x + lift * x * (1.0 - x)) * 255.0;
                assert!((want - got as f32).abs() <= 1.0, "{level}: {want} {got}");
            }
        }
    }

    #[test]
    fn colours_stay_natural() {
        // A dim, warm wall with something brighter in view.
        let mut f = ramp(20, 120);
        for p in f.data.as_chunks_mut::<4>().0.iter_mut().skip(256 * 16) {
            *p = [30, 45, 60, 255];
        }
        AutoLight::default().apply(&mut f, Duration::ZERO);
        let [b, g, r, _] = f.data.as_chunks::<4>().0[256 * 20];
        assert!(g >= 55, "it is brighter than 45: {g}");
        assert!(b < g && g < r, "still warm: {b} {g} {r}");
        assert!(r - b <= 60, "not garish: {b} {g} {r}");
    }
}
