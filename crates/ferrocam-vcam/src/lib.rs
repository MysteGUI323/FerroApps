//! FerroCam virtual camera media source (Frame Server COM DLL).
//!
//! The FerroCam app writes finished frames to shared memory; this DLL, loaded
//! by the Windows Camera Frame Server, serves them as the "FerroCam" camera.

pub mod frames;
pub mod pacing;
pub mod sample_fill;

mod activator;
mod attrs;
mod factory;
mod link;
mod source;
mod stream;

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_POINTER, HINSTANCE, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR};

/// `{8D32DAE0-2D41-434D-A543-69DBA794FFFF}`
pub const CLSID_FERROCAM: GUID = GUID::from_u128(0x8D32DAE0_2D41_434D_A543_69DBA794FFFF);
pub const CLSID_FERROCAM_STR: &str = "{8D32DAE0-2D41-434D-A543-69DBA794FFFF}";

static MODULE: AtomicUsize = AtomicUsize::new(0);

/// Marks Media Foundation objects as shareable across threads. The objects held
/// here (attribute stores, event queues, descriptors, media types, sample
/// allocators, and this DLL's own source and stream) are free-threaded, and
/// Frame Server calls the source from its work-queue threads.
#[derive(Clone)]
pub(crate) struct Mt<T>(pub T);
// SAFETY: see above; every wrapped object is free-threaded.
unsafe impl<T> Send for Mt<T> {}
unsafe impl<T> Sync for Mt<T> {}

impl<T> std::ops::Deref for Mt<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::DerefMut for Mt<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// Lock a mutex, recovering the data if a previous holder panicked.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[unsafe(no_mangle)]
extern "system" fn DllMain(module: HINSTANCE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module.0 as usize, Ordering::Relaxed);
    }
    true.into()
}

/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || clsid.is_null() || riid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *ppv = std::ptr::null_mut();
        if *clsid != CLSID_FERROCAM {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = factory::ClassFactory.into();
        factory.query(riid, ppv)
    }
}

/// The DLL stays loaded once loaded; Frame Server keeps it for the camera's life.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

fn clsid_key() -> String {
    format!("Software\\Classes\\CLSID\\{CLSID_FERROCAM_STR}")
}

fn module_path() -> Vec<u16> {
    let mut buf = vec![0u16; 1024];
    let module = HMODULE(MODULE.load(Ordering::Relaxed) as *mut c_void);
    let n = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    buf.truncate(n);
    buf.push(0);
    buf
}

fn set_string(key: HKEY, name: PCWSTR, value: &[u16]) -> HRESULT {
    let bytes = unsafe { std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2) };
    unsafe { RegSetValueExW(key, name, None, REG_SZ, Some(bytes)) }.to_hresult()
}

/// Registers the class under HKLM with ThreadingModel Both (needs admin).
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    let path = HSTRING::from(format!("{}\\InprocServer32", clsid_key()));
    let mut key = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &path,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if err.is_err() {
        return err.to_hresult();
    }
    let both: Vec<u16> = "Both".encode_utf16().chain(Some(0)).collect();
    let mut hr = set_string(key, PCWSTR::null(), &module_path());
    if hr.is_ok() {
        hr = set_string(key, windows::core::w!("ThreadingModel"), &both);
    }
    let _ = unsafe { RegCloseKey(key) };
    if hr.is_ok() { S_OK } else { hr }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    let path = HSTRING::from(clsid_key());
    let err = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &path) };
    if err.is_ok() || err == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
        S_OK
    } else {
        err.to_hresult()
    }
}
