//! Orientation pipeline: flip H, flip V, rotate clockwise, crop to fill, zoom, pan.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::frame::Frame;

pub const MIN_ZOOM: f32 = 1.0;
pub const MAX_ZOOM: f32 = 8.0;

/// Clockwise rotation, stored in settings as degrees (0, 90, 180, 270).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub fn degrees(self) -> u32 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }

    /// Unknown values map to `R0` so one bad setting never resets the rest.
    pub fn from_degrees(d: i64) -> Rotation {
        match d {
            90 => Rotation::R90,
            180 => Rotation::R180,
            270 => Rotation::R270,
            _ => Rotation::R0,
        }
    }

    fn swaps_axes(self) -> bool {
        matches!(self, Rotation::R90 | Rotation::R270)
    }
}

impl Serialize for Rotation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u32(self.degrees())
    }
}

impl<'de> Deserialize<'de> for Rotation {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Int(i64),
            Float(f64),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Int(i) => Rotation::from_degrees(i),
            Raw::Float(f) if f.fract() == 0.0 => Rotation::from_degrees(f as i64),
            _ => Rotation::R0,
        })
    }
}

/// How the webcam picture is oriented. Pan is normalized to [-1, 1].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Orientation {
    pub flip_h: bool,
    pub flip_v: bool,
    pub rotation: Rotation,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for Orientation {
    fn default() -> Self {
        Orientation {
            flip_h: false,
            flip_v: false,
            rotation: Rotation::R0,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl Orientation {
    /// Zoom clamped to [1, 8] (NaN -> 1), pan clamped to [-1, 1] (NaN -> 0).
    pub fn sanitized(self) -> Orientation {
        let zoom = if self.zoom.is_nan() {
            1.0
        } else {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        };
        let pan = |p: f32| if p.is_nan() { 0.0 } else { p.clamp(-1.0, 1.0) };
        Orientation {
            zoom,
            pan_x: pan(self.pan_x),
            pan_y: pan(self.pan_y),
            ..self
        }
    }
}

/// Where the picture sits for one source and output size, in the rotated
/// source's coordinates: `s` output pixels per source pixel, the centre of the
/// view, and how far that centre can move each way (the pan range).
struct View {
    s: f32,
    cx: f32,
    cy: f32,
    wr: f32,
    hr: f32,
    slack_x: f32,
    slack_y: f32,
}

fn view(o: &Orientation, src: (u32, u32), out: (u32, u32)) -> View {
    let (w, h) = (src.0 as f32, src.1 as f32);
    let (wo, ho) = (out.0 as f32, out.1 as f32);
    let (wr, hr) = if o.rotation.swaps_axes() {
        (h, w)
    } else {
        (w, h)
    };
    let s = (wo / wr).max(ho / hr) * o.zoom;
    let slack_x = ((wr - wo / s) / 2.0).max(0.0);
    let slack_y = ((hr - ho / s) / 2.0).max(0.0);
    View {
        s,
        cx: wr / 2.0 + o.pan_x * slack_x,
        cy: hr / 2.0 + o.pan_y * slack_y,
        wr,
        hr,
        slack_x,
        slack_y,
    }
}

/// The pan value that puts the view's centre at `c`, given its range.
fn pan_for(c: f32, mid: f32, slack: f32) -> f32 {
    if slack > 0.0 { (c - mid) / slack } else { 0.0 }
}

impl Orientation {
    /// Move the picture by (`dx`, `dy`) output pixels, as when dragging it
    /// with the mouse. It stops where the picture's edge reaches the frame's.
    pub fn dragged(self, src: (u32, u32), out: (u32, u32), dx: f32, dy: f32) -> Orientation {
        let o = self.sanitized();
        if src.0 == 0 || src.1 == 0 || out.0 == 0 || out.1 == 0 {
            return o;
        }
        let v = view(&o, src, out);
        let pan_x = if v.slack_x > 0.0 {
            pan_for(v.cx - dx / v.s, v.wr / 2.0, v.slack_x)
        } else {
            o.pan_x
        };
        let pan_y = if v.slack_y > 0.0 {
            pan_for(v.cy - dy / v.s, v.hr / 2.0, v.slack_y)
        } else {
            o.pan_y
        };
        Orientation { pan_x, pan_y, ..o }.sanitized()
    }

    /// Zoom by `factor`, keeping the spot (`ax`, `ay`) output pixels from the
    /// frame's centre where it is, as when scrolling over the preview.
    pub fn zoomed_at(
        self,
        src: (u32, u32),
        out: (u32, u32),
        factor: f32,
        ax: f32,
        ay: f32,
    ) -> Orientation {
        let o = self.sanitized();
        if src.0 == 0
            || src.1 == 0
            || out.0 == 0
            || out.1 == 0
            || !factor.is_finite()
            || factor <= 0.0
        {
            return o;
        }
        let before = view(&o, src, out);
        let zoomed = Orientation {
            zoom: o.zoom * factor,
            ..o
        }
        .sanitized();
        let after = view(&zoomed, src, out);
        // The source point under the cursor stays under it.
        let cx = before.cx + ax * (1.0 / before.s - 1.0 / after.s);
        let cy = before.cy + ay * (1.0 / before.s - 1.0 / after.s);
        Orientation {
            pan_x: pan_for(cx, after.wr / 2.0, after.slack_x),
            pan_y: pan_for(cy, after.hr / 2.0, after.slack_y),
            ..zoomed
        }
        .sanitized()
    }
}

/// Render `src` into `out` (any size) with the given orientation, crop to fill
/// and nearest-neighbor sampling. Never leaves empty areas. Output pixels are
/// always opaque (webcam RGB32 leaves alpha undefined).
///
/// The mapping is separable: each output column and row contributes a fixed
/// offset into the source, so two small tables turn the inner loop into a
/// gather.
pub fn render(src: &Frame, o: &Orientation, out: &mut Frame) {
    let o = o.sanitized();
    if src.width == 0 || src.height == 0 || out.width == 0 || out.height == 0 {
        return;
    }
    let src_px = src.data.as_chunks::<4>().0;
    let out_w = out.width as usize;
    let out_h = out.height as usize;
    let out_px = out.data.as_chunks_mut::<4>().0;
    let opaque = |p: [u8; 4]| (u32::from_le_bytes(p) | 0xFF00_0000).to_le_bytes();

    if o == Orientation::default() && src.width == out.width && src.height == out.height {
        for (d, s) in out_px.iter_mut().zip(src_px) {
            *d = opaque(*s);
        }
        return;
    }

    let (w, h) = (src.width as f32, src.height as f32);
    let (wo, ho) = (out_w as f32, out_h as f32);
    let View { s, cx, cy, .. } = view(&o, (src.width, src.height), (out.width, out.height));
    let (sw, sh) = (src.width as usize, src.height as usize);

    // Source column / row for a coordinate in the unflipped source image.
    // Float-to-int casts saturate, so negatives and NaN become 0.
    let col = |fx: f32| ((if o.flip_h { w - fx } else { fx }) as usize).min(sw - 1);
    let row = |fy: f32| ((if o.flip_v { h - fy } else { fy }) as usize).min(sh - 1);
    let rx = |x: usize| cx + (x as f32 + 0.5 - wo / 2.0) / s;
    let ry = |y: usize| cy + (y as f32 + 0.5 - ho / 2.0) / s;

    // Source pixel index = by_x[x] + by_y[y].
    let (by_x, by_y): (Vec<usize>, Vec<usize>) = match o.rotation {
        Rotation::R0 => (
            (0..out_w).map(|x| col(rx(x))).collect(),
            (0..out_h).map(|y| row(ry(y)) * sw).collect(),
        ),
        Rotation::R180 => (
            (0..out_w).map(|x| col(w - rx(x))).collect(),
            (0..out_h).map(|y| row(h - ry(y)) * sw).collect(),
        ),
        Rotation::R90 => (
            (0..out_w).map(|x| row(h - rx(x)) * sw).collect(),
            (0..out_h).map(|y| col(ry(y))).collect(),
        ),
        Rotation::R270 => (
            (0..out_w).map(|x| row(rx(x)) * sw).collect(),
            (0..out_h).map(|y| col(w - ry(y))).collect(),
        ),
    };

    for (out_row, &oy) in out_px.chunks_exact_mut(out_w).zip(&by_y) {
        for (d, &ox) in out_row.iter_mut().zip(&by_x) {
            *d = opaque(src_px[ox + oy]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;
    use crate::frame::test_util::*;

    fn run(src: &Frame, o: Orientation, w: u32, h: u32) -> Frame {
        let mut out = Frame::new(w, h);
        render(src, &o, &mut out);
        out
    }

    fn o() -> Orientation {
        Orientation::default()
    }

    /// Each pixel records where it came from: B,G = column (16 bit), R = row.
    fn coord_frame(w: u32, h: u32) -> Frame {
        let mut f = Frame::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                f.data[i] = (x & 0xFF) as u8;
                f.data[i + 1] = (x >> 8) as u8;
                f.data[i + 2] = y as u8;
            }
        }
        f
    }

    fn src_at(f: &Frame, x: u32, y: u32) -> (i32, i32) {
        let i = ((y * f.width + x) * 4) as usize;
        (
            f.data[i] as i32 | (f.data[i + 1] as i32) << 8,
            f.data[i + 2] as i32,
        )
    }

    fn near(a: (i32, i32), b: (i32, i32)) -> bool {
        (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1
    }

    const SIZE: (u32, u32) = (160, 90);

    #[test]
    fn dragging_moves_the_picture_with_the_cursor() {
        let src = coord_frame(160, 90);
        let zoomed = Orientation { zoom: 2.0, ..o() };
        let before = run(&src, zoomed, 160, 90);
        let moved = zoomed.dragged(SIZE, SIZE, 10.0, 6.0);
        let after = run(&src, moved, 160, 90);
        for (x, y) in [(40, 30), (80, 45), (100, 20)] {
            assert_eq!(
                src_at(&after, x + 10, y + 6),
                src_at(&before, x, y),
                "at ({x},{y})"
            );
        }
    }

    #[test]
    fn dragging_stops_at_the_edge_of_the_picture() {
        let zoomed = Orientation { zoom: 2.0, ..o() };
        let moved = zoomed.dragged(SIZE, SIZE, 10_000.0, -10_000.0);
        assert_eq!((moved.pan_x, moved.pan_y), (-1.0, 1.0));
    }

    #[test]
    fn nothing_moves_when_the_picture_just_fits() {
        assert_eq!(o().dragged(SIZE, SIZE, 25.0, -12.0), o());
    }

    #[test]
    fn dragging_works_when_rotated() {
        let src = coord_frame(160, 90);
        let turned = Orientation {
            rotation: Rotation::R90,
            ..o()
        };
        let before = run(&src, turned, 160, 90);
        let moved = turned.dragged(SIZE, SIZE, 0.0, 8.0);
        assert_ne!(
            moved, turned,
            "a tall picture in a wide frame has room to move"
        );
        let after = run(&src, moved, 160, 90);
        for (x, y) in [(30, 20), (80, 40), (120, 60)] {
            assert!(
                near(src_at(&after, x, y + 8), src_at(&before, x, y)),
                "at ({x},{y})"
            );
        }
    }

    #[test]
    fn dragging_follows_the_cursor_when_flipped() {
        let src = coord_frame(160, 90);
        let flipped = Orientation {
            zoom: 2.0,
            flip_h: true,
            flip_v: true,
            ..o()
        };
        let before = run(&src, flipped, 160, 90);
        let after = run(&src, flipped.dragged(SIZE, SIZE, -12.0, 4.0), 160, 90);
        for (x, y) in [(40, 30), (90, 50)] {
            assert!(
                near(src_at(&after, x - 12, y + 4), src_at(&before, x, y)),
                "at ({x},{y})"
            );
        }
    }

    #[test]
    fn zooming_keeps_the_spot_under_the_cursor() {
        let src = coord_frame(160, 90);
        for (start, factor, ax, ay) in [
            (o(), 2.0, 30.0, -10.0),
            (
                Orientation {
                    zoom: 2.0,
                    pan_x: 0.3,
                    ..o()
                },
                1.5,
                -20.0,
                12.0,
            ),
            (
                Orientation {
                    zoom: 4.0,
                    pan_y: -0.5,
                    ..o()
                },
                0.8,
                15.0,
                15.0,
            ),
        ] {
            let before = run(&src, start, 160, 90);
            let after = run(&src, start.zoomed_at(SIZE, SIZE, factor, ax, ay), 160, 90);
            let (x, y) = ((80.0 + ax) as u32, (45.0 + ay) as u32);
            assert!(
                near(src_at(&after, x, y), src_at(&before, x, y)),
                "{start:?} x{factor}"
            );
        }
    }

    #[test]
    fn zoom_stays_between_1_and_8() {
        let z = o().zoomed_at(SIZE, SIZE, 100.0, 0.0, 0.0);
        assert_eq!(z.zoom, 8.0);
        let back = Orientation {
            zoom: 2.0,
            pan_x: 0.5,
            ..o()
        }
        .zoomed_at(SIZE, SIZE, 0.1, 10.0, 10.0);
        assert_eq!(
            (back.zoom, back.pan_x, back.pan_y),
            (1.0, 0.0, 0.0),
            "fully out means centred"
        );
    }

    #[test]
    fn identity_copies() {
        let src = test_frame(4, 2);
        let out = run(&src, o(), 4, 2);
        assert_eq!(out.data, src.data);
    }

    #[test]
    fn flip_h() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                flip_h: true,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [3, 2, 1, 0]);
        assert_eq!(row(&out, 1), [7, 6, 5, 4]);
    }

    #[test]
    fn flip_v() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                flip_v: true,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [4, 5, 6, 7]);
    }

    #[test]
    fn rot180_equals_both_flips() {
        let src = test_frame(4, 2);
        let a = run(
            &src,
            Orientation {
                rotation: Rotation::R180,
                ..o()
            },
            4,
            2,
        );
        let b = run(
            &src,
            Orientation {
                flip_h: true,
                flip_v: true,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(a.data, b.data);
    }

    #[test]
    fn rot90_crop_to_fill() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                rotation: Rotation::R90,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [5, 5, 1, 1]);
        assert_eq!(row(&out, 1), [6, 6, 2, 2]);
    }

    #[test]
    fn rot270_crop_to_fill() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                rotation: Rotation::R270,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [2, 2, 6, 6]);
        assert_eq!(row(&out, 1), [1, 1, 5, 5]);
    }

    #[test]
    fn zoom2_center() {
        let out = run(&test_frame(4, 2), Orientation { zoom: 2.0, ..o() }, 4, 2);
        assert_eq!(row(&out, 0), [1, 1, 2, 2]);
        assert_eq!(row(&out, 1), [5, 5, 6, 6]);
    }

    #[test]
    fn zoom2_pan_right() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                zoom: 2.0,
                pan_x: 1.0,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [2, 2, 3, 3]);
    }

    #[test]
    fn pan_out_of_range_clamps() {
        let out = run(
            &test_frame(4, 2),
            Orientation {
                zoom: 2.0,
                pan_x: 5.0,
                ..o()
            },
            4,
            2,
        );
        assert_eq!(row(&out, 0), [2, 2, 3, 3]);
    }

    #[test]
    fn zoom_below_one_is_one() {
        let src = test_frame(4, 2);
        let out = run(&src, Orientation { zoom: 0.0, ..o() }, 4, 2);
        assert_eq!(out.data, src.data);
    }

    #[test]
    fn upscale_to_larger_out() {
        let out = run(&test_frame(4, 2), o(), 8, 4);
        assert_eq!(row(&out, 0), [0, 0, 1, 1, 2, 2, 3, 3]);
    }

    #[test]
    fn aspect_mismatch_fills() {
        let out = run(&test_frame(4, 4), o(), 4, 2);
        assert_eq!(row(&out, 0), [4, 5, 6, 7]);
        assert_eq!(row(&out, 1), [8, 9, 10, 11]);
    }

    #[test]
    fn sanitized_handles_nan() {
        let s = Orientation {
            zoom: f32::NAN,
            pan_y: f32::NAN,
            ..o()
        }
        .sanitized();
        assert_eq!((s.zoom, s.pan_y), (1.0, 0.0));
    }

    #[test]
    fn render_forces_opaque_alpha() {
        let mut src = test_frame(4, 2);
        for px in src.data.as_chunks_mut::<4>().0 {
            px[3] = 0;
        }
        let out = run(
            &src,
            Orientation {
                rotation: Rotation::R90,
                ..o()
            },
            4,
            2,
        );
        assert!(out.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let same = run(&src, o(), 4, 2);
        assert!(
            same.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "identity path too"
        );
    }

    #[test]
    fn rot90_with_flips_and_zoom_matches_reference() {
        // Compare the fast path with a direct per-pixel reference on a bigger frame.
        let src = test_frame(16, 12);
        for rot in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            for (fh, fv) in [(false, false), (true, false), (false, true), (true, true)] {
                let ori = Orientation {
                    flip_h: fh,
                    flip_v: fv,
                    rotation: rot,
                    zoom: 1.7,
                    pan_x: 0.3,
                    pan_y: -0.6,
                };
                let out = run(&src, ori, 10, 6);
                let want = reference(&src, &ori, 10, 6);
                assert_eq!(out.data, want.data, "{rot:?} flip_h={fh} flip_v={fv}");
            }
        }
    }

    /// The original per-pixel algorithm, kept as the specification.
    fn reference(src: &Frame, o: &Orientation, wo: u32, ho: u32) -> Frame {
        let o = o.sanitized();
        let (w, h) = (src.width as f32, src.height as f32);
        let (wof, hof) = (wo as f32, ho as f32);
        let (wr, hr) = if matches!(o.rotation, Rotation::R90 | Rotation::R270) {
            (h, w)
        } else {
            (w, h)
        };
        let s = (wof / wr).max(hof / hr) * o.zoom;
        let cx = wr / 2.0 + o.pan_x * ((wr - wof / s) / 2.0).max(0.0);
        let cy = hr / 2.0 + o.pan_y * ((hr - hof / s) / 2.0).max(0.0);
        let mut out = Frame::new(wo, ho);
        for y in 0..ho {
            let ry = cy + (y as f32 + 0.5 - hof / 2.0) / s;
            for x in 0..wo {
                let rx = cx + (x as f32 + 0.5 - wof / 2.0) / s;
                let (fx, fy) = match o.rotation {
                    Rotation::R0 => (rx, ry),
                    Rotation::R90 => (ry, h - rx),
                    Rotation::R180 => (w - rx, h - ry),
                    Rotation::R270 => (w - ry, rx),
                };
                let sx = if o.flip_h { w - fx } else { fx };
                let sy = if o.flip_v { h - fy } else { fy };
                let ix = (sx.floor().max(0.0) as usize).min(src.width as usize - 1);
                let iy = (sy.floor().max(0.0) as usize).min(src.height as usize - 1);
                let si = (iy * src.width as usize + ix) * 4;
                let di = ((y * wo + x) * 4) as usize;
                out.data[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
                out.data[di + 3] = 255;
            }
        }
        out
    }
}
