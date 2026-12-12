//! One webcam frame in, the three pictures FerroCam needs out.

use ferrocam_core::shm::{VCAM_HEIGHT, VCAM_WIDTH};
use ferrocam_core::{Frame, Settings, mirror_h, render};

/// `full`: what photos and recordings get (webcam size). `preview`: `full`,
/// mirrored if "mirror my preview only" is on. `vcam`: 1280x720 for Discord.
pub struct Outputs {
    pub preview: Frame,
    pub full: Frame,
    pub vcam: Frame,
}

impl Outputs {
    pub fn new() -> Outputs {
        Outputs {
            preview: Frame::new(0, 0),
            full: Frame::new(0, 0),
            vcam: Frame::new(VCAM_WIDTH, VCAM_HEIGHT),
        }
    }
}

pub fn process(src: &Frame, s: &Settings, out: &mut Outputs) {
    if out.full.width != src.width || out.full.height != src.height {
        out.full = Frame::new(src.width, src.height);
    }
    render(src, &s.orientation, &mut out.full);
    out.preview.clone_from(&out.full);
    if s.preview_mirror {
        mirror_h(&mut out.preview);
    }
    render(src, &s.orientation, &mut out.vcam);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::{Frame, Rotation, Settings};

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

    #[test]
    fn preview_mirror_only_affects_preview() {
        let mut out = Outputs::new();
        let s = Settings {
            preview_mirror: true,
            ..Settings::default()
        };
        process(&test_frame(4, 2), &s, &mut out);
        assert_eq!(row(&out.preview, 0), [3, 2, 1, 0]);
        assert_eq!(row(&out.full, 0), [0, 1, 2, 3]);
    }

    #[test]
    fn vcam_is_always_1280x720() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        process(&Frame::new(640, 480), &s, &mut out);
        assert_eq!((out.vcam.width, out.vcam.height), (1280, 720));
    }

    #[test]
    fn full_keeps_source_size() {
        let mut out = Outputs::new();
        let mut s = Settings::default();
        s.orientation.rotation = Rotation::R90;
        process(&Frame::new(640, 480), &s, &mut out);
        assert_eq!((out.full.width, out.full.height), (640, 480));
        assert_eq!((out.preview.width, out.preview.height), (640, 480));
    }

    #[test]
    fn source_size_change_resizes_outputs() {
        let mut out = Outputs::new();
        process(&Frame::new(640, 480), &Settings::default(), &mut out);
        process(&Frame::new(1280, 720), &Settings::default(), &mut out);
        assert_eq!((out.full.width, out.full.height), (1280, 720));
    }
}
