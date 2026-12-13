//! Shared-memory frame protocol between the FerroCam app (single writer) and
//! the virtual camera media source (reader), guarded by a seqlock.
//!
//! Layout: 64-byte header at offset 0, then 1280x720 BGRA pixels.
//! Header: magic u32 @0, version u32 @4, width u32 @8, height u32 @12,
//! seq u64 @16 (odd while writing, 0 = never written), timestamp_100ns u64 @24,
//! reader_ts u64 @32 (the media source's heartbeat: when it last served a sample).
//! Timestamps are 100 ns ticks since 1601 (GetSystemTimePreciseAsFileTime).

use std::marker::PhantomData;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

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
const OFF_READER_TS: usize = 32;

/// A reader counts as active if it served a sample within the last 2 seconds.
pub const READER_ACTIVE_100NS: u64 = 20_000_000;

/// Result of `FrameReader::read_new`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// A newly published frame with this timestamp was copied.
    Frame(u64),
    /// Nothing new since the last frame; the buffer was not touched.
    Unchanged,
    /// Nothing written yet, or the writer kept the frame busy.
    Missing,
}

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
    if !(base as usize).is_multiple_of(8) {
        return Err(ShmError::Misaligned);
    }
    // Atomic loads: another process may be writing the header right now.
    let get = |off: usize| unsafe {
        (*(base.add(off) as *const std::sync::atomic::AtomicU32)).load(Ordering::Relaxed)
    };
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
            let writing = if s % 2 == 0 {
                s.wrapping_add(1)
            } else {
                s.wrapping_add(2)
            };
            seq.store(writing, Ordering::Relaxed);
            fence(Ordering::Release);
            // Word-wise relaxed atomic stores: the reader may be copying at the
            // same time from another process, and this keeps that defined.
            let src = f.data.as_ptr();
            for i in 0..SHM_PIXELS_SIZE / 8 {
                let v = ptr::read_unaligned(src.add(i * 8) as *const u64);
                atomic(self.base, SHM_HEADER_SIZE + i * 8).store(v, Ordering::Relaxed);
            }
            atomic(self.base, OFF_TS).store(timestamp_100ns, Ordering::Relaxed);
            seq.store(writing.wrapping_add(1), Ordering::Release);
        }
    }
}

impl FrameWriter<'_> {
    /// True if the virtual camera served a sample in the last 2 seconds,
    /// i.e. some app (Discord) is watching FerroCam right now.
    pub fn reader_active(&self, now_100ns: u64) -> bool {
        let t = unsafe { atomic(self.base, OFF_READER_TS) }.load(Ordering::Relaxed);
        t != 0 && now_100ns.saturating_sub(t) <= READER_ACTIVE_100NS
    }
}

// SAFETY: a FrameWriter only touches the region through atomics and raw copies;
// the single-writer rule is part of `from_raw`'s contract, not thread affinity.
unsafe impl Send for FrameWriter<'_> {}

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
    /// timestamp. Returns `None` if nothing was ever written, or if the writer
    /// kept the frame busy past a short budget (about 2 ms, at most 3 copies).
    /// After `None`, `dst` may hold a partial frame: copy into a scratch buffer
    /// if the previous good frame must survive.
    pub fn read_into(&self, dst: &mut [u8]) -> Option<u64> {
        self.read_seq(dst).map(|(ts, _)| ts)
    }

    /// Like `read_into`, but skips the copy when nothing was published since
    /// the frame whose sequence number is in `last_seq` (updated on success).
    pub fn read_new(&self, dst: &mut [u8], last_seq: &mut u64) -> Read {
        let s = unsafe { atomic(self.base, OFF_SEQ) }.load(Ordering::Acquire);
        if s != 0 && s % 2 == 0 && s == *last_seq {
            return Read::Unchanged;
        }
        match self.read_seq(dst) {
            Some((ts, seq)) => {
                *last_seq = seq;
                Read::Frame(ts)
            }
            None => Read::Missing,
        }
    }

    /// Copy the latest frame; returns its timestamp and sequence number.
    fn read_seq(&self, dst: &mut [u8]) -> Option<(u64, u64)> {
        const BUDGET: Duration = Duration::from_millis(2);
        const MAX_COPIES: u32 = 3;
        let start = Instant::now();
        let mut copies = 0;
        unsafe {
            let seq = atomic(self.base, OFF_SEQ);
            loop {
                let s1 = seq.load(Ordering::Acquire);
                if s1 == 0 {
                    return None;
                }
                if s1 % 2 == 1 {
                    if start.elapsed() >= BUDGET {
                        return None;
                    }
                    std::hint::spin_loop();
                    continue;
                }
                let ts = atomic(self.base, OFF_TS).load(Ordering::Relaxed);
                self.copy_pixels(dst);
                fence(Ordering::Acquire);
                if seq.load(Ordering::Relaxed) == s1 {
                    return Some((ts, s1));
                }
                copies += 1;
                if copies >= MAX_COPIES || start.elapsed() >= BUDGET {
                    return None;
                }
            }
        }
    }

    /// Record that a sample was just served (the reader heartbeat).
    pub fn mark_read(&self, now_100ns: u64) {
        unsafe { atomic(self.base, OFF_READER_TS) }.store(now_100ns, Ordering::Relaxed);
    }

    /// Word-wise relaxed atomic loads, mirroring the writer.
    unsafe fn copy_pixels(&self, dst: &mut [u8]) {
        let n = dst.len().min(SHM_PIXELS_SIZE);
        let out = dst.as_mut_ptr();
        unsafe {
            for i in 0..n / 8 {
                let v = atomic(self.base, SHM_HEADER_SIZE + i * 8).load(Ordering::Relaxed);
                ptr::write_unaligned(out.add(i * 8) as *mut u64, v);
            }
            let rest = n % 8;
            if rest > 0 {
                let i = n / 8;
                let v = atomic(self.base, SHM_HEADER_SIZE + i * 8)
                    .load(Ordering::Relaxed)
                    .to_ne_bytes();
                ptr::copy_nonoverlapping(v.as_ptr(), out.add(i * 8), rest);
            }
        }
    }
}

