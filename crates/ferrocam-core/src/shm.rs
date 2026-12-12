//! Shared-memory frame protocol between the FerroCam app (single writer) and
//! the virtual camera media source (reader), guarded by a seqlock.
//!
//! Layout: 64-byte header at offset 0, then 1280x720 BGRA pixels.
//! Header: magic u32 @0, version u32 @4, width u32 @8, height u32 @12,
//! seq u64 @16 (odd while writing, 0 = never written), timestamp_100ns u64 @24.
//! Timestamps are 100 ns ticks since 1601 (GetSystemTimePreciseAsFileTime).

use std::marker::PhantomData;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering, fence};

use crate::frame::Frame;

pub const VCAM_WIDTH: u32 = 1280;
pub const VCAM_HEIGHT: u32 = 720;
pub const VCAM_FPS: u32 = 30;

pub const SHM_HEADER_SIZE: usize = 64;
pub const SHM_PIXELS_SIZE: usize = VCAM_WIDTH as usize * VCAM_HEIGHT as usize * 4;
pub const SHM_SIZE: usize = SHM_HEADER_SIZE + SHM_PIXELS_SIZE;
pub const SHM_MAGIC: u32 = 0x4D41_4346; // "FCAM" in little-endian byte order
pub const SHM_VERSION: u32 = 1;
pub const STALE_AFTER_100NS: u64 = 10_000_000; // 1 second

pub const SHM_MAPPING_NAME: &str = "Global\\FerroCamFrames";
pub const SHM_EVENT_NAME: &str = "Global\\FerroCamFrameReady";

const OFF_MAGIC: usize = 0;
const OFF_VERSION: usize = 4;
const OFF_WIDTH: usize = 8;
const OFF_HEIGHT: usize = 12;
const OFF_SEQ: usize = 16;
const OFF_TS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShmError {
    TooSmall,
    Misaligned,
    BadMagic,
    BadVersion,
}

fn put_u32(region: &mut [u8], off: usize, v: u32) {
    region[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// Write a fresh header (magic, version, 1280x720, never written).
/// Regions shorter than the header are left untouched.
pub fn init_region(region: &mut [u8]) {
    if region.len() < SHM_HEADER_SIZE {
        return;
    }
    region[..SHM_HEADER_SIZE].fill(0);
    put_u32(region, OFF_MAGIC, SHM_MAGIC);
    put_u32(region, OFF_VERSION, SHM_VERSION);
    put_u32(region, OFF_WIDTH, VCAM_WIDTH);
    put_u32(region, OFF_HEIGHT, VCAM_HEIGHT);
}

/// Check size, alignment and header of a region at `base`.
///
/// # Safety
/// `base` must be valid for reads of `len` bytes.
unsafe fn validate(base: *const u8, len: usize) -> Result<(), ShmError> {
    if len < SHM_SIZE {
        return Err(ShmError::TooSmall);
    }
    if (base as usize) % 8 != 0 {
        return Err(ShmError::Misaligned);
    }
    let get = |off: usize| unsafe { ptr::read_unaligned(base.add(off) as *const u32) };
    if u32::from_le(get(OFF_MAGIC)) != SHM_MAGIC {
        return Err(ShmError::BadMagic);
    }
    if u32::from_le(get(OFF_VERSION)) != SHM_VERSION
        || u32::from_le(get(OFF_WIDTH)) != VCAM_WIDTH
        || u32::from_le(get(OFF_HEIGHT)) != VCAM_HEIGHT
    {
        return Err(ShmError::BadVersion);
    }
    Ok(())
}

/// # Safety
/// `base` is a validated region (8-byte aligned, at least `SHM_SIZE` bytes).
unsafe fn atomic<'a>(base: *const u8, off: usize) -> &'a AtomicU64 {
    unsafe { &*(base.add(off) as *const AtomicU64) }
}

/// The single writer (the FerroCam app).
pub struct FrameWriter<'a> {
    base: *mut u8,
    _region: PhantomData<&'a mut [u8]>,
}

impl<'a> FrameWriter<'a> {
    pub fn new(region: &'a mut [u8]) -> Result<Self, ShmError> {
        unsafe { Self::from_raw(region.as_mut_ptr(), region.len()) }
    }

    /// For a mapped view shared with another process.
    ///
    /// # Safety
    /// `base` must stay valid for reads and writes of `len` bytes for `'a`,
    /// and no other `FrameWriter` may write the same region concurrently.
    pub unsafe fn from_raw(base: *mut u8, len: usize) -> Result<Self, ShmError> {
        unsafe { validate(base, len)? };
        Ok(FrameWriter {
            base,
            _region: PhantomData,
        })
    }

    /// Publish a 1280x720 BGRA frame. Frames of any other size are ignored.
    pub fn write(&mut self, f: &Frame, timestamp_100ns: u64) {
        if f.width != VCAM_WIDTH || f.height != VCAM_HEIGHT || f.data.len() != SHM_PIXELS_SIZE {
            return;
        }
        unsafe {
            let seq = atomic(self.base, OFF_SEQ);
            let s = seq.load(Ordering::Relaxed);
            // Next odd value; also recovers from a writer that died mid-write.
            let writing = if s % 2 == 0 { s + 1 } else { s + 2 };
            seq.store(writing, Ordering::Relaxed);
            fence(Ordering::Release);
            ptr::copy_nonoverlapping(
                f.data.as_ptr(),
                self.base.add(SHM_HEADER_SIZE),
                SHM_PIXELS_SIZE,
            );
            atomic(self.base, OFF_TS).store(timestamp_100ns, Ordering::Relaxed);
            seq.store(writing + 1, Ordering::Release);
        }
    }
}

/// A reader (the virtual camera media source).
pub struct FrameReader<'a> {
    base: *const u8,
    _region: PhantomData<&'a [u8]>,
}

