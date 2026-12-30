# Cleaner Picture Implementation Plan

**Goal:** "Clean up picture" and "Auto light", on every output.

**Spec:** docs/superpowers/specs/2026-12-28-cleaner-picture-design.md

**Architecture:** two pure modules in ferrocam-core that change a webcam
`Frame` in place, run by the capture thread before following and rendering.

## Tasks

- [x] `clean.rs`: `Cleaner::clean(&mut self, &mut Frame)`. Tests: squares on a
  smooth ramp fade; noise on a flat wall shrinks; a hard edge keeps its
  contrast; a moving object leaves no trail; a new picture size and tiny
  pictures work; alpha stays 255.
- [x] `light.rs`: `AutoLight::apply(&mut self, &mut Frame, now: Duration)`.
  Tests: a dull picture gains range; a good picture barely changes; black and
  all-white pictures stay put; changes are gradual; order of levels is kept.
- [x] `Settings.clean_up` and `Settings.auto_light`, both true by default,
  also for files saved by earlier versions; checkboxes; Reset turns both off.
- [x] Capture sink takes `&mut Frame` and runs both only when a picture is wanted.
- [x] Tune on the webcam, measure the running app, README.

## Review Focus

- Switching cameras or sizes mid-stream: no leftovers of the old picture.
- Fast movement: no ghost behind it.
- A light switched on or off: settles in about a second, no pumping.
- A covered lens or dark room: noise isn't blown up.
- Cameras smaller than a block, or with odd sizes: no panic.
