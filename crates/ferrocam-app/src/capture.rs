//! Webcam capture with Media Foundation's Source Reader on its own thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferrocam_core::{CameraInfo, Frame};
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
    Running,
    /// No camera, unplugged, or held exclusively by another app.
    Unavailable(String),
}

/// Receives each captured frame on the capture thread.
pub type FrameSink = Box<dyn FnMut(Frame) + Send>;

pub struct Capture {
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<CameraStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Open the camera with symbolic link `id` and stream frames into `sink`.
    /// Fails if the camera cannot be opened now; later failures show up in
    /// `status()` while the thread retries every 2 seconds.
    pub fn start(id: &str, mut sink: FrameSink) -> Result<Capture, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(CameraStatus::Running));
        let (tx, rx) = mpsc::sync_channel(1);
        let (id, stop2, status2) = (id.to_string(), stop.clone(), status.clone());
        let thread = std::thread::Builder::new()
            .name("ferrocam-capture".into())
            .spawn(move || {
                let _mf = MfSession::start();
                let mut reader = match Reader::open(&id) {
                    Ok(r) => {
                        let _ = tx.send(Ok(()));
                        Some(r)
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                let mut retry_at = Instant::now();
                while !stop2.load(Ordering::Relaxed) {
                    let Some(r) = reader.as_mut() else {
                        std::thread::sleep(Duration::from_millis(100));
                        if Instant::now() >= retry_at {
                            retry_at = Instant::now() + RETRY;
                            reader = Reader::open(&id).ok();
                        }
                        continue;
                    };
                    match r.read_frame() {
                        Ok(Some(frame)) => {
                            set(&status2, CameraStatus::Running);
                            sink(frame);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            set(
                                &status2,
                                CameraStatus::Unavailable(format!("Camera stopped: {e}")),
                            );
                            reader = None;
                            retry_at = Instant::now() + RETRY;
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Capture {
                stop,
                status,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("capture thread ended unexpectedly".into()),
        }
    }

    pub fn status(&self) -> CameraStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(CameraStatus::Running)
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

    #[test]
    fn capture_bad_id_is_error() {
        assert!(Capture::start("not-a-real-device", Box::new(|_| {})).is_err());
    }

    #[test]
    fn list_cameras_does_not_fail() {
        assert!(list_cameras().is_ok());
    }
}