impl<'a> FrameReader<'a> {
    pub fn new(region: &'a [u8]) -> Result<Self, ShmError> {
        unsafe { Self::from_raw(region.as_ptr(), region.len()) }
    }

    /// For a mapped view shared with another process.
    ///
    /// # Safety
    /// `base` must stay valid for reads of `len` bytes for `'a`.
    pub unsafe fn from_raw(base: *const u8, len: usize) -> Result<Self, ShmError> {
        unsafe { validate(base, len)? };
        Ok(FrameReader {
            base,
            _region: PhantomData,
        })
    }

    /// Copy the latest frame into `dst` (up to 1280x720x4 bytes) and return its
    /// timestamp, or `None` if nothing was written yet or a write raced the copy.
    pub fn read_into(&self, dst: &mut [u8]) -> Option<u64> {
        unsafe {
            let seq = atomic(self.base, OFF_SEQ);
            let s1 = seq.load(Ordering::Acquire);
            if s1 == 0 || s1 % 2 == 1 {
                return None;
            }
            let ts = atomic(self.base, OFF_TS).load(Ordering::Relaxed);
            let n = dst.len().min(SHM_PIXELS_SIZE);
            ptr::copy_nonoverlapping(self.base.add(SHM_HEADER_SIZE), dst.as_mut_ptr(), n);
            fence(Ordering::Acquire);
            let s2 = seq.load(Ordering::Relaxed);
            (s1 == s2).then_some(ts)
        }
    }
}

