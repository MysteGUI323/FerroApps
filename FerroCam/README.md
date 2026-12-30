# FerroCam

A webcam app for Windows 11 that lets you flip, rotate, zoom and pan your camera picture, and
gives that same picture to other apps (Discord and so on) as a camera called **FerroCam**.

- Flip horizontal or vertical, rotate 90 / 180 / 270, zoom up to 8×, drag to pan
- **Follow my face**: zooms in and keeps your face centred as you move, in Discord and recordings too.
  Pick Wide, Medium or Close; drag the picture to take over by hand
- **Clean up picture** smooths away the webcam's blocky squares and blotches, and **Auto light**
  lifts shadows and restores contrast. Both are on by default; untick either one
- Three saved views for your favourite framings, plus brightness and contrast
- Changes apply live, even mid-call
- The picture fits any window size. Hide the settings with the button at the bottom right, or press P;
  the arrow keys move a zoomed picture
- Take photos (PNG, saved to `Pictures\FerroCam`) and record video (MP4, saved to `Videos\FerroCam`)
- Lives in the tray when you close the window; can start with Windows
- **Quit when idle** closes it after 15 minutes to 2 hours of not being used. Off by default; once
  it has quit, open FerroCam again before a call
- No network access, no telemetry. Faces are found by Windows' own detector, on your PC;
  nothing about them is stored

**Needs Windows 11.** It won't open on Windows 10, which has no virtual camera support.

## Install

1. Download `FerroCam.zip` from the [Releases page](../../../releases) and unzip it.
   `FerroCam.exe` and `ferrocam_vcam.dll` must stay in the same folder.
2. Open a terminal in that folder and run:

   ```
   .\FerroCam.exe --install
   ```

   Windows asks for administrator rights once. This copies FerroCam to `C:\Program Files\FerroCam`,
   registers the FerroCam camera and adds a Start menu shortcut.
3. Start FerroCam from the Start menu. In Discord (or any other app), pick **FerroCam** as the camera.

Just want the preview, photos and recording? Double-click `FerroCam.exe`; no install needed.
The FerroCam camera in other apps only works after `--install`.

If you install a newer version while the camera is in use, restart Windows so other apps pick it up.

## Uninstall

```
& "C:\Program Files\FerroCam\FerroCam.exe" --uninstall
```

This removes the camera, the Start menu shortcut and the program folder. Your settings stay in
`%APPDATA%\FerroCam\settings.toml`; photos and videos stay where they are.

## Build

Install [Rust](https://rustup.rs), then:

```
cargo build --release
```

This gives `target\release\FerroCam.exe` and `target\release\ferrocam_vcam.dll`, which run without
extra installs (`.cargo/config.toml` links the C runtime in). Run the tests with `cargo test --workspace`.

| Crate | What it does |
|---|---|
| `crates/ferrocam-app` | The app: webcam capture, picture controls, preview, photos, recording, tray, install |
| `crates/ferrocam-core` | Shared code: frames, transforms, settings, the shared memory the camera reads from |
| `crates/ferrocam-vcam` | The camera DLL that Windows loads to serve the FerroCam camera to other apps |

Design notes are in [`docs/superpowers`](docs/superpowers).
