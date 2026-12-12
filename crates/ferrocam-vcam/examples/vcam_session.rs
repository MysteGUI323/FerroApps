//! Throwaway test launcher (Task 4 manual check): shows FerroCam as a camera for
//! the current user until Enter is pressed. Needs the DLL registered first.
//! The real install (Task 5) registers it permanently for all users instead.

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{HSTRING, w};

fn main() -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup((0x0002 << 16) | 0x0070, MFSTARTUP_FULL)?;
        let cam = MFCreateVirtualCamera(
            MFVirtualCameraType_SoftwareCameraSource,
            MFVirtualCameraLifetime_Session,
            MFVirtualCameraAccess_CurrentUser,
            w!("FerroCam"),
            &HSTRING::from(ferrocam_vcam::CLSID_FERROCAM_STR),
            None,
        )?;
        cam.Start(None)?;
        println!("FerroCam virtual camera started. Press Enter to remove it.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        cam.Remove()?;
        MFShutdown()?;
    }
    println!("removed");
    Ok(())
}
