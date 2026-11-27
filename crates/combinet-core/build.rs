// Embeds wintun.dll (the WireGuard project's signed virtual adapter driver)
// when it is present at assets/wintun/wintun.dll. The release workflow
// downloads it; without it, Combinet looks for wintun.dll next to the exe.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_wintun)");
    let dll = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/wintun/wintun.dll");
    println!("cargo:rerun-if-changed={}", dll.display());
    if dll.exists() {
        println!("cargo:rustc-cfg=has_wintun");
        println!("cargo:rustc-env=COMBINET_WINTUN_DLL={}", dll.canonicalize().unwrap().display());
    }
}
