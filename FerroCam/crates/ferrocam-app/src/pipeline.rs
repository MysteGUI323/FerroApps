//! One webcam frame in, the pictures FerroCam needs out, rendering only what
//! someone is using.

use std::sync::Arc;
use std::time::Duration;

use ferrocam_core::shm::{VCAM_HEIGHT, VCAM_WIDTH};
use ferrocam_core::{AutoLight, Cleaner, Frame, Look, render};

/// Betters the webcam's own picture, before it is framed for anyone.
#[derive(Default)]
pub struct Improver {
    // Each remembers earlier frames, which mean nothing once it is turned off.
    cleaner: Option<Cleaner>,
    light: Option<AutoLight>,
}

impl Improver {
    /// Improve `f`, shown at `now` on any steady clock, as the user asked.
    pub fn improve(&mut self, f: &mut Frame, clean_up: bool, auto_light: bool, now: Duration) {
        if !clean_up {
            self.cleaner = None;
        } else {
            self.cleaner.get_or_insert_default().clean(f);
        }
        if !auto_light {
            self.light = None;
        } else {
            self.light.get_or_insert_default().apply(f, now);
        }
    }
}

/// Which pictures are needed for this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    /// The webcam-size picture: the window, photos and recordings.
    pub full: bool,
    /// The 1280x720 picture for the virtual camera (Discord).
    pub vcam: bool,
}

/// Two webcam-size buffers, so the window can hold one while the next frame
/// renders into the other (no copy per frame), plus the 1280x720 picture.
pub struct Outputs {
    full: Arc<Frame>,
    spare: Arc<Frame>,
    vcam: Frame,
    /// How many webcam-size buffers were allocated (two in steady state).
    allocations: u32,
}

impl Outputs {
    pub fn new() -> Outputs {
        Outputs {
            full: Arc::new(Frame::new(0, 0)),
            spare: Arc::new(Frame::new(0, 0)),
            vcam: Frame::new(VCAM_WIDTH, VCAM_HEIGHT),
            allocations: 0,
        }
    }

    /// The newest webcam-size picture.
    pub fn full(&self) -> &Arc<Frame> {
        &self.full
    }

    /// Hand the newest picture to the window; the next frame renders into the
    /// other buffer.
    pub fn publish(&mut self) -> Arc<Frame> {
        let shown = Arc::clone(&self.full);
        std::mem::swap(&mut self.full, &mut self.spare);
        shown
    }
}

/// Render what `want` asks for. Returns the picture for the virtual camera
/// when it was wanted (the full picture itself for a 1280x720 webcam).
pub fn process<'a>(
    src: &Frame,
    look: &Look,
    want: Want,
    out: &'a mut Outputs,
) -> Option<&'a Frame> {
    let vcam_is_full = (src.width, src.height) == (VCAM_WIDTH, VCAM_HEIGHT);
    if want.full || (want.vcam && vcam_is_full) {
        // Every pixel is overwritten, so a buffer the window or the recorder
        // still holds is replaced with a fresh one, never copied.
        let size = (src.width, src.height);
        let reusable = Arc::get_mut(&mut out.full).is_some_and(|f| (f.width, f.height) == size);
        if !reusable {
            out.full = Arc::new(Frame::new(src.width, src.height));
            out.allocations += 1;
        }
        let full = Arc::get_mut(&mut out.full).expect("unshared: just checked or just created");
        draw(src, look, full);
    }
    if !want.vcam {
        return None;
    }
    if vcam_is_full {
        return Some(&out.full);
    }
    draw(src, look, &mut out.vcam);
    Some(&out.vcam)
}

