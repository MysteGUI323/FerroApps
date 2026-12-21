//! BGRA frame buffer.

/// A BGRA image, 4 bytes per pixel, rows packed with stride `width * 4`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Frame {
    /// A zeroed frame of the given size.
    pub fn new(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }
}

/// Mirror a frame left to right in place.
pub fn mirror_h(frame: &mut Frame) {
    let stride = frame.width as usize * 4;
    if stride == 0 {
        return;
    }
    for row in frame.data.chunks_exact_mut(stride) {
        let (mut l, mut r) = (0usize, frame.width as usize - 1);
        while l < r {
            for c in 0..4 {
                row.swap(l * 4 + c, r * 4 + c);
            }
            l += 1;
            r -= 1;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::Frame;

    /// Frame whose B byte at (x, y) is `x + y * w`; G = R = 0, A = 255.
    pub fn test_frame(w: u32, h: u32) -> Frame {
        let mut f = Frame::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                f.data[i] = (x + y * w) as u8;
                f.data[i + 3] = 255;
            }
        }
        f
    }

    pub fn px(f: &Frame, x: u32, y: u32) -> u8 {
        f.data[((y * f.width + x) * 4) as usize]
    }

    pub fn row(f: &Frame, y: u32) -> Vec<u8> {
        (0..f.width).map(|x| px(f, x, y)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn mirror_h_reverses_rows() {
        let mut f = test_frame(4, 2);
        mirror_h(&mut f);
        assert_eq!(row(&f, 0), [3, 2, 1, 0]);
        assert_eq!(row(&f, 1), [7, 6, 5, 4]);
    }
}
