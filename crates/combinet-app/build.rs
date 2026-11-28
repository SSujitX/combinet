// Embeds the app icon (resource id 1) and version info into Combinet.exe.
// GPUI loads icon id 1 for the window and taskbar, and Explorer shows it.
// MSVC builds use rc.exe; GNU builds use windres when it is installed.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/icon.ico")
        .set("ProductName", "Combinet")
        .set("FileDescription", "Combinet - combine your internet connections")
        .set("CompanyName", "Combinet");
    if let Err(e) = res.compile() {
        if msvc {
            panic!("failed to embed the Combinet icon: {e}");
        }
        println!("cargo:warning=no exe icon in this build ({e})");
    }
}
