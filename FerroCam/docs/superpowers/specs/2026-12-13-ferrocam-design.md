# FerroCam Design

Date: 2026-12-13
Status: approved by owner 2026-12-13

## Intent

FerroCam is a camera app for the owner's Acer Nitro ANV15-51 laptop (Windows 11, build 26300). It gives the owner full control over how the webcam picture is oriented, because the stock camera and Discord do not offer the angles he wants (flips, rotation).

It works two ways:

1. **Virtual camera.** Other apps, mainly Discord, select "FerroCam" as their webcam and receive the transformed picture.
2. **Regular camera.** FerroCam itself shows a live preview, takes photos, and records video.

## Goals

- Discord lists FerroCam as a camera and shows the transformed picture to everyone on the call.
- Orientation controls: flip horizontal, flip vertical, rotate 90 / 180 / 270, zoom, pan.
- Controls apply live, mid-call, without Discord restarting its video.
- Preview, photos, recordings, and the virtual camera all show the same picture.
- Settings persist between sessions.
- The design makes adding more picture controls later straightforward, since control over the camera is the reason the app exists.

## Non-goals (v1)

- Color filters, beauty effects, background blur or replacement, overlays, face tracking.
- Multiple physical cameras or switching between them (use the first or a selected webcam; see builder notes).
- Streaming or broadcasting features (that is OBS's job).
- Support for Windows 10 or other operating systems.
- Audio in recordings (owner's decision for now; may be added later, so keep the recorder able to take an audio stream in a future version).

## Anti-goals

- Noticeable lag on calls.
- Freezing or locking up the webcam in other apps if FerroCam crashes.
- Needing administrator rights on every launch (once at install is acceptable).
- Heavy CPU or RAM use while idle in the tray.
- Any telemetry or network access.

## Constraints

- Windows 11 virtual camera API (`MFCreateVirtualCamera`, build 22000+). User-mode only, no kernel driver.
- The virtual camera's media source is a COM DLL loaded by the Windows Camera Frame Server service, which runs as LocalService in session 0. Consequences:
  - Registering the COM DLL needs administrator rights (cannot be registered under HKCU).
  - The DLL must live in a folder LocalService can read (for example under Program Files), or activation fails with access denied.
  - The app (user session) and the DLL (session 0) cannot share `Local\` named objects. Frame transport must use objects reachable across sessions with an explicit security descriptor.
- Language: Rust for the app and, by default, the DLL (via the `windows` crate). See Approaches for the fallback.
- Hardware: Intel UHD + RTX 2050, 8 GB RAM, built-in webcam (native resolution to be read at runtime).

## Approaches

**A. Media source does everything.** The COM DLL opens the physical webcam inside Frame Server, applies transforms, and serves the result. The app is a settings panel and records from the virtual camera feed. Lowest latency and works with the app closed. Rejected: transform code runs inside a system service, so it is hard to debug, a crash affects the camera system-wide, and every effect change requires re-registering the DLL as administrator.

**B. App does everything, DLL is a relay. (Chosen.)** The FerroCam app opens the physical webcam, applies transforms, drives preview, photos, and recording, and writes finished frames into shared memory. A minimal COM media source reads those frames and serves them as the virtual camera. This is the model OBS's virtual camera uses. All evolving code lives in a normal, debuggable app; the DLL rarely changes. Trade-off: the app must be running (it can sit in the tray) for the virtual camera to show live video, plus one extra frame copy of latency.

Also considered and dropped: a DirectShow virtual camera filter (older approach, not visible to the Windows Camera app or modern Media Foundation clients); using OBS directly (no custom app, against the point of the project).

Owner picked B.

## Decided behavior

### Orientation pipeline

Applied in this order to every frame from the physical webcam:

1. Flip horizontal (toggle)
2. Flip vertical (toggle)
3. Rotate 0 / 90 / 180 / 270
4. Zoom (1x and up) and pan (x, y) within the rotated image

The output frame always keeps the webcam's native width and height (for example 1280x720, landscape).

- **90 / 270 rotation uses crop to fill** (owner's decision): the rotated image is scaled up until it fills the landscape frame, with no black bars. Zoom and pan then work on top of that, so the owner can choose which part stays in view.
- Pan is clamped so the frame never shows empty area.

### Live changes

Every control takes effect on the next frame. The virtual camera's resolution and format never change at runtime, so Discord keeps its stream open.

### Preview mirror (confirmed by owner)

A separate "mirror my preview only" toggle flips the on-screen preview in FerroCam without affecting what photos, recordings, or the virtual camera receive. This keeps "how I see myself" separate from "what others see", which Discord's own self-view mirror already blurs.

### Virtual camera

- Friendly name "FerroCam" (Windows appends "Windows Virtual Camera").
- Registered once at install with system lifetime so it stays listed in Discord even when the app is closed.
- When the app is not running or not sending frames, the media source serves a static "FerroCam is off" image instead of failing, so Discord does not drop the device.

### Regular camera

- Live preview window with the controls.
- Photo capture of the transformed frame.
- Video recording of the transformed frame, video only (owner's decision: no audio for now).

### Settings

Orientation state, zoom/pan, preview mirror, and selected webcam persist to a config file in the user's AppData and restore on launch.

### App lifecycle

The app can minimize to the system tray and keep feeding the virtual camera. Start-with-Windows is an option, off by default.

## Delivery order

0. **Spike (throwaway):** build or borrow a minimal Windows 11 virtual camera that serves a test pattern, and confirm Discord's desktop app lists it and shows video. If Discord cannot see it, stop and revisit the approach before anything else.
1. Relay media source DLL + shared-memory transport + placeholder image.
2. App: webcam capture, transform pipeline, preview, controls, settings.
3. Photos and recording.
4. Tray, installer / registration, polish.

## Left to the builder

These are the builder's calls unless noted; they do not change what the owner sees.

- **UI toolkit.** Suggested: `egui` / `eframe`. Any lightweight native-feeling Rust GUI is fine.
- **Webcam capture.** Media Foundation Source Reader through the `windows` crate (or `nokhwa` if it covers what is needed).
- **Pixel format and transform implementation.** CPU transforms on BGRA or NV12 are sufficient at 720p30; GPU is optional. Keep transforms as an ordered list of steps so new controls slot in.
- **Shared-memory protocol.** Suggested: the DLL (running as a service, which may create `Global\` objects) creates a named file mapping plus event with a DACL granting the interactive user access; the app opens it when available and retries until it exists. A header holds width, height, format, frame counter, and timestamp. Any equivalent cross-session design is acceptable.
- **DLL language.** Rust via the `windows` crate's COM `implement` support by default. If a Rust media source proves too costly, fall back to C++ based on an existing Windows 11 virtual camera sample (for example smourier/VCamSample) for the DLL only; the app stays Rust.
- **Photo format and location** (builder's call): PNG to `Pictures\FerroCam`.
- **Recording format and location** (builder's call): MP4 / H.264 via Media Foundation Sink Writer (hardware encoding where available) to `Videos\FerroCam`.
- **Camera selection.** Default to the first available physical webcam, never FerroCam itself; offer a dropdown if more than one exists.
- **Installer.** A simple elevated install step that copies the DLL to Program Files, registers it, and creates the virtual camera; plus an uninstall step that reverses it.

## Owner-confirmed builder calls

The owner approved all of the builder calls above (egui, PNG to Pictures\FerroCam, MP4/H.264 to Videos\FerroCam, placeholder image when closed, tray with start-with-Windows off by default, C++ fallback for the DLL only, one-time admin install) and the preview mirror toggle.
