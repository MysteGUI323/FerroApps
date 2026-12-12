//! The virtual camera media source: one live video stream.

use std::sync::Mutex;

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_POINTER, ERROR_SET_NOT_FOUND, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSCAMERAPROFILE_Legacy, KSIDENTIFIER,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{
    BOOL, ComObject, Error, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement, w,
};

use crate::attrs::{attr_call, attr_out, delegate_attributes, new_attributes};
use crate::stream::MediaStream;
use crate::{Mt, lock, trace};

#[implement(
    IMFMediaSource2,
    IMFGetService,
    IKsControl,
    IMFSampleAllocatorControl,
    IMFAttributes
)]
pub struct MediaSource {
    attrs: Mt<IMFAttributes>,
    inner: Mutex<Mt<SourceInner>>,
}

struct SourceInner {
    queue: Option<IMFMediaEventQueue>,
    descriptor: Option<IMFPresentationDescriptor>,
    stream: Option<ComObject<MediaStream>>,
}

impl MediaSource {
    /// Build the source, copying the activator's attributes into its own store.
    pub fn create(activator_attrs: &IMFAttributes) -> Result<IMFMediaSource> {
        let attrs = new_attributes()?;
        unsafe {
            activator_attrs.CopyAllItems(&attrs)?;
            let profiles = MFCreateSensorProfileCollection()?;
            let legacy = MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, PCWSTR::null())?;
            legacy.AddProfileFilter(0, w!("((RES==;FRT<=30,1;SUT==))"))?;
            profiles.AddProfile(&legacy)?;
            attrs.SetUnknown(
                &MF_DEVICEMFT_SENSORPROFILE_COLLECTION,
                &profiles.cast::<IUnknown>()?,
            )?;
        }
        let source = ComObject::new(MediaSource {
            attrs: Mt(attrs),
            inner: Mutex::new(Mt(SourceInner {
                queue: None,
                descriptor: None,
                stream: None,
            })),
        });
        let iface: IMFMediaSource = source.to_interface::<IMFMediaSource2>().cast()?;
        let stream = MediaStream::create(&iface)?;
        let descriptor =
            unsafe { MFCreatePresentationDescriptor(Some(&[Some(stream.descriptor()?)]))? };
        let queue = unsafe { MFCreateEventQueue()? };
        let mut g = lock(&source.inner);
        g.queue = Some(queue);
        g.descriptor = Some(descriptor);
        g.stream = Some(stream);
        drop(g);
        Ok(iface)
    }

    fn parts(
        &self,
    ) -> Result<(
        IMFMediaEventQueue,
        IMFPresentationDescriptor,
        ComObject<MediaStream>,
    )> {
        let g = lock(&self.inner);
        match (&g.queue, &g.descriptor, &g.stream) {
            (Some(q), Some(d), Some(s)) => Ok((q.clone(), d.clone(), s.clone())),
            _ => Err(MF_E_SHUTDOWN.into()),
        }
    }

    fn queue(&self) -> Result<IMFMediaEventQueue> {
        lock(&self.inner)
            .queue
            .clone()
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }
}

fn now_variant() -> PROPVARIANT {
    PROPVARIANT::from(unsafe { MFGetSystemTime() })
}

delegate_attributes!(MediaSource_Impl);

impl IMFMediaEventGenerator_Impl for MediaSource_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        let q = self.queue()?; // never hold the lock while GetEvent blocks
        unsafe { q.GetEvent(flags.0) }
    }

    fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        unsafe {
            self.queue()?
                .BeginGetEvent(callback.as_ref(), state.as_ref())
        }
    }

    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.queue()?.EndGetEvent(result.as_ref()) }
    }

    fn QueueEvent(
        &self,
        met: u32,
        ext: *const GUID,
        status: windows::core::HRESULT,
        value: *const PROPVARIANT,
    ) -> Result<()> {
        unsafe { self.queue()?.QueueEventParamVar(met, ext, status, value) }
    }
}

