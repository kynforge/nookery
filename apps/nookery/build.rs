// Embeds nookery.exe.manifest (Per-Monitor v2 DPI awareness, Common Controls 6, asInvoker)
// with the MSVC linker, as the spike did. Only the `nookery` binary gets it, not test
// executables.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return; // /MANIFEST and /MANIFESTINPUT are MSVC linker options
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let manifest = std::path::Path::new(&dir).join("nookery.exe.manifest");
    println!("cargo:rerun-if-changed=nookery.exe.manifest");
    println!("cargo:rustc-link-arg-bin=nookery=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=nookery=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
