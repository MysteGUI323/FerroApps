//! Pixel format conversion for the virtual camera.

use crate::frame::Frame;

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
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        (
            src.data[i] as i32,
            src.data[i + 1] as i32,
            src.data[i + 2] as i32,
        )
    };
    let (y_plane, uv_plane) = dst.split_at_mut(w * h);
    for y in 0..h {
        for x in 0..w {
            let (b, g, r) = px(x, y);
            y_plane[y * w + x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
        }
    }
    let cw = w.div_ceil(2);
    for cy in 0..h.div_ceil(2) {
        for cx in 0..cw {
            let (mut sb, mut sg, mut sr) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (b, g, r) = px((cx * 2 + dx).min(w - 1), (cy * 2 + dy).min(h - 1));
                sb += b;
                sg += g;
                sr += r;
            }
            let (b, g, r) = ((sb + 2) / 4, (sg + 2) / 4, (sr + 2) / 4);
            let i = (cy * cw + cx) * 2;
            uv_plane[i] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            uv_plane[i + 1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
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
}