// SAFETY: `read_into(&self)` only performs atomic loads and copies out of the
// region; several threads may read concurrently.
unsafe impl Send for FrameReader<'_> {}
unsafe impl Sync for FrameReader<'_> {}

/// Wall-clock time in 100 ns ticks since 1601 (the FILETIME epoch), the clock
/// both sides use for `timestamp_100ns`. On Windows `SystemTime` reads
/// `GetSystemTimePreciseAsFileTime`, matching the media source.
pub fn now_100ns() -> u64 {
    const UNIX_TO_FILETIME_SECS: u64 = 11_644_473_600;
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs() + UNIX_TO_FILETIME_SECS) * 10_000_000 + u64::from(d.subsec_nanos() / 100)
}

/// True if no frame was ever written (`last == 0`) or the last one is older
/// than one second. A clock that steps backwards counts as fresh.
pub fn is_stale(last_100ns: u64, now_100ns: u64) -> bool {
    last_100ns == 0
        || now_100ns.saturating_sub(last_100ns) > STALE_AFTER_100NS
        // A timestamp more than 2 s ahead cannot be honest: never keep it live.
        || last_100ns.saturating_sub(now_100ns) > 2 * STALE_AFTER_100NS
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

    #[test]
    fn write_after_crashed_writer_recovers() {
        let mut r = region();
        init_region(bytes(&mut r));
        bytes(&mut r)[16..24].copy_from_slice(&3u64.to_le_bytes());
        FrameWriter::new(bytes(&mut r))
            .unwrap()
            .write(&vcam_frame(4), 77);
        let mut buf = vec![0u8; SHM_PIXELS_SIZE];
        assert_eq!(
            FrameReader::new(bytes(&mut r)).unwrap().read_into(&mut buf),
            Some(77)
        );
        assert_eq!(buf, vcam_frame(4).data);
    }

    #[test]
    fn header_size_mismatch_is_bad_version() {
        let mut r = region();
        init_region(bytes(&mut r));
        bytes(&mut r)[8..12].copy_from_slice(&640u32.to_le_bytes());
        assert!(matches!(
            FrameReader::new(bytes(&mut r)),
            Err(ShmError::BadVersion)
        ));
    }

    #[test]
    fn seq_near_max_does_not_panic() {
        let mut r = region();
        init_region(bytes(&mut r));
        bytes(&mut r)[16..24].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
        FrameWriter::new(bytes(&mut r))
            .unwrap()
            .write(&vcam_frame(1), 5);
    }

    /// A reader running alongside a 1 kHz writer must almost always get a
    /// frame, and every frame it gets must match its timestamp.
    #[test]
    fn concurrent_reader_sees_consistent_frames() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut r = region();
        init_region(bytes(&mut r));
        let base = r.as_mut_ptr() as *mut u8;
        let writer = unsafe { FrameWriter::from_raw(base, SHM_SIZE) }.unwrap();
        let reader = unsafe { FrameReader::from_raw(base, SHM_SIZE) }.unwrap();
        let done = AtomicBool::new(false);
        let (mut got, mut tries) = (0u32, 0u32);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut writer = writer;
                for k in 1..=200u64 {
                    let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
                    f.data.fill(k as u8);
                    writer.write(&f, k);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                done.store(true, Ordering::Release);
            });
            let mut buf = vec![0u8; SHM_PIXELS_SIZE];
            // Steady state only: wait for the first published frame.
            while reader.read_into(&mut buf).is_none() && !done.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
            while !done.load(Ordering::Acquire) {
                tries += 1;
                if let Some(ts) = reader.read_into(&mut buf) {
                    got += 1;
                    let want = ts as u8;
                    assert!(buf.iter().all(|&b| b == want), "torn frame for ts {ts}");
                }
            }
        });
        assert!(tries > 50, "reader barely ran ({tries} tries)");
        // The media source keeps its last good frame when a read misses, so the
        // bar is "almost always"; it still catches readers that give up on every
        // collision (that bug scored under 0.1%). Torn frames are never allowed.
        assert!(
            got * 100 >= tries * 90,
            "only {got} of {tries} reads succeeded"
        );
    }

    #[test]
    fn now_100ns_uses_the_filetime_epoch() {
        // 2026-01-01T00:00:00Z in 100 ns ticks since 1601-01-01.
        assert!(now_100ns() > 134_116_992_000_000_000);
    }

    #[test]
    fn reader_heartbeat_marks_reader_active() {
        let mut r = region();
        init_region(bytes(&mut r));
        let base = r.as_mut_ptr() as *mut u8;
        let writer = unsafe { FrameWriter::from_raw(base, SHM_SIZE) }.unwrap();
        assert!(!writer.reader_active(50_000_000), "no reader yet");
        let reader = unsafe { FrameReader::from_raw(base, SHM_SIZE) }.unwrap();
        reader.mark_read(40_000_000);
        assert!(writer.reader_active(40_000_000 + 19_999_999));
        assert!(
            !writer.reader_active(40_000_000 + 20_000_001),
            "older than 2 s is inactive"
        );
    }

    #[test]
    fn heartbeat_does_not_disturb_frames() {
        let mut r = region();
        init_region(bytes(&mut r));
        let base = r.as_mut_ptr() as *mut u8;
        let mut writer = unsafe { FrameWriter::from_raw(base, SHM_SIZE) }.unwrap();
        writer.write(&vcam_frame(9), 7);
        let reader = unsafe { FrameReader::from_raw(base, SHM_SIZE) }.unwrap();
        reader.mark_read(123);
        let mut buf = vec![0u8; SHM_PIXELS_SIZE];
        assert_eq!(reader.read_into(&mut buf), Some(7));
        assert_eq!(buf, vcam_frame(9).data);
    }

    #[test]
    fn future_timestamp_is_stale() {
        // A writer cannot pin a frame "live" by stamping it in the future.
        assert!(is_stale(100 + 30_000_000, 100));
        assert!(
            !is_stale(100 + 10_000_000, 100),
            "small clock skew is tolerated"
        );
    }

    #[test]
    fn mapping_name_is_global() {
        assert_eq!(SHM_MAPPING_NAME, "Global\\FerroCamFrames");
    }

    #[test]
    fn read_new_skips_unchanged_frames() {
        let mut r = region();
        init_region(bytes(&mut r));
        let base = r.as_mut_ptr() as *mut u8;
        let mut writer = unsafe { FrameWriter::from_raw(base, SHM_SIZE) }.unwrap();
        let reader = unsafe { FrameReader::from_raw(base, SHM_SIZE) }.unwrap();
        let mut last = 0u64;
        let mut buf = vec![0u8; SHM_PIXELS_SIZE];
        assert_eq!(
            reader.read_new(&mut buf, &mut last),
            Read::Missing,
            "never written"
        );
        writer.write(&vcam_frame(7), 42);
        assert_eq!(reader.read_new(&mut buf, &mut last), Read::Frame(42));
        assert_eq!(buf, vcam_frame(7).data);
        buf.fill(1);
        assert_eq!(reader.read_new(&mut buf, &mut last), Read::Unchanged);
        assert!(
            buf.iter().all(|&b| b == 1),
            "no copy when nothing new was written"
        );
        writer.write(&vcam_frame(9), 50);
        assert_eq!(reader.read_new(&mut buf, &mut last), Read::Frame(50));
        assert_eq!(buf, vcam_frame(9).data);
    }
}
