//! Webcam capture with Media Foundation's Source Reader on its own thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    Exact(String),
}

/// Whether anything needs the webcam right now: the window is showing, a
/// recording is running, or an app (Discord) is watching the FerroCam camera.
pub type Demand = Arc<dyn Fn() -> bool + Send + Sync>;

/// After demand ends, keep the webcam this long before releasing it.
const GRACE: Duration = Duration::from_secs(5);
const DEMAND_CHECK: Duration = Duration::from_millis(250);

/// Run the webcam while it is wanted, and for `GRACE` after it last was.
pub fn keep_running(wanted: bool, running: bool, last_wanted: Instant, now: Instant) -> bool {
    wanted || (running && now.duration_since(last_wanted) < GRACE)
}

/// Receives each captured frame on the capture thread.
pub type FrameSink = Box<dyn FnMut(&Frame) + Send>;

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
    pub fn start(target: Target, mut sink: FrameSink, demand: Demand) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(CameraStatus::Starting));
        let current = Arc::new(Mutex::new(None));
        let (stop2, status2, current2) = (stop.clone(), status.clone(), current.clone());
        let thread = std::thread::Builder::new()
            .name("ferrocam-capture".into())
            .spawn(move || {
                let _mf = MfSession::start();
                let mut reader: Option<Reader> = None;
                let mut retry_at = Instant::now();
                let (mut last_wanted, mut next_check, mut run) =
                    (Instant::now(), Instant::now(), false);
                while !stop2.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    if now >= next_check {
                        next_check = now + DEMAND_CHECK;
                        let wanted = demand();
                        if wanted {
                            last_wanted = now;
                        }
                        run = keep_running(wanted, reader.is_some(), last_wanted, now);
                    }
                    if !run {
                        // Release the webcam (and its light) until something needs it.
                        reader = None;
                        set(&status2, CameraStatus::Paused);
                        retry_at = now;
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    let Some(r) = reader.as_mut() else {
                        if Instant::now() < retry_at {
                            std::thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                        retry_at = Instant::now() + RETRY;
                        match open_target(&target) {
                            Ok((r, id)) => {
                                reader = Some(r);
                                put(&current2, Some(id));
                            }
                            Err(msg) => {
                                set(&status2, CameraStatus::Unavailable(msg));
                                put(&current2, None);
                            }
                        }
                        continue;
                    };
                    match r.read_frame() {
                        Ok(Some(frame)) => {
                            set(&status2, CameraStatus::Running);
                            sink(&frame);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            set(
                                &status2,
                                CameraStatus::Unavailable(format!(
                                    "Camera stopped: {}",
                                    e.message()
                                )),
                            );
                            reader = None;
                            retry_at = Instant::now() + RETRY;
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
    if let Ok(mut s) = status.lock() {
        if *s != value {
            *s = value;
        }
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

struct Reader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Reader {
    fn open(id: &str) -> Result<Reader, String> {
        Self::try_open(id).map_err(|e| {
            format!(
                "Can't open the camera (it may be in use by another app): {}",
                e.message()
            )
        })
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

            // Largest native size at 30 fps or more (largest overall if none).
            let mut best: Option<(bool, u64, IMFMediaType)> = None;
            for i in 0.. {
                let Ok(t) = reader.GetNativeMediaType(STREAM, i) else {
                    break;
                };
                let (w, h) = unpack(t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0));
                let (num, den) = unpack(t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0));
                let fast = den != 0 && num as f64 / den as f64 >= 29.9;
                let key = (fast, w as u64 * h as u64);
                if best.as_ref().is_none_or(|(f, a, _)| key > (*f, *a)) {
                    best = Some((key.0, key.1, t));
                }
            }
            if let Some((_, _, t)) = &best {
                let _ = reader.SetCurrentMediaType(STREAM, None, t);
            }
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(STREAM, None, &out)?;
            let mut r = Reader {
                reader,
                width: 0,
                height: 0,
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

    /// One frame as top-down BGRA with opaque alpha; `None` for a gap.
    fn read_frame(&mut self) -> windows::core::Result<Option<Frame>> {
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
            return Ok(None);
        };
        let (w, h) = (self.width as usize, self.height as usize);
        let mut frame = Frame::new(self.width, self.height);
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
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
        for px in frame.data.chunks_exact_mut(4) {
            px[3] = 255; // RGB32 leaves alpha undefined
        }
        Ok(Some(frame))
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
            Box::new(|_| {}),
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
        assert!(keep_running(true, false, t0, t0));
        // Not wanted and not running: stay off.
        assert!(!keep_running(false, false, t0, t0 + Duration::from_secs(1)));
        // Not wanted but running: keep going through the 5 s grace period, then stop.
        assert!(keep_running(
            false,
            true,
            t0,
            t0 + Duration::from_millis(4_900)
        ));
        assert!(!keep_running(
            false,
            true,
            t0,
            t0 + Duration::from_millis(5_100)
        ));
    }

    #[test]
    fn missing_camera_reports_unavailable_and_keeps_trying() {
        // Opening never fails up front: the thread retries and reports status.
        let cap = Capture::start(
            Target::Exact("not-a-real-device".into()),
            Box::new(|_| {}),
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
            Box::new(|_| {}),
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

    #[test]
    fn list_cameras_does_not_fail() {
        assert!(list_cameras().is_ok());
    }
}
