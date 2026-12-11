//! The installer's screens (`ui/setup.slint`), rendered offscreen with Slint's software
//! renderer in each of the three looks Matt picks from, dark and light, at 100% and 150%.
//!
//! - Always: every screen's layout fits the fixed 560 × 420 window, so no text is clipped.
//!   (In a layout, a Text's minimum is its whole line when it doesn't wrap, and its longest
//!   word and wrapped height when it does, so a layout whose minimum fits clips nothing.)
//! - With `NOOKERY_SETUP_SHOTS=<folder>`: every render is saved there as a PNG, with one
//!   contact sheet per look (`installer-A.png`…): the flow left to right, dark on top, light
//!   below. Nothing is written without it.
//!
//! Debug builds only, like the other screenshot runners. One test function: Slint's platform
//! is set once per process, and its components live on one thread.
#![cfg(debug_assertions)]

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use nookery_ui::present;
use nookery_ui::ui::{self, SetupLook, SetupScreen, SetupWindow, Shell};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel, VecModel};

const WIDTH: f32 = 560.0;
const HEIGHT: f32 = 420.0;

const LOOKS: [(SetupLook, &str); 3] = [
    (SetupLook::GlassDesk, "A"),
    (SetupLook::QuietFluent, "B"),
    (SetupLook::NightShift, "C"),
];

/// Every screen, with its file name.
const SCREENS: [(SetupScreen, &str); 16] = [
    (SetupScreen::Welcome, "01-welcome"),
    (SetupScreen::WelcomeOldNooks, "02-welcome-0.1.4"),
    (SetupScreen::Installing, "03-installing"),
    (SetupScreen::Finished, "04-finished"),
    (SetupScreen::AlreadyInstalled, "05-already-installed"),
    (SetupScreen::Update, "06-update"),
    (SetupScreen::Updated, "07-updated"),
    (SetupScreen::NewerInstalled, "08-newer-installed"),
    (SetupScreen::Elevated, "09-elevated"),
    (SetupScreen::Failed, "10-failed"),
    (SetupScreen::Licence, "11-licence"),
    (SetupScreen::UninstallConfirm, "12-uninstall-confirm"),
    (SetupScreen::PuttingBack, "13-putting-back"),
    (SetupScreen::Uninstalled, "14-uninstalled"),
    (SetupScreen::StillHidden, "15-still-hidden"),
    (SetupScreen::ReleaseFailed, "16-release-failed"),
];

/// The contact sheet's flow, left to right.
const SHEET: [SetupScreen; 7] = [
    SetupScreen::Welcome,
    SetupScreen::Installing,
    SetupScreen::Finished,
    SetupScreen::Update,
    SetupScreen::UninstallConfirm,
    SetupScreen::PuttingBack,
    SetupScreen::Uninstalled,
];

thread_local! {
    /// Slint's clock, in ms: moved on by hand so every animation has finished when drawn.
    static CLOCK: Cell<u64> = const { Cell::new(0) };
}

struct Offscreen {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK.with(Cell::get))
    }
}

/// Runs change handlers and lets every animation finish.
fn settle() {
    for _ in 0..3 {
        CLOCK.with(|c| c.set(c.get() + 2_000));
        slint::platform::update_timers_and_animations();
    }
    // Fluent's working bar loops every 2 s: stop where it shows, a third of the way in.
    CLOCK.with(|c| c.set((c.get() / 2_000 + 1) * 2_000 + 1_300));
    slint::platform::update_timers_and_animations();
}

/// The fake data each screen shows.
fn show(ui: &SetupWindow, screen: SetupScreen) {
    ui.set_screen(screen);
    ui.set_version("1.0.0".into());
    ui.set_other_version(
        match screen {
            SetupScreen::Update | SetupScreen::Updated => "1.1.0",
            SetupScreen::NewerInstalled => "1.2.0",
            _ => "",
        }
        .into(),
    );
    ui.set_items(37);
    ui.set_shared(3);
    ui.set_code("0x80070005".into());
    ui.set_progress(0.4);
    ui.set_step("Copying Nookery\u{2026}".into());
    ui.set_remove_settings(screen == SetupScreen::Uninstalled);
    ui.set_licence_text(LICENCE.into());
}

