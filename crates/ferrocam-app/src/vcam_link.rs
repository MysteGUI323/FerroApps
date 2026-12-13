//! The app's end of the shared-memory link to the FerroCam virtual camera.
//! The media source creates the section when a client (Discord) starts
//! streaming; the app attaches when it appears and keeps it open after that.

use std::time::{Duration, Instant};

use ferrocam_core::Frame;
use ferrocam_core::shm::{FrameWriter, SHM_SIZE, now_100ns};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
    UnmapViewOfFile,
};
use windows::core::w;

const RETRY: Duration = Duration::from_secs(1);

pub struct VcamLink {
    view: Option<(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS)>,
    retry_at: Instant,
}

impl Default for VcamLink {
    fn default() -> Self {
        VcamLink::new()
    }
}

impl VcamLink {
    pub fn new() -> VcamLink {
        VcamLink {
            view: None,
            retry_at: Instant::now(),
        }
    }

    /// True if the FerroCam camera served a sample in the last 2 seconds
    /// (an app such as Discord is watching it).
    pub fn reader_active(&mut self) -> bool {
        self.attach_if_due();
        self.view.as_ref().is_some_and(|(_, view)| {
            unsafe { FrameWriter::from_raw(view.Value as *mut u8, SHM_SIZE) }
                .is_ok_and(|w| w.reader_active(now_100ns()))
        })
    }

    fn attach_if_due(&mut self) {
        if self.view.is_none() && Instant::now() >= self.retry_at {
            self.retry_at = Instant::now() + RETRY;
            self.view = open();
        }
    }

    /// Publish a 1280x720 frame if the virtual camera is in use; otherwise
    /// drop it and look for the section again at most once a second.
    pub fn send(&mut self, f: &Frame) {
        self.attach_if_due();
        if let Some((_, view)) = &self.view {
            if let Ok(mut w) = unsafe { FrameWriter::from_raw(view.Value as *mut u8, SHM_SIZE) } {
                w.write(f, now_100ns());
            }
        }
    }
}

fn open() -> Option<(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS)> {
    unsafe {
        let access = FILE_MAP_READ | FILE_MAP_WRITE;
        let handle = OpenFileMappingW(access.0, false, w!("Global\\FerroCamFrames")).ok()?;
        let view = MapViewOfFile(handle, access, 0, 0, SHM_SIZE);
        if view.Value.is_null() {
            let _ = CloseHandle(handle);
            return None;
        }
        Some((handle, view))
    }
}

impl Drop for VcamLink {
    fn drop(&mut self) {
        if let Some((handle, view)) = self.view.take() {
            unsafe {
                let _ = UnmapViewOfFile(view);
                let _ = CloseHandle(handle);
            }
        }
    }
}

// SAFETY: the handle and view are process-wide; writes go through the seqlock.
unsafe impl Send for VcamLink {}
