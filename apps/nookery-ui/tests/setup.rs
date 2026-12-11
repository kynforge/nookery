//! The installer's screens (`ui/setup.slint`, look C "Night shift"), rendered offscreen with
//! Slint's software renderer in both colour variants, dark and light, at 100% and 150%.
//!
//! - Always: every screen's words fit below the stage in the fixed 720 × 480 window, so no text
//!   is clipped. (In a layout, a Text's minimum is its whole line when it doesn't wrap, and its
//!   longest word and wrapped height when it does, so a layout whose minimum fits clips
//!   nothing.) With motion off every screen is a still frame, and a settled screen draws
//!   nothing more.
//! - With `NOOKERY_SETUP_SHOTS=<folder>`: every render is saved there as a PNG, with a sheet per
//!   variant (`installer-C2-<variant>.png`: the flow left to right, dark on top, light below)
//!   and a 20 fps film of the dark flow (`installer-C2-<variant>.gif`). Each film's frame cost
//!   at 150% goes to stderr. Nothing is written without it. (Run it with `--release`: the GIF
//!   encoder is slow unoptimised.)
//!
//! One test function: Slint's platform is set once per process, and its components live on
//! one thread.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use nookery_ui::ui::{SetupLook, SetupScreen, SetupWindow, Shell};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel};

const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 480.0;
/// The films' frame time: 20 fps.
const FRAME_MS: u64 = 50;

