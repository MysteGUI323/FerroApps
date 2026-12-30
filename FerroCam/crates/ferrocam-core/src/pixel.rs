//! Pixel format conversion: from the webcam, and for the virtual camera.

use crate::frame::Frame;
use crate::wide::wide;

/// Bytes needed for an NV12 image of this size.
pub fn nv12_len(width: u32, height: u32) -> usize {
    let (w, h) = (width as usize, height as usize);
    w * h + 2 * w.div_ceil(2) * h.div_ceil(2)
}

/// Convert BGRA to NV12 (BT.601, limited range). Chroma is the average of each
/// 2x2 block. Does nothing if `dst` is shorter than `nv12_len` (it never panics,
/// because it runs inside the camera service). Odd widths produce a packed layout
/// that is not valid NV12; only even sizes (1280x720) are used.
pub fn bgra_to_nv12(src: &Frame, dst: &mut [u8]) {
    let (w, h) = (src.width as usize, src.height as usize);
    if w == 0 || h == 0 || dst.len() < nv12_len(src.width, src.height) || src.data.len() < w * h * 4
    {
        return;
    }
    to_nv12(src, dst);
}

wide! {
/// The conversion itself; `bgra_to_nv12` has checked the sizes.
fn to_nv12(src: &Frame, dst: &mut [u8]) {
    let (w, h) = (src.width as usize, src.height as usize);
    let (y_plane, uv_plane) = dst.split_at_mut(w * h);
    let src_px = src.data.as_chunks::<4>().0;
    // Every sum below fits 16 bits, which lets the compiler do many pixels at once.
    for (d, &[b, g, r, _]) in y_plane.iter_mut().zip(src_px) {
        let sum = 66 * r as u16 + 129 * g as u16 + 25 * b as u16 + 128;
        *d = ((sum >> 8) + 16) as u8;
    }
    let cw = w.div_ceil(2);
    let chroma = |sb: u16, sg: u16, sr: u16| {
        let (b, g, r) = ((sb + 2) / 4, (sg + 2) / 4, (sr + 2) / 4);
        let (b, g, r) = (b as i16, g as i16, r as i16);
        [
            (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8,
            (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8,
        ]
    };
    for (cy, uv_row) in uv_plane
        .chunks_exact_mut(cw * 2)
        .take(h.div_ceil(2))
        .enumerate()
    {
        let top = &src_px[cy * 2 * w..][..w];
        let bottom = &src_px[(cy * 2 + 1).min(h - 1) * w..][..w];
        let sum = |c: usize, [a, b]: [[u8; 4]; 2], [d, e]: [[u8; 4]; 2]| {
            a[c] as u16 + b[c] as u16 + d[c] as u16 + e[c] as u16
        };
        let (tops, bottoms) = (top.as_chunks::<2>().0, bottom.as_chunks::<2>().0);
        let uv_px = uv_row.as_chunks_mut::<2>().0;
        for ((d, &t), &b) in uv_px.iter_mut().zip(tops).zip(bottoms) {
            *d = chroma(sum(0, t, b), sum(1, t, b), sum(2, t, b));
        }
        if w % 2 == 1 {
            // The last column has no neighbour; it stands in for its own.
            let (t, b) = ([top[w - 1]; 2], [bottom[w - 1]; 2]);
            uv_px[cw - 1] = chroma(sum(0, t, b), sum(1, t, b), sum(2, t, b));
        }
    }
}

}

/// An NV12 picture in memory: a brightness plane and a half-size colour
/// plane, both with rows `pitch` bytes apart. Colours are BT.709 with levels
/// 16-235, as in HD video.
#[derive(Clone, Copy)]
pub struct Nv12<'a> {
    pub luma: &'a [u8],
    pub chroma: &'a [u8],
    pub pitch: usize,
}

impl Nv12<'_> {
    /// Whether the planes hold a whole `w`x`h` picture.
    fn holds(&self, w: usize, h: usize) -> bool {
        let row = w.next_multiple_of(2);
        let needs = |rows: usize| (rows - 1) * self.pitch + row;
        self.pitch >= row
            && self.luma.len() >= (h - 1) * self.pitch + w
            && self.chroma.len() >= needs(h.div_ceil(2))
    }
}

/// Convert a camera's NV12 picture into `out`, whose size says how big it is.
/// Returns false, leaving `out` alone, if the planes are too short.
pub fn nv12_to_bgra(src: Nv12, out: &mut Frame) -> bool {
    let (w, h) = (out.width as usize, out.height as usize);
    if w == 0 || h == 0 || !src.holds(w, h) {
        return false;
    }
    from_nv12(src, out);
    true
}

/// The top half of a product, which the CPU does for many pixels at once.
#[inline(always)]
fn times(a: i16, b: i16) -> i16 {
    ((a as i32 * b as i32) >> 16) as i16
}

