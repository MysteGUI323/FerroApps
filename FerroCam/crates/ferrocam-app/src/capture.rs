//! Webcam capture with Media Foundation's Source Reader on its own thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferrocam_core::pixel::{Nv12, nv12_to_bgra};
use ferrocam_core::{CameraInfo, Frame, pick_default_camera};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{HSTRING, Interface, PWSTR};

const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;
const RETRY: Duration = Duration::from_secs(2);
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraStatus {
    Starting,
    /// Nothing needs the webcam, so it is released (light off).
    Paused,
    Running,
    /// No camera, unplugged, or held exclusively by another app.
    Unavailable(String),
}

/// Which camera to open.
#[derive(Clone, Debug)]
pub enum Target {
    /// The saved camera if present, else the first physical one (re-checked on
    /// every retry, so a camera plugged in later is picked up).
    Auto(Option<String>),
    /// Exactly this camera (the user picked it).
    #[cfg_attr(not(test), expect(dead_code))]
    Exact(String),
}

/// Whether anything needs the webcam right now: the window is showing, a
/// recording is running, or an app (Discord) is watching the FerroCam camera.
pub type Demand = Arc<dyn Fn() -> bool + Send + Sync>;

/// After demand ends, keep the webcam this long before releasing it.
const GRACE: Duration = Duration::from_secs(5);
const DEMAND_CHECK: Duration = Duration::from_millis(250);

/// Run the webcam while it is wanted, and for `grace` after it last was.
pub fn keep_running(
    wanted: bool,
    running: bool,
    last_wanted: Instant,
    now: Instant,
    grace: Duration,
) -> bool {
    wanted || (running && now.duration_since(last_wanted) < grace)
}

/// Receives each captured frame on the capture thread.
pub type FrameSink = Box<dyn FnMut(&mut Frame) + Send>;

/// An open camera: fills the frame it is given (resizing it if needed).
/// The alpha byte of each pixel is undefined.
/// Returns false for a gap with no picture.
pub(crate) trait Source {
    fn read_into(&mut self, f: &mut Frame) -> windows::core::Result<bool>;
}

/// Opens the camera for a target, on the capture thread.
pub(crate) type Opener =
    Box<dyn FnMut(&Target) -> Result<(Box<dyn Source>, String), String> + Send>;

/// How the capture loop paces itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub grace: Duration,
    pub retry: Duration,
    pub check: Duration,
}

const TIMING: Timing = Timing {
    grace: GRACE,
    retry: RETRY,
    check: DEMAND_CHECK,
};

pub struct Capture {
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<CameraStatus>>,
    current: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Start a capture thread that opens `target`, streams frames into `sink`,
    /// and on any failure (busy, unplugged, privacy switch, no camera) reports
    /// it in `status()` and retries every 2 seconds. Runs whether or not the
    /// window is visible.
    pub fn start(target: Target, sink: FrameSink, demand: Demand) -> Capture {
        let opener: Opener = Box::new(|t: &Target| {
            open_target(t).map(|(r, id)| (Box::new(r) as Box<dyn Source>, id))
        });
        Capture::start_with(target, sink, demand, opener, TIMING)
    }

