//! The virtual camera's single video stream.

use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::time::{Duration, Instant};

use ferrocam_core::Frame;
use ferrocam_core::pixel::{bgra_to_nv12, nv12_len};
use ferrocam_core::shm::{VCAM_FPS, VCAM_HEIGHT, VCAM_WIDTH};
use windows::Win32::Foundation::{E_FAIL, E_POINTER, ERROR_SET_NOT_FOUND, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{ComObject, Error, GUID, IUnknown, Interface, Ref, Result, implement};

use crate::attrs::{attr_call, attr_out, delegate_attributes, new_attributes};
use crate::frames::{FrameKey, Picker, Read};
use crate::link::{Link, filetime_now};
use crate::pacing::{FRAME_100NS, reserve_slot};
use crate::sample_fill::{fill_nv12, fill_rgb32};
use crate::stream_state::{Transition, transition};
use crate::{Mt, lock, trace};

const LINK_RETRY: Duration = Duration::from_secs(1);

#[implement(IMFMediaStream2, IKsControl, IMFAttributes)]
pub struct MediaStream {
    attrs: Mt<IMFAttributes>,
    inner: Mutex<Mt<StreamInner>>,
    /// `MFGetSystemTime` of the last sample served, 0 for none.
    last_sample: AtomicI64,
}

struct StreamInner {
    queue: Option<IMFMediaEventQueue>,
    descriptor: Option<IMFStreamDescriptor>,
    source: Option<IMFMediaSource>,
    allocator: Option<IMFVideoSampleAllocatorEx>,
    state: MF_STREAM_STATE,
    format: GUID,
    picker: Picker,
    link: Option<Link>,
    link_retry_at: Option<Instant>,
    nv12: Vec<u8>,
    /// Which picture `nv12` currently holds.
    nv12_key: Option<FrameKey>,
    last_seq: u64,
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn media_type(subtype: &GUID, stride: u32, bits_per_pixel: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(VCAM_WIDTH, VCAM_HEIGHT))?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, stride)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(VCAM_FPS, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(
            &MF_MT_AVG_BITRATE,
            VCAM_WIDTH * VCAM_HEIGHT * bits_per_pixel * VCAM_FPS,
        )?;
        Ok(t)
    }
}

impl MediaStream {
    pub fn create(source: &IMFMediaSource) -> Result<ComObject<MediaStream>> {
        let attrs = new_attributes()?;
        unsafe {
            attrs.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            attrs.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            attrs.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            attrs.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
        }
        let rgb = media_type(&MFVideoFormat_RGB32, VCAM_WIDTH * 4, 32)?;
        let nv12 = media_type(&MFVideoFormat_NV12, VCAM_WIDTH, 12)?;
        let descriptor = unsafe { MFCreateStreamDescriptor(0, &[Some(rgb.clone()), Some(nv12)])? };
        unsafe {
            descriptor
                .GetMediaTypeHandler()?
                .SetCurrentMediaType(&rgb)?
        };
        let queue = unsafe { MFCreateEventQueue()? };
        Ok(ComObject::new(MediaStream {
            attrs: Mt(attrs),
            inner: Mutex::new(Mt(StreamInner {
                queue: Some(queue),
                descriptor: Some(descriptor),
                source: Some(source.clone()),
                allocator: None,
                state: MF_STREAM_STATE_STOPPED,
                format: MFVideoFormat_RGB32,
                picker: Picker::new(),
                link: None,
                link_retry_at: None,
                nv12: vec![0; nv12_len(VCAM_WIDTH, VCAM_HEIGHT)],
                nv12_key: None,
                last_seq: 0,
            })),
            last_sample: AtomicI64::new(0),
        }))
    }

