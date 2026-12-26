//! Embeds the icon, version info and manifest (release builds use MSVC).
fn main() {
    println!("cargo:rerun-if-changed=assets");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico").set_manifest_file("assets/app.manifest");
        res.set("ProductName", "Unofficial Telegram Reworked").set("FileDescription", "Unofficial Telegram Reworked");
        res.compile().expect("resource compiler");
    }
}
