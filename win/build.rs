// Gives the .exe its icon (also used for the window, as resource 1).
fn main() {
    println!("cargo:rerun-if-env-changed=AITC_TOWER_SERVER_BIN");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("icon.ico", "1");
        res.compile().expect("compile the Windows resources");
    }
}
