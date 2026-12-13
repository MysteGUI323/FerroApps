//! The app's end of the shared-memory link to the FerroCam virtual camera.
//! The media source creates the section when a client (Discord) starts
//! streaming; the app attaches when it appears and keeps it open after that.

use std::time::{Duration, Instant};

use ferrocam_core::Frame;
use ferrocam_core::shm::{FrameWriter, SHM_MAPPING_NAME, SHM_SIZE, now_100ns};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
    UnmapViewOfFile,
};

const RETRY: Duration = Duration::from_secs(1);

pub struct VcamLink {
    name: windows::core::HSTRING,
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
        VcamLink::with_name(SHM_MAPPING_NAME)
    }

    /// A link to the section called `name` (tests use a private one).
    pub fn with_name(name: impl AsRef<str>) -> VcamLink {
        VcamLink {
            name: windows::core::HSTRING::from(name.as_ref()),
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
            self.view = open(&self.name);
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

fn open(name: &windows::core::HSTRING) -> Option<(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS)> {
    unsafe {
        let access = FILE_MAP_READ | FILE_MAP_WRITE;
        let handle = OpenFileMappingW(access.0, false, name).ok()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::shm::{FrameReader, VCAM_HEIGHT, VCAM_WIDTH, init_region};
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_ALL_ACCESS, PAGE_READWRITE};

    /// A private section standing in for the media source's Global one.
    struct FakeSource {
        name: String,
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
    }

    impl FakeSource {
        fn new(tag: &str) -> FakeSource {
            let name = format!("Local\\FerroCamAppTest-{}-{tag}", std::process::id());
            unsafe {
                let handle = CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    0,
                    SHM_SIZE as u32,
                    &windows::core::HSTRING::from(&name),
                )
                .unwrap();
                let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SHM_SIZE);
                init_region(std::slice::from_raw_parts_mut(
                    view.Value as *mut u8,
                    SHM_SIZE,
                ));
                FakeSource { name, handle, view }
            }
        }

        fn reader(&self) -> FrameReader<'_> {
            unsafe { FrameReader::from_raw(self.view.Value as *const u8, SHM_SIZE) }.unwrap()
        }
    }

    impl Drop for FakeSource {
        fn drop(&mut self) {
            unsafe {
                let _ = UnmapViewOfFile(self.view);
                let _ = CloseHandle(self.handle);
            }
        }
    }

    #[test]
    fn nobody_watches_a_missing_camera() {
        let mut link = VcamLink::with_name(format!(
            "Local\\FerroCamAppTest-{}-none",
            std::process::id()
        ));
        assert!(!link.reader_active());
        link.send(&Frame::new(VCAM_WIDTH, VCAM_HEIGHT)); // no section: dropped quietly
    }

    #[test]
    fn a_recent_heartbeat_means_watched() {
        let src = FakeSource::new("beat");
        let mut link = VcamLink::with_name(src.name.clone());
        assert!(!link.reader_active(), "no sample served yet");
        src.reader().mark_read(now_100ns());
        assert!(link.reader_active());
    }

    #[test]
    fn an_old_heartbeat_means_nobody_watches() {
        let src = FakeSource::new("old");
        let mut link = VcamLink::with_name(src.name.clone());
        src.reader().mark_read(now_100ns() - 30_000_000);
        assert!(!link.reader_active());
    }

    #[test]
    fn sent_frames_reach_the_camera() {
        let src = FakeSource::new("send");
        let mut link = VcamLink::with_name(src.name.clone());
        let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
        f.data.fill(9);
        link.send(&f);
        let mut buf = vec![0u8; f.data.len()];
        assert!(src.reader().read_into(&mut buf).is_some());
        assert!(buf.iter().all(|&b| b == 9));
    }
}
