//! Copying a finished picture into a Media Foundation buffer whose rows may be
//! padded (pitch larger than the row size).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillError {
    /// The pitch is smaller than one row.
    BadPitch,
    /// The source or destination is too short for the picture.
    TooSmall,
}

/// Bytes a destination must hold for `rows` rows of `row_bytes` at `pitch`.
fn needed(rows: usize, row_bytes: usize, pitch: usize) -> usize {
    if rows == 0 {
        0
    } else {
        (rows - 1) * pitch + row_bytes
    }
}

fn copy_plane(src: &[u8], row_bytes: usize, rows: usize, dst: &mut [u8], pitch: usize) {
    for (y, row) in src.chunks_exact(row_bytes).take(rows).enumerate() {
        dst[y * pitch..y * pitch + row_bytes].copy_from_slice(row);
    }
}

/// Copy a packed `width`x`height` BGRA picture into a buffer with row `pitch`.
pub fn fill_rgb32(
    src: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
    pitch: usize,
) -> Result<(), FillError> {
    let row = width * 4;
    if pitch < row {
        return Err(FillError::BadPitch);
    }
    if src.len() < row * height || dst.len() < needed(height, row, pitch) {
        return Err(FillError::TooSmall);
    }
    copy_plane(src, row, height, dst, pitch);
    Ok(())
}

/// Copy a packed NV12 picture (Y plane then interleaved UV) into a buffer whose
/// Y and UV rows share `pitch`, with the UV plane starting at `pitch * height`.
pub fn fill_nv12(
    src: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
    pitch: usize,
) -> Result<(), FillError> {
    if pitch < width {
        return Err(FillError::BadPitch);
    }
    let uv_rows = height.div_ceil(2);
    if src.len() < width * height + width * uv_rows
        || dst.len() < pitch * height + needed(uv_rows, width, pitch)
    {
        return Err(FillError::TooSmall);
    }
    let (y_src, uv_src) = src.split_at(width * height);
    let (y_dst, uv_dst) = dst.split_at_mut(pitch * height);
    copy_plane(y_src, width, height, y_dst, pitch);
    copy_plane(uv_src, width, uv_rows, uv_dst, pitch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb32_copies_rows_with_padding() {
        let src: Vec<u8> = (1..=16).collect(); // 2x2 BGRA
        let mut dst = vec![0xEE; 12 + 8];
        fill_rgb32(&src, 2, 2, &mut dst, 12).unwrap();
        assert_eq!(&dst[0..8], &src[0..8]);
        assert_eq!(&dst[8..12], &[0xEE; 4], "row padding untouched");
        assert_eq!(&dst[12..20], &src[8..16]);
    }

    #[test]
    fn nv12_places_uv_after_padded_y() {
        let nv12 = [10, 11, 12, 13, 20, 21]; // 2x2: Y0 Y1 / Y2 Y3, U V
        let mut dst = vec![0xEE; 4 * 2 + 2];
        fill_nv12(&nv12, 2, 2, &mut dst, 4).unwrap();
        assert_eq!(&dst[0..2], &[10, 11]);
        assert_eq!(&dst[4..6], &[12, 13]);
        assert_eq!(&dst[8..10], &[20, 21]);
        assert_eq!(&dst[2..4], &[0xEE, 0xEE]);
    }

    #[test]
    fn pitch_smaller_than_row_errors() {
        let src = vec![0u8; 16];
        let mut dst = vec![0u8; 64];
        assert_eq!(
            fill_rgb32(&src, 2, 2, &mut dst, 4),
            Err(FillError::BadPitch)
        );
    }

    #[test]
    fn too_small_destination_errors() {
        let src = vec![0u8; 16];
        let mut dst = vec![0u8; 15];
        assert_eq!(
            fill_rgb32(&src, 2, 2, &mut dst, 8),
            Err(FillError::TooSmall)
        );
        let mut dst = vec![0u8; 9];
        assert_eq!(
            fill_nv12(&[0u8; 6], 2, 2, &mut dst, 4),
            Err(FillError::TooSmall)
        );
    }

    #[test]
    fn short_source_errors() {
        let mut dst = vec![0u8; 64];
        assert_eq!(
            fill_rgb32(&[0u8; 15], 2, 2, &mut dst, 8),
            Err(FillError::TooSmall)
        );
    }

    #[test]
    fn nv12_odd_height_rounds_uv_rows_up() {
        // 2x3: Y rows 1,2 / 3,4 / 5,6 then UV rows (20,21) and (22,23).
        let src = [1, 2, 3, 4, 5, 6, 20, 21, 22, 23];
        let mut dst = vec![0xEE; 4 * 3 + 4 + 2];
        fill_nv12(&src, 2, 3, &mut dst, 4).unwrap();
        assert_eq!(
            (&dst[0..2], &dst[4..6], &dst[8..10]),
            (&[1, 2][..], &[3, 4][..], &[5, 6][..])
        );
        assert_eq!((&dst[12..14], &dst[16..18]), (&[20, 21][..], &[22, 23][..]));
        assert_eq!(&dst[14..16], &[0xEE, 0xEE]);
    }

    #[test]
    fn nv12_len_matches_fill_requirement() {
        for (w, h) in [(2usize, 3usize), (4, 1), (1280, 720)] {
            let src = vec![0u8; ferrocam_core::pixel::nv12_len(w as u32, h as u32)];
            let mut dst = vec![0u8; src.len()];
            assert!(fill_nv12(&src, w, h, &mut dst, w).is_ok(), "{w}x{h}");
            assert_eq!(
                fill_nv12(&src[..src.len() - 1], w, h, &mut dst, w),
                Err(FillError::TooSmall)
            );
        }
    }

    #[test]
    fn nv12_pitch_smaller_than_width_errors() {
        let mut dst = vec![0u8; 64];
        assert_eq!(
            fill_nv12(&[0u8; 6], 2, 2, &mut dst, 1),
            Err(FillError::BadPitch)
        );
    }
}