    pub fn descriptor(&self) -> Result<IMFStreamDescriptor> {
        lock(&self.inner)
            .descriptor
            .clone()
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    pub fn attributes(&self) -> IMFAttributes {
        self.attrs.0.clone()
    }

    pub fn state(&self) -> MF_STREAM_STATE {
        lock(&self.inner).state
    }

    pub fn set_allocator(&self, allocator: IMFVideoSampleAllocatorEx) {
        lock(&self.inner).allocator = Some(allocator);
    }

    /// Start streaming in `media_type` and queue MEStreamStarted.
    pub fn start(&self, media_type: &IMFMediaType) -> Result<()> {
        let mut g = lock(&self.inner);
        let queue = g.queue.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
        Self::prepare(&mut g.0, media_type)?;
        unsafe {
            queue.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?
        };
        Ok(())
    }

    /// Initialize the allocator for `media_type`, mark the stream running and
    /// attach to the app's shared memory. Queues no event.
    fn prepare(g: &mut StreamInner, media_type: &IMFMediaType) -> Result<()> {
        let allocator = g.allocator.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
        g.format = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE)? };
        unsafe { allocator.InitializeSampleAllocator(10, media_type)? };
        g.state = MF_STREAM_STATE_RUNNING;
        g.link = Link::open()
            .inspect_err(|e| trace!("shared memory not available yet: {e}"))
            .ok();
        g.link_retry_at = Some(Instant::now() + LINK_RETRY);
        g.nv12_key = None;
        g.last_seq = 0; // a re-created section counts from zero again
        trace!(
            "stream running ({})",
            if g.format == MFVideoFormat_NV12 {
                "NV12"
            } else {
                "RGB32"
            }
        );
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        let mut g = lock(&self.inner);
        Self::stop_locked(&mut g.0)
    }

    fn stop_locked(g: &mut StreamInner) -> Result<()> {
        trace!("stream stop");
        let queue = g.queue.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
        if let Some(allocator) = &g.allocator {
            unsafe { allocator.UninitializeSampleAllocator()? };
        }
        unsafe {
            queue.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?
        };
        g.state = MF_STREAM_STATE_STOPPED;
        g.link = None;
        Ok(())
    }

    pub fn shutdown(&self) {
        let mut g = lock(&self.inner);
        if let Some(q) = g.queue.take() {
            let _ = unsafe { q.Shutdown() };
        }
        g.descriptor = None;
        g.source = None;
        g.allocator = None;
        g.link = None;
    }

    fn queue(&self) -> Result<IMFMediaEventQueue> {
        lock(&self.inner)
            .queue
            .clone()
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }
}

/// Copy `frame` into the sample's first buffer in the negotiated format.
fn write_sample(
    sample: &IMFSample,
    format: &GUID,
    frame: &Frame,
    nv12: &mut [u8],
    convert: bool,
) -> Result<()> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let is_nv12 = *format == MFVideoFormat_NV12;
    if is_nv12 && convert {
        bgra_to_nv12(frame, nv12);
    }
    let fill = |dst: &mut [u8], pitch: usize| {
        let r = if is_nv12 {
            fill_nv12(nv12, w, h, dst, pitch)
        } else {
            fill_rgb32(&frame.data, w, h, dst, pitch)
        };
        r.map_err(|_| Error::from(E_FAIL))
    };
    unsafe {
        let buffer = sample.GetBufferByIndex(0)?;
        if let Ok(b2) = buffer.cast::<IMF2DBuffer2>() {
            let (mut scan0, mut pitch, mut start, mut len) =
                (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
            b2.Lock2DSize(
                MF2DBuffer_LockFlags_Write,
                &mut scan0,
                &mut pitch,
                &mut start,
                &mut len,
            )?;
            let offset = (scan0 as usize).wrapping_sub(start as usize);
            let result = if pitch <= 0 || scan0.is_null() || offset > len as usize {
                Err(Error::from(E_FAIL)) // bottom-up layouts are not offered
            } else {
                fill(
                    std::slice::from_raw_parts_mut(scan0, len as usize - offset),
                    pitch as usize,
                )
            };
            let _ = b2.Unlock2D();
            result
        } else {
            let (mut data, mut max) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, Some(&mut max), None)?;
            let row = if is_nv12 { w } else { w * 4 };
            let used = if is_nv12 {
                nv12_len(frame.width, frame.height)
            } else {
                w * h * 4
            };
            let result = if data.is_null() {
                Err(Error::from(E_POINTER))
            } else {
                fill(std::slice::from_raw_parts_mut(data, max as usize), row)
            };
            let _ = buffer.Unlock();
            result?;
            buffer.SetCurrentLength(used as u32)
        }
    }
}

