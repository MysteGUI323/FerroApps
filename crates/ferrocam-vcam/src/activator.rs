//! The activation object Frame Server creates through the class factory.

use std::sync::Mutex;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Error, GUID, Interface, Result, implement};

use crate::attrs::{attr_call, attr_out, delegate_attributes, new_attributes};
use crate::source::MediaSource;
use crate::{CLSID_FERROCAM, Mt, lock, trace};
use windows::Win32::Foundation::E_POINTER;

#[implement(IMFActivate)]
pub struct Activator {
    attrs: Mt<IMFAttributes>,
    source: Mutex<Mt<Option<IMFMediaSource>>>,
}

impl Activator {
    pub fn create() -> Result<IMFActivate> {
        let attrs = new_attributes()?;
        unsafe {
            attrs.SetUINT32(&MF_VIRTUALCAMERA_PROVIDE_ASSOCIATED_CAMERA_SOURCES, 1)?;
            attrs.SetGUID(&MFT_TRANSFORM_CLSID_Attribute, &CLSID_FERROCAM)?;
        }
        let source = MediaSource::create(&attrs)?;
        Ok(Activator {
            attrs: Mt(attrs),
            source: Mutex::new(Mt(Some(source))),
        }
        .into())
    }
}

delegate_attributes!(Activator_Impl);

impl IMFActivate_Impl for Activator_Impl {
    fn ActivateObject(&self, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        if ppv.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        trace!("ActivateObject {:?}", unsafe { *riid });
        let g = lock(&self.source);
        let source = g.as_ref().ok_or(Error::from(MF_E_SHUTDOWN))?;
        unsafe { source.query(riid, ppv).ok() }
    }

    fn ShutdownObject(&self) -> Result<()> {
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        lock(&self.source).0 = None;
        Ok(())
    }
}
