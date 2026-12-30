# Follow My Face Implementation Plan

> Inline execution. Spec: docs/superpowers/specs/2026-12-27-follow-face-design.md

**Goal:** Automatic face-centred framing, smooth zoom, saved views, brightness/contrast, less work per frame.

**Architecture:** `Look` (orientation, tone, optional `Aim`) describes the picture; `process` renders it for each output. `Framer` turns face boxes into a smoothly moving `Aim`. A worker thread runs Windows' `FaceDetector` on a small upright copy.

**Tech Stack:** Rust 2024, eframe 0.38, windows 0.101 (`Media_FaceAnalysis`, `Graphics_Imaging`, `Storage_Streams`).

## Global Constraints
- No network, no new downloads, Windows 11 only.
- Video never waits for face detection.
- An odd value in settings.toml never resets the other settings.

## Review Focus
- Rotated or upside-down webcam: the face is still found (detect on the upright picture, else the raw one).
- Someone walks past behind the owner: framing stays put.
- Camera pauses and resumes, or changes size: no jump off the picture.
- A 4:3 webcam: the face is centred in Discord's 16:9 picture too.
- Face detection unavailable: the window says so; the video keeps going.

## Task 1: Smooth, fast rendering (`core/src/transform.rs`, `core/src/pixel.rs`)
- `render(&Frame, &Orientation, &mut Frame)` interpolates; a 1:1 mapping stays an exact copy.
- Tests: compare with a per-pixel bilinear reference for every flip/rotation; 1:1 stays exact; a half-pixel move changes the picture gradually.
- `bgra_to_nv12` keeps its exact output (compare with the old per-pixel code on noise) and gets faster (measured).

## Task 2: Tone, views, settings (`core/src/tone.rs`, `core/src/settings.rs`)
- `Tone { brightness: f32, contrast: f32 }` in [-1, 1]; `Tone::apply(&self, &mut Frame)`; neutral is a no-op.
- `Settings` gains `tone`, `follow_face: bool`, `shot: Shot`, `views: Views { one, two, three: Option<SavedView> }`.
- `SavedView { orientation, follow_face, shot }`.
- Tests: neutral untouched, brighter/darker/contrast, opaque alpha, round trip with one view saved, unknown shot falls back to Medium, old files load.

## Task 3: Framing logic (`core/src/framing.rs`)
- `FaceBox { cx, cy, w, h }`, `Aim { cx, cy, zoom }`, fractions of the whole upright picture.
- `Framer::faces(&mut self, &[FaceBox], now: Duration)`, `Framer::step(&mut self, start: Aim, shot, visible: (f32, f32), now: Duration) -> Aim`, `Framer::reset()`.
- `Look { orientation, tone, aim }`, `Look::orientation_for(src, out) -> Orientation`.
- Tests: centres an off-centre face; small moves ignored; no jump per frame; one-off detections ignored; stays with the first face; holds 2 s then eases out; closer shot means more zoom; stays inside the picture; face centred through `render` when rotated/flipped and on 4:3.

## Task 4: Detector thread (`app/src/face.rs`)
- `FaceFinder::start()`; `offer(&Frame, &Orientation, now)` never blocks; `take() -> Option<Vec<FaceBox>>`; `problem() -> Option<String>`.
- Tests with a fake detector: a slow one never blocks `offer`; results from an old rotation are dropped; falls back to the raw picture and maps the box back; errors are reported. One test runs the Windows detector on a blank picture.

## Task 5: Pipeline, window, tray (`pipeline.rs`, `ui.rs`, `tray.rs`)
- `process(src, &Look, want, out)`; `Latest` gains `view: Orientation`.
- Follow checkbox, size buttons, saved views, tone sliders; hand framing takes over from `Latest::view`; tray checkbox kept in step.

## Task 6: Check
- `cargo test --workspace`, `cargo clippy --workspace --all-targets`, run with the webcam, CPU before/after, README.
