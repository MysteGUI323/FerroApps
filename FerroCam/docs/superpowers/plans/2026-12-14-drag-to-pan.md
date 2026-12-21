# Drag-to-pan Implementation Plan

> Inline execution (small change). Spec: docs/superpowers/specs/2026-12-14-drag-to-pan-design.md

**Goal:** Mouse drag pans and mouse wheel zooms the picture in the preview, staying filled.

## Task 1: core geometry (`crates/ferrocam-core/src/transform.rs`)
- Extract `fn view(o, src_w, src_h, out_w, out_h) -> View { s, cx, cy, wr, hr, slack_x, slack_y }`; `render` uses it (existing render tests guard it).
- `Orientation::dragged(self, src: (u32, u32), out: (u32, u32), dx: f32, dy: f32) -> Orientation`: moves the picture by (dx, dy) output pixels.
- `Orientation::zoomed_at(self, src, out, factor: f32, ax: f32, ay: f32) -> Orientation`: zooms around the point (ax, ay) output px from the output centre.
- Tests (behavioral, through `render`): a drag shifts the rendered picture by dx; a drag stops at the edge (pan ±1); no-op at zoom 1 with a matching aspect; works when rotated 90° and when flipped; zooming keeps the source column under the cursor (within 1 px); zooming back to 1× recentres.

## Task 2: preview gestures (`crates/ferrocam-app/src/ui.rs`)
- `fn screen_to_output(delta: egui::Vec2, scale: f32, mirror: bool) -> (f32, f32)`; tested for scale and mirror.
- In `preview()`: Image with `Sense::click_and_drag()`; drag uses `dragged`, wheel uses `zoomed_at` (factor = exp(scroll_y / 200)), double-click resets zoom and pan; grab/grabbing cursor when panning is possible.
- Verify: `cargo test --workspace`, clippy clean, then a manual check in the app.
