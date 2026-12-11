// Compiles the .slint files with the Fluent style, and embeds nookery-ui.exe.manifest
// (Per-Monitor v2 DPI awareness, Common Controls 6, asInvoker) in the `nookery-ui` binary
// with the MSVC linker, as nookery.exe does.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Debug builds keep Slint's element debug info, which the headless tests use to find
    // controls by their accessible names; release builds leave it out.
    let debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            .with_debug_info(debug),
    )
    .expect("the .slint files compile");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return; // /MANIFEST and /MANIFESTINPUT are MSVC linker options
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let manifest = std::path::Path::new(&dir).join("nookery-ui.exe.manifest");
    println!("cargo:rerun-if-changed=nookery-ui.exe.manifest");
    println!("cargo:rustc-link-arg-bin=nookery-ui=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=nookery-ui=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
