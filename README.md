# FerroApps

Small Windows apps written in Rust, all with the same orange icon style.

| App | Folder | What it does |
|---|---|---|
| **FerroCalc** | [`FerroCalc`](FerroCalc) | Scientific calculator with textbook-style display and exact answers |
| **FerroCam** | [`FerroCam`](FerroCam) | Webcam app with photo, recording and a virtual camera |
| **FerroDoc** | [`FerroDoc`](FerroDoc) | Word processor that opens and saves Word documents (`.docx`) |
| **Ferrokey** | [`Ferrokey`](Ferrokey) | Local password manager that types your logins, with a browser extension and an [Android app](Ferrokey/android) |
| **Ferronote** | [`Notepad alternative`](Notepad%20alternative) | Lightweight Notepad replacement |
| Ferro icons | [`Icons`](Icons) | The shared icon set and the tool that draws it |

## Install on another device

Open the **[Releases](../../releases)** page and download what you need:

- `FerroCalc.exe`, `FerroDoc.exe`, `Ferronote.exe`: run them directly, no installer.
- `FerroCam.zip`: unzip, then see [FerroCam/README.md](FerroCam/README.md) to install the FerroCam camera (Windows 11).
- `ferrokey-gui.exe` (desktop app), `ferrokey.exe` (command line), `ferrokey-host.exe` (browser bridge):
  keep them in one folder. `ferrokey-extension.zip` is the browser extension: unzip it and load the
  `extension` folder as described in [Ferrokey/README.md](Ferrokey/README.md).
- `ferrokey-android.apk`: the Ferrokey phone app. Open it on the phone and allow installing from this source.

Your Ferrokey vault is never in this repository. It stays in `%APPDATA%\ferrokey` on each PC.

## Build from source

Install [Rust](https://rustup.rs), then in an app's folder:

```
cargo build --release
```

The program ends up in `target\release\`. The Android app builds with Android Studio
(see [Ferrokey/android/README.md](Ferrokey/android/README.md)).

`build-release.ps1` builds the Windows files for the Releases page into `dist\`, without your PC's folder paths in them.