    pub(crate) fn start_with(
        target: Target,
        mut sink: FrameSink,
        demand: Demand,
        mut open: Opener,
        timing: Timing,
    ) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(CameraStatus::Starting));
        let current = Arc::new(Mutex::new(None));
        let (stop2, status2, current2) = (stop.clone(), status.clone(), current.clone());
        let thread = std::thread::Builder::new()
            .name("ferrocam-capture".into())
            .spawn(move || {
                let _mf = MfSession::start();
                let mut source: Option<Box<dyn Source>> = None;
                // One buffer for every frame; the sink borrows it.
                let mut frame = Frame::new(0, 0);
                let mut retry_at = Instant::now();
                let (mut last_wanted, mut next_check, mut run) =
                    (Instant::now(), Instant::now(), false);
                while !stop2.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    if now >= next_check {
                        next_check = now + timing.check;
                        let wanted = demand();
                        if wanted {
                            last_wanted = now;
                        }
                        run =
                            keep_running(wanted, source.is_some(), last_wanted, now, timing.grace);
                    }
                    if !run {
                        // Release the webcam (and its light) until something needs it.
                        source = None;
                        set(&status2, CameraStatus::Paused);
                        retry_at = now;
                        std::thread::sleep(timing.check.min(Duration::from_millis(100)));
                        continue;
                    }
                    let Some(src) = source.as_mut() else {
                        if Instant::now() < retry_at {
                            std::thread::sleep(timing.retry.min(Duration::from_millis(100)));
                            continue;
                        }
                        retry_at = Instant::now() + timing.retry;
                        match open(&target) {
                            Ok((s, id)) => {
                                source = Some(s);
                                put(&current2, Some(id));
                            }
                            Err(msg) => {
                                set(&status2, CameraStatus::Unavailable(msg));
                                put(&current2, None);
                            }
                        }
                        continue;
                    };
                    match src.read_into(&mut frame) {
                        Ok(true) => {
                            set(&status2, CameraStatus::Running);
                            sink(&mut frame);
                        }
                        Ok(false) => {}
                        Err(e) => {
                            set(
                                &status2,
                                CameraStatus::Unavailable(format!(
                                    "Camera stopped: {}",
                                    e.message()
                                )),
                            );
                            source = None;
                            retry_at = Instant::now() + timing.retry;
                        }
                    }
                }
            })
            .ok();
        Capture {
            stop,
            status,
            current,
            thread,
        }
    }

    pub fn status(&self) -> CameraStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(CameraStatus::Starting)
    }

    /// The camera currently open, if any.
    pub fn current_id(&self) -> Option<String> {
        self.current.lock().ok().and_then(|c| c.clone())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn open_target(target: &Target) -> Result<(Reader, String), String> {
    let id = match target {
        Target::Exact(id) => id.clone(),
        Target::Auto(preferred) => {
            let cams =
                list_cameras().map_err(|e| format!("Can't list cameras: {}", e.message()))?;
            let i = pick_default_camera(&cams, preferred.as_deref())
                .ok_or("No camera found. Plug one in and FerroCam will pick it up.")?;
            cams[i].id.clone()
        }
    };
    Reader::open(&id).map(|r| (r, id))
}

fn put(slot: &Mutex<Option<String>>, value: Option<String>) {
    if let Ok(mut s) = slot.lock() {
        *s = value;
    }
}

fn set(status: &Mutex<CameraStatus>, value: CameraStatus) {
    if let Ok(mut s) = status.lock()
        && *s != value
    {
        *s = value;
    }
}

/// COM (multithreaded) and Media Foundation for the current thread.
pub(crate) struct MfSession {
    com: bool,
}

impl MfSession {
    pub(crate) fn start() -> MfSession {
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            MfSession { com }
        }
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

fn video_capture_attributes() -> windows::core::Result<IMFAttributes> {
    let mut attrs = None;
    unsafe {
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        Ok(attrs)
    }
}

fn allocated_string(a: &IMFActivate, key: &windows::core::GUID) -> Option<String> {
    unsafe {
        let (mut p, mut len) = (PWSTR::null(), 0u32);
        a.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Every video capture device Windows lists, virtual cameras included.
pub fn list_cameras() -> windows::core::Result<Vec<CameraInfo>> {
    let _mf = MfSession::start();
    let attrs = video_capture_attributes()?;
    let mut list = Vec::new();
    unsafe {
        let (mut arr, mut count) = (std::ptr::null_mut::<Option<IMFActivate>>(), 0u32);
        MFEnumDeviceSources(&attrs, &mut arr, &mut count)?;
        for i in 0..count as usize {
            if let Some(a) = (*arr.add(i)).take() {
                let id =
                    allocated_string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
                let name = allocated_string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
                if let (Some(id), Some(name)) = (id, name) {
                    list.push(CameraInfo { id, name });
                }
            }
        }
        CoTaskMemFree(Some(arr as *const _));
    }
    Ok(list)
}

/// The user-facing reason a camera didn't open.
fn open_error_message(e: &windows::core::Error) -> String {
    if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
        "Windows is blocking camera access. Turn on Settings > Privacy & security > Camera > \
         Let desktop apps access your camera."
            .into()
    } else {
        format!(
            "Can't open the camera (it may be in use by another app): {}",
            e.message()
        )
    }
}

/// The native mode to use: the largest picture at 30 fps or more, else the
/// largest overall. Modes are (width, height, fps numerator, denominator).
fn best_mode(modes: &[(u32, u32, u32, u32)]) -> Option<usize> {
    modes
        .iter()
        .enumerate()
        .max_by_key(|(i, (w, h, num, den))| {
            let fast = *den != 0 && *num as f64 / *den as f64 >= 29.9;
            // Earlier modes win ties.
            (fast, *w as u64 * *h as u64, std::cmp::Reverse(*i))
        })
        .map(|(i, _)| i)
}

struct Reader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    /// Frames arrive as the camera's own NV12 and FerroCam converts them.
    /// Otherwise Windows converts to RGB32, which costs far more CPU time.
    nv12: bool,
}

/// Whether FerroCam converts this camera type itself: NV12 in HD, where its
/// colours are known to match Windows' own conversion. (Windows reads levels
/// as 16-235 whatever the camera's label says, so the label is ignored.)
fn converts_itself(subtype: windows::core::GUID, height: u32, matrix: u32) -> bool {
    let matrix = MFVideoTransferMatrix(matrix as i32);
    subtype == MFVideoFormat_NV12
        && height >= 720
        && (matrix == MFVideoTransferMatrix_Unknown || matrix == MFVideoTransferMatrix_BT709)
}

/// Convert a locked NV12 buffer of `len` bytes from `start` whose picture
/// begins at `scan0`. False if it doesn't hold a whole picture.
///
/// # Safety
/// `start` must be readable for `len` bytes.
unsafe fn convert_nv12(
    start: *const u8,
    len: usize,
    scan0: *const u8,
    pitch: i32,
    frame: &mut Frame,
) -> bool {
    let offset = (scan0 as usize).wrapping_sub(start as usize);
    if start.is_null() || pitch <= 0 || offset > len {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(scan0, len - offset) };
    let pitch = pitch as usize;
    let Some((luma, chroma)) = bytes.split_at_checked(pitch * frame.height as usize) else {
        return false;
    };
    let src = Nv12 {
        luma,
        chroma,
        pitch,
    };
    nv12_to_bgra(src, frame)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Reader {
    fn open(id: &str) -> Result<Reader, String> {
        Self::try_open(id).map_err(|e| open_error_message(&e))
    }

    fn try_open(id: &str) -> windows::core::Result<Reader> {
        unsafe {
            let attrs = video_capture_attributes()?;
            attrs.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                &HSTRING::from(id),
            )?;
            let source = MFCreateDeviceSource(&attrs)?;
            let mut rattrs = None;
            MFCreateAttributes(&mut rattrs, 1)?;
            let rattrs = rattrs.unwrap();
            rattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &rattrs)?;

            let mut types = Vec::new();
            let mut modes = Vec::new();
            while let Ok(t) = reader.GetNativeMediaType(STREAM, types.len() as u32) {
                let (w, h) = unpack(t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0));
                let (num, den) = unpack(t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0));
                modes.push((w, h, num, den));
                types.push(t);
            }
            let mut nv12 = false;
            if let Some(i) = best_mode(&modes) {
                let t = &types[i];
                let set = reader.SetCurrentMediaType(STREAM, None, t);
                // Setting the camera's own type means no conversion by Windows.
                nv12 = set.is_ok()
                    && converts_itself(
                        t.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default(),
                        modes[i].1,
                        t.GetUINT32(&MF_MT_YUV_MATRIX).unwrap_or(0),
                    );
            }
            if !nv12 {
                ask_for_rgb32(&reader)?;
            }
            let mut r = Reader {
                reader,
                width: 0,
                height: 0,
                nv12,
            };
            r.refresh_size()?;
            Ok(r)
        }
    }

    fn refresh_size(&mut self) -> windows::core::Result<()> {
        let t = unsafe { self.reader.GetCurrentMediaType(STREAM)? };
        let (w, h) = unpack(unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE)? });
        (self.width, self.height) = (w, h);
        Ok(())
    }

    /// One frame as top-down BGRA with opaque alpha into `frame`; false for a gap.
    fn read_frame(&mut self, frame: &mut Frame) -> windows::core::Result<bool> {
        let (mut flags, mut sample) = (0u32, None);
        unsafe {
            self.reader
                .ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?
        };
        if flags & (MF_SOURCE_READERF_ERROR.0 as u32 | MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0
        {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "the camera stopped sending video",
            ));
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            self.refresh_size()?;
        }
        let Some(sample) = sample else {
            return Ok(false);
        };
        let (w, h) = (self.width as usize, self.height as usize);
        if (frame.width, frame.height) != (self.width, self.height) {
            *frame = Frame::new(self.width, self.height);
        }
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            if self.nv12 {
                if read_nv12(&buffer, frame)? {
                    return Ok(true);
                }
                // Not laid out as expected: let Windows convert from here on.
                self.nv12 = false;
                ask_for_rgb32(&self.reader)?;
                self.refresh_size()?;
                return Ok(false);
            }
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
                let (mut scan0, mut pitch) = (std::ptr::null_mut(), 0i32);
                b2.Lock2D(&mut scan0, &mut pitch)?;
                if !scan0.is_null() && pitch.unsigned_abs() as usize >= w * 4 {
                    for y in 0..h {
                        let src = scan0.offset(y as isize * pitch as isize);
                        std::ptr::copy_nonoverlapping(
                            src,
                            frame.data.as_mut_ptr().add(y * w * 4),
                            w * 4,
                        );
                    }
                }
                let _ = b2.Unlock2D();
            } else {
                let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let n = (len as usize).min(frame.data.len());
                if !data.is_null() {
                    std::ptr::copy_nonoverlapping(data, frame.data.as_mut_ptr(), n);
                }
                let _ = buffer.Unlock();
            }
        }
        // Alpha is left as the camera sent it (RGB32 leaves it undefined);
        // render() makes every output pixel opaque.
        Ok(true)
    }
}

