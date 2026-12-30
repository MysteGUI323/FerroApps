# FerroCam: follow my face, smoother zoom, saved views (design)

Date: 2026-12-27
Status: approved by owner 2026-12-27

**Intent.** The picture reframes itself to keep the owner's face centred, on
calls, in photos and in recordings. Alongside it: smoother zoom, saved
framings, brightness/contrast, and less work per frame.

**Behavior.**
- *Follow my face*: a checkbox in the window and in the tray menu, off by
  default. It zooms in and glides to keep the face centred and ignores small
  movements. Sizes: Wide, Medium, Close.
- Discord, photos and recordings get the same framing. Works with flips and
  rotation.
- Face gone: hold for 2 seconds, then ease out to the whole picture. With
  several faces, stay with the one being followed.
- Framing by hand (drag, scroll, double-click) turns it off and carries on
  from what is on screen. Unticking the box brings back the owner's own zoom
  and position, which following never changes.
- *Smooth zoom*: scaled pictures are interpolated, not blocky.
- *Saved views*: three slots holding flips, rotation, zoom, position and the
  follow setting.
- *Brightness and contrast* sliders, on every output.
- *Performance*: measure the running app before and after; faster conversion
  for Discord; face detection on its own thread so it never delays the video.

**Limits.** The webcam is 1280x720, so tight framing is softer. The detector
wants a mostly frontal face in reasonable light.

**Non-goals.** Background blur, face recognition, hand gestures, new
downloads or network access.

**Approaches for finding faces.**
- *Windows' own `FaceDetector` (picked).* Offline, already on Windows 11,
  about 4 ms at 320x180 on this PC. Weak on side views.
- *A bundled neural model.* Better on side views; adds megabytes, a model
  runtime and more CPU use.
- *The webcam's own digital framing.* Not offered by this webcam.

**Builder's calls.** Detection runs on a small upright copy of the picture, a
few times a second. The framing logic is pure code in ferrocam-core; only the
detector call is Windows-specific. Following never edits the saved orientation.
Photos on the wall: a small face must move before it is followed, and a much
bigger face takes over from one that has never moved.

**Measured** (release builds, window open, same cores, three runs each):
about 25% of one core before, 13% after, 22% while following. The two big
costs were Windows converting NV12 to RGB32 (4-5 ms a frame; FerroCam now does
it in about 1 ms, with the same colours) and egui drawing the window twice for
every camera frame.
