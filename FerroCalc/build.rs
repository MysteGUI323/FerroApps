// Embeds the icon into the exe so it shows in Explorer, the Start menu and the taskbar.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "FerroCalc");
        res.set("ProductName", "FerroCalc");
        if let Err(e) = res.compile() {
            // Missing resource compiler: the exe still builds, just without the embedded icon.
            println!("cargo:warning=Could not embed the app icon: {e}");
        }
    }
}
