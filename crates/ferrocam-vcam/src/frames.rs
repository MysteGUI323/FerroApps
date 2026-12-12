//! Which picture the virtual camera serves: the app's live frame or the
//! "FerroCam is off" placeholder.

use std::sync::OnceLock;

use ferrocam_core::Frame;
use ferrocam_core::shm::{VCAM_HEIGHT, VCAM_WIDTH, is_stale};

const PLACEHOLDER_PNG: &[u8] = include_bytes!("../../../assets/ferrocam-off.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameChoice {
    Live,
    Off,
}

/// `read` is the timestamp `FrameReader::read_into` returned, if any.
pub fn choose(read: Option<u64>, now_100ns: u64) -> FrameChoice {
    match read {
        Some(ts) if !is_stale(ts, now_100ns) => FrameChoice::Live,
        _ => FrameChoice::Off,
    }
}

/// The "FerroCam is off" image as a 1280x720 BGRA frame, decoded once.
/// Falls back to a plain dark frame if the embedded PNG cannot be used.
pub fn placeholder() -> &'static Frame {
    static CELL: OnceLock<Frame> = OnceLock::new();
    CELL.get_or_init(|| decode_placeholder().unwrap_or_else(dark_frame))
}

fn decode_placeholder() -> Option<Frame> {
    let img = image::load_from_memory_with_format(PLACEHOLDER_PNG, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    if img.width() != VCAM_WIDTH || img.height() != VCAM_HEIGHT {
        return None;
    }
    let mut data = img.into_raw();
    for px in data.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // RGBA -> BGRA
    }
    Some(Frame {
        width: VCAM_WIDTH,
        height: VCAM_HEIGHT,
        data,
    })
}

fn dark_frame() -> Frame {
    let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
    for px in f.data.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[0x20, 0x20, 0x20, 0xFF]);
    }
    f
}

/// Keeps the last good live frame so a busy read (the app was mid-write) never
/// flashes the placeholder; only a stale or never-written feed goes "off".
pub struct Picker {
    live: Frame,
    scratch: Frame,
    last_ts: Option<u64>,
}

impl Default for Picker {
    fn default() -> Self {
        Picker::new()
    }
}

impl Picker {
    pub fn new() -> Picker {
        Picker {
            live: Frame::new(VCAM_WIDTH, VCAM_HEIGHT),
            scratch: Frame::new(VCAM_WIDTH, VCAM_HEIGHT),
            last_ts: None,
        }
    }

    /// `read` copies the newest shared frame into the buffer it is given and
    /// returns its timestamp (`FrameReader::read_into`).
    pub fn pick(&mut self, read: impl FnOnce(&mut [u8]) -> Option<u64>, now_100ns: u64) -> &Frame {
        if let Some(ts) = read(&mut self.scratch.data) {
            std::mem::swap(&mut self.live, &mut self.scratch);
            self.last_ts = Some(ts);
        }
        match choose(self.last_ts, now_100ns) {
            FrameChoice::Live => &self.live,
            FrameChoice::Off => placeholder(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_is_off() {
        assert_eq!(choose(None, 50_000_000), FrameChoice::Off);
    }

    #[test]
    fn fresh_is_live() {
        assert_eq!(choose(Some(40_000_000), 45_000_000), FrameChoice::Live);
    }

    #[test]
    fn stale_is_off() {
        assert_eq!(choose(Some(10_000_000), 25_000_000), FrameChoice::Off);
    }

    #[test]
    fn placeholder_decodes() {
        let f = placeholder();
        assert_eq!((f.width, f.height), (1280, 720));
        assert_eq!(f.data.len(), 1280 * 720 * 4);
        // Top-left corner is the #202020 background, stored as BGRA.
        assert_eq!(&f.data[0..4], &[0x20, 0x20, 0x20, 0xFF]);
    }

    fn filled(v: u8) -> impl FnOnce(&mut [u8]) -> Option<u64> {
        move |dst: &mut [u8]| {
            dst.fill(v);
            Some(40_000_000)
        }
    }

    #[test]
    fn picker_never_written_is_placeholder() {
        let mut p = Picker::new();
        let f = p.pick(|_| None, 50_000_000);
        assert_eq!(f.data, placeholder().data);
    }

    #[test]
    fn picker_serves_fresh_live_frame() {
        let mut p = Picker::new();
        let f = p.pick(filled(3), 45_000_000);
        assert!(f.data.iter().all(|&b| b == 3));
    }

    #[test]
    fn picker_busy_read_keeps_last_good_frame() {
        let mut p = Picker::new();
        p.pick(filled(3), 45_000_000);
        // A busy read scribbles partial data and fails; the last frame must survive.
        let f = p.pick(
            |dst: &mut [u8]| {
                dst[..100].fill(9);
                None
            },
            46_000_000,
        );
        assert!(f.data.iter().all(|&b| b == 3));
    }

    #[test]
    fn picker_old_last_frame_goes_off() {
        let mut p = Picker::new();
        p.pick(filled(3), 45_000_000);
        let f = p.pick(|_| None, 40_000_000 + 10_000_001);
        assert_eq!(f.data, placeholder().data);
    }
}