fn draw(src: &Frame, look: &Look, out: &mut Frame) {
    let o = look.orientation_for((src.width, src.height), (out.width, out.height));
    render(src, &o, out);
    look.tone.apply(out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::{Aim, Frame, Rotation, Settings, Tone};
    use std::sync::Arc;

    fn look(s: &Settings) -> Look {
        Look {
            orientation: s.orientation,
            ..Look::default()
        }
    }

    fn test_frame(w: u32, h: u32) -> Frame {
        let mut f = Frame::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                f.data[i] = (x + y * w) as u8;
                f.data[i + 3] = 255;
            }
        }
        f
    }

    fn row(f: &Frame, y: u32) -> Vec<u8> {
        (0..f.width)
            .map(|x| f.data[((y * f.width + x) * 4) as usize])
            .collect()
    }

    const BOTH: Want = Want {
        full: true,
        vcam: true,
    };

    /// Dull, with the webcam's 8-pixel squares.
    fn dull_squares() -> Frame {
        let mut f = Frame::new(64, 64);
        for (i, p) in f.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = 60 + i as u8 % 64 + 4 * ((i % 64 / 8 + i / 64 / 8) % 2) as u8;
            *p = [v, v, v, 255];
        }
        f
    }

    #[test]
    fn each_improvement_can_be_turned_off() {
        let improved = |clean_up, auto_light| {
            let mut f = dull_squares();
            Improver::default().improve(&mut f, clean_up, auto_light, Duration::ZERO);
            f
        };
        let plain = improved(false, false);
        assert_eq!(plain, dull_squares());
        assert_ne!(improved(true, false), plain);
        assert_ne!(improved(false, true), plain);
        assert_ne!(improved(true, true), improved(true, false));
    }

    #[test]
    fn turning_an_improvement_off_forgets_earlier_frames() {
        let mut i = Improver::default();
        i.improve(&mut dull_squares(), true, true, Duration::ZERO);
        i.improve(&mut dull_squares(), false, false, Duration::ZERO);
        assert!(i.cleaner.is_none() && i.light.is_none());
    }

    #[test]
    fn vcam_is_always_1280x720() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        let v = process(&Frame::new(640, 480), &look(&s), BOTH, &mut out).unwrap();
        assert_eq!((v.width, v.height), (1280, 720));
    }

    #[test]
    fn full_keeps_source_size() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        process(&Frame::new(640, 480), &look(&s), BOTH, &mut out);
        assert_eq!((out.full().width, out.full().height), (640, 480));
    }

    #[test]
    fn source_size_change_resizes_outputs() {
        let mut out = Outputs::new();
        process(&Frame::new(640, 480), &Look::default(), BOTH, &mut out);
        process(&Frame::new(1280, 720), &Look::default(), BOTH, &mut out);
        assert_eq!((out.full().width, out.full().height), (1280, 720));
    }

    #[test]
    fn full_is_the_transformed_picture() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.flip_h = true;
        process(&test_frame(4, 2), &look(&s), BOTH, &mut out);
        assert_eq!(row(out.full(), 0), [3, 2, 1, 0]);
    }

    #[test]
    fn a_720p_camera_renders_once_for_both() {
        let mut out = Outputs::new();
        let src = test_frame(1280, 720);
        let v = process(&src, &Look::default(), BOTH, &mut out).unwrap() as *const Frame;
        assert!(
            std::ptr::eq(v, Arc::as_ptr(out.full())),
            "vcam should reuse the full picture"
        );
    }

    #[test]
    fn other_sizes_get_their_own_vcam_picture() {
        let mut out = Outputs::new();
        let v = process(&test_frame(640, 480), &Look::default(), BOTH, &mut out).unwrap()
            as *const Frame;
        assert!(!std::ptr::eq(v, Arc::as_ptr(out.full())));
    }

    #[test]
    fn unwanted_outputs_are_skipped() {
        let mut out = Outputs::new();
        let src = test_frame(640, 480);
        let none = Want {
            full: false,
            vcam: false,
        };
        assert!(process(&src, &Look::default(), none, &mut out).is_none());
        assert_eq!(
            out.full().width,
            0,
            "full was rendered although nobody wanted it"
        );
        let vcam_only = Want {
            full: false,
            vcam: true,
        };
        assert!(process(&src, &Look::default(), vcam_only, &mut out).is_some());
        assert_eq!(out.full().width, 0);
    }

    #[test]
    fn the_window_picture_is_never_overwritten() {
        let mut out = Outputs::new();
        let o = Look::default();
        process(&test_frame(4, 2), &o, BOTH, &mut out);
        let shown = out.publish();
        let before = shown.data.clone();
        let mut other = test_frame(4, 2);
        other.data.fill(99);
        for _ in 0..3 {
            process(&other, &o, BOTH, &mut out);
            let _ = out.publish();
        }
        assert_eq!(shown.data, before);
    }

    #[test]
    fn publishing_alternates_buffers_without_copying() {
        let mut out = Outputs::new();
        let src = test_frame(64, 48);
        process(&src, &Look::default(), BOTH, &mut out);
        let a = out.publish();
        process(&src, &Look::default(), BOTH, &mut out);
        let b = out.publish();
        assert!(!Arc::ptr_eq(&a, &b), "the window's picture was overwritten");
        drop(a);
        drop(b);
        for _ in 0..5 {
            process(&src, &Look::default(), BOTH, &mut out);
            let _ = out.publish();
        }
        assert_eq!(out.allocations, 2, "a new buffer was allocated");
    }

    #[test]
    fn tone_and_aim_reach_both_pictures() {
        let mut out = Outputs::new();
        let mut src = Frame::new(640, 480);
        // Left half dark, right half lighter.
        for (i, p) in src.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p.fill(if i % 640 < 320 { 40 } else { 100 });
        }
        let look = Look {
            tone: Tone {
                brightness: 0.5,
                contrast: 0.0,
            },
            aim: Some(Aim {
                cx: 0.8,
                cy: 0.5,
                zoom: 3.0,
            }),
            ..Look::default()
        };
        let vcam = process(&src, &look, BOTH, &mut out).unwrap();
        assert!(row(vcam, 360).iter().all(|&v| v == 150));
        assert!(row(out.full(), 240).iter().all(|&v| v == 150));
    }
}
