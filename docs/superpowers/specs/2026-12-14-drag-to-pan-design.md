# FerroCam: drag and scroll to frame the picture (design)

**Intent.** Frame the picture with the mouse, like moving a source in OBS:
drag the preview to move it, scroll to zoom. Discord and recordings follow,
because the gestures only change the saved orientation (zoom, pan).

**Decided with the user.** "Stay filled": the picture always covers the
whole frame, so there are never black bars. Dragging does something only where
the existing pan does: zoomed in, or where the crop leaves extra picture
(for example after a 90° rotation).

**Approaches.**
- *Stay filled (picked).* The gestures drive the existing zoom/pan. Small, and
  the renderer is unchanged.
- *Free like OBS.* Move the picture off-frame and shrink it below 1×, leaving
  empty edges. Needs a new renderer and new rules for Discord. Rejected by
  the user.

**Behavior.**
- Drag on the preview: the picture follows the cursor 1:1 and stops at the
  picture's edge.
- Mouse wheel over the preview: zoom (1× to 8×) around the point under the
  cursor.
- Double-click the preview: reset zoom and position (flips and rotation stay).
- "Mirror my preview only" on: the drag still follows the hand on screen.
- The cursor shows grab/grabbing while there is something to move.
- The Zoom/Pan sliders follow; settings save with the usual debounce.

**Builder's calls (mine).** The geometry lives in ferrocam-core next to
`render`, through one shared `view()` helper, so gestures and rendering can't
disagree. The UI only converts screen points to output pixels.
