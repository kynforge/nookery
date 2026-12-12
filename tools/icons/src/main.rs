//! `icons`: never shipped. Renders `assets/icon`'s SVGs with resvg and writes:
//!
//! - `nookery-<d>.ico` for the candidate that ships, [`SHIPPED`], at [`APP_SIZES`]. Sizes up
//!   to [`SMALL_UP_TO`] come from `nookery-<d>-small.svg` when there is one.
//!   Also `nookery-<d>.png`, its 256 px image, for the UI's windows.
//! - `tray-<d>-dark.ico` (white, for a dark taskbar) and `tray-<d>-light.ico` (`#1C1C1C`, for a
//!   light one) at [`TRAY_SIZES`]: 16 px from the pixel-fitted `tray-<d>-px16.svg`, the rest
//!   from `tray-<d>.svg`. Uncompressed (DIB) images, so loading them needs no imaging codec.
//! - With `--sheet <png>`, the contact sheet for picking one: each candidate on dark and light
//!   backgrounds at several sizes, as a Start menu tile and a taskbar button, and the tray
//!   glyphs at 100%, 150% and 200% on dark and light taskbars.
//!
//! `cargo run -p nookery-icons -- [--dir <assets\icon>] [--sheet <png>]`

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;
use std::path::{Path, PathBuf};

/// The app icon's sizes: 100% to 200% of the small (16) and large (32) shell sizes, the
/// jumbo list views (64, 96) and 256.
pub const APP_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 96, 256];
/// The tray icon's sizes: `LoadIconMetric(LIM_SMALL)` at 100%, 125%, 150% and 200%.
pub const TRAY_SIZES: [u32; 4] = [16, 20, 24, 32];
/// App icon sizes drawn from the `-small` SVG.
pub const SMALL_UP_TO: u32 = 20;
/// The candidates, in the contact sheet's order.
pub const CANDIDATES: [&str; 3] = ["a", "b", "c"];
/// The candidate Matt picked (B, "Stacked nooks"): the only one written as `.ico` files. The
/// others stay as SVG, for the contact sheet.
pub const SHIPPED: &str = "b";
/// The tray glyph's colour on a light taskbar. The SVGs draw it white, for a dark one.
pub const LIGHT_TASKBAR_INK: &str = "#1C1C1C";

/// Parses an SVG. `fonts`: load the system's fonts, for text (the contact sheet only).
pub fn parse(svg: &str, fonts: bool) -> Result<usvg::Tree, String> {
    let mut options = usvg::Options::default();
    if fonts {
        options.fontdb_mut().load_system_fonts();
    }
    usvg::Tree::from_str(svg, &options).map_err(|e| e.to_string())
}

/// `tree` drawn at `size` × `size` pixels (scaled from its own width).
pub fn render(tree: &usvg::Tree, size: u32) -> Pixmap {
    render_scaled(tree, size, size, size as f32 / tree.size().width())
}

fn render_scaled(tree: &usvg::Tree, width: u32, height: u32, scale: f32) -> Pixmap {
    let mut pixmap = Pixmap::new(width, height).expect("a non-empty size");
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
}

fn png(pixmap: &Pixmap) -> Vec<u8> {
    pixmap.encode_png().expect("a pixmap encodes as PNG")
}

/// An `.ico` holding one image per `(size, data)` (PNG or DIB): the header, one directory
/// entry each, then the images.
pub fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // an icon
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in images {
        let side = if *size >= 256 { 0 } else { *size as u8 }; // 0 means 256
        out.extend_from_slice(&[side, side, 0, 0]); // width, height, no palette, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images {
        out.extend_from_slice(data);
    }
    out
}

/// `(size, png)` for each of `sizes`, drawn from `small` up to [`SMALL_UP_TO`] when given.
pub fn renders(
    large: &usvg::Tree,
    small: Option<&usvg::Tree>,
    sizes: &[u32],
) -> Vec<(u32, Pixmap)> {
    sizes
        .iter()
        .map(|&size| {
            let tree = small.filter(|_| size <= SMALL_UP_TO).unwrap_or(large);
            (size, render(tree, size))
        })
        .collect()
}

fn read(dir: &Path, name: &str) -> Result<String, String> {
    std::fs::read_to_string(dir.join(name)).map_err(|e| format!("{name}: {e}"))
}