delegate_attributes!(MediaStream_Impl);

impl IMFMediaEventGenerator_Impl for MediaStream_Impl {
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
        value: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
    ) -> Result<()> {
        unsafe { self.queue()?.QueueEventParamVar(met, ext, status, value) }
    }
}

impl IMFMediaStream_Impl for MediaStream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        lock(&self.inner)
            .source
            .clone()
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        self.descriptor()
    }

    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        self.request_sample(token)
            .inspect_err(|e| trace!("RequestSample failed: {e}"))
    }
}

impl MediaStream_Impl {
    fn request_sample(&self, token: Ref<IUnknown>) -> Result<()> {
        // Hold to 30 fps without holding the lock while waiting; each
        // outstanding request gets its own slot.
        let now = unsafe { MFGetSystemTime() };
        let slot = reserve_slot(&self.last_sample, now);
        if slot > now {
            std::thread::sleep(Duration::from_nanos((slot - now) as u64 * 100));
        }

        let mut g = lock(&self.inner);
        let queue = g.queue.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
        let allocator = g.allocator.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
        let sample = unsafe { allocator.AllocateSample()? };
        let now = unsafe { MFGetSystemTime() };
        unsafe {
            sample.SetSampleTime(now)?;
            sample.SetSampleDuration(FRAME_100NS)?;
        }

        if g.link.is_none() && g.link_retry_at.is_none_or(|at| Instant::now() >= at) {
            g.link = Self::open_link_quiet();
            g.link_retry_at = Some(Instant::now() + LINK_RETRY);
        }
        let inner: &mut StreamInner = &mut g.0;
        let link = inner.link.as_ref();
        let now_ft = filetime_now();
        let last_seq = &mut inner.last_seq;
        let (frame, key) = inner.picker.pick(
            |dst| link.map_or(Read::Missing, |l| l.read_new(dst, last_seq)),
            now_ft,
        );
        if let Some(l) = link {
            l.mark_read(now_ft); // heartbeat: someone is watching
        }
        // Convert to NV12 only when the picture changed.
        let convert = inner.nv12_key != Some(key);
        write_sample(&sample, &inner.format, frame, &mut inner.nv12, convert)?;
        if inner.format == MFVideoFormat_NV12 {
            inner.nv12_key = Some(key);
        }

        unsafe {
            if let Some(token) = token.as_ref() {
                sample.SetUnknown(&MFSampleExtension_Token, token)?;
            }
            queue.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), S_OK, &sample)
        }
    }
}

impl MediaStream_Impl {
    /// The 1-second retry of the shared-memory link; failures are expected
    /// while the app is closed, so they are not traced each time.
    fn open_link_quiet() -> Option<Link> {
        Link::open().ok()
    }
}

impl IMFMediaStream2_Impl for MediaStream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> Result<()> {
        let mut g = lock(&self.inner);
        let current = g.state;
        trace!("SetStreamState {} -> {}", current.0, value.0);
        match transition(current, value) {
            Transition::None => Ok(()),
            Transition::SetOnly => {
                g.state = value;
                Ok(())
            }
            Transition::Resume => {
                let descriptor = g.descriptor.clone().ok_or(Error::from(MF_E_SHUTDOWN))?;
                let media_type =
                    unsafe { descriptor.GetMediaTypeHandler()?.GetCurrentMediaType()? };
                MediaStream::prepare(&mut g.0, &media_type)
            }
            Transition::Stop => MediaStream::stop_locked(&mut g.0),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(self.state())
    }
}

impl IKsControl_Impl for MediaStream_Impl {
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