impl IMFMediaSource_Impl for MediaSource_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        let (_, descriptor, _) = self.parts()?;
        unsafe { descriptor.Clone() }
    }

    fn Start(
        &self,
        pd: Ref<IMFPresentationDescriptor>,
        time_format: *const GUID,
        start: *const PROPVARIANT,
    ) -> Result<()> {
        trace!("Start");
        let pd = pd.ok()?;
        if start.is_null() {
            return Err(E_POINTER.into());
        }
        if !time_format.is_null() && unsafe { *time_format } != GUID::zeroed() {
            return Err(E_INVALIDARG.into());
        }
        let (queue, descriptor, stream) = self.parts()?;
        unsafe {
            if pd.GetStreamDescriptorCount()? != 1 {
                return Err(E_INVALIDARG.into());
            }
            let mut selected = BOOL(0);
            let mut desc = None;
            pd.GetStreamDescriptorByIndex(0, &mut selected, &mut desc)?;
            let desc = desc.ok_or(Error::from(E_FAIL))?;
            if desc.GetStreamIdentifier()? != 0 {
                return Err(E_FAIL.into());
            }
            let running = stream.state() != MF_STREAM_STATE_STOPPED;
            if selected.as_bool() && !running {
                descriptor.SelectStream(0)?;
                queue.QueueEventParamUnk(
                    MENewStream.0 as u32,
                    &GUID::zeroed(),
                    S_OK,
                    &stream.to_interface::<IUnknown>(),
                )?;
                let media_type = desc.GetMediaTypeHandler()?.GetCurrentMediaType()?;
                stream.start(&media_type)?;
            } else if !selected.as_bool() && running {
                descriptor.DeselectStream(0)?;
                stream.stop()?;
            }
            queue.QueueEventParamVar(
                MESourceStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &now_variant(),
            )
        }
    }

    fn Stop(&self) -> Result<()> {
        trace!("Stop");
        let (queue, descriptor, stream) = self.parts()?;
        unsafe {
            if stream.state() != MF_STREAM_STATE_STOPPED {
                stream.stop()?;
            }
            descriptor.DeselectStream(0)?;
            queue.QueueEventParamVar(
                MESourceStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &now_variant(),
            )
        }
    }

    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        trace!("Shutdown");
        let mut g = lock(&self.inner);
        let queue = g.queue.take().ok_or(Error::from(MF_E_SHUTDOWN))?;
        let _ = unsafe { queue.Shutdown() };
        if let Some(stream) = g.stream.take() {
            stream.shutdown();
        }
        g.descriptor = None;
        Ok(())
    }
}

impl IMFMediaSourceEx_Impl for MediaSource_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        Ok(self.attrs.0.clone())
    }

    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        if id != 0 {
            return Err(E_FAIL.into());
        }
        Ok(self.parts()?.2.attributes())
    }

    /// The CPU path is used on purpose: frames come from shared memory.
    fn SetD3DManager(&self, _: Ref<IUnknown>) -> Result<()> {
        trace!("SetD3DManager (ignored: CPU path)");
        Ok(())
    }
}

impl IMFMediaSource2_Impl for MediaSource_Impl {
    /// Parity with the working C++ sample, which accepts and ignores this.
    fn SetMediaType(&self, id: u32, _: Ref<IMFMediaType>) -> Result<()> {
        trace!("SetMediaType stream {id}");
        Ok(())
    }
}

impl IMFGetService_Impl for MediaSource_Impl {
    fn GetService(
        &self,
        _: *const GUID,
        _: *const GUID,
        _: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IMFSampleAllocatorControl_Impl for MediaSource_Impl {
    fn SetDefaultAllocator(&self, id: u32, allocator: Ref<IUnknown>) -> Result<()> {
        if id != 0 {
            return Err(E_FAIL.into());
        }
        trace!("SetDefaultAllocator");
        let allocator = allocator.ok()?.cast::<IMFVideoSampleAllocatorEx>()?;
        self.parts()?.2.set_allocator(allocator);
        Ok(())
    }

    fn GetAllocatorUsage(
        &self,
        id: u32,
        input_id: *mut u32,
        usage: *mut MFSampleAllocatorUsage,
    ) -> Result<()> {
        if input_id.is_null() || usage.is_null() {
            return Err(E_POINTER.into());
        }
        if id != 0 {
            return Err(E_FAIL.into());
        }
        unsafe {
            *input_id = id;
            *usage = MFSampleAllocatorUsage_UsesProvidedAllocator;
        }
        Ok(())
    }
}

impl IKsControl_Impl for MediaSource_Impl {
    fn KsProperty(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
    fn KsMethod(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
    fn KsEvent(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.to_hresult().into())
    }
}
