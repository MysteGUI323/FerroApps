//! The media source's end of the shared-memory frame link.
//!
//! Frame Server (LocalService, session 0) creates `Global\FerroCamFrames` with a
//! DACL that lets the interactive user open it; the FerroCam app opens it.

use ferrocam_core::shm::{FrameReader, SHM_HEADER_SIZE, SHM_MAGIC, SHM_SIZE, init_region};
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
const SDDL: windows::core::PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;0x6;;;IU)");

pub struct Link {
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: the handle and view are process-wide resources; all access to the view
// goes through the seqlock reader, which is safe to use from any thread.
unsafe impl Send for Link {}

impl Link {
    pub fn open() -> Result<Link> {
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
                w!("Global\\FerroCamFrames"),
            );
            let _ = LocalFree(Some(HLOCAL(psd.0)));
            let mapping = mapping?;
            // Mapping exactly SHM_SIZE fails if a smaller section was squatted.
            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, SHM_SIZE);
            if view.Value.is_null() {
                let err = windows::core::Error::from_thread();
                let _ = CloseHandle(mapping);
                return Err(err);
            }
            // Read the magic without a Rust reference over memory the app may be
            // writing; only a missing header is initialized.
            if u32::from_le(std::ptr::read_unaligned(view.Value as *const u32)) != SHM_MAGIC {
                init_region(std::slice::from_raw_parts_mut(
                    view.Value as *mut u8,
                    SHM_HEADER_SIZE,
                ));
            }
            Ok(Link { mapping, view })
        }
    }

    /// Copy the newest frame into `dst`; see `FrameReader::read_into`.
    pub fn read(&self, dst: &mut [u8]) -> Option<u64> {
        let reader =
            unsafe { FrameReader::from_raw(self.view.Value as *const u8, SHM_SIZE) }.ok()?;
        reader.read_into(dst)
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