const LICENCE: &str = "Nookery is free and open source under the MIT licence.\n\n\
MIT License\n\nCopyright (c) 2026 Matt Kynaston\n\n\
Permission is hereby granted, free of charge, to any person obtaining a copy of this software \
and associated documentation files (the \u{201C}Software\u{201D}), to deal in the Software without \
restriction, subject to the conditions in the full text.\n\n\
Third-party notices\n\nSlint (GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0), windows-sys \
(MIT OR Apache-2.0), serde (MIT OR Apache-2.0), and the other crates listed in \
THIRD-PARTY-NOTICES.txt.";

/// A frame, as packed RGB.
struct Frame {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

fn render(window: &MinimalSoftwareWindow) -> Frame {
    let size = window.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); width * height];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width);
    });
    let rgb = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    Frame { width, height, rgb }
}

#[test]
fn every_setup_screen_fits_its_window_in_every_look_and_scale() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
    }))
    .expect("the first platform");
    let ui = SetupWindow::new().expect("the setup window");
    ui.show().expect("shown offscreen");

    let shots = std::env::var_os("NOOKERY_SETUP_SHOTS").map(PathBuf::from);
    if let Some(dir) = &shots {
        std::fs::create_dir_all(dir).expect("the shots folder");
    }
    let mut misfits = Vec::new();
    let mut checked = 0;
    for (look, letter) in LOOKS {
        ui.set_look(look);
        // Two rows for the sheet: dark, then light.
        let mut rows: Vec<Vec<Frame>> = Vec::new();
        for dark in [true, false] {
            ui.global::<Shell>()
                .set_scheme_override(if dark { 2 } else { 1 });
            let cards: Vec<ui::LookCard> = present::look_cards(dark)
                .iter()
                .map(ui::LookCard::from)
                .collect();
            ui.set_cards(ModelRc::new(VecModel::from(cards)));
            let mut row = Vec::new();
            for scale in [1.0_f32, 1.5] {
                window.dispatch_event(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                });
                window.set_size(PhysicalSize::new(
                    (WIDTH * scale) as u32,
                    (HEIGHT * scale) as u32,
                ));
                for (screen, name) in SCREENS {
                    show(&ui, screen);
                    settle();
                    assert_eq!(ui.get_dark(), dark, "{letter} {name}: the theme follows");
                    let (w, h) = (ui.get_need_width(), ui.get_need_height());
                    if w > WIDTH || h > HEIGHT {
                        misfits.push(format!(
                            "{letter} {} {name} at {}%: needs {w}x{h}",
                            if dark { "dark" } else { "light" },
                            scale * 100.0
                        ));
                    }
                    assert!(
                        !ui.get_page().heading.is_empty(),
                        "{letter} {name}: every screen has a heading"
                    );
                    checked += 1;
                    let Some(dir) = &shots else { continue };
                    let frame = render(&window);
                    let file = format!(
                        "{letter}-{}-{}-{name}.png",
                        if dark { "dark" } else { "light" },
                        (scale * 100.0) as u32
                    );
                    write_png(&dir.join(file), &frame);
                    if scale == 1.0 && SHEET.contains(&screen) {
                        row.push((SHEET.iter().position(|s| *s == screen), frame));
                    }
                }
            }
            row.sort_by_key(|(i, _)| *i);
            rows.push(row.into_iter().map(|(_, f)| f).collect());
        }
        if let Some(dir) = &shots {
            write_png(
                &dir.join(format!("installer-{letter}.png")),
                &contact_sheet(&rows),
            );
        }
    }
    assert_eq!(checked, 3 * 2 * 2 * SCREENS.len());
    assert!(misfits.is_empty(), "screens that don't fit: {misfits:#?}");
}