/// Have Windows convert the camera's frames to RGB32.
fn ask_for_rgb32(reader: &IMFSourceReader) -> windows::core::Result<()> {
    unsafe {
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(STREAM, None, &out)
    }
}

/// Convert an NV12 sample's buffer into `frame`; false if it holds no whole picture.
fn read_nv12(buffer: &IMFMediaBuffer, frame: &mut Frame) -> windows::core::Result<bool> {
    unsafe {
        if let Ok(b2) = buffer.cast::<IMF2DBuffer2>() {
            let (mut scan0, mut start) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut pitch, mut len) = (0i32, 0u32);
            b2.Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &mut scan0,
                &mut pitch,
                &mut start,
                &mut len,
            )?;
            let ok = convert_nv12(start, len as usize, scan0, pitch, frame);
            let _ = b2.Unlock2D();
            Ok(ok)
        } else {
            let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let pitch = frame.width as i32;
            let ok = convert_nv12(data, len as usize, data, pitch, frame);
            let _ = buffer.Unlock();
            Ok(ok)
        }
    }
}

impl Source for Reader {
    fn read_into(&mut self, f: &mut Frame) -> windows::core::Result<bool> {
        self.read_frame(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn always() -> Demand {
        Arc::new(|| true)
    }

    #[test]
    fn no_demand_pauses_without_opening() {
        let cap = Capture::start(
            Target::Exact("not-a-real-device".into()),
            Box::new(|_: &mut Frame| {}),
            Arc::new(|| false),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while cap.status() != CameraStatus::Paused && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            cap.status(),
            CameraStatus::Paused,
            "never tried to open the missing camera"
        );
    }

    #[test]
    fn keep_running_policy() {
        let t0 = Instant::now();
        // Wanted: always run.
        assert!(keep_running(true, false, t0, t0, GRACE));
        // Not wanted and not running: stay off.
        assert!(!keep_running(
            false,
            false,
            t0,
            t0 + Duration::from_secs(1),
            GRACE
        ));
        // Not wanted but running: keep going through the grace period, then stop.
        assert!(keep_running(
            false,
            true,
            t0,
            t0 + Duration::from_millis(4_900),
            GRACE
        ));
        assert!(!keep_running(
            false,
            true,
            t0,
            t0 + Duration::from_millis(5_100),
            GRACE
        ));
    }

    #[test]
    fn missing_camera_reports_unavailable_and_keeps_trying() {
        // Opening never fails up front: the thread retries and reports status.
        let cap = Capture::start(
            Target::Exact("not-a-real-device".into()),
            Box::new(|_: &mut Frame| {}),
            always(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(cap.status(), CameraStatus::Unavailable(_)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            matches!(cap.status(), CameraStatus::Unavailable(_)),
            "{:?}",
            cap.status()
        );
        assert_eq!(cap.current_id(), None);
    }

    #[test]
    fn dropping_a_retrying_capture_returns_promptly() {
        let cap = Capture::start(
            Target::Exact("not-a-real-device".into()),
            Box::new(|_: &mut Frame| {}),
            always(),
        );
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        drop(cap);
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "drop took {:?}",
            t.elapsed()
        );
    }

    /// A camera that hands out numbered frames and can fail on demand.
    struct FakeCam {
        resizes: Arc<std::sync::atomic::AtomicU32>,
        n: u8,
        fail_first_read: bool,
        dropped: Arc<AtomicBool>,
    }

    impl Source for FakeCam {
        fn read_into(&mut self, f: &mut Frame) -> windows::core::Result<bool> {
            std::thread::sleep(Duration::from_millis(5));
            if std::mem::take(&mut self.fail_first_read) {
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
            if (f.width, f.height) != (4, 2) {
                self.resizes.fetch_add(1, Ordering::Relaxed);
                *f = Frame::new(4, 2);
            }
            self.n = self.n.wrapping_add(1);
            f.data.fill(self.n);
            Ok(true)
        }
    }

    impl Drop for FakeCam {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Relaxed);
        }
    }

    const FAST: Timing = Timing {
        grace: Duration::from_millis(300),
        retry: Duration::from_millis(50),
        check: Duration::from_millis(20),
    };

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn fake_opener(
        opens: Arc<std::sync::atomic::AtomicU32>,
        fail_first: bool,
        dropped: Arc<AtomicBool>,
    ) -> Opener {
        fake_opener_counting(opens, fail_first, dropped, Default::default())
    }

    fn fake_opener_counting(
        opens: Arc<std::sync::atomic::AtomicU32>,
        fail_first: bool,
        dropped: Arc<AtomicBool>,
        resizes: Arc<std::sync::atomic::AtomicU32>,
    ) -> Opener {
        Box::new(move |_| {
            let k = opens.fetch_add(1, Ordering::Relaxed);
            dropped.store(false, Ordering::Relaxed);
            Ok((
                Box::new(FakeCam {
                    resizes: resizes.clone(),
                    n: 0,
                    fail_first_read: fail_first && k == 0,
                    dropped: dropped.clone(),
                }) as Box<dyn Source>,
                "fake".to_string(),
            ))
        })
    }

    #[test]
    fn frames_reach_the_sink_in_one_reused_buffer() {
        let firsts = Arc::new(Mutex::new(Vec::new()));
        let f2 = firsts.clone();
        let opens = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let resizes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let cap = Capture::start_with(
            Target::Exact("fake".into()),
            Box::new(move |f: &mut Frame| f2.lock().unwrap().push(f.data[0])),
            always(),
            fake_opener_counting(
                opens,
                false,
                Arc::new(AtomicBool::new(false)),
                resizes.clone(),
            ),
            FAST,
        );
        wait_for("frames", || firsts.lock().unwrap().len() >= 5);
        assert_eq!(cap.status(), CameraStatus::Running);
        assert_eq!(cap.current_id().as_deref(), Some("fake"));
        drop(cap);
        assert_eq!(
            resizes.load(Ordering::Relaxed),
            1,
            "a new frame buffer per frame"
        );
        let v = firsts.lock().unwrap();
        assert!(
            v.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "stale or skipped frames: {v:?}"
        );
    }

    #[test]
    fn a_read_error_reopens_the_camera() {
        let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let f2 = frames.clone();
        let opens = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let _cap = Capture::start_with(
            Target::Exact("fake".into()),
            Box::new(move |_: &mut Frame| {
                f2.fetch_add(1, Ordering::Relaxed);
            }),
            always(),
            fake_opener(opens.clone(), true, Arc::new(AtomicBool::new(false))),
            FAST,
        );
        wait_for("frames after the reopen", || {
            frames.load(Ordering::Relaxed) >= 3
        });
        assert_eq!(opens.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_camera_is_released_after_the_grace_period() {
        let wanted = Arc::new(AtomicBool::new(true));
        let w2 = wanted.clone();
        let dropped = Arc::new(AtomicBool::new(false));
        let opens = Arc::new(std::sync::atomic::AtomicU32::new(0));
        // A long grace, so scheduler jitter can't make "not released yet" flaky.
        let timing = Timing {
            grace: Duration::from_millis(1000),
            ..FAST
        };
        let cap = Capture::start_with(
            Target::Exact("fake".into()),
            Box::new(|_: &mut Frame| {}),
            Arc::new(move || w2.load(Ordering::Relaxed)),
            fake_opener(opens, false, dropped.clone()),
            timing,
        );
        wait_for("running", || cap.status() == CameraStatus::Running);
        wanted.store(false, Ordering::Relaxed);
        let released_at = Instant::now();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            cap.status(),
            CameraStatus::Running,
            "released before the grace period"
        );
        wait_for("paused", || cap.status() == CameraStatus::Paused);
        // The last "wanted" check may precede the store by one check interval.
        assert!(released_at.elapsed() + timing.check + Duration::from_millis(20) >= timing.grace);
        assert!(dropped.load(Ordering::Relaxed), "the camera was not closed");
    }

    #[test]
    fn no_demand_never_opens_the_camera() {
        let opens = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let cap = Capture::start_with(
            Target::Exact("fake".into()),
            Box::new(|_: &mut Frame| {}),
            Arc::new(|| false),
            fake_opener(opens.clone(), false, Arc::new(AtomicBool::new(false))),
            FAST,
        );
        wait_for("paused", || cap.status() == CameraStatus::Paused);
        std::thread::sleep(FAST.check * 5);
        assert_eq!(
            opens.load(Ordering::Relaxed),
            0,
            "the webcam was opened (light flashed)"
        );
        assert_eq!(cap.current_id(), None);
    }

    #[test]
    fn a_missing_camera_is_retried_at_the_retry_interval() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c2 = calls.clone();
        let cap = Capture::start_with(
            Target::Exact("fake".into()),
            Box::new(|_: &mut Frame| {}),
            always(),
            Box::new(move |_| {
                c2.lock().unwrap().push(Instant::now());
                Err("no camera here".into())
            }),
            FAST,
        );
        wait_for("three attempts", || calls.lock().unwrap().len() >= 3);
        assert_eq!(
            cap.status(),
            CameraStatus::Unavailable("no camera here".into())
        );
        assert_eq!(cap.current_id(), None);
        let c = calls.lock().unwrap();
        for w in c.windows(2) {
            assert!(
                w[1] - w[0] + Duration::from_millis(5) >= FAST.retry,
                "retried too fast"
            );
        }
    }

    #[test]
    fn keep_running_boundaries() {
        let t0 = Instant::now();
        assert!(
            !keep_running(false, true, t0, t0 + GRACE, GRACE),
            "exactly the grace period ends it"
        );
        assert!(keep_running(true, true, t0, t0 + GRACE * 10, GRACE));
    }

    #[test]
    fn privacy_block_gets_a_settings_hint() {
        let msg = open_error_message(&windows::Win32::Foundation::E_ACCESSDENIED.into());
        assert!(msg.contains("Privacy & security"), "{msg}");
        let other = open_error_message(&windows::Win32::Foundation::E_FAIL.into());
        assert!(other.contains("in use by another app"), "{other}");
    }

    #[test]
    fn best_mode_prefers_30fps_then_size() {
        // (width, height, fps numerator, denominator)
        let modes = [
            (1920, 1080, 15, 1),
            (1280, 720, 30, 1),
            (640, 480, 30, 1),
            (1280, 720, 30000, 1001),
        ];
        assert_eq!(best_mode(&modes), Some(1));
        assert_eq!(
            best_mode(&[(640, 480, 15, 1), (320, 240, 15, 1)]),
            Some(0),
            "largest when none is fast"
        );
        assert_eq!(best_mode(&[]), None);
        assert_eq!(
            best_mode(&[(640, 480, 30, 0)]),
            Some(0),
            "a zero denominator is just slow"
        );
    }

    #[test]
    fn list_cameras_does_not_fail() {
        assert!(list_cameras().is_ok());
    }

    #[test]
    fn only_hd_nv12_skips_windows_conversion() {
        assert!(converts_itself(MFVideoFormat_NV12, 720, 1));
        assert!(converts_itself(MFVideoFormat_NV12, 1080, 0));
        assert!(!converts_itself(MFVideoFormat_NV12, 480, 0));
        assert!(
            !converts_itself(MFVideoFormat_NV12, 720, 2),
            "older colours"
        );
        assert!(!converts_itself(MFVideoFormat_MJPG, 720, 1));
    }

    #[test]
    fn a_camera_buffer_shorter_than_the_picture_is_a_gap() {
        let bytes = [128u8; 8 * 4 * 3 / 2];
        let mut f = Frame::new(8, 4);
        let mut convert = |len: usize, pitch: i32| unsafe {
            convert_nv12(bytes.as_ptr(), len, bytes.as_ptr(), pitch, &mut f)
        };
        assert!(convert(bytes.len(), 8));
        assert!(!convert(bytes.len() - 1, 8));
        assert!(!convert(20, 8));
        assert!(!convert(bytes.len(), -8), "bottom-up pictures aren't NV12");
    }
}
