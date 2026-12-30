//! The icon of the program file, and the tray's as plain pixels, so the program needs no PNG decoder.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=../../assets");
    tray_pixels();

    let name = if env::var_os("CARGO_FEATURE_TRIAL").is_some() { "ferrokey trial" } else { "ferrokey" };
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/ferrokey.ico");
    // Task Manager and the tray's settings show this name.
    res.set("FileDescription", name);
    res.set("ProductName", name);
    if let Err(e) = res.compile() {
        // Missing resource compiler: the exe still builds, just without the embedded icon.
        println!("cargo:warning=Could not embed the app icon: {e}");
    }
}

fn tray_pixels() {
    let file = BufReader::new(File::open("../../assets/tray.png").unwrap());
    let mut png = png::Decoder::new(file).read_info().unwrap();
    let mut pixels = vec![0; png.output_buffer_size().unwrap()];
    let info = png.next_frame(&mut pixels).unwrap();
    assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
    assert_eq!(info.width, info.height);
    fs::write(Path::new(&env::var_os("OUT_DIR").unwrap()).join("tray.rgba"), &pixels).unwrap();
}
