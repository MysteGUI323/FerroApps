//! Brightness and contrast.

use serde::{Deserialize, Serialize};

use crate::frame::Frame;
use crate::wide::wide;

/// Picture adjustments, each in [-1, 1]; 0 leaves the picture as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    pub brightness: f32,
    pub contrast: f32,
}

impl Tone {
    /// Both values clamped to [-1, 1] (NaN -> 0).
    pub fn sanitized(self) -> Tone {
        let fix = |v: f32| if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) };
        Tone {
            brightness: fix(self.brightness),
            contrast: fix(self.contrast),
        }
    }

    /// Adjust a picture in place. Contrast runs from half to double around
    /// mid grey, then brightness adds or takes up to 100 levels.
    pub fn apply(self, f: &mut Frame) {
        let t = self.sanitized();
        if t == Tone::default() {
            return;
        }
        // In 1/64ths, so the product fits 16 bits and many pixels go at once.
        let gain = (t.contrast.exp2() * 64.0).round() as i16;
        let lift = 128 + (t.brightness * 100.0).round() as i16;
        adjust(&mut f.data, gain, lift);
    }
}

wide! {
fn adjust(data: &mut [u8], gain: i16, lift: i16) {
    // Every byte alike, then alpha put right: far quicker than skipping it.
    for px in data.chunks_mut(4096) {
        for c in px.iter_mut() {
            *c = ((((*c as i16 - 128) * gain + 32) >> 6) + lift).clamp(0, 255) as u8;
        }
        for p in px.as_chunks_mut::<4>().0 {
            *p = (u32::from_le_bytes(*p) | 0xFF00_0000).to_le_bytes();
        }
    }
}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adjusted(level: u8, brightness: f32, contrast: f32) -> u8 {
        let mut f = Frame::new(3, 1);
        f.data.fill(level);
        Tone {
            brightness,
            contrast,
        }
        .apply(&mut f);
        assert!(
            f.data
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2])
        );
        f.data[0]
    }

    #[test]
    fn neutral_leaves_the_picture_alone() {
        let mut f = Frame::new(256, 1);
        for (i, b) in f.data.iter_mut().enumerate() {
            *b = i as u8;
        }
        let before = f.clone();
        Tone::default().apply(&mut f);
        assert_eq!(f, before);
    }

    #[test]
    fn brightness_shifts_every_level() {
        assert_eq!(adjusted(100, 0.5, 0.0), 150);
        assert_eq!(adjusted(100, -0.5, 0.0), 50);
        assert_eq!(adjusted(250, 1.0, 0.0), 255, "stops at white");
        assert_eq!(adjusted(5, -1.0, 0.0), 0, "stops at black");
    }

    #[test]
    fn contrast_spreads_or_flattens_around_mid_grey() {
        assert_eq!(adjusted(128, 0.0, 1.0), 128);
        assert_eq!(adjusted(168, 0.0, 1.0), 208);
        assert_eq!(adjusted(88, 0.0, 1.0), 48);
        assert_eq!(adjusted(168, 0.0, -1.0), 148);
        assert_eq!(adjusted(0, 0.0, 1.0), 0);
        assert_eq!(adjusted(255, 0.0, 1.0), 255);
    }

    #[test]
    fn the_picture_stays_opaque() {
        let mut f = Frame::new(2, 1);
        f.data = vec![10, 20, 30, 255, 40, 50, 60, 255];
        Tone {
            brightness: -1.0,
            contrast: -1.0,
        }
        .apply(&mut f);
        assert_eq!((f.data[3], f.data[7]), (255, 255));
    }

    #[test]
    fn odd_values_are_tamed() {
        let t = Tone {
            brightness: f32::NAN,
            contrast: 9.0,
        }
        .sanitized();
        assert_eq!((t.brightness, t.contrast), (0.0, 1.0));
    }
}
