# FerroCam: cleaner picture (design)

Date: 2026-12-28
Status: approved by owner 2026-12-28

**Intent.** The webcam's picture looks rough and dull. Make it cleaner and
clearer everywhere: window, Discord, photos and recordings.

**What is wrong, measured on the owner's webcam.**
- Little ordinary grain (about 0.7 levels between frames): the webcam already
  smooths heavily.
- Steps on the webcam's 8x8 compression grid, 1.6 times stronger than the
  detail around them.
- Soft blotches that drift over a second or two.
- Flat light: 80% of the picture between levels 40 and 154, and a face in
  shadow when the lamp is behind it.
- About 17 frames a second in dim light. Software can't fix that, or the
  motion blur that comes with it.

**Behavior.**
- *Clean up picture*: a checkbox, on by default. Smooths the squares and
  blotches, keeps real edges, then sharpens lightly.
- *Auto light*: a checkbox, on by default. Lifts shadows and restores
  contrast, changing slowly so the picture doesn't flicker.
- *Reset* turns both off: it means the plain webcam picture.
- Goal: under 3 ms of extra work per 720p frame.

**Approaches.**
- *Fix the webcam's own faults (picked):* soften the 8x8 grid, smooth flat
  areas with an edge-keeping (guided) filter, blend still areas over time.
  In a trial: squares gone, blotches down a third, 95% of edge strength kept.
- *Averaging frames only:* leaves most of the squares and can smear movement.
- *A neural model:* could do more, at far more CPU, size and complexity.

**Builder's calls.** Both work once, on the webcam's picture before zooming,
where the grid is in a known place; everything downstream, face finding
included, gets the better picture. Cleaning changes brightness only, since
the colour planes are already quiet. The webcam's own settings are not touched.
Auto light also works on brightness and strengthens colours only a little:
stretching each colour looked garish and showed patches of false colour.

**Measured on the owner's webcam, dim room.** Steps on the 8x8 grid went from
1.7 times the detail around them to 0.85 (gone). Blotches fell by 27-35%. 97-100%
of edge strength was kept. The middle brightness went from 45 to 64, with no
added flicker. Cost at 720p: 2.2 ms to clean and 0.7 ms for the light. The
running app with its window open went from about 14% of one core to 23%. The
webcam's own backlight setting made no difference, so it was put back.
