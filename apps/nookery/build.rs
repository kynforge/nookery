// Embeds nookery.exe.manifest (Per-Monitor v2 DPI awareness, Common Controls 6, asInvoker) in
// the `nookery` binary with the MSVC linker, and compiles nookery.rc (the icon and the exe's
// details) with embed-resource, which drives the Windows SDK's rc.exe. Embedded only in the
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

    write_version_header();
    for input in [
        "nookery.rc",
        "../../assets/versioninfo.rc",
        "../../assets/icon/nookery.ico",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    embed_resource::compile_for("nookery.rc", ["nookery"], embed_resource::NONE)
        .manifest_required()
        .expect("nookery.rc compiles");
}

/// `OUT_DIR\nookery-version.h`, which `assets/versioninfo.rc` includes (embed-resource puts
/// `OUT_DIR` on rc.exe's include path): the version as FILEVERSION numbers,
/// `major,minor,patch,0`, and as the full string, `1.0.0-rc.1`. A pre-release is flagged so.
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
