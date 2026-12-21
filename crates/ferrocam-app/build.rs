fn main() {
    // Embeds the icon into the exe so it shows in Explorer, the Start menu and the taskbar.
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("FileDescription", "FerroCam");
        res.set("ProductName", "FerroCam");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Could not embed the app icon: {e}");
        }
    }
    // Static imports resolve from System32 only (no DLL planting next to the exe
    // or in the current directory). MSVC linker only.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