/// The frames in rows, with a gutter round each.
fn contact_sheet(rows: &[Vec<Frame>]) -> Frame {
    const GUTTER: usize = 32;
    const BACKDROP: [u8; 3] = [0x5A, 0x60, 0x6B];
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let (fw, fh) = (rows[0][0].width, rows[0][0].height);
    let width = GUTTER + cols * (fw + GUTTER);
    let height = GUTTER + rows.len() * (fh + GUTTER);
    let mut rgb: Vec<u8> = BACKDROP.repeat(width * height);
    for (r, row) in rows.iter().enumerate() {
        for (c, f) in row.iter().enumerate() {
            let (x0, y0) = (GUTTER + c * (fw + GUTTER), GUTTER + r * (fh + GUTTER));
            for y in 0..f.height {
                let src = &f.rgb[y * f.width * 3..(y + 1) * f.width * 3];
                let at = ((y0 + y) * width + x0) * 3;
                rgb[at..at + src.len()].copy_from_slice(src);
            }
        }
    }
    Frame { width, height, rgb }
}

// ---- a small PNG writer: fixed-Huffman deflate with run matches ---------------------------------

fn write_png(path: &Path, f: &Frame) {
    let stride = f.width * 3;
    let mut raw = Vec::with_capacity((stride + 1) * f.height);
    for y in 0..f.height {
        raw.push(0); // no filter
        raw.extend_from_slice(&f.rgb[y * stride..(y + 1) * stride]);
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(f.width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(f.height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib(&raw, stride + 1));
    chunk(&mut png, b"IEND", &[]);
    std::fs::write(path, png).expect("the PNG is written");
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    /// Writes `count` bits of `value`, least significant first.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// Writes a Huffman code, most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let mut rev = 0;
        for i in 0..len {
            rev |= ((code >> i) & 1) << (len - 1 - i);
        }
        self.put(rev, len);
    }
    fn literal(&mut self, v: u32) {
        match v {
            0..=143 => self.code(0x30 + v, 8),
            144..=255 => self.code(0x190 + v - 144, 9),
            256..=279 => self.code(v - 256, 7),
            _ => self.code(0xC0 + v - 280, 8),
        }
    }
}

const LEN_BASE: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// zlib with one fixed-Huffman block. Matches look back one pixel or one row only, which is
/// what flat UI art repeats.
fn zlib(data: &[u8], row: usize) -> Vec<u8> {
    let mut bits = Bits {
        out: vec![0x78, 0x01],
        acc: 0,
        n: 0,
    };
    bits.put(1, 1); // final block
    bits.put(1, 2); // fixed Huffman
    let run = |i: usize, d: usize| {
        if d > i || d > 32_768 {
            return 0;
        }
        let mut n = 0;
        while n < 258 && i + n < data.len() && data[i + n] == data[i + n - d] {
            n += 1;
        }
        n
    };
    let mut i = 0;
    while i < data.len() {
        let (a, b) = (run(i, 3), run(i, row));
        let (len, dist) = if a >= b { (a, 3) } else { (b, row) };
        if len < 3 {
            bits.literal(u32::from(data[i]));
            i += 1;
            continue;
        }
        let (len, dist) = (len as u32, dist as u32);
        let li = LEN_BASE
            .iter()
            .rposition(|&b| b <= len)
            .expect("a length code");
        bits.literal(257 + li as u32);
        bits.put(len - LEN_BASE[li], LEN_EXTRA[li]);
        let di = DIST_BASE
            .iter()
            .rposition(|&b| b <= dist)
            .expect("a distance code");
        bits.code(di as u32, 5);
        bits.put(dist - DIST_BASE[di], DIST_EXTRA[di]);
        i += len as usize;
    }
    bits.literal(256);
    if bits.n > 0 {
        bits.out.push(bits.acc as u8);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    bits.out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    bits.out
}
