// Embeds the app icon (resource id 1) into Combinet.exe. GPUI loads icon id 1
// for the window and taskbar, and Explorer shows it for the file.
//
// Needs the Windows SDK resource compiler (rc.exe), so it runs only for MSVC
// builds (GitHub Actions). Local GNU debug builds run without the icon.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows && msvc {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico")
            .set("ProductName", "Combinet")
            .set(
                "FileDescription",
                "Combinet - combine your internet connections",
            )
            .set("CompanyName", "Combinet");
        res.compile().expect("failed to embed the Combinet icon");
    }
}
