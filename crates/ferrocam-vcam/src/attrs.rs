//! IMFAttributes delegation. The activator, media source and media stream each
//! expose IMFAttributes backed by a Media Foundation attribute store in `self.attrs`.

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::{IMFAttributes, MFCreateAttributes};
use windows::core::{Error, Result};

pub fn new_attributes() -> Result<IMFAttributes> {
    let mut a = None;
    unsafe { MFCreateAttributes(&mut a, 8)? };
    a.ok_or_else(|| Error::from(E_FAIL))
}

/// Call an IMFAttributes vtable method on `self.attrs`.
macro_rules! attr_call {
    ($self:ident, $m:ident $(, $a:expr)*) => {
        unsafe {
            (windows::core::Interface::vtable(&$self.attrs.0).$m)(
                windows::core::Interface::as_raw(&$self.attrs.0) $(, $a)*
            )
        }
    };
}

macro_rules! attr_out {
    ($self:ident, $m:ident $(, $a:expr)*) => {{
        let mut out = Default::default();
        attr_call!($self, $m $(, $a)*, &mut out).ok().map(|_| out)
    }};
}

macro_rules! delegate_attributes {
    ($impl:ty) => {
        impl windows::Win32::Media::MediaFoundation::IMFAttributes_Impl for $impl {
            fn GetItem(
                &self,
                k: *const windows::core::GUID,
                v: *mut windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetItem, k, v).ok()
            }
            fn GetItemType(
                &self,
                k: *const windows::core::GUID,
            ) -> windows::core::Result<windows::Win32::Media::MediaFoundation::MF_ATTRIBUTE_TYPE>
            {
                attr_out!(self, GetItemType, k)
            }
            fn CompareItem(
                &self,
                k: *const windows::core::GUID,
                v: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows::core::Result<windows::core::BOOL> {
                attr_out!(self, CompareItem, k, v)
            }
            fn Compare(
                &self,
                theirs: windows::core::Ref<windows::Win32::Media::MediaFoundation::IMFAttributes>,
                mt: windows::Win32::Media::MediaFoundation::MF_ATTRIBUTES_MATCH_TYPE,
            ) -> windows::core::Result<windows::core::BOOL> {
                attr_out!(self, Compare, core::mem::transmute_copy(&theirs), mt)
            }
            fn GetUINT32(&self, k: *const windows::core::GUID) -> windows::core::Result<u32> {
                attr_out!(self, GetUINT32, k)
            }
            fn GetUINT64(&self, k: *const windows::core::GUID) -> windows::core::Result<u64> {
                attr_out!(self, GetUINT64, k)
            }
            fn GetDouble(&self, k: *const windows::core::GUID) -> windows::core::Result<f64> {
                attr_out!(self, GetDouble, k)
            }
            fn GetGUID(
                &self,
                k: *const windows::core::GUID,
            ) -> windows::core::Result<windows::core::GUID> {
                attr_out!(self, GetGUID, k)
            }
            fn GetStringLength(&self, k: *const windows::core::GUID) -> windows::core::Result<u32> {
                attr_out!(self, GetStringLength, k)
            }
            fn GetString(
                &self,
                k: *const windows::core::GUID,
                buf: windows::core::PWSTR,
                cch: u32,
                len: *mut u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetString, k, buf, cch, len).ok()
            }
            fn GetAllocatedString(
                &self,
                k: *const windows::core::GUID,
                out: *mut windows::core::PWSTR,
                len: *mut u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetAllocatedString, k, out, len).ok()
            }
            fn GetBlobSize(&self, k: *const windows::core::GUID) -> windows::core::Result<u32> {
                attr_out!(self, GetBlobSize, k)
            }
            fn GetBlob(
                &self,
                k: *const windows::core::GUID,
                buf: *mut u8,
                cb: u32,
                size: *mut u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetBlob, k, buf, cb, size).ok()
            }
            fn GetAllocatedBlob(
                &self,
                k: *const windows::core::GUID,
                buf: *mut *mut u8,
                size: *mut u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetAllocatedBlob, k, buf, size).ok()
            }
            fn GetUnknown(
                &self,
                k: *const windows::core::GUID,
                riid: *const windows::core::GUID,
                ppv: *mut *mut core::ffi::c_void,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetUnknown, k, riid, ppv).ok()
            }
            fn SetItem(
                &self,
                k: *const windows::core::GUID,
                v: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetItem, k, v).ok()
            }
            fn DeleteItem(&self, k: *const windows::core::GUID) -> windows::core::Result<()> {
                attr_call!(self, DeleteItem, k).ok()
            }
            fn DeleteAllItems(&self) -> windows::core::Result<()> {
                attr_call!(self, DeleteAllItems).ok()
            }
            fn SetUINT32(
                &self,
                k: *const windows::core::GUID,
                v: u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetUINT32, k, v).ok()
            }
            fn SetUINT64(
                &self,
                k: *const windows::core::GUID,
                v: u64,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetUINT64, k, v).ok()
            }
            fn SetDouble(
                &self,
                k: *const windows::core::GUID,
                v: f64,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetDouble, k, v).ok()
            }
            fn SetGUID(
                &self,
                k: *const windows::core::GUID,
                v: *const windows::core::GUID,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetGUID, k, v).ok()
            }
            fn SetString(
                &self,
                k: *const windows::core::GUID,
                v: &windows::core::PCWSTR,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetString, k, *v).ok()
            }
            fn SetBlob(
                &self,
                k: *const windows::core::GUID,
                buf: *const u8,
                cb: u32,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetBlob, k, buf, cb).ok()
            }
            fn SetUnknown(
                &self,
                k: *const windows::core::GUID,
                unk: windows::core::Ref<windows::core::IUnknown>,
            ) -> windows::core::Result<()> {
                attr_call!(self, SetUnknown, k, core::mem::transmute_copy(&unk)).ok()
            }
            fn LockStore(&self) -> windows::core::Result<()> {
                attr_call!(self, LockStore).ok()
            }
            fn UnlockStore(&self) -> windows::core::Result<()> {
                attr_call!(self, UnlockStore).ok()
            }
            fn GetCount(&self) -> windows::core::Result<u32> {
                attr_out!(self, GetCount)
            }
            fn GetItemByIndex(
                &self,
                i: u32,
                k: *mut windows::core::GUID,
                v: *mut windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows::core::Result<()> {
                attr_call!(self, GetItemByIndex, i, k, v).ok()
            }
            fn CopyAllItems(
                &self,
                dest: windows::core::Ref<windows::Win32::Media::MediaFoundation::IMFAttributes>,
            ) -> windows::core::Result<()> {
                attr_call!(self, CopyAllItems, core::mem::transmute_copy(&dest)).ok()
            }
        }
    };
}

pub(crate) use {attr_call, attr_out, delegate_attributes};
