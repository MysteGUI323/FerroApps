//! Recording the transformed picture to an H.264 MP4 (video only) with the
//! Media Foundation Sink Writer, encoding on its own thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;

use ferrocam_core::Frame;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Error, HSTRING, Result};

use crate::capture::MfSession;

const QUEUE: usize = 8;

pub fn videos_dir() -> PathBuf {
    dirs::video_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Videos"))
        .join("FerroCam")
}

pub struct Recorder {
    tx: Option<SyncSender<(Arc<Frame>, i64)>>,
    thread: Option<JoinHandle<Result<()>>>,
    width: u32,
    height: u32,
    first_ts: Option<i64>,
    pub dropped: u64,
}

impl Recorder {
    /// Create `path` and start an encoder thread for `width`x`height` BGRA frames.
    pub fn start(path: &Path, width: u32, height: u32, fps: u32) -> Result<Recorder> {
        let (tx, rx) = sync_channel::<(Arc<Frame>, i64)>(QUEUE);
        let (ready_tx, ready_rx) = sync_channel::<Result<()>>(1);
        let path = path.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("ferrocam-recorder".into())
            .spawn(move || encode(&path, width, height, fps, rx, ready_tx))
            .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Recorder {
                tx: Some(tx),
                thread: Some(thread),
                width,
                height,
                first_ts: None,
                dropped: 0,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(Error::new(E_FAIL, "recorder thread ended")),
        }
    }

    /// A recorder whose frames go to `encoder` instead of a file (tests).
    #[cfg(test)]
    pub fn with_encoder(
        width: u32,
        height: u32,
        encoder: impl FnOnce(Receiver<(Arc<Frame>, i64)>) -> Result<()> + Send + 'static,
    ) -> Recorder {
        let (tx, rx) = sync_channel::<(Arc<Frame>, i64)>(QUEUE);
        Recorder {
            tx: Some(tx),
            thread: Some(std::thread::spawn(move || encoder(rx))),
            width,
            height,
            first_ts: None,
            dropped: 0,
        }
    }

    /// Queue a frame; `timestamp_100ns` is relative to any fixed origin. A frame
    /// of another size is an error (stop and finish the file). If the encoder
    /// falls behind, the frame is dropped and counted.
    pub fn push(&mut self, f: &Arc<Frame>, timestamp_100ns: i64) -> Result<()> {
        if (f.width, f.height) != (self.width, self.height) {
            return Err(E_INVALIDARG.into());
        }
        let first = *self.first_ts.get_or_insert(timestamp_100ns);
        let tx = self.tx.as_ref().ok_or(Error::from(E_FAIL))?;
        match tx.try_send((Arc::clone(f), timestamp_100ns - first)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.dropped += 1;
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => Err(Error::new(E_FAIL, "the encoder stopped")),
        }
    }