const LOOKS: [(SetupLook, &str); 2] = [
    (SetupLook::IceEmber, "C2-ice-ember"),
    (SetupLook::Ember, "C2-ember"),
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

/// The sheet's flow, left to right.
const SHEET: [SetupScreen; 7] = [
    SetupScreen::Welcome,
    SetupScreen::Installing,
    SetupScreen::Finished,
    SetupScreen::Update,
    SetupScreen::UninstallConfirm,
    SetupScreen::PuttingBack,
    SetupScreen::Uninstalled,
];

/// The film: each screen and how long it shows. `true`: a new window opens (its intro plays).
const FILM: [(SetupScreen, u64, bool); 6] = [
    (SetupScreen::Welcome, 3000, true),
    (SetupScreen::Installing, 2200, false),
    (SetupScreen::Finished, 2600, false),
    (SetupScreen::UninstallConfirm, 2200, true),
    (SetupScreen::PuttingBack, 2600, false),
    (SetupScreen::Uninstalled, 2600, false),
];

thread_local! {
    /// Slint's clock, in ms: moved on by hand.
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

/// Moves the clock on in frame steps, running timers, change handlers and animations.
fn tick(ms: u64) {
    let mut left = ms;
    loop {
        let step = left.min(FRAME_MS);
        CLOCK.with(|c| c.set(c.get() + step));
        slint::platform::update_timers_and_animations();
        left -= step;
        if left == 0 {
            break;
        }
    }
}

/// How long after a screen shows its still is taken: mid-stream for the moving screens, so
/// the sheet shows the show; settled for the rest.
fn still_at(screen: SetupScreen) -> u64 {
    match screen {
        SetupScreen::Installing | SetupScreen::PuttingBack => 1_100,
        SetupScreen::Finished | SetupScreen::Uninstalled => 650,
        _ => 3_000,
    }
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

const LICENCE: &str = "Nookery \u{00A9} 2026 Matt Kynaston.\n\n\
Third-party notices\n\n\
Nookery is built with these open-source parts, each under its own licence:\n\n\
Slint (GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0), windows-sys (MIT OR Apache-2.0), \
serde (MIT OR Apache-2.0), and the other crates listed in THIRD-PARTY-NOTICES.txt, with \
their full texts.";

/// A frame, as packed RGB.
#[derive(Clone, PartialEq)]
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

/// Whether the window wants drawing again `ms` after it was last drawn.
fn draws_again(window: &MinimalSoftwareWindow, ms: u64) -> bool {
    // A real draw first: drawing is what records what the frame depends on.
    render(window);
    tick(ms);
    window.draw_if_needed(|_| {})
}

fn set_scale(window: &MinimalSoftwareWindow, scale: f32) {
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(PhysicalSize::new(
        (WIDTH * scale) as u32,
        (HEIGHT * scale) as u32,
    ));
}

fn set_dark(ui: &SetupWindow, dark: bool) {
    ui.global::<Shell>()
        .set_scheme_override(if dark { 2 } else { 1 });
}

#[test]
fn every_setup_screen_fits_moves_and_settles() {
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

    // Motion off: every screen is its final frame at once, and stays so.
    set_scale(&window, 1.0);
    set_dark(&ui, true);
    ui.set_motion(false);
    for screen in [
        SetupScreen::Welcome,
        SetupScreen::Installing,
        SetupScreen::Finished,
        SetupScreen::PuttingBack,
    ] {
        show(&ui, screen);
        ui.invoke_replay_intro();
        tick(1);
        let first = render(&window);
        tick(3_000);
        assert!(
            first == render(&window),
            "{screen:?}: with motion off the first frame is the last"
        );
    }
    ui.set_motion(true);

    // Settled, a screen draws nothing; a moving one draws on only while the window is active.
    for (screen, active, moves) in [
        (SetupScreen::Welcome, false, false),
        (SetupScreen::Finished, false, false),
        (SetupScreen::Installing, true, true),
        (SetupScreen::Installing, false, false),
    ] {
        ui.set_active(active);
        show(&ui, screen);
        tick(6_000);
        assert_eq!(
            draws_again(&window, 200),
            moves,
            "{screen:?}, active {active}: draws again"
        );
    }
    ui.set_active(true);

    let mut misfits = Vec::new();
    let mut checked = 0;
    for (look, name) in LOOKS {
        ui.set_look(look);
        // Two rows for the sheet: dark, then light.
        let mut rows: Vec<Vec<Frame>> = Vec::new();
        for dark in [true, false] {
            set_dark(&ui, dark);
            let mut row = Vec::new();
            for scale in [1.0_f32, 1.5] {
                set_scale(&window, scale);
                for (screen, file) in SCREENS {
                    show(&ui, screen);
                    tick(still_at(screen));
                    assert_eq!(ui.get_dark(), dark, "{name} {file}: the theme follows");
                    let (w, h) = (ui.get_need_width(), ui.get_need_height());
                    if w > WIDTH || h > HEIGHT {
                        misfits.push(format!(
                            "{name} {} {file} at {}%: needs {w}x{h}",
                            if dark { "dark" } else { "light" },
                            scale * 100.0
                        ));
                    }
                    assert!(
                        !ui.get_page().heading.is_empty(),
                        "{name} {file}: every screen has a heading"
                    );
                    checked += 1;
                    let Some(dir) = &shots else { continue };
                    let frame = render(&window);
                    let theme = if dark { "dark" } else { "light" };
                    let percent = (scale * 100.0) as u32;
                    write_png(
                        &dir.join(format!("{name}-{theme}-{percent}-{file}.png")),
                        &frame,
                    );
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
                &dir.join(format!("installer-{name}.png")),
                &contact_sheet(&rows),
            );
            set_dark(&ui, true);
            set_scale(&window, 1.5);
            let cost = film(&ui, &window).1;
            eprintln!(
                "{name}: frame cost at 150%, full redraw: {:.1} ms average, {:.1} ms worst",
                cost.iter().sum::<f64>() / cost.len() as f64,
                cost.iter().cloned().fold(0.0, f64::max)
            );
            set_scale(&window, 1.0);
            let (frames, _) = film(&ui, &window);
            // Every tenth frame as a PNG too: GIF viewers differ, and the GIF's 256 colours band.
            let stills = dir.join(format!("film-{name}"));
            std::fs::create_dir_all(&stills).expect("the film's folder");
            for (i, f) in frames.iter().enumerate().step_by(10) {
                write_png(&stills.join(format!("{i:03}.png")), f);
            }
            write_gif(&dir.join(format!("installer-{name}.gif")), &frames);
        }
    }
    assert_eq!(checked, LOOKS.len() * 2 * 2 * SCREENS.len());
    assert!(misfits.is_empty(), "screens that don't fit: {misfits:#?}");
}

/// The dark flow, frame by frame: the frames, and each one's render time in ms.
fn film(ui: &SetupWindow, window: &MinimalSoftwareWindow) -> (Vec<Frame>, Vec<f64>) {
    let mut frames = Vec::new();
    let mut cost = Vec::new();
    for (screen, ms, opens) in FILM {
        show(ui, screen);
        if opens {
            ui.invoke_replay_intro();
        }
        for f in 0..ms / FRAME_MS {
            if screen == SetupScreen::Installing {
                let p = (f * FRAME_MS) as f32 / 1_700.0;
                ui.set_progress(p.min(1.0));
                ui.set_step(
                    if p < 0.45 {
                        "Copying Nookery\u{2026}"
                    } else if p < 0.9 {
                        "Adding it to Start\u{2026}"
                    } else {
                        "Done"
                    }
                    .into(),
                );
            }
            tick(FRAME_MS);
            let start = Instant::now();
            frames.push(render(window));
            cost.push(start.elapsed().as_secs_f64() * 1_000.0);
        }
    }
    (frames, cost)
}

/// The frames in rows, with a gutter round each.
fn contact_sheet(rows: &[Vec<Frame>]) -> Frame {
    const GUTTER: usize = 32;
    const BACKDROP: [u8; 3] = [0x3A, 0x3F, 0x4A];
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

// ---- the films: each frame stores only the box that changed --------------------------------------

fn changed_box(a: &Frame, b: &Frame) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..a.height {
        let row = y * a.width * 3;
        for x in 0..a.width {
            let i = row + x * 3;
            if a.rgb[i..i + 3] != b.rgb[i..i + 3] {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    (x0 != usize::MAX).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

fn write_gif(path: &Path, frames: &[Frame]) {
    let (w, h) = (frames[0].width, frames[0].height);
    let file = std::fs::File::create(path).expect("the GIF file");
    let mut gif = gif::Encoder::new(file, w as u16, h as u16, &[]).expect("a GIF encoder");
    gif.set_repeat(gif::Repeat::Infinite).expect("it loops");
    let delay = (FRAME_MS / 10) as u16;
    let mut pending: Option<gif::Frame> = None;
    for (i, f) in frames.iter().enumerate() {
        let changed = if i == 0 {
            Some((0, 0, w, h))
        } else {
            changed_box(&frames[i - 1], f)
        };
        let Some((x, y, bw, bh)) = changed else {
            if let Some(p) = pending.as_mut() {
                p.delay += delay;
            }
            continue;
        };
        if let Some(p) = pending.take() {
            gif.write_frame(&p).expect("a GIF frame");
        }
        let mut part = Vec::with_capacity(bw * bh * 3);
        for row in y..y + bh {
            let at = (row * w + x) * 3;
            part.extend_from_slice(&f.rgb[at..at + bw * 3]);
        }
        let mut frame = gif::Frame::from_rgb_speed(bw as u16, bh as u16, &part, 10);
        frame.left = x as u16;
        frame.top = y as u16;
        frame.delay = delay;
        frame.dispose = gif::DisposalMethod::Keep;
        pending = Some(frame);
    }
    if let Some(p) = pending {
        gif.write_frame(&p).expect("the last GIF frame");
    }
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
