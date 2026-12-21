//! In-process smoke test of the COM media source: no admin rights and no Frame
//! Server needed. Creating `Global\` shared memory fails without privilege, so
//! the stream is expected to serve the "FerroCam is off" placeholder.

#![cfg(windows)]

use std::ffi::c_void;

use ferrocam_vcam::{CLSID_FERROCAM, DllGetClassObject};
use windows::Win32::Media::KernelStreaming::{IKsControl, PINNAME_VIDEO_CAPTURE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, IClassFactory};
use windows::core::{GUID, IUnknown, Interface};

fn setup() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup((0x0002 << 16) | 0x0070, MFSTARTUP_FULL).unwrap();
    }
}

fn activator() -> IMFActivate {
    setup();
    unsafe {
        let mut raw: *mut c_void = std::ptr::null_mut();
        DllGetClassObject(&CLSID_FERROCAM, &IClassFactory::IID, &mut raw)
            .ok()
            .unwrap();
        let factory = IClassFactory::from_raw(raw);
        factory
            .CreateInstance::<Option<&IUnknown>, IMFActivate>(None)
            .unwrap()
    }
}

fn source() -> IMFMediaSource {
    unsafe { activator().ActivateObject::<IMFMediaSource>().unwrap() }
}

fn next_event(generator: &IMFMediaEventGenerator) -> IMFMediaEvent {
    unsafe {
        generator
            .GetEvent(MF_EVENT_FLAG_NO_WAIT)
            .expect("an event should be queued")
    }
}

#[test]
fn unknown_clsid_is_rejected() {
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut raw) };
    assert!(hr.is_err());
    assert!(raw.is_null());
}

#[test]
fn activator_carries_clsid_attribute() {
    let a = activator();
    assert_eq!(
        unsafe { a.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) }.unwrap(),
        CLSID_FERROCAM
    );
}

#[test]
fn source_exposes_expected_interfaces() {
    let s = source();
    s.cast::<IMFMediaSourceEx>().unwrap();
    s.cast::<IMFMediaSource2>().unwrap();
    s.cast::<IMFMediaEventGenerator>().unwrap();
    s.cast::<IMFAttributes>().unwrap();
    s.cast::<IKsControl>().unwrap();
    s.cast::<IMFGetService>().unwrap();
    s.cast::<IMFSampleAllocatorControl>().unwrap();
}

#[test]
fn offers_rgb32_and_nv12_at_720p() {
    let s = source();
    unsafe {
        let pd = s.CreatePresentationDescriptor().unwrap();
        let (mut selected, mut sd) = (Default::default(), None);
        pd.GetStreamDescriptorByIndex(0, &mut selected, &mut sd)
            .unwrap();
        let handler = sd.unwrap().GetMediaTypeHandler().unwrap();
        assert_eq!(handler.GetMediaTypeCount().unwrap(), 2);
        let subtypes: Vec<GUID> = (0..2)
            .map(|i| {
                handler
                    .GetMediaTypeByIndex(i)
                    .unwrap()
                    .GetGUID(&MF_MT_SUBTYPE)
                    .unwrap()
            })
            .collect();
        assert_eq!(subtypes, [MFVideoFormat_RGB32, MFVideoFormat_NV12]);
        let size = handler
            .GetMediaTypeByIndex(1)
            .unwrap()
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .unwrap();
        assert_eq!(size, (1280u64 << 32) | 720);
    }
}

#[test]
fn stream_attributes_mark_video_capture() {
    let ex = source().cast::<IMFMediaSourceEx>().unwrap();
    let attrs = unsafe { ex.GetStreamAttributes(0) }.unwrap();
    assert_eq!(
        unsafe { attrs.GetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY) }.unwrap(),
        PINNAME_VIDEO_CAPTURE
    );
}

/// Start the source with `subtype`, request one sample, and return its bytes.
fn first_sample(subtype: &GUID) -> Vec<u8> {
    let s = source();
    unsafe {
        let mut raw: *mut c_void = std::ptr::null_mut();
        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw).unwrap();
        let allocator = IMFVideoSampleAllocatorEx::from_raw(raw);
        s.cast::<IMFSampleAllocatorControl>()
            .unwrap()
            .SetDefaultAllocator(0, &allocator)
            .unwrap();

        let pd = s.CreatePresentationDescriptor().unwrap();
        let (mut selected, mut sd) = (Default::default(), None);
        pd.GetStreamDescriptorByIndex(0, &mut selected, &mut sd)
            .unwrap();
        let handler = sd.unwrap().GetMediaTypeHandler().unwrap();
        let wanted = (0..2)
            .map(|i| handler.GetMediaTypeByIndex(i).unwrap())
            .find(|t| t.GetGUID(&MF_MT_SUBTYPE).unwrap() == *subtype)
            .unwrap();
        handler.SetCurrentMediaType(&wanted).unwrap();
        pd.SelectStream(0).unwrap();
        s.Start(&pd, std::ptr::null(), &PROPVARIANT::default())
            .unwrap();

        let generator = s.cast::<IMFMediaEventGenerator>().unwrap();
        let new_stream = next_event(&generator);
        assert_eq!(new_stream.GetType().unwrap(), MENewStream.0 as u32);
        let value = new_stream.GetValue().unwrap();
        let stream = IUnknown::try_from(&value)
            .unwrap()
            .cast::<IMFMediaStream>()
            .unwrap();
        assert_eq!(
            next_event(&generator).GetType().unwrap(),
            MESourceStarted.0 as u32
        );

        let stream_events = stream.cast::<IMFMediaEventGenerator>().unwrap();
        assert_eq!(
            next_event(&stream_events).GetType().unwrap(),
            MEStreamStarted.0 as u32
        );

        stream.RequestSample(None).unwrap();
        let ev = next_event(&stream_events);
        assert_eq!(ev.GetType().unwrap(), MEMediaSample.0 as u32);
        let sample = IUnknown::try_from(&ev.GetValue().unwrap())
            .unwrap()
            .cast::<IMFSample>()
            .unwrap();
        assert_eq!(sample.GetSampleDuration().unwrap(), 333_333);
        let buffer = sample.ConvertToContiguousBuffer().unwrap();
        let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut data, None, Some(&mut len)).unwrap();
        let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock().unwrap();

        s.Stop().unwrap();
        s.Shutdown().unwrap();
        bytes
    }
}

#[test]
fn rgb32_sample_is_the_off_placeholder() {
    let bytes = first_sample(&MFVideoFormat_RGB32);
    assert!(bytes.len() >= 1280 * 720 * 4);
    assert_eq!(
        &bytes[0..4],
        &[0x20, 0x20, 0x20, 0xFF],
        "top-left of the off image"
    );
}

#[test]
fn nv12_sample_is_the_off_placeholder() {
    let bytes = first_sample(&MFVideoFormat_NV12);
    assert!(bytes.len() >= 1280 * 720 * 3 / 2);
    // #202020 in BT.601 limited range: Y = 44, U = V = 128.
    assert_eq!(bytes[0], 44);
    let uv = bytes.len() - 1280 * 360;
    assert_eq!(&bytes[uv..uv + 2], &[128, 128]);
}

#[test]
fn shutdown_twice_reports_shutdown() {
    let s = source();
    unsafe {
        s.Shutdown().unwrap();
        assert_eq!(s.Shutdown().unwrap_err().code(), MF_E_SHUTDOWN);
    }
}