    /// Flush queued frames and close the file.
    pub fn finish(mut self) -> Result<()> {
        self.tx = None;
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            Some(Err(_)) => Err(Error::new(E_FAIL, "the encoder thread panicked")),
            None => Ok(()),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn video_type(
    subtype: &windows::core::GUID,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

fn encode(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    rx: Receiver<(Arc<Frame>, i64)>,
    ready: SyncSender<Result<()>>,
) -> Result<()> {
    let _mf = MfSession::start();
    let opened = (|| unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or(Error::from(E_FAIL))?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
        let out = video_type(&MFVideoFormat_H264, width, height, fps)?;
        // 8 Mbps at 720p, scaled by pixel count.
        let bitrate = (8_000_000u64 * width as u64 * height as u64 / (1280 * 720)).max(1_000_000);
        out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate as u32)?;
        let stream = writer.AddStream(&out)?;
        let input = video_type(&MFVideoFormat_RGB32, width, height, fps)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?; // top-down rows
        writer.SetInputMediaType(stream, &input, None)?;
        writer.BeginWriting()?;
        Ok::<_, Error>((writer, stream))
    })();
    let (writer, stream) = match opened {
        Ok(w) => {
            let _ = ready.send(Ok(()));
            w
        }
        Err(e) => {
            let _ = ready.send(Err(e.clone()));
            return Err(e);
        }
    };
    let duration = 10_000_000 / fps.max(1) as i64;
    let write = |frame: &Frame, ts: i64| -> Result<()> {
        unsafe {
            let len = frame.data.len() as u32;
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(frame.data.as_ptr(), data, frame.data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(ts)?;
            sample.SetSampleDuration(duration)?;
            writer.WriteSample(stream, &sample)
        }
    };
    // Returning drops `rx`, so the window's next push reports the failure.
    let mut failed = None;
    for (frame, ts) in rx {
        if let Err(e) = write(&frame, ts) {
            failed = Some(e);
            break;
        }
    }
    // Close the file even after a failed write, so what was written still plays.
    let finalized = unsafe { writer.Finalize() };
    match failed {
        Some(e) => Err(e),
        None => finalized,
    }
}

/// Length of a media file in 100 ns units.
#[cfg(test)]
pub fn media_duration(path: &Path) -> Result<u64> {
    let _mf = MfSession::start();
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        let value = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        u64::try_from(&value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::Frame;

    #[test]
    fn records_one_second() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("clip.mp4");
        let mut rec = Recorder::start(&path, 320, 240, 30).unwrap();
        for i in 0..30u8 {
            let mut f = Frame::new(320, 240);
            f.data.fill(i * 8);
            rec.push(&Arc::new(f), i as i64 * 333_333).unwrap();
        }
        rec.finish().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 1024);
        let duration = media_duration(&path).unwrap();
        assert!(
            (9_000_000..=11_000_000).contains(&duration),
            "duration {duration}"
        );
    }

    fn frame(w: u32, h: u32) -> Arc<Frame> {
        Arc::new(Frame::new(w, h))
    }

    #[test]
    fn push_rejects_other_sizes() {
        let mut rec = Recorder::with_encoder(4, 4, |rx| {
            for _ in rx {}
            Ok(())
        });
        assert!(rec.push(&frame(8, 8), 0).is_err());
        assert!(rec.push(&frame(4, 4), 0).is_ok());
        rec.finish().unwrap();
    }

    #[test]
    fn a_slow_encoder_drops_and_counts_frames() {
        let (gate_tx, gate_rx) = sync_channel::<()>(0);
        let mut rec = Recorder::with_encoder(4, 4, move |rx| {
            let _ = gate_rx.recv(); // stalled until the test lets it go
            for _ in rx {}
            Ok(())
        });
        for i in 0..QUEUE as i64 + 3 {
            rec.push(&frame(4, 4), i).unwrap();
        }
        assert_eq!(rec.dropped, 3);
        gate_tx.send(()).unwrap();
        rec.finish().unwrap();
    }

    #[test]
    fn timestamps_start_at_zero() {
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let mut rec = Recorder::with_encoder(4, 4, move |rx| {
            for (_, ts) in rx {
                seen_tx.send(ts).unwrap();
            }
            Ok(())
        });
        rec.push(&frame(4, 4), 5_000).unwrap();
        rec.push(&frame(4, 4), 5_400).unwrap();
        rec.finish().unwrap();
        assert_eq!(seen_rx.iter().collect::<Vec<_>>(), [0, 400]);
    }

    #[test]
    fn a_stopped_encoder_is_an_error() {
        let mut rec = Recorder::with_encoder(4, 4, |_rx| Err(Error::new(E_FAIL, "disk full")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut failed = false;
        while !failed && std::time::Instant::now() < deadline {
            failed = rec.push(&frame(4, 4), 0).is_err();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(failed, "push kept succeeding after the encoder stopped");
        assert_eq!(rec.finish().unwrap_err().message(), "disk full");
    }

    #[test]
    fn start_fails_cleanly_for_an_unwritable_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing-folder").join("clip.mp4");
        assert!(Recorder::start(&path, 320, 240, 30).is_err());
    }

    #[test]
    fn videos_dir_ends_in_ferrocam() {
        assert!(videos_dir().ends_with("FerroCam"));
    }
}