fn read_optional(dir: &Path, name: &str) -> Result<Option<String>, String> {
    match std::fs::read_to_string(dir.join(name)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

/// Candidate `d`'s app icon at [`APP_SIZES`].
pub fn app_icon(dir: &Path, d: &str) -> Result<Vec<(u32, Pixmap)>, String> {
    let large = parse(&read(dir, &format!("nookery-{d}.svg"))?, false)?;
    let small = read_optional(dir, &format!("nookery-{d}-small.svg"))?
        .map(|s| parse(&s, false))
        .transpose()?;
    Ok(renders(&large, small.as_ref(), &APP_SIZES))
}

/// Candidate `d`'s tray glyph at [`TRAY_SIZES`]; `light`: for a light taskbar.
pub fn tray_icon(dir: &Path, d: &str, light: bool) -> Result<Vec<(u32, Pixmap)>, String> {
    let ink = |svg: String| {
        if light {
            svg.replace("#FFFFFF", LIGHT_TASKBAR_INK)
        } else {
            svg
        }
    };
    let large = parse(&ink(read(dir, &format!("tray-{d}.svg"))?), false)?;
    let px16 = parse(&ink(read(dir, &format!("tray-{d}-px16.svg"))?), false)?;
    Ok(TRAY_SIZES
        .iter()
        .map(|&size| {
            let tree = if size == 16 { &px16 } else { &large };
            (size, render(tree, size))
        })
        .collect())
}

fn as_ico(images: &[(u32, Pixmap)]) -> Vec<u8> {
    let pngs: Vec<(u32, Vec<u8>)> = images.iter().map(|(s, p)| (*s, png(p))).collect();
    ico(&pngs)
}

/// One `.ico` image as an uncompressed 32-bit DIB: the header, the colour rows (bottom row
/// first, straight alpha) and the AND mask (set where a pixel is clear).
pub fn dib(pixmap: &Pixmap) -> Vec<u8> {
    let (w, h) = (pixmap.width(), pixmap.height());
    let mask_stride = w.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(2 * h as i32).to_le_bytes()); // the colour rows and the mask
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(w * h * 4 + mask_stride * h).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // resolution, palette
    for y in (0..h).rev() {
        for x in 0..w {
            let c = pixmap.pixel(x, y).expect("inside").demultiply();
            out.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
        }
    }
    for y in (0..h).rev() {
        let mut row = vec![0u8; mask_stride as usize];
        for x in 0..w {
            if pixmap.pixel(x, y).expect("inside").alpha() == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

/// An `.ico` of uncompressed images, for the tray: Windows reads a PNG image in an icon with
/// the Windows Imaging Component, which would load two more DLLs into the main process for
/// four small glyphs.
fn as_dib_ico(images: &[(u32, Pixmap)]) -> Vec<u8> {
    let dibs: Vec<(u32, Vec<u8>)> = images.iter().map(|(s, p)| (*s, dib(p))).collect();
    ico(&dibs)
}

/// Writes the shipped candidate's `.ico` files into `dir`.
pub fn write_icons(dir: &Path) -> Result<(), String> {
    let d = SHIPPED;
    let write = |name: String, bytes: Vec<u8>| {
        std::fs::write(dir.join(&name), bytes).map_err(|e| format!("{name}: {e}"))
    };
    let app = app_icon(dir, d)?;
    write(format!("nookery-{d}.ico"), as_ico(&app))?;
    // The UI's windows' icon (Slint's `Window.icon`): the 256 px image.
    let largest = &app.last().expect("the sizes").1;
    write(format!("nookery-{d}.png"), png(largest))?;
    write(
        format!("tray-{d}-dark.ico"),
        as_dib_ico(&tray_icon(dir, d, false)?),
    )?;
    write(
        format!("tray-{d}-light.ico"),
        as_dib_ico(&tray_icon(dir, d, true)?),
    )?;
    Ok(())
}

// ---- the contact sheet -----------------------------------------------------------------------

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// An `<image>` of `pixmap` at (x, y), `zoom` times its size (nearest-neighbour when zoomed).
fn image(pixmap: &Pixmap, x: u32, y: u32, zoom: u32) -> String {
    format!(
        r#"<image x="{x}" y="{y}" width="{w}" height="{h}" image-rendering="{r}" href="data:image/png;base64,{data}"/>"#,
        w = pixmap.width() * zoom,
        h = pixmap.height() * zoom,
        r = if zoom > 1 {
            "optimizeSpeed"
        } else {
            "optimizeQuality"
        },
        data = base64(&png(pixmap)),
    )
}

fn text(x: u32, y: u32, size: u32, fill: &str, words: &str) -> String {
    format!(
        r#"<text x="{x}" y="{y}" font-family="Segoe UI Variable Text, Segoe UI" font-size="{size}" fill="{fill}">{words}</text>"#
    )
}

/// A dark and a light background, as Windows 11 draws them.
const BACKS: [(&str, &str, &str); 2] = [
    ("dark", "#202020", "#ffffff"),
    ("light", "#f3f3f3", "#1a1a1a"),
];
const SHEET_WIDTH: u32 = 1680;

/// The contact sheet as an image.
pub fn sheet(dir: &Path) -> Result<Pixmap, String> {
    let mut svg = String::new();
    let mut y = 24;
    svg += &text(
        24,
        y + 26,
        28,
        "#eef6ff",
        "Nookery app icon: three candidates",
    );
    svg += &text(
        24,
        y + 52,
        15,
        "#9fb2cf",
        "Each at 256, 96, 48, 40, 32, 24, 20 and 16 px (and 16 and 20 px at 4x), as a Start tile, a taskbar button, and in the tray at 100%, 150% and 200%.",
    );
    y += 80;
    let row_height = 300;
    let names = ["A  The nook", "B  Stacked nooks", "C  Monogram"];
    for (d, name) in CANDIDATES.iter().zip(names) {
        let app = app_icon(dir, d)?;
        let at = |size: u32| &app.iter().find(|(s, _)| *s == size).expect("a size").1;
        svg += &text(24, y + 26, 22, "#eef6ff", name);
        y += 40;
        for (i, (back_name, back, ink)) in BACKS.iter().enumerate() {
            let x0 = 24 + i as u32 * (SHEET_WIDTH / 2 - 12);
            let width = SHEET_WIDTH / 2 - 36;
            svg += &format!(
                r#"<rect x="{x0}" y="{y}" width="{width}" height="{row_height}" rx="12" fill="{back}"/>"#
            );
            // 256 px, then the smaller sizes along a baseline.
            svg += &image(at(256), x0 + 16, y + 22, 1);
            let mut x = x0 + 292;
            for size in [96, 48, 40, 32, 24, 20, 16] {
                svg += &image(at(size), x, y + 22 + 96 - size, 1);
                svg += &text(x, y + 140, 12, ink, &format!("{size}"));
                x += size + 14;
            }
            // 16 and 20 px blown up, to see the pixels.
            svg += &image(at(16), x0 + 292, y + 160, 4);
            svg += &image(at(20), x0 + 372, y + 160, 4);
            svg += &text(x0 + 292, y + 258, 12, ink, "16 and 20 px at 4x");
            // A Start menu tile: the 48 px icon over its name.
            let (tile, tile_ink) = if *back_name == "dark" {
                ("#2b2b2b", "#ffffff")
            } else {
                ("#ffffff", "#1a1a1a")
            };
            let tx = x0 + 480;
            svg += &format!(
                r#"<rect x="{tx}" y="{}" width="96" height="96" rx="6" fill="{tile}"/>"#,
                y + 160
            );
            svg += &image(at(48), tx + 24, y + 172, 1);
            svg += &text(tx + 22, y + 242, 13, tile_ink, "Nookery");
            // A taskbar: the button (24 px, as at 100%, and 36 px from 48, as at 150%), and
            // the tray glyph at 100%, 150% and 200%.
            let tray = tray_icon(dir, d, *back_name == "light")?;
            let glyph = |size: u32| &tray.iter().find(|(s, _)| *s == size).expect("a size").1;
            let (bar, bar_line) = if *back_name == "dark" {
                ("#1c1c1c", "#3a3a3a")
            } else {
                ("#eeeeee", "#d0d0d0")
            };
            let bx = x0 + 600;
            let by = y + 160;
            let bw = width - 616;
            svg += &format!(
                r#"<rect x="{bx}" y="{by}" width="{bw}" height="48" fill="{bar}" stroke="{bar_line}"/>"#
            );
            svg += &image(at(24), bx + 14, by + 12, 1);
            svg += &format!(
                r##"<rect x="{}" y="{}" width="16" height="3" rx="1.5" fill="#4cc2ff"/>"##,
                bx + 18,
                by + 42
            );
            let mut gx = bx + 70;
            for size in [16, 24, 32] {
                svg += &image(glyph(size), gx, by + 24 - size / 2, 1);
                gx += size + 16;
            }
            svg += &text(bx + 70, by + 76, 12, ink, "tray: 100%, 150%, 200%");
        }
        y += row_height + 24;
    }
    svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{SHEET_WIDTH}" height="{y}"><rect width="100%" height="100%" fill="#060b1a"/>{svg}</svg>"##
    );
    let tree = parse(&svg, true)?;
    Ok(render_scaled(&tree, SHEET_WIDTH, y, 1.0))
}

fn main() {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let mut sheet_to = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => dir = args.next().expect("--dir needs a folder").into(),
            "--sheet" => sheet_to = Some(PathBuf::from(args.next().expect("--sheet needs a file"))),
            _ => {
                eprintln!("usage: icons [--dir <assets\\icon>] [--sheet <png>]");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = write_icons(&dir) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    if let Some(path) = sheet_to {
        match sheet(&dir) {
            Ok(pixmap) => pixmap.save_png(&path).expect("write the sheet"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const TEST_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><rect x="16" y="16" width="224" height="224" rx="40" fill="#22d3ee"/></svg>"##;

    fn assets() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon")
    }

    /// The directory entries' sizes, from an `.ico`'s bytes.
    fn sizes_in(ico: &[u8]) -> Vec<u32> {
        assert_eq!(&ico[..4], &[0, 0, 1, 0]);
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        (0..count)
            .map(|i| match ico[6 + 16 * i] {
                0 => 256,
                n => u32::from(n),
            })
            .collect()
    }

    #[test]
    fn an_ico_holds_one_png_per_size() {
        let tree = parse(TEST_SVG, false).unwrap();
        let images = renders(&tree, None, &APP_SIZES);
        let bytes = as_ico(&images);
        assert_eq!(sizes_in(&bytes), APP_SIZES);
        for (i, (size, pixmap)) in images.iter().enumerate() {
            assert_eq!((pixmap.width(), pixmap.height()), (*size, *size));
            let at = 6 + 16 * i;
            let offset = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
            assert_eq!(&bytes[offset..offset + 4], b"\x89PNG");
        }
    }

    #[test]
    fn a_tray_ico_holds_uncompressed_images() {
        let tree = parse(TEST_SVG, false).unwrap();
        let images = renders(&tree, None, &TRAY_SIZES);
        let bytes = as_dib_ico(&images);
        assert_eq!(sizes_in(&bytes), TRAY_SIZES);
        for (i, (size, _)) in images.iter().enumerate() {
            let at = 6 + 16 * i;
            let len = u32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
            let image = &bytes[offset..offset + len];
            assert_eq!(
                &image[..4],
                &40u32.to_le_bytes(),
                "a BITMAPINFOHEADER, not PNG"
            );
            assert_eq!(&image[4..8], &(*size as i32).to_le_bytes());
            assert_eq!(&image[8..12], &(2 * *size as i32).to_le_bytes());
            assert_eq!(
                len,
                40 + (size * size * 4 + size.div_ceil(32) * 4 * size) as usize
            );
        }
    }

    #[test]
    fn the_shipped_tray_icons_are_uncompressed() {
        for light in ["dark", "light"] {
            let bytes =
                std::fs::read(assets().join(format!("tray-{SHIPPED}-{light}.ico"))).unwrap();
            let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
            for i in 0..count {
                let at = 6 + 16 * i;
                let offset =
                    u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
                assert_ne!(
                    &bytes[offset..offset + 4],
                    b"\x89PNG",
                    "tray-{SHIPPED}-{light}.ico"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_reads_the_ico_back() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ExtractIconExW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
        let tree = parse(TEST_SVG, false).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.ico");
        std::fs::write(&path, as_ico(&renders(&tree, None, &APP_SIZES))).unwrap();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let (mut large, mut small): (HICON, HICON) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: a NUL-terminated path; index -1 with no out arrays asks for the count.
        let count = unsafe {
            ExtractIconExW(
                wide.as_ptr(),
                -1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(count, 1, "one icon");
        // SAFETY: as above.
        let got = unsafe { ExtractIconExW(wide.as_ptr(), 0, &mut large, &mut small, 1) };
        assert_ne!(got, 0);
        assert!(!large.is_null() && !small.is_null());
        unsafe {
            DestroyIcon(large);
            DestroyIcon(small);
        }
    }

    /// usvg's warnings (an unsupported element or attribute, a broken reference), caught.
    struct Warnings(Mutex<Vec<String>>);
    impl log::Log for Warnings {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Warn
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                self.0.lock().unwrap().push(r.args().to_string());
            }
        }
        fn flush(&self) {}
    }
    static WARNINGS: Warnings = Warnings(Mutex::new(Vec::new()));

    #[test]
    fn every_svg_renders_without_a_warning() {
        let _ = log::set_logger(&WARNINGS);
        log::set_max_level(log::LevelFilter::Warn);
        let mut drawn = 0;
        for entry in std::fs::read_dir(assets()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "svg") {
                let tree = parse(&std::fs::read_to_string(&path).unwrap(), false)
                    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let pixmap = render(&tree, 32);
                assert!(
                    pixmap.pixels().iter().any(|p| p.alpha() > 0),
                    "{} draws something",
                    path.display()
                );
                drawn += 1;
            }
        }
        assert_eq!(drawn, 12, "3 icons, 3 small icons and 6 tray glyphs");
        assert_eq!(*WARNINGS.0.lock().unwrap(), Vec::<String>::new());
        for d in CANDIDATES {
            assert_eq!(app_icon(&assets(), d).unwrap().len(), APP_SIZES.len());
            for light in [false, true] {
                assert_eq!(tray_icon(&assets(), d, light).unwrap().len(), 4);
            }
        }
    }

    #[test]
    fn base64_matches_the_rfc_examples() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }
}