wide! {
/// The conversion itself; `nv12_to_bgra` has checked the sizes. Everything
/// fits 16 bits, in 1/64ths of a level, so 16 pixels go at once.
fn from_nv12(src: Nv12, out: &mut Frame) {
    let w = out.width as usize;
    // BT.709's weights, stretched from 16-235 to 0-255, for inputs already
    // multiplied by 256. Blue's is halved to fit, and doubled after.
    const Y: u32 = 19077;
    const BLACK: i16 = 1192 - 32; // level 16, less half a level for rounding
    const R_V: i16 = 29372;
    const G_U: i16 = 3494;
    const G_V: i16 = 8731;
    const HALF_B_U: i16 = 17305;

    // What colour adds to each pixel of a row; two rows share it.
    let mut add = vec![[0i16; 3]; w.next_multiple_of(2)];
    let rows = out.data.as_chunks_mut::<4>().0.chunks_exact_mut(w);
    for (y, row) in rows.enumerate() {
        if y % 2 == 0 {
            let uv = src.chroma[y / 2 * src.pitch..].as_chunks::<2>().0;
            for (pair, &[u, v]) in add.as_chunks_mut::<2>().0.iter_mut().zip(uv) {
                let u = ((u ^ 0x80) as i8 as i16) << 8;
                let v = ((v ^ 0x80) as i8 as i16) << 8;
                let g = -times(u, G_U) - times(v, G_V);
                *pair = [[times(u, HALF_B_U) * 2, g, times(v, R_V)]; 2];
            }
        }
        let luma = &src.luma[y * src.pitch..][..w];
        for ((d, &l), &[b, g, r]) in row.iter_mut().zip(luma).zip(&add) {
            let l = ((((l as u32) << 8) * Y) >> 16) as i16 - BLACK;
            let level = |c: i16| (l.saturating_add(c) >> 6).clamp(0, 255) as u8;
            *d = [level(b), level(g), level(r), 255];
        }
    }
}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;

    fn solid(b: u8, g: u8, r: u8) -> Frame {
        let mut f = Frame::new(2, 2);
        for p in f.data.as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[b, g, r, 255]);
        }
        f
    }

    fn nv12(f: &Frame) -> Vec<u8> {
        let mut dst = vec![0u8; nv12_len(f.width, f.height)];
        bgra_to_nv12(f, &mut dst);
        dst
    }

    #[test]
    fn camera_colours_are_within_a_level_of_exact() {
        for u in (0..=255).step_by(5) {
            for v in (0..=255).step_by(5) {
                let luma: Vec<u8> = (0..=255).chain(0..=255).collect();
                let chroma = [u as u8, v as u8].repeat(128);
                let mut out = Frame::new(256, 2);
                let src = Nv12 {
                    luma: &luma,
                    chroma: &chroma,
                    pitch: 256,
                };
                assert!(nv12_to_bgra(src, &mut out));
                let (u, v) = (u as f64 - 128.0, v as f64 - 128.0);
                for (l, px) in out.data.as_chunks::<4>().0.iter().take(256).enumerate() {
                    let l = (l as f64 - 16.0) * 1.164_384;
                    let exact = [
                        l + 2.112_402 * u,
                        l - 0.213_249 * u - 0.532_909 * v,
                        l + 1.792_741 * v,
                    ];
                    for (got, want) in px.iter().zip(exact) {
                        let off = (*got as f64 - want.round().clamp(0.0, 255.0)).abs();
                        assert!(off <= 1.0, "{px:?}, exactly {exact:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_len_is_one_and_a_half_planes() {
        assert_eq!(nv12_len(1280, 720), 1280 * 720 * 3 / 2);
    }

    #[test]
    fn nv12_black() {
        assert_eq!(nv12(&solid(0, 0, 0)), [16, 16, 16, 16, 128, 128]);
    }

    #[test]
    fn nv12_white() {
        assert_eq!(nv12(&solid(255, 255, 255)), [235, 235, 235, 235, 128, 128]);
    }

    #[test]
    fn nv12_red_respects_bgra_order() {
        assert_eq!(nv12(&solid(0, 0, 255)), [82, 82, 82, 82, 90, 240]);
    }

    #[test]
    fn nv12_quadrants_index_planes() {
        // 4x4: TL black, TR white, BL red, BR blue.
        let mut f = Frame::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                let c = match (x / 2, y / 2) {
                    (0, 0) => [0, 0, 0],
                    (1, 0) => [255, 255, 255],
                    (0, 1) => [0, 0, 255],
                    _ => [255, 0, 0],
                };
                let i = (y * 4 + x) * 4;
                f.data[i..i + 3].copy_from_slice(&c);
            }
        }
        let out = nv12(&f);
        assert_eq!(
            &out[0..16],
            &[
                16, 16, 235, 235, 16, 16, 235, 235, 82, 82, 41, 41, 82, 82, 41, 41
            ]
        );
        assert_eq!(&out[16..24], &[128, 128, 128, 128, 90, 240, 240, 110]);
    }

    #[test]
    fn nv12_chroma_is_rounded_block_average() {
        // Two red and two black pixels average to R = 128.
        let mut f = solid(0, 0, 0);
        f.data[2] = 255;
        f.data[6] = 255;
        assert_eq!(&nv12(&f)[4..6], &[109, 184]);
    }

    #[test]
    fn nv12_short_destination_is_a_no_op() {
        let mut dst = vec![7u8; 5];
        bgra_to_nv12(&solid(0, 0, 0), &mut dst);
        assert_eq!(dst, [7; 5]);
    }

    /// The plain per-pixel conversion, kept as the specification.
    fn reference(src: &Frame) -> Vec<u8> {
        let (w, h) = (src.width as usize, src.height as usize);
        let px = |x: usize, y: usize| {
            let i = (y.min(h - 1) * w + x.min(w - 1)) * 4;
            [0, 1, 2].map(|c| src.data[i + c] as i32)
        };
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let [b, g, r] = px(x, y);
                out.push((((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8);
            }
        }
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let block = [px(x, y), px(x + 1, y), px(x, y + 1), px(x + 1, y + 1)];
                let [b, g, r] =
                    [0, 1, 2].map(|c| (block.iter().map(|p| p[c]).sum::<i32>() + 2) / 4);
                out.push((((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8);
                out.push((((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8);
            }
        }
        out
    }

    #[test]
    fn nv12_matches_the_reference_on_noise() {
        for (w, h) in [(64, 36), (34, 18), (7, 5), (1, 1)] {
            let mut f = Frame::new(w, h);
            let mut s = 0x9E37_79B9u32;
            for b in f.data.iter_mut() {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                // Plenty of extremes, where 16-bit sums would overflow first.
                *b = [0, 255, s as u8, (s >> 8) as u8][(s >> 16) as usize % 4];
            }
            assert_eq!(nv12(&f), reference(&f), "{w}x{h}");
        }
    }

    /// What Windows' own converter makes of these HD video colours, measured
    /// on Windows 11 through the reader FerroCam opens cameras with.
    #[test]
    fn camera_colours_match_windows_own_conversion() {
        for (y, u, v, bgr) in [
            (16, 128, 128, [0, 0, 0]),
            (60, 128, 128, [51, 51, 51]),
            (128, 128, 128, [130, 130, 130]),
            (235, 128, 128, [255, 255, 255]),
            (150, 108, 152, [114, 148, 199]),
            (90, 160, 100, [154, 94, 36]),
            (180, 90, 120, [111, 203, 177]),
            (120, 150, 150, [168, 105, 161]),
        ] {
            let mut out = Frame::new(2, 2);
            let src = Nv12 {
                luma: &[y; 4],
                chroma: &[u, v],
                pitch: 2,
            };
            assert!(nv12_to_bgra(src, &mut out));
            for p in out.data.as_chunks::<4>().0 {
                assert_eq!(p[..3], bgr, "from {:?}", (y, u, v));
                assert_eq!(p[3], 255);
            }
        }
    }

    #[test]
    fn padded_rows_and_colour_blocks_land_in_place() {
        // 4x4 in rows of 6 bytes; the padding is garbage.
        let luma: Vec<u8> = (0..4u8)
            .flat_map(|y| [y * 40 + 16, y * 40 + 26, y * 40 + 36, y * 40 + 46, 255, 255])
            .collect();
        // Only the bottom right block has colour (strong red).
        let chroma = [128, 128, 128, 128, 9, 9, 128, 128, 128, 200, 9, 9];
        let mut out = Frame::new(4, 4);
        let src = Nv12 {
            luma: &luma,
            chroma: &chroma,
            pitch: 6,
        };
        assert!(nv12_to_bgra(src, &mut out));
        let px = |x: usize, y: usize| out.data[(y * 4 + x) * 4..][..3].to_vec();
        assert_eq!(px(3, 1), [82, 82, 82]); // level 70 of 219
        assert_eq!(px(1, 3), [151, 151, 151]);
        assert!(px(2, 2)[2] > 200 && px(2, 2)[0] == 116, "{:?}", px(2, 2));
        assert!(px(3, 3)[2] > 200, "{:?}", px(3, 3));
    }

    #[test]
    fn a_short_camera_buffer_is_refused() {
        let (luma, chroma) = ([0u8; 16], [128u8; 7]);
        let src = Nv12 {
            luma: &luma,
            chroma: &chroma,
            pitch: 4,
        };
        let mut out = Frame::new(4, 4);
        out.data.fill(9);
        assert!(!nv12_to_bgra(src, &mut out));
        assert!(!nv12_to_bgra(Nv12 { pitch: 2, ..src }, &mut out));
        assert!(out.data.iter().all(|&b| b == 9));
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        for (w, h) in [(1, 1), (3, 5), (5, 2)] {
            let pitch = 8;
            let (luma, chroma) = (vec![90; pitch * 5], vec![128; pitch * 3]);
            let src = Nv12 {
                luma: &luma,
                chroma: &chroma,
                pitch,
            };
            assert!(nv12_to_bgra(src, &mut Frame::new(w, h)));
        }
    }
}
