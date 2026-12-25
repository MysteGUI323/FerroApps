//! Renders `svg/*.svg` and writes the icons into each Ferro app's folder.
//! `cargo run` writes everything; `cargo run -- preview` only writes `preview.png`.

use anyhow::{Context, Result};
use resvg::{
    tiny_skia::{Color, Pixmap, PixmapPaint, Transform},
    usvg::{Options, Resolvers, Tree},
};
use std::{fs, path::Path};

const APPS: [&str; 5] = ["ferrokey", "ferronote", "ferrocalc", "ferrocam", "ferrodoc"];
/// Sizes Windows picks from, 100% to 200% scaling.
const ICO_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

/// What gets written where, relative to the FerroApps folder.
/// New app: add its SVG, its name to `APPS` and its files here.
const ICOS: [(&str, &str); 5] = [
    ("ferrokey", "Ferrokey/assets/ferrokey.ico"),
    ("ferronote", "Notepad alternative/assets/icon.ico"),
    ("ferrocalc", "FerroCalc/assets/icon.ico"),
    ("ferrocam", "FerroCam/assets/icon.ico"),
    ("ferrodoc", "FerroDoc/assets/icon.ico"),
];
const PNGS: [(&str, u32, &str); 11] = [
    ("ferrokey", 256, "Ferrokey/assets/icon.png"),
    ("ferrokey", 32, "Ferrokey/assets/tray.png"),
    ("ferrokey", 16, "Ferrokey/extension/icons/icon16.png"),
    ("ferrokey", 32, "Ferrokey/extension/icons/icon32.png"),
    ("ferrokey", 48, "Ferrokey/extension/icons/icon48.png"),
    ("ferrokey", 128, "Ferrokey/extension/icons/icon128.png"),
    ("ferronote", 256, "Notepad alternative/assets/icon.png"),
    ("ferrocalc", 256, "FerroCalc/assets/icon.png"),
    ("ferrocam", 256, "FerroCam/assets/icon.png"),
    ("ferrocam", 32, "FerroCam/assets/tray.png"),
    ("ferrodoc", 256, "FerroDoc/assets/icon.png"),
];

fn main() -> Result<()> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let apps_dir = here.parent().context("Icons must sit inside FerroApps")?;
    preview(here)?;
    if std::env::args().any(|a| a == "preview") {
        return Ok(());
    }
    for (app, to) in ICOS {
        write(&apps_dir.join(to), &ico(here, app)?)?;
    }
    for (app, size, to) in PNGS {
        write(&apps_dir.join(to), &render(&load(here, app, size)?, size)?.encode_png()?)?;
    }
    Ok(())
}

/// The drawing to use at `size`: below 24 px the simplified `<app>-small.svg`.
fn load(here: &Path, app: &str, size: u32) -> Result<Tree> {
    let small = if size < 24 { "-small" } else { "" };
    let path = here.join("svg").join(format!("{app}{small}.svg"));
    let svg = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Tree::from_data(&svg, &Options::default(), &Resolvers::default())?)
}

fn render(tree: &Tree, size: u32) -> Result<Pixmap> {
    let mut out = Pixmap::new(size, size).context("bad icon size")?;
    let scale = size as f32 / tree.size().width();
    resvg::render(tree, Transform::from_scale(scale, scale), &mut out.as_mut());
    Ok(out)
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().context("no parent folder")?)?;
    fs::write(path, data).with_context(|| format!("writing {}", path.display()))?;
    println!("{}", path.display());
    Ok(())
}

/// An .ico with a bitmap for each small size and a PNG for 256.
fn ico(here: &Path, app: &str) -> Result<Vec<u8>> {
    let images = ICO_SIZES
        .iter()
        .map(|&s| {
            let px = render(&load(here, app, s)?, s)?;
            Ok(if s == 256 { px.encode_png()? } else { bitmap(&px) })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut out = vec![0, 0, 1, 0, ICO_SIZES.len() as u8, 0];
    let mut offset = 6 + 16 * ICO_SIZES.len();
    for (&size, data) in ICO_SIZES.iter().zip(&images) {
        let side = size as u8; // 256 wraps to 0, which is how .ico spells it
        out.extend([side, side, 0, 0, 1, 0, 32, 0]);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += data.len();
    }
    out.extend(images.concat());
    Ok(out)
}

/// 32-bit BGRA, bottom row first, followed by the 1-bit mask old Windows code reads.
fn bitmap(px: &Pixmap) -> Vec<u8> {
    let n = px.width();
    let mut out = Vec::new();
    out.extend(40u32.to_le_bytes());
    out.extend(n.to_le_bytes());
    out.extend((n * 2).to_le_bytes()); // picture + mask
    out.extend([1, 0, 32, 0]);
    out.extend([0; 24]);
    let rows = || (0..n).rev();
    for y in rows() {
        for x in 0..n {
            let c = px.pixel(x, y).expect("inside the image").demultiply();
            out.extend([c.blue(), c.green(), c.red(), c.alpha()]);
        }
    }
    for y in rows() {
        let mut row = vec![0u8; n.div_ceil(32) as usize * 4];
        for x in 0..n {
            if px.pixel(x, y).expect("inside the image").alpha() == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        out.extend(row);
    }
    out
}

/// Every icon on light and dark, plus the small sizes enlarged, for checking by eye.
fn preview(here: &Path) -> Result<()> {
    let (cell, gap) = (200u32, 24u32);
    let width = gap + APPS.len() as u32 * (cell + gap);
    let band = cell + 2 * gap + 64 + gap;
    let mut out = Pixmap::new(width, band * 2 + 2 * (cell + gap) + gap).context("preview size")?;
    out.fill(Color::from_rgba8(243, 243, 243, 255));
    let mut dark = Pixmap::new(width, band).context("preview size")?;
    dark.fill(Color::from_rgba8(32, 32, 32, 255));
    let paint = PixmapPaint::default();
    let id = Transform::identity();
    out.draw_pixmap(0, band as i32, dark.as_ref(), &paint, id, None);
    for (i, app) in APPS.iter().enumerate() {
        let x = (gap + i as u32 * (cell + gap)) as i32;
        for top in [0, band] {
            let y = (top + gap) as i32;
            out.draw_pixmap(x, y, render(&load(here, app, cell)?, cell)?.as_ref(), &paint, id, None);
            let mut sx = x;
            for s in [64, 48, 32, 24, 16] {
                let small = render(&load(here, app, s)?, s)?;
                out.draw_pixmap(sx, y + (cell + gap) as i32, small.as_ref(), &paint, id, None);
                sx += s as i32 + 4;
            }
        }
        for (row, s) in [16u32, 32].into_iter().enumerate() {
            let k = 192 / s;
            let y = band * 2 + gap + row as u32 * (cell + gap);
            let big = Transform::from_row(k as f32, 0.0, 0.0, k as f32, x as f32, y as f32);
            out.draw_pixmap(0, 0, render(&load(here, app, s)?, s)?.as_ref(), &paint, big, None);
        }
    }
    write(&here.join("preview.png"), &out.encode_png()?)
}
