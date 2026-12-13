//! The media source's end of the shared-memory frame link.
//!
//! Frame Server (LocalService, session 0) creates `Global\FerroCamFrames` with a
//! DACL that lets the interactive user open it; the FerroCam app opens it.

use ferrocam_core::shm::{
    FrameReader, Read, SHM_HEADER_SIZE, SHM_MAPPING_NAME, SHM_SIZE, init_region,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::core::{Result, w};

/// SYSTEM and LocalService: full access. Interactive users: map read and write
/// only (SECTION_MAP_WRITE | SECTION_MAP_READ), enough for the app to attach.
/// The mandatory label keeps processes below medium integrity out entirely.
const SDDL: windows::core::PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;0x6;;;IU)S:(ML;;NWNR;;;ME)");

pub struct Link {
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: the handle and view are process-wide resources; all access to the view
// goes through the seqlock reader, which is safe to use from any thread.
unsafe impl Send for Link {}

impl Link {
    pub fn open() -> Result<Link> {
        Self::open_named(SHM_MAPPING_NAME)
    }

    /// Create (or open) the section `name` with FerroCam's security descriptor.
    pub(crate) fn open_named(name: &str) -> Result<Link> {
        unsafe {
            let mut psd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                SDDL,
                SDDL_REVISION_1,
                &mut psd,
                None,
            )?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(&sa),
                PAGE_READWRITE,
                0,
                SHM_SIZE as u32,
                &windows::core::HSTRING::from(name),
            );
            // A section that already existed (another stream in this process)
            // has its header already; only a fresh, still-private one is set up.
            let fresh = windows::Win32::Foundation::GetLastError()
                != windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
            let _ = LocalFree(Some(HLOCAL(psd.0)));
            let mapping = mapping?;
            // Mapping exactly SHM_SIZE fails if a smaller section was squatted.
            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, SHM_SIZE);
            if view.Value.is_null() {
                let err = windows::core::Error::from_thread();
                let _ = CloseHandle(mapping);
                return Err(err);
            }
            // Nobody else can have the fresh section mapped yet, so a &mut is
            // sound here. An existing one is never rewritten: a bad header
            // just reads as "no frame" (the placeholder).
            if fresh {
                init_region(std::slice::from_raw_parts_mut(
                    view.Value as *mut u8,
                    SHM_HEADER_SIZE,
                ));
            }
            Ok(Link { mapping, view })
        }
    }

    /// Copy a newly published frame into `dst`; see `FrameReader::read_new`.
    pub fn read_new(&self, dst: &mut [u8], last_seq: &mut u64) -> Read {
        match unsafe { FrameReader::from_raw(self.view.Value as *const u8, SHM_SIZE) } {
            Ok(reader) => reader.read_new(dst, last_seq),
            Err(_) => Read::Missing,
        }
    }
}

impl Link {
    /// Tell the app someone is watching (see `FrameReader::mark_read`).
    pub fn mark_read(&self, now_100ns: u64) {
        if let Ok(reader) = unsafe { FrameReader::from_raw(self.view.Value as *const u8, SHM_SIZE) }
        {
            reader.mark_read(now_100ns);
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// 100 ns ticks since 1601, the clock both sides use for staleness.
pub fn filetime_now() -> u64 {
    let ft = unsafe { GetSystemTimePreciseAsFileTime() };
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocam_core::Frame;
    use ferrocam_core::shm::{FrameWriter, VCAM_HEIGHT, VCAM_WIDTH};

    fn local_name(tag: &str) -> String {
        format!("Local\\FerroCamTest-{}-{tag}", std::process::id())
    }

    #[test]
    fn security_descriptor_creates_a_usable_section() {
        // Same SDDL (with the mandatory label) as the real Global section.
        let link =
            Link::open_named(&local_name("sddl")).expect("SDDL must parse and create the section");
        let mut seq = 0;
        let mut buf = vec![0u8; VCAM_WIDTH as usize * VCAM_HEIGHT as usize * 4];
        assert_eq!(
            link.read_new(&mut buf, &mut seq),
            Read::Missing,
            "initialized, nothing written"
        );
    }

    #[test]
    fn frame_written_through_the_section_is_read_back() {
        let name = local_name("rw");
        let link = Link::open_named(&name).unwrap();
        let mut writer =
            unsafe { FrameWriter::from_raw(link.view.Value as *mut u8, SHM_SIZE) }.unwrap();
        let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
        f.data.fill(7);
        writer.write(&f, filetime_now());
        let (mut seq, mut buf) = (0, vec![0u8; f.data.len()]);
        assert!(matches!(link.read_new(&mut buf, &mut seq), Read::Frame(_)));
        assert!(buf.iter().all(|&b| b == 7));
        link.mark_read(filetime_now());
        assert!(
            writer.reader_active(filetime_now()),
            "heartbeat visible to the writer"
        );
    }

    #[test]
    fn opening_an_existing_section_keeps_its_frame() {
        // Another stream in Frame Server already created and initialized it
        // (here: a section with the default DACL, which this user may reopen).
        let name = local_name("existing");
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                SHM_SIZE as u32,
                &windows::core::HSTRING::from(&name),
            )
        }
        .unwrap();
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SHM_SIZE) };
        unsafe {
            init_region(std::slice::from_raw_parts_mut(
                view.Value as *mut u8,
                SHM_SIZE,
            ))
        };
        let mut writer = unsafe { FrameWriter::from_raw(view.Value as *mut u8, SHM_SIZE) }.unwrap();
        let mut f = Frame::new(VCAM_WIDTH, VCAM_HEIGHT);
        f.data.fill(5);
        writer.write(&f, filetime_now());
        let link = Link::open_named(&name).unwrap();
        let (mut seq, mut buf) = (0, vec![0u8; f.data.len()]);
        assert!(
            matches!(link.read_new(&mut buf, &mut seq), Read::Frame(_)),
            "header was reset"
        );
        assert!(buf.iter().all(|&b| b == 5));
        drop(link);
        unsafe {
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(handle);
        }
    }
}
