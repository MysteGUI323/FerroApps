//! Reading and writing Word's `.docx` files.

mod read;
mod write;

pub use read::read;
pub use write::write;

use crate::model::Rgb;

/// Word's fixed set of highlighter colours.
const HIGHLIGHTS: [(&str, Rgb); 16] = [
    ("yellow", [255, 255, 0]), ("green", [0, 255, 0]), ("cyan", [0, 255, 255]), ("magenta", [255, 0, 255]),
    ("blue", [0, 0, 255]), ("red", [255, 0, 0]), ("darkBlue", [0, 0, 128]), ("darkCyan", [0, 128, 128]),
    ("darkGreen", [0, 128, 0]), ("darkMagenta", [128, 0, 128]), ("darkRed", [128, 0, 0]), ("darkYellow", [128, 128, 0]),
    ("darkGray", [128, 128, 128]), ("lightGray", [192, 192, 192]), ("black", [0, 0, 0]), ("white", [255, 255, 255]),
];

#[cfg(test)]
mod tests;
#[cfg(test)]
pub use tests::full as full_example;
