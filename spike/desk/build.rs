// Embeds desk.manifest (Per-Monitor v2 DPI awareness) with the MSVC linker.
fn main() {
    let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("desk.manifest");
    println!("cargo:rerun-if-changed=desk.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
}