/// True if no frame was ever written (`last == 0`) or the last one is older
/// than one second. A clock that steps backwards counts as fresh.
pub fn is_stale(last_100ns: u64, now_100ns: u64) -> bool {
    last_100ns == 0 || now_100ns.saturating_sub(last_100ns) > STALE_AFTER_100NS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;

    /// A zeroed, 8-byte aligned region of `SHM_SIZE` bytes.
    fn region() -> Vec<u64> {
        vec![0u64; SHM_SIZE / 8]
    }

    fn bytes(r: &mut [u64]) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(r.as_mut_ptr() as *mut u8, r.len() * 8) }
    }

    fn vcam_frame(seed: u8) -> Frame {
        let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
        for (i, b) in f.data.iter_mut().enumerate() {
            *b = (i as u8).wrapping_add(seed);
        }
        f
    }

    #[test]
    fn write_then_read_roundtrip() {
        let mut r = region();
        init_region(bytes(&mut r));
        let frame = vcam_frame(7);
        FrameWriter::new(bytes(&mut r)).unwrap().write(&frame, 42);
        let reader = FrameReader::new(bytes(&mut r)).unwrap();
        let mut buf = vec![0u8; frame.data.len()];
        assert_eq!(reader.read_into(&mut buf), Some(42));
        assert_eq!(buf, frame.data);
    }

    #[test]
    fn second_write_replaces_first() {
        let mut r = region();
        init_region(bytes(&mut r));
        {
            let mut w = FrameWriter::new(bytes(&mut r)).unwrap();
            w.write(&vcam_frame(1), 10);
            w.write(&vcam_frame(2), 20);
        }
        let mut buf = vec![0u8; VCAM_WIDTH as usize * VCAM_HEIGHT as usize * 4];
        assert_eq!(
            FrameReader::new(bytes(&mut r)).unwrap().read_into(&mut buf),
            Some(20)
        );
        assert_eq!(buf, vcam_frame(2).data);
    }

    #[test]
    fn never_written_is_none() {
        let mut r = region();
        init_region(bytes(&mut r));
        let mut buf = vec![0u8; 16];
        assert_eq!(
            FrameReader::new(bytes(&mut r)).unwrap().read_into(&mut buf),
            None
        );
    }

    #[test]
    fn odd_seq_is_none() {
        let mut r = region();
        init_region(bytes(&mut r));
        FrameWriter::new(bytes(&mut r))
            .unwrap()
            .write(&vcam_frame(0), 5);
        bytes(&mut r)[16..24].copy_from_slice(&3u64.to_le_bytes());
        let mut buf = vec![0u8; VCAM_WIDTH as usize * VCAM_HEIGHT as usize * 4];
        assert_eq!(
            FrameReader::new(bytes(&mut r)).unwrap().read_into(&mut buf),
            None
        );
    }

    #[test]
    fn wrong_size_frame_is_ignored() {
        let mut r = region();
        init_region(bytes(&mut r));
        FrameWriter::new(bytes(&mut r))
            .unwrap()
            .write(&Frame::new(640, 480), 9);
        let mut buf = vec![0u8; VCAM_WIDTH as usize * VCAM_HEIGHT as usize * 4];
        assert_eq!(
            FrameReader::new(bytes(&mut r)).unwrap().read_into(&mut buf),
            None
        );
    }

    #[test]
    fn bad_magic_rejected() {
        let mut r = region();
        assert!(matches!(
            FrameReader::new(bytes(&mut r)),
            Err(ShmError::BadMagic)
        ));
        assert!(matches!(
            FrameWriter::new(bytes(&mut r)),
            Err(ShmError::BadMagic)
        ));
    }

    #[test]
    fn bad_version_rejected() {
        let mut r = region();
        init_region(bytes(&mut r));
        bytes(&mut r)[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            FrameReader::new(bytes(&mut r)),
            Err(ShmError::BadVersion)
        ));
    }

    #[test]
    fn small_region_rejected() {
        let mut r = vec![0u64; 2];
        assert!(matches!(
            FrameReader::new(bytes(&mut r)),
            Err(ShmError::TooSmall)
        ));
    }

    #[test]
    fn misaligned_region_rejected() {
        let mut r = vec![0u64; SHM_SIZE / 8 + 1];
        let b = bytes(&mut r);
        init_region(&mut b[8..]);
        assert!(matches!(
            FrameReader::new(&b[1..SHM_SIZE + 1]),
            Err(ShmError::Misaligned)
        ));
    }

    #[test]
    fn stale_rules() {
        assert!(is_stale(0, 5));
        assert!(!is_stale(100, 100 + 9_999_999));
        assert!(is_stale(100, 100 + 10_000_001));
        assert!(!is_stale(500, 400), "a clock step backwards is not stale");
    }
}
