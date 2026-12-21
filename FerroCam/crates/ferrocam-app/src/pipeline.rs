//! One webcam frame in, the pictures FerroCam needs out, rendering only what
//! someone is using.

use std::sync::Arc;

use ferrocam_core::shm::{VCAM_HEIGHT, VCAM_WIDTH};
use ferrocam_core::{Frame, Orientation, render};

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
    o: &Orientation,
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
        render(src, o, full);
    }
    if !want.vcam {
        return None;
    }
    if vcam_is_full {
        return Some(&out.full);
    }
    render(src, o, &mut out.vcam);
    Some(&out.vcam)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::{Frame, Rotation, Settings};
    use std::sync::Arc;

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

    #[test]
    fn vcam_is_always_1280x720() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        let v = process(&Frame::new(640, 480), &s.orientation, BOTH, &mut out).unwrap();
        assert_eq!((v.width, v.height), (1280, 720));
    }

    #[test]
    fn full_keeps_source_size() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        process(&Frame::new(640, 480), &s.orientation, BOTH, &mut out);
        assert_eq!((out.full().width, out.full().height), (640, 480));
    }

    #[test]
    fn source_size_change_resizes_outputs() {
        let mut out = Outputs::new();
        process(
            &Frame::new(640, 480),
            &Settings::default().orientation,
            BOTH,
            &mut out,
        );
        process(
            &Frame::new(1280, 720),
            &Settings::default().orientation,
            BOTH,
            &mut out,
        );
        assert_eq!((out.full().width, out.full().height), (1280, 720));
    }

    #[test]
    fn full_is_the_transformed_picture() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.flip_h = true;
        process(&test_frame(4, 2), &s.orientation, BOTH, &mut out);
        assert_eq!(row(out.full(), 0), [3, 2, 1, 0]);
    }

    #[test]
    fn a_720p_camera_renders_once_for_both() {
        let mut out = Outputs::new();
        let src = test_frame(1280, 720);
        let v = process(&src, &Settings::default().orientation, BOTH, &mut out).unwrap()
            as *const Frame;
        assert!(
            std::ptr::eq(v, Arc::as_ptr(out.full())),
            "vcam should reuse the full picture"
        );
    }

    #[test]
    fn other_sizes_get_their_own_vcam_picture() {
        let mut out = Outputs::new();
        let v = process(
            &test_frame(640, 480),
            &Settings::default().orientation,
            BOTH,
            &mut out,
        )
        .unwrap() as *const Frame;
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
        assert!(process(&src, &Settings::default().orientation, none, &mut out).is_none());
        assert_eq!(
            out.full().width,
            0,
            "full was rendered although nobody wanted it"
        );
        let vcam_only = Want {
            full: false,
            vcam: true,
        };
        assert!(process(&src, &Settings::default().orientation, vcam_only, &mut out).is_some());
        assert_eq!(out.full().width, 0);
    }

    #[test]
    fn the_window_picture_is_never_overwritten() {
        let mut out = Outputs::new();
        let o = Settings::default().orientation;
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
        process(&src, &Settings::default().orientation, BOTH, &mut out);
        let a = out.publish();
        process(&src, &Settings::default().orientation, BOTH, &mut out);
        let b = out.publish();
        assert!(!Arc::ptr_eq(&a, &b), "the window's picture was overwritten");
        drop(a);
        drop(b);
        for _ in 0..5 {
            process(&src, &Settings::default().orientation, BOTH, &mut out);
            let _ = out.publish();
        }
        assert_eq!(out.allocations, 2, "a new buffer was allocated");
    }
}
