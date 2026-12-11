// Compiles the .slint files with the Fluent style, and embeds nookery-ui.exe.manifest
// (Per-Monitor v2 DPI awareness, Common Controls 6, asInvoker) in the `nookery-ui` binary
// with the MSVC linker, as nookery.exe does. Then compiles nookery-ui.rc (the icon and the
// exe's details) with embed-resource, which drives the Windows SDK's rc.exe. And gathers
// setup's payload, `nookery.exe`, with the `setup` feature.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    setup_payload();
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

    write_version_header();
    for input in [
        "nookery-ui.rc",
        "../../assets/versioninfo.rc",
        "../../assets/icon",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    embed_resource::compile_for("nookery-ui.rc", ["nookery-ui"], embed_resource::NONE)
        .manifest_required()
        .expect("nookery-ui.rc compiles");
}

/// `OUT_DIR\nookery-version.h`, as `apps/nookery/build.rs` writes it: the version as
/// FILEVERSION numbers, `major,minor,patch,0`, and as the full string, `1.0.0-rc.1`.
fn write_version_header() {
    let var = |name: &str| std::env::var(name).expect("cargo sets it");
    let pre = !var("CARGO_PKG_VERSION_PRE").is_empty();
    let debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    let flags = match (pre, debug) {
        (false, false) => "0",
        (true, false) => "VS_FF_PRERELEASE",
        (false, true) => "VS_FF_DEBUG",
        (true, true) => "(VS_FF_PRERELEASE | VS_FF_DEBUG)",
    };
    let header = format!(
        "#define NOOKERY_VERSION_NUMBERS {},{},{},0\n\
         #define NOOKERY_VERSION_STRING \"{}\"\n\
         #define NOOKERY_FILE_FLAGS {flags}\n",
        var("CARGO_PKG_VERSION_MAJOR"),
        var("CARGO_PKG_VERSION_MINOR"),
        var("CARGO_PKG_VERSION_PATCH"),
        var("CARGO_PKG_VERSION"),
    );
    let out = std::path::PathBuf::from(var("OUT_DIR")).join("nookery-version.h");
    std::fs::write(out, header).expect("write nookery-version.h");
}

/// With the `setup` feature, `NOOKERY_PAYLOAD` must name the `nookery.exe` to embed; its
/// absolute path is passed on as `NOOKERY_PAYLOAD_EXE` for `include_bytes!`.
fn setup_payload() {
    println!("cargo:rerun-if-env-changed=NOOKERY_PAYLOAD");
    if std::env::var_os("CARGO_FEATURE_SETUP").is_none() {
        return;
    }
    let payload = std::env::var_os("NOOKERY_PAYLOAD")
        .filter(|p| !p.is_empty())
        .expect("the setup feature needs NOOKERY_PAYLOAD, the path of nookery.exe");
    let payload = std::path::absolute(&payload).expect("NOOKERY_PAYLOAD is a path");
    assert!(payload.is_file(), "NOOKERY_PAYLOAD names a file");
    println!("cargo:rerun-if-changed={}", payload.display());
    println!("cargo:rustc-env=NOOKERY_PAYLOAD_EXE={}", payload.display());
}
