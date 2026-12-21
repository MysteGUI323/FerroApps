//! Taking a photo of the transformed picture as a PNG.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use ferrocam_core::Frame;

/// `FerroCam_YYYYMMDD_HHMMSS.<ext>`
pub fn file_name(t: NaiveDateTime, ext: &str) -> String {
    format!("FerroCam_{}.{ext}", t.format("%Y%m%d_%H%M%S"))
}

/// `dir/name`, or `dir/stem_2.ext`, `_3`, ... if taken.
pub fn unique_path(dir: &Path, t: NaiveDateTime, ext: &str) -> PathBuf {
    let first = dir.join(file_name(t, ext));
    if !first.exists() {
        return first;
    }
    let stem = format!("FerroCam_{}", t.format("%Y%m%d_%H%M%S"));
    (2..)
        .map(|n| dir.join(format!("{stem}_{n}.{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

pub fn pictures_dir() -> PathBuf {
    dirs::picture_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Pictures"))
        .join("FerroCam")
}

/// Save a BGRA frame as a PNG in `dir` (created if needed) and return its path.
pub fn save_png(f: &Frame, dir: &Path, t: NaiveDateTime) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = unique_path(dir, t, "png");
    let mut rgba = f.data.clone();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    image::save_buffer(
        &path,
        &rgba,
        f.width,
        f.height,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(io::Error::other)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use ferrocam_core::Frame;

    fn t0() -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 13)
            .unwrap()
            .and_hms_opt(0, 23, 5)
            .unwrap()
    }

    fn f4x2() -> Frame {
        let mut f = Frame::new(4, 2);
        f.data[0..4].copy_from_slice(&[255, 0, 0, 255]); // pure blue in BGRA
        f
    }

    #[test]
    fn name_format() {
        assert_eq!(file_name(t0(), "png"), "FerroCam_20261213_002305.png");
    }

    #[test]
    fn saves_readable_png_in_rgb_order() {
        let tmp = tempfile::tempdir().unwrap();
        let p = save_png(&f4x2(), &tmp.path().join("sub"), t0()).unwrap();
        let img = image::open(&p).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (4, 2));
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 255, 255]);
    }

    #[test]
    fn clash_gets_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        save_png(&f4x2(), tmp.path(), t0()).unwrap();
        let second = save_png(&f4x2(), tmp.path(), t0()).unwrap();
        assert!(
            second.ends_with("FerroCam_20261213_002305_2.png"),
            "{second:?}"
        );
    }

    #[test]
    fn pictures_dir_ends_in_ferrocam() {
        assert!(pictures_dir().ends_with("FerroCam"));
    }
}
