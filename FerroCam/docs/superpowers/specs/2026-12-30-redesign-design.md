# FerroCam: lighter and nicer to use (design)

Date: 2026-12-30
Status: working draft, look approved by owner 2026-12-30

**Intent.** Cost next to nothing beside Discord on an 8 GB laptop, and be nice
to use.

**Behavior.**
- Dark window in the Ferro orange. The picture is the main thing; saved views,
  photo and record sit in a bar under it, settings in a panel beside it.
- The whole picture fits at every window size. The panel can be hidden (button
  or P) and FerroCam remembers it. Windows narrower than 720 points start with
  it hidden and show it over the picture, never over the bar.
- Switches instead of checkboxes, two rotate buttons instead of four angles.
  No Pan sliders: drag the picture or use the arrow keys.

**Approaches for drawing the window.**
- *OpenGL only (picked).* One driver, what the other Ferro apps use.
- *eframe's default renderer.* Loads Vulkan and DirectX for both graphics
  chips: about 400 MB more.
- *A native Windows toolkit.* A rewrite, for little more gain.

**Builder's calls.** Webcam frames go to the graphics chip as BGRA, with no
conversion. NV12 is converted in 16-bit sums, within one level of exact. The
window's geometry is pure code in `layout.rs`, tested over many sizes.

**Measured** on the owner's laptop, release builds, two runs each, before and
after: window open 21% -> 9% of one core and 490 -> 83 MB; in the tray
471 -> 56 MB; program 16 -> 9 MB. NV12 conversion 1.18 -> 0.39 ms a frame.
In the tray about 1% of a core remains: eframe wakes hidden windows ten times a
second.
