//! Which picture the virtual camera serves: the app's live frame or the
//! "FerroCam is off" placeholder.

use std::sync::OnceLock;

use ferrocam_core::Frame;
pub use ferrocam_core::shm::Read;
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

/// Identifies the picture served, so per-picture work (NV12 conversion) can
/// be skipped when the same picture is served again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKey {
    Placeholder,
    Live(u64),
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

    /// `read` copies a newly published frame into the buffer it is given
    /// (`FrameReader::read_new`).
    pub fn pick(
        &mut self,
        read: impl FnOnce(&mut [u8]) -> Read,
        now_100ns: u64,
    ) -> (&Frame, FrameKey) {
        if let Read::Frame(ts) = read(&mut self.scratch.data) {
            std::mem::swap(&mut self.live, &mut self.scratch);
            self.last_ts = Some(ts);
        }
        match (choose(self.last_ts, now_100ns), self.last_ts) {
            (FrameChoice::Live, Some(ts)) => (&self.live, FrameKey::Live(ts)),
            _ => (placeholder(), FrameKey::Placeholder),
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
    fn exactly_one_second_old_is_live() {
        assert_eq!(choose(Some(40_000_000), 50_000_000), FrameChoice::Live);
    }

    #[test]
    fn placeholder_decodes() {
        let f = placeholder();
        assert_eq!((f.width, f.height), (1280, 720));
        assert_eq!(f.data.len(), 1280 * 720 * 4);
        assert_eq!(&f.data[0..4], &[0x20, 0x20, 0x20, 0xFF]);
    }

    #[test]
    fn placeholder_is_the_real_image_not_the_fallback() {
        assert!(
            decode_placeholder().is_some(),
            "embedded PNG must decode at 1280x720"
        );
        assert!(
            placeholder()
                .data
                .chunks_exact(4)
                .any(|p| p != [0x20, 0x20, 0x20, 0xFF]),
            "has text"
        );
        assert!(
            placeholder().data.chunks_exact(4).all(|p| p[3] == 0xFF),
            "opaque"
        );
    }

    fn filled(v: u8, ts: u64) -> impl FnOnce(&mut [u8]) -> Read {
        move |dst: &mut [u8]| {
            dst.fill(v);
            Read::Frame(ts)
        }
    }

    fn all(f: &Frame, v: u8) -> bool {
        f.data.iter().all(|&b| b == v)
    }

    #[test]
    fn picker_never_written_is_placeholder() {
        let mut p = Picker::new();
        let (f, key) = p.pick(|_| Read::Missing, 50_000_000);
        assert_eq!(f.data, placeholder().data);
        assert_eq!(key, FrameKey::Placeholder);
    }

    #[test]
    fn picker_serves_fresh_live_frame() {
        let mut p = Picker::new();
        let (f, key) = p.pick(filled(3, 40_000_000), 45_000_000);
        assert!(all(f, 3));
        assert_eq!(key, FrameKey::Live(40_000_000));
    }

    #[test]
    fn picker_busy_read_keeps_last_good_frame() {
        let mut p = Picker::new();
        p.pick(filled(3, 40_000_000), 45_000_000);
        let (f, _) = p.pick(
            |dst: &mut [u8]| {
                dst[..100].fill(9);
                Read::Missing
            },
            46_000_000,
        );
        assert!(all(f, 3));
    }

    #[test]
    fn picker_unchanged_keeps_live_frame() {
        let mut p = Picker::new();
        p.pick(filled(3, 40_000_000), 45_000_000);
        let (f, key) = p.pick(|_| Read::Unchanged, 46_000_000);
        assert!(all(f, 3));
        assert_eq!(key, FrameKey::Live(40_000_000));
    }

    #[test]
    fn picker_old_last_frame_goes_off() {
        let mut p = Picker::new();
        p.pick(filled(3, 40_000_000), 45_000_000);
        let (f, _) = p.pick(|_| Read::Unchanged, 40_000_000 + 10_000_001);
        assert_eq!(f.data, placeholder().data);
    }

    #[test]
    fn picker_successful_read_with_stale_timestamp_is_off() {
        let mut p = Picker::new();
        let (f, key) = p.pick(filled(3, 10_000_000), 25_000_000);
        assert_eq!(f.data, placeholder().data);
        assert_eq!(key, FrameKey::Placeholder);
    }

    #[test]
    fn picker_recovers_after_off() {
        let mut p = Picker::new();
        p.pick(filled(3, 10_000_000), 25_000_000);
        let (f, _) = p.pick(filled(5, 40_000_000), 45_000_000);
        assert!(all(f, 5));
    }
}
