// Puts KI's icon in ki.exe (Explorer, the taskbar and the window use it).
// assets/brand/ki.res comes from tools/icons.py.
fn main() {
    let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/brand/ki.res");
    println!("cargo:rerun-if-changed={}", res.display());
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
