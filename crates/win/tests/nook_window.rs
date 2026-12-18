//! The nook window, driven by synthetic messages. Every window here is created hidden and
//! unattached (never on the desktop layer, never shown), so nothing appears on screen and
//! Explorer's windows are left alone. The pointer is set through the test hook, never moved.
//!
//! Development builds only: these tests drive the window through its test hooks.
#![cfg(debug_assertions)]

use nookery_core::appearance::AccentMode;
use nookery_core::items::ItemInfo;
use nookery_core::model::{
    Gradient, IconSize, Look, Nook, NookKind, NookTint, Placement, Rect, SortOrder,
};
use nookery_core::placements::{MIN_HEIGHT, MIN_WIDTH};
use nookery_core::snapping::{self, Edges};
use nookery_core::view::{NookView, Notice, TITLE_HEIGHT, ViewItem};
use nookery_win::desktop_layer;
use nookery_win::displays::{self, to_px};
use nookery_win::nook_window::{self, FrameClock, NookHost, NookWindow};
use nookery_win::render::IconPixels;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWCP_ROUND, DWMWCP_ROUNDSMALL};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HTBOTTOM, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTNOWHERE, HTRIGHT, HTTOP, HTTOPLEFT,
    HWND_BOTTOM, HWND_TOP, SWP_NOZORDER, SendMessageW, WINDOWPOS, WM_DPICHANGED, WM_ENTERSIZEMOVE,
    WM_EXITSIZEMOVE, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_MOVING, WM_NCHITTEST, WM_RBUTTONUP, WM_SIZING, WM_TIMER,
    WM_WINDOWPOSCHANGING, WMSZ_BOTTOM, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP,
};

// ---- a host that records what the window asks of it ------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Commit(String, Rect),
    Toggle(String),
    Open(Vec<String>),
    HideShared,
    Menu(String, (i32, i32)),
    ItemMenu(String, Vec<String>, (i32, i32), bool),
    Hover(String, String),
    NoticeAnswered(String, Option<usize>),
    Recycle(String, Vec<String>),
    RenameItem(String, String, String),
    RenameNook(String, String),
}

struct Recorder {
    calls: Vec<Call>,
    others: Vec<Rect>,
    area: Rect,
}

impl NookHost for Recorder {
    fn others(&self, _id: &str) -> Vec<Rect> {
        self.others.clone()
    }
    fn work_area(&self, _r: Rect) -> Rect {
        self.area
    }
    fn commit(&mut self, id: &str, r: Rect) {
        self.calls.push(Call::Commit(id.into(), r));
    }
    fn toggle_rolled_up(&mut self, id: &str) {
        self.calls.push(Call::Toggle(id.into()));
    }
    fn open(&mut self, paths: &[String]) {
        self.calls.push(Call::Open(paths.to_vec()));
    }
    fn hide_shared_now(&mut self) {
        self.calls.push(Call::HideShared);
    }
    fn nook_menu(&mut self, id: &str, at_px: POINT) {
        self.calls.push(Call::Menu(id.into(), (at_px.x, at_px.y)));
    }
    fn item_menu(&mut self, id: &str, paths: &[String], at_px: POINT, extended: bool) {
        self.calls.push(Call::ItemMenu(
            id.into(),
            paths.to_vec(),
            (at_px.x, at_px.y),
            extended,
        ));
    }
    fn hover_item(&mut self, id: &str, path: &str) {
        self.calls.push(Call::Hover(id.into(), path.into()));
    }
    fn notice_answered(&mut self, id: &str, button: Option<usize>) {
        self.calls.push(Call::NoticeAnswered(id.into(), button));
    }
    fn recycle(&mut self, id: &str, paths: &[String]) {
        self.calls.push(Call::Recycle(id.into(), paths.to_vec()));
    }
    fn rename_item(&mut self, id: &str, path: &str, label: &str) {
        self.calls
            .push(Call::RenameItem(id.into(), path.into(), label.into()));
    }
    fn rename_nook(&mut self, id: &str, title: &str) {
        self.calls.push(Call::RenameNook(id.into(), title.into()));
    }
    fn icon(&self, _path: &str, px: u32) -> Option<Arc<IconPixels>> {
        Some(Arc::new(IconPixels {
            width: px,
            height: px,
            pixels: vec![0x80; (px * px * 4) as usize],
        }))
    }
}

fn recorder() -> Rc<RefCell<Recorder>> {
    Rc::new(RefCell::new(Recorder {
        calls: Vec::new(),
        // A nook to the right of the test nook, within snapping reach of its right edge.
        others: vec![r(412.0, 100.0, 200.0, 300.0)],
        area: r(0.0, 0.0, 1600.0, 900.0),
    }))
}

// ---- fixtures --------------------------------------------------------------------------------

fn r(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn path(i: usize) -> String {
    format!("C:\\Users\\Test\\Desktop\\Item {i}.txt")
}

fn nook(n: usize, rolled_up: bool) -> Nook {
    Nook {
        id: "nook-1".into(),
        title: "Projects".into(),
        kind: NookKind::Group,
        folder_path: None,
        items: (0..n).map(path).collect(),
        placement: Placement {
            display_id: "DISPLAY1".into(),
            display_bounds: r(0.0, 0.0, 1600.0, 900.0),
            rect: START,
        },
        rolled_up,
        tint: NookTint::Blue,
        icon_size: IconSize::Medium,
        sort: SortOrder::Manual,
        collects: None,
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

fn items(n: usize, showing: bool) -> Vec<ViewItem> {
    (0..n)
        .map(|i| ViewItem {
            info: ItemInfo {
                path: path(i),
                name: format!("Item {i}"),
                is_directory: false,
                modified: SystemTime::UNIX_EPOCH,
            },
            still_on_desktop: showing && i == 0,
        })
        .collect()
}

const START: Rect = Rect {
    x: 100.0,
    y: 100.0,
    width: 300.0,
    height: 300.0,
};

/// Test executables have no manifest: run this thread Per-Monitor v2, as nookery.exe runs.
fn per_monitor_v2() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

struct Fixture {
    window: NookWindow,
    host: Rc<RefCell<Recorder>>,
    scale: f64,
}

fn window_with(n: usize, rolled_up: bool, showing: bool) -> Fixture {
    window_at(n, rolled_up, showing, None)
}

/// With `scale` layout units per pixel in place of the system's.
fn window_at(n: usize, rolled_up: bool, showing: bool, scale: Option<f64>) -> Fixture {
    per_monitor_v2();
    let host = recorder();
    let dyn_host: Rc<RefCell<dyn NookHost>> = host.clone();
    let (nook, items) = (nook(n, rolled_up), items(n, showing));
    let window = match scale {
        Some(scale) => {
            NookWindow::create_unattached_at_scale(&nook, items, START, false, dyn_host, scale)
        }
        None => NookWindow::create_unattached(&nook, items, START, false, dyn_host),
    }
    .expect("window");
    Fixture {
        window,
        host,
        scale: scale.unwrap_or_else(displays::system_scale),
    }
}

/// A system scale that is neither the real one nor the monitor's, so a mix-up of layout units
/// and the window's DIPs shows.
fn odd_scale() -> f64 {
    per_monitor_v2();
    let monitor = f64::from(displays::monitor_dpi(to_px(
        START,
        displays::system_scale(),
    ))) / 96.0;
    [1.25, 1.75, 2.25]
        .into_iter()
        .find(|&s| s != monitor && s != displays::system_scale())
        .expect("a scale")
}

/// Handles this thread's waiting messages for `d`; how many there were.
fn pump(d: Duration) -> usize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };
    let until = Instant::now() + d;
    let mut count = 0;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while Instant::now() < until {
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            count += 1;
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    count
}

fn window() -> Fixture {
    window_with(6, false, false)
}

impl Fixture {
    fn hwnd(&self) -> HWND {
        self.window.hwnd()
    }

    fn send(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
        unsafe { SendMessageW(self.hwnd(), msg, wparam, lparam) }
    }

    fn window_rect(&self) -> RECT {
        self.window.probe().window
    }

    /// The DPI scale the window draws at.
    fn dpi_scale(&self) -> f64 {
        f64::from(self.window.probe().dpi) / 96.0
    }

    /// A point given in the window's own DIPs, as screen pixels.
    fn screen(&self, x: f64, y: f64) -> POINT {
        let w = self.window_rect();
        let s = self.dpi_scale();
        POINT {
            x: w.left + (x * s).round() as i32,
            y: w.top + (y * s).round() as i32,
        }
    }

    /// A point in the window's own DIPs, as a mouse message's client-pixel `lParam`.
    fn client(&self, x: f64, y: f64) -> LPARAM {
        let s = self.dpi_scale();
        lparam((x * s).round() as i32, (y * s).round() as i32)
    }

    fn hit(&self, x: f64, y: f64) -> u32 {
        let p = self.screen(x, y);
        self.send(WM_NCHITTEST, 0, lparam(p.x, p.y)) as u32
    }

    fn calls(&self) -> Vec<Call> {
        self.host.borrow().calls.clone()
    }

    fn pointer(&self, p: POINT) {
        self.window.set_pointer_for_tests(Some(p));
    }

    fn layout_rect(&self) -> Rect {
        displays::from_px(self.window_rect(), self.scale)
    }

    /// Plays frames until no window animates (2 s at most).
    fn finish_animations(&self) {
        let until = Instant::now() + Duration::from_secs(2);
        while nook_window::animating() && Instant::now() < until {
            nook_window::wait_for_frame();
            nook_window::tick_animations();
        }
        assert!(!nook_window::animating(), "the animation never finished");
    }
}

fn ltrb(r: RECT) -> (i32, i32, i32, i32) {
    (r.left, r.top, r.right, r.bottom)
}

fn lparam(x: i32, y: i32) -> LPARAM {
    ((y as u16 as u32) << 16 | x as u16 as u32) as i32 as LPARAM
}

fn px(v: f64, s: f64) -> i32 {
    (v * s).round() as i32
}

fn first_item_centre() -> (f64, f64) {
    // The first cell: frame 1 + list padding 4, title 34 + 1 + 4; well inside a medium cell.
    (1.0 + 4.0 + 20.0, 1.0 + TITLE_HEIGHT + 4.0 + 20.0)
}

// ---- the desktop layer ---------------------------------------------------------------------------

#[test]
fn keep_at_bottom_turns_any_z_order_change_into_bottom() {
    let mut pos = WINDOWPOS {
        hwndInsertAfter: HWND_TOP,
        flags: 0,
        ..unsafe { std::mem::zeroed() }
    };
    desktop_layer::keep_at_bottom(&mut pos);
    assert_eq!(pos.hwndInsertAfter, HWND_BOTTOM);

    let mut untouched = WINDOWPOS {
        hwndInsertAfter: HWND_TOP,
        flags: SWP_NOZORDER,
        ..unsafe { std::mem::zeroed() }
    };
    desktop_layer::keep_at_bottom(&mut untouched);
    assert_eq!(untouched.hwndInsertAfter, HWND_TOP);
}

#[test]
fn the_window_keeps_itself_at_the_bottom() {
    let f = window();
    let mut pos = WINDOWPOS {
        hwnd: f.hwnd(),
        hwndInsertAfter: HWND_TOP,
        flags: 0,
        ..unsafe { std::mem::zeroed() }
    };
    f.send(
        WM_WINDOWPOSCHANGING,
        0,
        &mut pos as *mut WINDOWPOS as LPARAM,
    );
    assert_eq!(pos.hwndInsertAfter, HWND_BOTTOM);

    pos.hwndInsertAfter = HWND_TOP;
    pos.flags = SWP_NOZORDER;
    f.send(
        WM_WINDOWPOSCHANGING,
        0,
        &mut pos as *mut WINDOWPOS as LPARAM,
    );
    assert_eq!(pos.hwndInsertAfter, HWND_TOP);
}

// ---- placing ---------------------------------------------------------------------------------------

#[test]
fn a_new_window_sits_where_the_layout_says_and_is_drawn_without_a_timer() {
    let f = window();
    assert_eq!(ltrb(f.window_rect()), ltrb(to_px(START, f.scale)));
    let p = f.window.probe();
    assert!(p.draws >= 1);
    let (w, h, dpi) = p.drawn.expect("drawn");
    assert_eq!(
        (w as i32, dpi),
        (f.window_rect().right - f.window_rect().left, p.dpi)
    );
    assert!(h as i32 >= f.window_rect().bottom - f.window_rect().top);
    assert!(!p.animating && !p.peek_timer && !p.tip_timer);
}

#[test]
fn an_idle_nook_holds_no_surface_and_still_redraws() {
    let mut f = window();
    let p = f.window.probe();
    assert!(p.surface.is_none(), "an idle nook keeps no surface");
    let first = p.drawn.expect("drawn");

    // A redraw makes a surface of the same size again, draws, and lets it go.
    f.window.redraw();
    let p2 = f.window.probe();
    assert!(p2.draws > p.draws);
    assert_eq!(p2.drawn, Some(first));
    assert!(p2.surface.is_none());

    // While it animates it keeps one; once the animation ends it lets it go.
    f.window.update(&nook(6, true), items(6, false));
    f.window.animate_roll();
    nook_window::wait_for_frame();
    nook_window::tick_animations();
    assert!(f.window.probe().surface.is_some(), "kept while animating");
    f.finish_animations();
    let p3 = f.window.probe();
    assert!(!p3.animating && p3.surface.is_none());
    assert!(p3.drawn.is_some_and(|(w, h, _)| w > 0 && h > 0));
}

#[test]
fn changing_the_look_colour_or_transparency_redraws_once_and_lets_the_surface_go() {
    let mut f = window();
    let base = nook(6, false);
    let changes = [
        Nook {
            look: Look::Neon,
            ..base.clone()
        },
        Nook {
            look: Look::Neon,
            gradient: Some(Gradient::Cyber),
            ..base.clone()
        },
        Nook {
            look: Look::Neon,
            gradient: Some(Gradient::Cyber),
            transparency: 45,
            ..base.clone()
        },
        Nook {
            tint: NookTint::Rose,
            ..base.clone()
        },
    ];
    for changed in changes {
        let before = f.window.probe().draws;
        f.window.update(&changed, items(6, false));
        let p = f.window.probe();
        assert_eq!(p.draws, before + 1, "{changed:?}");
        assert!(p.surface.is_none(), "an idle nook keeps no surface");
        assert!(p.drawn.is_some());
    }
}

#[test]
fn changing_to_or_from_glass_applies_the_accent_mode_again() {
    let mut f = window();
    let p = f.window.probe();
    assert_eq!(p.accent, AccentMode::Acrylic);
    let applied = p.glass_applied;

    // Between looks that blur alike with the same corners, nothing is applied again.
    f.window.update(
        &Nook {
            look: Look::Minimal,
            ..nook(6, false)
        },
        items(6, false),
    );
    assert_eq!(f.window.probe().glass_applied, applied);
    f.window.update(&nook(6, false), items(6, false));
    assert_eq!(f.window.probe().glass_applied, applied);

    f.window.update(
        &Nook {
            look: Look::Glass,
            ..nook(6, false)
        },
        items(6, false),
    );
    let p = f.window.probe();
    assert_eq!(p.accent, AccentMode::Blur);
    assert_eq!(p.glass_applied, applied + 1);

    // A colour change keeps the look's mode.
    f.window.update(
        &Nook {
            look: Look::Glass,
            gradient: Some(Gradient::Ember),
            ..nook(6, false)
        },
        items(6, false),
    );
    assert_eq!(f.window.probe().glass_applied, applied + 1);

    f.window.update(&nook(6, false), items(6, false));
    let p = f.window.probe();
    assert_eq!(p.accent, AccentMode::Acrylic);
    assert_eq!(p.glass_applied, applied + 2);

    // Explorer restarting applies it again.
    f.window.reattach();
    assert_eq!(f.window.probe().glass_applied, applied + 3);
}

#[test]
fn neons_sharp_corners_take_dwms_small_corner() {
    let mut f = window();
    assert_eq!(f.window.probe().corner, DWMWCP_ROUND);
    let applied = f.window.probe().glass_applied;
    f.window.update(
        &Nook {
            look: Look::Neon,
            ..nook(6, false)
        },
        items(6, false),
    );
    let p = f.window.probe();
    assert_eq!(
        (p.corner, p.accent),
        (DWMWCP_ROUNDSMALL, AccentMode::Acrylic)
    );
    assert_eq!(p.glass_applied, applied + 1);
    f.window.update(&nook(6, false), items(6, false));
    let p = f.window.probe();
    assert_eq!((p.corner, p.glass_applied), (DWMWCP_ROUND, applied + 2));
}

#[test]
fn reattaching_applies_the_glass_again_with_the_looks_mode() {
    let mut f = window();
    f.window.update(
        &Nook {
            look: Look::Glass,
            ..nook(6, false)
        },
        items(6, false),
    );
    let before = f.window.probe();
    f.window.reattach();
    let after = f.window.probe();
    assert_eq!(after.glass_applied, before.glass_applied + 1);
    assert_eq!(
        (after.accent, after.corner),
        (AccentMode::Blur, DWMWCP_ROUND)
    );
}

#[test]
fn a_glass_nook_is_made_with_the_plain_blur() {
    per_monitor_v2();
    let host: Rc<RefCell<dyn NookHost>> = recorder();
    let n = Nook {
        look: Look::Glass,
        ..nook(2, false)
    };
    let w = NookWindow::create_unattached(&n, items(2, false), START, false, host).unwrap();
    assert_eq!(w.probe().accent, AccentMode::Blur);
}

#[test]
fn a_zero_size_place_keeps_the_window_at_its_minimum_and_drawn() {
    let mut f = window();
    f.window.place(r(50.0, 60.0, 0.0, 0.0));
    let got = f.layout_rect();
    assert!((got.width - MIN_WIDTH).abs() <= 1.0, "{got:?}");
    assert!((got.height - MIN_HEIGHT).abs() <= 1.0, "{got:?}");
    let p = f.window.probe();
    assert!(p.drawn.is_some_and(|(w, h, _)| w > 0 && h > 0));

    f.window.place(r(f64::NAN, f64::INFINITY, f64::NAN, -5.0));
    let p = f.window.probe();
    assert!(p.drawn.is_some_and(|(w, h, _)| w > 0 && h > 0));
}

#[test]
fn a_place_on_no_monitor_still_draws() {
    let mut f = window();
    f.window.place(r(-40_000.0, -40_000.0, 300.0, 300.0));
    assert!(
        f.window
            .probe()
            .drawn
            .is_some_and(|(w, h, _)| w > 0 && h > 0)
    );
}

// ---- hit testing -----------------------------------------------------------------------------------

#[test]
fn nc_hit_test_gives_the_caption_the_edges_and_the_client() {
    nc_hit_test(window_with(6, false, true));
}

#[test]
fn nc_hit_test_works_in_the_window_dips_whatever_the_scales() {
    let f = window_at(6, false, true, Some(odd_scale()));
    assert_eq!(ltrb(f.window_rect()), ltrb(to_px(START, f.scale)));
    nc_hit_test(f);
}

fn nc_hit_test(f: Fixture) {
    let (w, h) = (
        START.width * f.scale / f.dpi_scale(),
        START.height * f.scale / f.dpi_scale(),
    );

    assert_eq!(f.hit(60.0, 20.0), HTCAPTION);
    assert_eq!(f.hit(2.0, 100.0), HTLEFT);
    assert_eq!(f.hit(w - 2.0, 100.0), HTRIGHT);
    assert_eq!(f.hit(100.0, 2.0), HTTOP);
    assert_eq!(f.hit(100.0, h - 2.0), HTBOTTOM);
    assert_eq!(f.hit(2.0, 2.0), HTTOPLEFT);
    assert_eq!(f.hit(w - 2.0, h - 2.0), HTBOTTOMRIGHT);
    // The chevron, an item, empty space and the banner are the window's own.
    assert_eq!(f.hit(w - 1.0 - 8.0 - 11.0, 18.0), HTCLIENT);
    let (ix, iy) = first_item_centre();
    assert_eq!(f.hit(ix, iy), HTCLIENT);
    assert_eq!(f.hit(w / 2.0, h - 20.0), HTCLIENT);
    // Outside.
    let outside = f.screen(-20.0, -20.0);
    assert_eq!(
        f.send(WM_NCHITTEST, 0, lparam(outside.x, outside.y)) as u32,
        HTNOWHERE
    );
}

#[test]
fn a_rolled_up_nook_only_resizes_left_and_right() {
    let f = window_with(6, true, false);
    let w = START.width * f.scale / f.dpi_scale();
    assert_eq!(f.hit(100.0, 2.0), HTCAPTION);
    assert_eq!(f.hit(100.0, TITLE_HEIGHT - 2.0), HTCAPTION);
    assert_eq!(f.hit(2.0, 2.0), HTLEFT);
    assert_eq!(f.hit(w - 2.0, 20.0), HTRIGHT);
    let rect = f.window_rect();
    assert_eq!(rect.bottom - rect.top, px(TITLE_HEIGHT, f.dpi_scale()));
}

// ---- moving and sizing -----------------------------------------------------------------------------

/// Starts a drag with the pointer at `from` (screen pixels).
fn begin_drag(f: &Fixture, from: POINT) -> Rect {
    f.pointer(from);
    f.send(WM_ENTERSIZEMOVE, 0, 0);
    f.layout_rect()
}

fn layout_point(p: POINT, scale: f64) -> (f64, f64) {
    (f64::from(p.x) / scale, f64::from(p.y) / scale)
}

#[test]
fn moving_snaps_from_where_the_drag_started() {
    moving_snaps(window());
}

#[test]
fn moving_snaps_in_layout_units_whatever_the_scales() {
    moving_snaps(window_at(6, false, false, Some(odd_scale())));
}

fn moving_snaps(f: Fixture) {
    let host = f.host.borrow();
    let (others, area) = (host.others.clone(), host.area);
    drop(host);
    let from = f.screen(60.0, 15.0);
    let start = begin_drag(&f, from);

    // Each step: the pointer moved; Windows proposes the last rectangle plus a step, which
    // the window ignores in favour of the start plus how far the pointer has gone.
    for (dx, dy) in [(3, 0), (5, 1), (40, 7), (-200, -60)] {
        let now = POINT {
            x: from.x + dx,
            y: from.y + dy,
        };
        f.pointer(now);
        let mut proposed = f.window_rect();
        proposed.left += 1;
        proposed.right += 1;
        f.send(WM_MOVING, 0, &mut proposed as *mut RECT as LPARAM);

        let (a, b) = (layout_point(from, f.scale), layout_point(now, f.scale));
        let expected = snapping::follow(start, b.0 - a.0, b.1 - a.1, Edges::NONE, &others, area);
        assert_eq!(
            ltrb(proposed),
            ltrb(to_px(expected, f.scale)),
            "step ({dx}, {dy})"
        );
    }
    f.send(WM_EXITSIZEMOVE, 0, 0);
}

#[test]
fn each_sizing_edge_snaps_from_where_the_drag_started() {
    sizing_snaps(None);
}

#[test]
fn sizing_snaps_in_layout_units_whatever_the_scales() {
    sizing_snaps(Some(odd_scale()));
}

fn sizing_snaps(scale: Option<f64>) {
    let edges = [
        (WMSZ_LEFT, Edges::LEFT),
        (WMSZ_RIGHT, Edges::RIGHT),
        (WMSZ_TOP, Edges::TOP),
        (4, Edges::TOP | Edges::LEFT),
        (5, Edges::TOP | Edges::RIGHT),
        (WMSZ_BOTTOM, Edges::BOTTOM),
        (7, Edges::BOTTOM | Edges::LEFT),
        (WMSZ_BOTTOMRIGHT, Edges::BOTTOM | Edges::RIGHT),
    ];
    for (wmsz, e) in edges {
        let f = window_at(6, false, false, scale);
        let (others, area) = (f.host.borrow().others.clone(), f.host.borrow().area);
        let from = f.screen(5.0, 5.0);
        let start = begin_drag(&f, from);
        let now = POINT {
            x: from.x + 9,
            y: from.y - 7,
        };
        f.pointer(now);
        let mut proposed = f.window_rect();
        f.send(
            WM_SIZING,
            wmsz as WPARAM,
            &mut proposed as *mut RECT as LPARAM,
        );

        let (a, b) = (layout_point(from, f.scale), layout_point(now, f.scale));
        let expected = snapping::follow(start, b.0 - a.0, b.1 - a.1, e, &others, area);
        assert_eq!(
            ltrb(proposed),
            ltrb(to_px(expected, f.scale)),
            "edge {wmsz}"
        );
        f.send(WM_EXITSIZEMOVE, 0, 0);
    }
}

#[test]
fn a_rolled_up_nook_keeps_its_top_and_height_while_sized() {
    let f = window_with(6, true, false);
    let from = f.screen(5.0, 5.0);
    let start_px = f.window_rect();
    begin_drag(&f, from);
    f.pointer(POINT {
        x: from.x + 30,
        y: from.y + 50,
    });

    let mut proposed = f.window_rect();
    f.send(
        WM_SIZING,
        WMSZ_BOTTOMRIGHT as WPARAM,
        &mut proposed as *mut RECT as LPARAM,
    );
    assert_eq!(
        (proposed.top, proposed.bottom),
        (start_px.top, start_px.bottom)
    );
    assert!(proposed.right > start_px.right);

    // Only the top or bottom: nothing changes.
    let mut proposed = f.window_rect();
    proposed.top -= 40;
    f.send(
        WM_SIZING,
        WMSZ_TOP as WPARAM,
        &mut proposed as *mut RECT as LPARAM,
    );
    assert_eq!(ltrb(proposed), ltrb(start_px));
}

/// A drag of `dx` pixels to the right, played as Windows would: a step, the move, the end.
/// Returns the commit.
fn drag_right(f: &Fixture, dx: i32) -> Rect {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let from = f.screen(60.0, 15.0);
    begin_drag(f, from);
    f.pointer(POINT {
        x: from.x + dx,
        y: from.y,
    });
    let mut proposed = f.window_rect();
    f.send(WM_MOVING, 0, &mut proposed as *mut RECT as LPARAM);
    unsafe {
        SetWindowPos(
            f.hwnd(),
            std::ptr::null_mut(),
            proposed.left,
            proposed.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    f.send(WM_EXITSIZEMOVE, 0, 0);
    let calls = f.calls();
    let Some(Call::Commit(id, rect)) = calls.last() else {
        panic!("no commit: {calls:?}");
    };
    assert_eq!(id, "nook-1");
    *rect
}

#[test]
fn exit_size_move_commits_and_a_rolled_up_nook_keeps_its_open_height() {
    let f = window_with(6, true, false);
    let rect = drag_right(&f, 30);
    assert!((rect.height - START.height).abs() < 1.0, "{rect:?}");
    assert!((rect.width - START.width).abs() < 1.0, "{rect:?}");
    assert!(
        (rect.x - (START.x + 30.0 / f.scale)).abs() < 1.0,
        "{rect:?}"
    );
}

#[test]
fn a_commit_is_in_layout_units_whatever_the_scales() {
    let f = window_at(6, false, false, Some(odd_scale()));
    let rect = drag_right(&f, 30);
    assert!(
        (rect.x - (START.x + 30.0 / f.scale)).abs() < 1.0,
        "{rect:?}"
    );
    assert!((rect.width - START.width).abs() < 1.0, "{rect:?}");
    assert!((rect.height - START.height).abs() < 1.0, "{rect:?}");
}

#[test]
fn a_press_on_the_title_that_moves_nothing_commits_nothing() {
    let f = window();
    begin_drag(&f, f.screen(60.0, 15.0));
    f.send(WM_EXITSIZEMOVE, 0, 0);
    assert!(f.calls().is_empty());
}

#[test]
fn a_move_mid_animation_commits_the_open_height() {
    let mut f = window_with(6, true, false);
    // Opening: part way up when the drag starts.
    f.window.update(&nook(6, false), items(6, false));
    f.window.animate_roll();
    nook_window::wait_for_frame();
    nook_window::tick_animations();
    let p = f.window.probe();
    assert!(p.animating);
    let rect = drag_right(&f, 30);
    assert!((rect.height - START.height).abs() < 1.0, "{rect:?}");
}

// ---- DPI -------------------------------------------------------------------------------------------

fn other_dpi(dpi: u32) -> u32 {
    if dpi == 144 { 96 } else { 144 }
}

#[test]
fn dpi_changed_remakes_the_surface_and_takes_the_suggested_rectangle() {
    let f = window();
    let new = other_dpi(f.window.probe().dpi);
    let mut suggested = RECT {
        left: 120,
        top: 130,
        right: 120 + 420,
        bottom: 130 + 390,
    };
    f.send(
        WM_DPICHANGED,
        (new | new << 16) as WPARAM,
        &mut suggested as *mut RECT as LPARAM,
    );
    let p = f.window.probe();
    assert_eq!(p.dpi, new);
    assert_eq!(p.drawn.map(|s| (s.0, s.2)), Some((420, new)));
    assert!(p.surface.is_none(), "an idle nook holds no surface");
    assert_eq!(ltrb(f.window_rect()), ltrb(suggested));
}

#[test]
fn a_dpi_change_mid_animation_ends_at_the_new_title_height() {
    let mut f = window();
    f.window.update(&nook(6, true), items(6, false));
    f.window.animate_roll();
    assert!(nook_window::animating());
    nook_window::wait_for_frame();
    nook_window::tick_animations();

    let new = other_dpi(f.window.probe().dpi);
    let w = f.window_rect();
    let mut suggested = RECT {
        left: w.left,
        top: w.top,
        right: w.left + 400,
        bottom: w.top + 200,
    };
    f.send(
        WM_DPICHANGED,
        (new | new << 16) as WPARAM,
        &mut suggested as *mut RECT as LPARAM,
    );
    f.finish_animations();
    let rect = f.window_rect();
    assert_eq!(
        rect.bottom - rect.top,
        px(TITLE_HEIGHT, f64::from(new) / 96.0)
    );
    // A zero suggestion is held at the minimum and still drawn.
    let mut zero = RECT {
        left: 10,
        top: 10,
        right: 10,
        bottom: 10,
    };
    let other = other_dpi(new);
    f.send(
        WM_DPICHANGED,
        (other | other << 16) as WPARAM,
        &mut zero as *mut RECT as LPARAM,
    );
    assert_eq!(f.window.probe().dpi, other);
    let held = f.window_rect();
    assert!(held.right - held.left > 0 && held.bottom - held.top > 0);
    assert!(
        f.window
            .probe()
            .drawn
            .is_some_and(|(w, h, _)| w > 0 && h > 0)
    );
}

// ---- the roll animation and peek --------------------------------------------------------------------

#[test]
fn starting_an_animation_wakes_the_message_loop() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_NULL};
    let mut f = window();
    let mut msg = MSG::default();
    // Clear what's queued, so only what the animation posts is left.
    while unsafe { PeekMessageW(&mut msg, f.hwnd(), 0, 0, PM_REMOVE) } != 0 {}
    f.window.update(&nook(6, true), items(6, false));
    f.window.animate_roll();
    // A loop blocked in GetMessageW (the roll came in a sent message) gets a posted message,
    // so the first frame isn't held until the next input.
    let woken = unsafe { PeekMessageW(&mut msg, f.hwnd(), WM_NULL, WM_NULL, PM_REMOVE) } != 0;
    assert!(woken, "a WM_NULL was posted");
    f.finish_animations();
}

#[test]
fn the_roll_animation_ends_at_the_exact_height_and_stops() {
    let mut f = window();
    let open = f.window_rect();
    f.window.update(&nook(6, true), items(6, false));
    f.window.animate_roll();
    assert!(f.window.probe().animating);
    f.finish_animations();

    let rect = f.window_rect();
    assert_eq!(rect.bottom - rect.top, px(TITLE_HEIGHT, f.dpi_scale()));
    let p = f.window.probe();
    assert!(!p.animating && !p.peek_timer);
    assert_eq!(p.height, TITLE_HEIGHT);

    f.window.update(&nook(6, false), items(6, false));
    f.window.animate_roll();
    f.finish_animations();
    assert_eq!(ltrb(f.window_rect()), ltrb(open));
}

#[test]
fn frames_are_paced_by_the_compositor_without_a_gpu_driver() {
    let clock = nook_window::frame_clock();
    assert_ne!(clock, FrameClock::Sleep);
    let started = Instant::now();
    for _ in 0..5 {
        nook_window::wait_for_frame();
    }
    // Five frames at 30 Hz or faster, and not instantly: it waited for the display (at
    // most 500 Hz).
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(5 * 34 + 50), "{elapsed:?}");
    match no_vsync() {
        Some(why) if std::env::var("NOOKERY_REQUIRE_VSYNC").is_ok_and(|v| v == "1") => {
            panic!("NOOKERY_REQUIRE_VSYNC=1, but {why}")
        }
        Some(why) => eprintln!("Not checking that frames wait for the display: {why}."),
        None => assert!(elapsed >= Duration::from_millis(5 * 2), "{elapsed:?}"),
    }
    assert!(gpu_drivers().is_empty(), "{:?}", gpu_drivers());
}

/// Why the display isn't refreshing now, if it isn't: the session is locked (or on another
/// desktop), or DWM's frame count and vertical blank stand still for 100 ms.
fn no_vsync() -> Option<String> {
    use windows_sys::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop,
    };
    let desk = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desk.is_null() {
        return Some("the session is locked or on another desktop".into());
    }
    unsafe { CloseDesktop(desk) };
    let timing = || {
        let mut t: DWM_TIMING_INFO = unsafe { std::mem::zeroed() };
        t.cbSize = size_of::<DWM_TIMING_INFO>() as u32;
        let ok = unsafe { DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut t) } >= 0;
        ok.then_some((t.cFrame, t.qpcVBlank))
    };
    let before = timing();
    std::thread::sleep(Duration::from_millis(100));
    let after = timing();
    match (before, after) {
        (Some(b), Some(a)) if a.0 != b.0 && a.1 != b.1 => None,
        (Some(_), Some(_)) => Some("DWM's frames and vertical blank stood still for 100 ms".into()),
        _ => Some("DWM gave no composition timing".into()),
    }
}

fn gpu_drivers() -> Vec<String> {
    use windows_sys::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const DRIVERS: [&str; 8] = [
        "nvwgf2umx",
        "nvldumdx",
        "amdxx64",
        "atidxx64",
        "aticfx64",
        "igd10iumd64",
        "igd12umd64",
        "igdumdim64",
    ];
    let mut modules = vec![std::ptr::null_mut(); 1024];
    let mut needed = 0u32;
    let process = unsafe { GetCurrentProcess() };
    unsafe {
        EnumProcessModules(
            process,
            modules.as_mut_ptr(),
            (modules.len() * size_of::<usize>()) as u32,
            &mut needed,
        )
    };
    modules.truncate(needed as usize / size_of::<usize>());
    modules
        .iter()
        .map(|&m| {
            let mut name = [0u16; 260];
            let n = unsafe { GetModuleBaseNameW(process, m, name.as_mut_ptr(), 260) };
            String::from_utf16_lossy(&name[..n as usize]).to_lowercase()
        })
        .filter(|n| DRIVERS.iter().any(|d| n.starts_with(d)))
        .collect()
}

#[test]
fn hovering_a_rolled_up_nook_arms_the_peek_timer_and_it_peeks() {
    let f = window_with(6, true, false);
    assert!(!f.window.probe().peek_timer);
    let inside = f.screen(60.0, 15.0);
    f.pointer(inside);
    f.send(WM_MOUSEMOVE, 0, f.client(60.0, 15.0));
    assert!(f.window.probe().peek_timer);

    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    let p = f.window.probe();
    assert!(p.peeking && p.animating && !p.peek_timer);
    f.finish_animations();
    let rect = f.window_rect();
    assert_eq!(
        rect.bottom - rect.top,
        to_px(START, f.scale).bottom - to_px(START, f.scale).top
    );
}

// ---- clicks, keys and the wheel ----------------------------------------------------------------------

#[test]
fn the_chevron_toggles_the_roll_and_the_banner_button_hides_shared_items() {
    let f = window_with(6, false, true);
    let w = START.width * f.scale / f.dpi_scale();
    let h = START.height * f.scale / f.dpi_scale();
    f.send(WM_LBUTTONDOWN, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    f.send(WM_LBUTTONUP, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    // The "Hide them" button: bottom right, inside the banner's padding.
    let button = f.client(w - 1.0 - 10.0 - 30.0, h - 1.0 - 6.0 - 8.0);
    f.send(WM_LBUTTONDOWN, 0, button);
    assert_eq!(f.calls(), vec![Call::Toggle("nook-1".into())]);
    f.send(WM_LBUTTONUP, 0, button);
    assert_eq!(
        f.calls(),
        vec![Call::Toggle("nook-1".into()), Call::HideShared]
    );
}

/// Presses the left button on the title at (`x`, `y`) in the window's DIPs, as Windows sends
/// it there: a non-client press on the caption, in screen pixels.
fn press_title(f: &Fixture, x: f64, y: f64, double: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN};
    let p = f.screen(x, y);
    let msg = if double {
        WM_NCLBUTTONDBLCLK
    } else {
        WM_NCLBUTTONDOWN
    };
    f.send(msg, HTCAPTION as WPARAM, lparam(p.x, p.y));
}

const MK_LBUTTON: WPARAM = 0x0001;

#[test]
fn a_click_anywhere_on_the_title_toggles_the_roll_on_the_release() {
    for rolled_up in [false, true] {
        let f = window_with(6, rolled_up, false);
        press_title(&f, 60.0, 15.0, false);
        assert!(f.calls().is_empty(), "on the release, not the press");
        f.send(WM_LBUTTONUP, 0, f.client(61.0, 16.0));
        assert_eq!(f.calls(), vec![Call::Toggle("nook-1".into())]);
    }
}

#[test]
fn dragging_the_title_past_the_drag_distance_moves_without_toggling() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXDRAG};
    let f = window();
    press_title(&f, 60.0, 15.0, false);
    let s = f.dpi_scale();
    let (x, y) = ((60.0 * s).round() as i32, (15.0 * s).round() as i32);
    let cx = unsafe { GetSystemMetrics(SM_CXDRAG) };
    // Within the drag distance: still a click.
    f.send(WM_MOUSEMOVE, MK_LBUTTON, lparam(x + cx - 1, y));
    // Past it: a move (the system's loop only runs while the button is really down).
    f.send(WM_MOUSEMOVE, MK_LBUTTON, lparam(x + cx + 10, y));
    f.send(WM_LBUTTONUP, 0, lparam(x, y));
    assert!(f.calls().is_empty(), "{:?}", f.calls());
}

#[test]
fn a_double_click_on_the_title_toggles_once() {
    let f = window();
    press_title(&f, 60.0, 15.0, false);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    press_title(&f, 60.0, 15.0, true);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    assert_eq!(f.calls(), vec![Call::Toggle("nook-1".into())]);
    // The next click is a click again.
    press_title(&f, 60.0, 15.0, false);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    assert_eq!(
        f.calls(),
        vec![Call::Toggle("nook-1".into()), Call::Toggle("nook-1".into())]
    );
}

#[test]
fn a_title_press_that_loses_the_mouse_does_not_toggle() {
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_CAPTURECHANGED;
    let f = window();
    press_title(&f, 60.0, 15.0, false);
    f.send(WM_CAPTURECHANGED, 0, 0);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    assert!(f.calls().is_empty(), "{:?}", f.calls());
}

#[test]
fn a_double_click_on_an_item_opens_it_and_enter_opens_the_selection() {
    let f = window();
    let (x, y) = first_item_centre();
    f.send(WM_LBUTTONDOWN, 0, f.client(x, y));
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    assert_eq!(f.window.probe().selected, vec![0]);
    f.send(WM_LBUTTONDBLCLK, 0, f.client(x, y));
    f.send(WM_KEYDOWN, 0x27, 0); // Right
    assert_eq!(f.window.probe().selected, vec![1]);
    f.send(WM_KEYDOWN, 0x0D, 0); // Enter
    assert_eq!(
        f.calls(),
        vec![Call::Open(vec![path(0)]), Call::Open(vec![path(1)])]
    );
}

#[test]
fn dragging_on_empty_space_selects_with_a_box_and_a_click_there_clears() {
    let f = window_with(2, false, false);
    let h = START.height * f.scale / f.dpi_scale();
    let (x, y) = first_item_centre();
    f.send(WM_LBUTTONDOWN, 0, f.client(200.0, h - 30.0));
    // Within the drag distance, nothing yet.
    f.send(WM_MOUSEMOVE, MK_LBUTTON, f.client(199.5, h - 30.0));
    assert!(f.window.probe().selected.is_empty());
    f.send(WM_MOUSEMOVE, MK_LBUTTON, f.client(x, y));
    assert_eq!(f.window.probe().selected, vec![0, 1]);
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    assert_eq!(f.window.probe().selected, vec![0, 1]);
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    // Enter opens both, as a double-click on one of them would.
    f.send(WM_KEYDOWN, 0x0D, 0);
    assert_eq!(f.calls(), vec![Call::Open(vec![path(0), path(1)])]);
    // A plain click on empty space clears.
    f.send(WM_LBUTTONDOWN, 0, f.client(200.0, h - 30.0));
    f.send(WM_LBUTTONUP, 0, f.client(200.0, h - 30.0));
    assert!(f.window.probe().selected.is_empty());
}

#[test]
fn a_right_click_on_the_title_or_empty_space_opens_the_nook_menu() {
    let f = window_with(2, false, false);
    let h = START.height * f.scale / f.dpi_scale();
    f.send(WM_RBUTTONUP, 0, f.client(100.0, h - 30.0));
    let at = f.screen(100.0, h - 30.0);
    assert_eq!(f.calls(), vec![Call::Menu("nook-1".into(), (at.x, at.y))]);
}

// ---- item menus and hover ----------------------------------------------------------------------------

const VK_SHIFT: u8 = 0x10;
const VK_APPS: WPARAM = 0x5D;
const VK_F10: WPARAM = 0x79;
const VK_HOME: WPARAM = 0x24;
const VK_RIGHT: WPARAM = 0x27;
const MK_SHIFT: WPARAM = 0x0004;

/// Runs `f` with `keys` held down, as this thread's `GetKeyState` sees them.
fn holding<R>(keys: &[u8], f: impl FnOnce() -> R) -> R {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState};
    let mut before = [0u8; 256];
    unsafe { GetKeyboardState(before.as_mut_ptr()) };
    let mut held = before;
    for &k in keys {
        held[k as usize] |= 0x80;
    }
    unsafe { SetKeyboardState(held.as_ptr()) };
    let r = f();
    unsafe { SetKeyboardState(before.as_ptr()) };
    r
}

/// The view the window shows, rebuilt here to find where its items are (in its DIPs).
fn view_of(f: &Fixture, n: usize) -> NookView {
    let w = f.window_rect();
    let s = f.dpi_scale();
    NookView::new(
        &nook(n, false),
        items(n, false),
        false,
        f64::from(w.right - w.left) / s,
        f64::from(w.bottom - w.top) / s,
    )
}

fn item_menus(f: &Fixture) -> Vec<(Vec<String>, (i32, i32), bool)> {
    f.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::ItemMenu(_, paths, at, extended) => Some((paths, at, extended)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_right_click_on_an_unselected_item_selects_it_alone_and_asks_for_its_menu() {
    let f = window();
    f.send(WM_KEYDOWN, VK_HOME, 0);
    f.send(WM_KEYDOWN, VK_RIGHT, 0);
    assert_eq!(f.window.probe().selected, vec![1]);

    let (x, y) = first_item_centre();
    f.send(WM_RBUTTONUP, 0, f.client(x, y));

    assert_eq!(f.window.probe().selected, vec![0]);
    let at = f.screen(x, y);
    assert_eq!(item_menus(&f), vec![(vec![path(0)], (at.x, at.y), false)]);
    assert!(f.window.probe().menu_open);
}

#[test]
fn a_right_click_on_one_of_several_selected_items_keeps_them_all_and_shift_extends() {
    let mut f = window();
    f.send(WM_KEYDOWN, VK_HOME, 0);
    holding(&[VK_SHIFT], || f.send(WM_KEYDOWN, VK_RIGHT, 0));
    assert_eq!(f.window.probe().selected, vec![0, 1]);

    let (x, y) = first_item_centre();
    f.send(WM_RBUTTONUP, MK_SHIFT, f.client(x, y));

    assert_eq!(f.window.probe().selected, vec![0, 1]);
    let at = f.screen(x, y);
    assert_eq!(
        item_menus(&f),
        vec![(vec![path(0), path(1)], (at.x, at.y), true)]
    );
    f.window.menu_closed();
    assert!(!f.window.probe().menu_open);
}

#[test]
fn the_menu_key_and_shift_f10_open_the_menu_at_the_focused_items_centre() {
    let mut f = window();
    f.send(WM_KEYDOWN, VK_HOME, 0);
    f.send(WM_KEYDOWN, VK_RIGHT, 0);
    f.send(WM_KEYDOWN, VK_APPS, 0);

    let r = view_of(&f, 6).item_rect(1);
    let at = f.screen(r.x + r.width / 2.0, r.y + r.height / 2.0);
    assert_eq!(item_menus(&f), vec![(vec![path(1)], (at.x, at.y), false)]);

    f.window.menu_closed();
    holding(&[VK_SHIFT], || {
        f.send(
            windows_sys::Win32::UI::WindowsAndMessaging::WM_SYSKEYDOWN,
            VK_F10,
            0,
        )
    });
    assert_eq!(item_menus(&f).len(), 2);
}

#[test]
fn a_peek_stays_open_from_an_item_right_click_until_the_menu_closes() {
    use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
    let mut f = window_with(6, true, false);
    f.pointer(f.screen(60.0, 15.0));
    f.send(WM_MOUSEMOVE, 0, f.client(60.0, 15.0));
    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    f.finish_animations();
    assert!(f.window.probe().peeking);

    let (x, y) = first_item_centre();
    f.send(WM_RBUTTONUP, 0, f.client(x, y));
    assert_eq!(item_menus(&f).len(), 1);
    // The pointer leaves while the menu is open (its loop takes the pointer).
    f.pointer(POINT {
        x: -30000,
        y: -30000,
    });
    f.send(WM_MOUSELEAVE, 0, 0);
    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    assert!(f.window.probe().peeking, "open while the menu is");

    f.window.menu_closed();
    assert!(f.window.probe().peek_timer);
    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    assert!(!f.window.probe().peeking, "closes once the menu has");
}

#[test]
fn the_hover_timer_runs_only_while_the_pointer_rests_on_an_item_and_fires_once() {
    let mut f = window();
    f.window.set_warm_hover(true);
    let (x, y) = first_item_centre();
    let hovers = |f: &Fixture| {
        f.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Hover(..)))
            .count()
    };
    assert!(!f.window.probe().hover_timer);

    f.pointer(f.screen(x, y));
    f.send(WM_MOUSEMOVE, 0, f.client(x, y));
    assert!(f.window.probe().hover_timer);
    f.send(WM_TIMER, nook_window::HOVER_TIMER, 0);
    assert_eq!(f.calls(), vec![Call::Hover("nook-1".into(), path(0))]);
    assert!(!f.window.probe().hover_timer);

    // Still on the same item: no second warm-up, and a stray tick does nothing.
    f.send(WM_MOUSEMOVE, 0, f.client(x + 2.0, y));
    assert!(!f.window.probe().hover_timer);
    f.send(WM_TIMER, nook_window::HOVER_TIMER, 0);
    assert_eq!(hovers(&f), 1);

    // Off the items: no timer.
    let h = START.height * f.scale / f.dpi_scale();
    f.send(WM_MOUSEMOVE, 0, f.client(100.0, h - 30.0));
    assert!(!f.window.probe().hover_timer);

    // Back on an item: a new resting spot.
    f.send(WM_MOUSEMOVE, 0, f.client(x, y));
    assert!(f.window.probe().hover_timer);

    // Never while a menu is open.
    f.send(WM_RBUTTONUP, 0, f.client(x, y));
    assert!(!f.window.probe().hover_timer);
    f.send(WM_MOUSEMOVE, 0, f.client(100.0, h - 30.0));
    f.send(WM_MOUSEMOVE, 0, f.client(x, y));
    assert!(!f.window.probe().hover_timer);
    f.send(WM_TIMER, nook_window::HOVER_TIMER, 0);
    assert_eq!(hovers(&f), 1);

    f.window.menu_closed();
    f.send(WM_MOUSEMOVE, 0, f.client(x + 1.0, y));
    assert!(f.window.probe().hover_timer);
}

#[test]
fn the_wheel_scrolls_within_range() {
    let f = window_with(40, false, false);
    let notch_down = ((-120i32 as u16 as u32) << 16) as WPARAM;
    f.send(WM_MOUSEWHEEL, notch_down, 0);
    let one = f.window.probe().scroll;
    assert!(one > 0.0);
    for _ in 0..200 {
        f.send(WM_MOUSEWHEEL, notch_down, 0);
    }
    let max = f.window.probe().scroll;
    assert!(max > one);
    f.send(WM_MOUSEWHEEL, ((120u32) << 16) as WPARAM, 0);
    assert!((f.window.probe().scroll - (max - one)).abs() < 1e-6);
}

#[test]
fn without_warm_hover_the_hover_timer_never_runs() {
    let mut f = window();
    let (x, y) = first_item_centre();
    f.pointer(f.screen(x, y));
    f.send(WM_MOUSEMOVE, 0, f.client(x, y));
    assert!(
        !f.window.probe().hover_timer,
        "off by default (group nooks)"
    );

    f.window.set_warm_hover(true);
    assert!(f.window.probe().hover_timer, "resting on an item already");
    f.window.set_warm_hover(false);
    assert!(!f.window.probe().hover_timer);
    f.send(WM_TIMER, nook_window::HOVER_TIMER, 0);
    assert!(f.calls().is_empty());
}

/// A host that holds its window and tells it the menu closed from inside `icon`, while the
/// window is busy drawing, as a host mustn't but might.
struct Closer {
    window: RefCell<Option<NookWindow>>,
    close_in_icon: std::cell::Cell<bool>,
}

impl NookHost for Closer {
    fn others(&self, _id: &str) -> Vec<Rect> {
        Vec::new()
    }
    fn work_area(&self, _r: Rect) -> Rect {
        r(0.0, 0.0, 1600.0, 900.0)
    }
    fn commit(&mut self, _id: &str, _r: Rect) {}
    fn toggle_rolled_up(&mut self, _id: &str) {}
    fn open(&mut self, _paths: &[String]) {}
    fn hide_shared_now(&mut self) {}
    fn nook_menu(&mut self, _id: &str, _at: POINT) {}
    fn item_menu(&mut self, _id: &str, _paths: &[String], _at: POINT, _extended: bool) {}
    fn hover_item(&mut self, _id: &str, _path: &str) {}
    fn notice_answered(&mut self, _id: &str, _button: Option<usize>) {}
    fn recycle(&mut self, _id: &str, _paths: &[String]) {}
    fn rename_item(&mut self, _id: &str, _path: &str, _label: &str) {}
    fn rename_nook(&mut self, _id: &str, _title: &str) {}
    fn icon(&self, _path: &str, px: u32) -> Option<Arc<IconPixels>> {
        if self.close_in_icon.replace(false)
            && let Ok(mut w) = self.window.try_borrow_mut()
            && let Some(w) = w.as_mut()
        {
            w.menu_closed();
        }
        Some(Arc::new(IconPixels {
            width: px,
            height: px,
            pixels: vec![0x80; (px * px * 4) as usize],
        }))
    }
}

#[test]
fn a_menu_closed_while_the_window_is_busy_is_applied_once_it_is_free() {
    per_monitor_v2();
    let closer = Rc::new(RefCell::new(Closer {
        window: RefCell::new(None),
        close_in_icon: std::cell::Cell::new(false),
    }));
    let host: Rc<RefCell<dyn NookHost>> = closer.clone();
    let w = NookWindow::create_unattached(&nook(6, false), items(6, false), START, false, host)
        .expect("window");
    let hwnd = w.hwnd();
    let s = f64::from(w.probe().dpi) / 96.0;
    *closer.borrow().window.borrow_mut() = Some(w);
    let probe = || closer.borrow().window.borrow().as_ref().unwrap().probe();
    let client = |x: f64, y: f64| lparam((x * s).round() as i32, (y * s).round() as i32);

    let (x, y) = first_item_centre();
    unsafe { SendMessageW(hwnd, WM_RBUTTONUP, 0, client(x, y)) };
    assert!(probe().menu_open);

    // The next draw (a redraw from the host) tells the window, busy drawing, its menu closed.
    closer.borrow().close_in_icon.set(true);
    unsafe { SendMessageW(hwnd, WM_MOUSEMOVE, 0, client(100.0, 250.0)) };
    unsafe { SendMessageW(hwnd, WM_MOUSEMOVE, 0, client(x, y)) };
    assert!(!closer.borrow().close_in_icon.get(), "told while drawing");
    pump(Duration::from_millis(100));
    assert!(!probe().menu_open, "applied once free");

    let window = closer.borrow().window.borrow_mut().take();
    drop(window);
}

// ---- a busy host, re-entrancy and destruction -------------------------------------------------------

#[test]
fn effects_wait_for_a_busy_host_without_spinning() {
    let f = window_with(40, false, false);
    let w = START.width * f.scale / f.dpi_scale();
    let chevron = f.client(w - 1.0 - 8.0 - 11.0, 18.0);
    let busy = f.host.borrow_mut();
    f.send(WM_LBUTTONDOWN, 0, chevron);
    f.send(WM_LBUTTONUP, 0, chevron);
    let p = f.window.probe();
    assert_eq!(p.pending, 1);
    // The busy draw had every icon it shows: nothing waits to be drawn again.
    assert!(!p.needs_redraw);
    let draws = p.draws;
    // While it stays busy: a few retries, no draws.
    let handled = pump(Duration::from_millis(300));
    assert!(handled < 30, "{handled} messages");
    assert_eq!(f.window.probe().draws, draws);
    drop(busy);

    pump(Duration::from_millis(200));
    assert_eq!(f.calls(), vec![Call::Toggle("nook-1".into())]);
    let p = f.window.probe();
    assert!(!p.needs_redraw && p.pending == 0);
}

#[test]
fn a_draw_while_the_host_is_busy_keeps_its_icons_and_an_update_draws_once() {
    let mut f = window_with(6, false, true);
    let p = f.window.probe();
    assert!(p.icons_shown > 0, "the first draw shows icons");
    assert!(p.surface.is_none(), "idle: no surface or bitmaps");
    let (shown, draws) = (p.icons_shown, p.draws);

    // The app updates its windows while it is itself borrowed (sync_windows).
    let busy = f.host.borrow_mut();
    f.window.update(&nook(6, false), items(6, true));
    let p = f.window.probe();
    assert_eq!(p.icons_shown, shown, "the busy draw still has its icons");
    assert!(!p.needs_redraw);
    let after = p.draws;
    assert!(after > draws);
    drop(busy);

    // Nothing was left out, so nothing is drawn again once the host is free.
    pump(Duration::from_millis(200));
    assert_eq!(f.window.probe().draws, after);

    // Icons it never had (new items) are drawn once the host is free.
    let busy = f.host.borrow_mut();
    f.window.update(&nook(10, false), items(10, true));
    assert!(f.window.probe().needs_redraw);
    let after = f.window.probe().draws;
    drop(busy);
    pump(Duration::from_millis(300));
    let p = f.window.probe();
    assert!(!p.needs_redraw && p.draws > after);
    assert!(p.icons_shown > shown);
}

/// The app's side as Task 7 will have it: it owns the window and calls back into it.
struct Owner {
    window: Option<NookWindow>,
    calls: Vec<&'static str>,
    /// Messages and draws seen while the menu was up.
    during_menu: (usize, u64, u64),
}

impl NookHost for Owner {
    fn others(&self, _id: &str) -> Vec<Rect> {
        Vec::new()
    }
    fn work_area(&self, _r: Rect) -> Rect {
        r(0.0, 0.0, 1600.0, 900.0)
    }
    fn commit(&mut self, _id: &str, r: Rect) {
        self.calls.push("commit");
        self.window.as_mut().unwrap().place(r);
    }
    fn toggle_rolled_up(&mut self, _id: &str) {
        self.calls.push("toggle");
        let w = self.window.as_mut().unwrap();
        w.update(&nook(6, true), items(6, false));
        w.animate_roll();
    }
    fn open(&mut self, _paths: &[String]) {}
    fn hide_shared_now(&mut self) {}
    fn nook_menu(&mut self, _id: &str, _at: POINT) {
        self.calls.push("menu");
        // A modal menu: the window is redrawn (its host busy), then messages pump a while.
        let w = self.window.as_mut().unwrap();
        w.redraw();
        let before = w.probe().draws;
        let handled = pump(Duration::from_millis(300));
        let after = self.window.as_ref().unwrap().probe().draws;
        self.during_menu = (handled, before, after);
    }
    fn item_menu(&mut self, _id: &str, _paths: &[String], _at: POINT, _extended: bool) {}
    fn hover_item(&mut self, _id: &str, _path: &str) {}
    fn notice_answered(&mut self, _id: &str, _button: Option<usize>) {}
    fn recycle(&mut self, _id: &str, _paths: &[String]) {}
    fn rename_item(&mut self, _id: &str, _path: &str, _label: &str) {}
    fn rename_nook(&mut self, _id: &str, _title: &str) {}
    fn icon(&self, _path: &str, px: u32) -> Option<Arc<IconPixels>> {
        Some(Arc::new(IconPixels {
            width: px,
            height: px,
            pixels: vec![0x80; (px * px * 4) as usize],
        }))
    }
}

fn owned() -> (Rc<RefCell<Owner>>, HWND, f64) {
    per_monitor_v2();
    let owner = Rc::new(RefCell::new(Owner {
        window: None,
        calls: Vec::new(),
        during_menu: (0, 0, 0),
    }));
    let host: Rc<RefCell<dyn NookHost>> = owner.clone();
    let w = NookWindow::create_unattached(&nook(6, false), items(6, false), START, false, host)
        .expect("window");
    let hwnd = w.hwnd();
    let s = f64::from(w.probe().dpi) / 96.0;
    owner.borrow_mut().window = Some(w);
    (owner, hwnd, s)
}

#[test]
fn the_host_may_call_back_into_the_window_from_commit_toggle_and_the_menu() {
    let (owner, hwnd, s) = owned();
    let send = |msg: u32, wparam: WPARAM, lparam: LPARAM| unsafe {
        SendMessageW(hwnd, msg, wparam, lparam)
    };
    let client = |x: f64, y: f64| lparam((x * s).round() as i32, (y * s).round() as i32);

    // The menu, on empty space: the host redraws and runs a modal loop.
    send(WM_RBUTTONUP, 0, client(100.0, 250.0));
    let (handled, before, after) = owner.borrow().during_menu;
    assert!(handled < 30, "{handled} messages during the menu");
    assert!(
        after <= before + 1,
        "{before} -> {after} draws during the menu"
    );
    // The busy draw kept its icons, so nothing waits to be drawn once it's over.
    let p = owner.borrow().window.as_ref().unwrap().probe();
    assert!(!p.needs_redraw && p.draws >= after);

    // A move commits, and the host places the window.
    let rect = owner.borrow().window.as_ref().unwrap().probe().window;
    owner
        .borrow()
        .window
        .as_ref()
        .unwrap()
        .set_pointer_for_tests(Some(POINT {
            x: rect.left + 50,
            y: rect.top + 10,
        }));
    send(WM_ENTERSIZEMOVE, 0, 0);
    let mut proposed = rect;
    send(WM_MOVING, 0, &mut proposed as *mut RECT as LPARAM);
    send(WM_EXITSIZEMOVE, 0, 0);

    // The chevron: the host rolls the window up from inside the click.
    let w = START.width * displays::system_scale() / s;
    send(WM_LBUTTONDOWN, 0, client(w - 1.0 - 8.0 - 11.0, 18.0));
    send(WM_LBUTTONUP, 0, client(w - 1.0 - 8.0 - 11.0, 18.0));
    assert_eq!(owner.borrow().calls, vec!["menu", "commit", "toggle"]);
    assert!(owner.borrow().window.as_ref().unwrap().probe().animating);
    // Drop the window before the owner, as the app will.
    let window = owner.borrow_mut().window.take();
    drop(window);
    assert!(!nook_window::animating());
}

#[test]
fn a_window_destroyed_elsewhere_is_no_longer_alive_and_ignores_calls() {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;
    let mut f = window();
    assert!(f.window.is_alive());
    unsafe { DestroyWindow(f.hwnd()) };
    assert!(!f.window.is_alive());
    f.window.place(START);
    f.window.redraw();
    f.window.animate_roll();
    assert!(!nook_window::animating());
}

// ---- notices and Delete ----------------------------------------------------------------------------

const VK_RETURN: WPARAM = 0x0D;
const VK_ESCAPE: WPARAM = 0x1B;
const VK_DELETE: WPARAM = 0x2E;

fn delete_notice() -> Notice {
    Notice {
        title: "Delete \u{201C}Projects\u{201D}?".into(),
        body: "Its 6 items go back on your desktop.".into(),
        buttons: vec!["Delete nook".into(), "Cancel".into()],
        default: 0,
        cancel: Some(1),
        accent: Some(0),
    }
}

/// Where button `i` of `notice` is, in the window's DIPs.
fn notice_button(f: &Fixture, n: usize, notice: &Notice, i: usize) -> (f64, f64) {
    let mut v = view_of(f, n);
    v.set_notice(Some(notice.clone()));
    let b = v.notice_button_rect(i).expect("the button");
    (b.x + b.width / 2.0, b.y + b.height / 2.0)
}

fn answers(f: &Fixture) -> Vec<Option<usize>> {
    f.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::NoticeAnswered(id, button) => {
                assert_eq!(id, "nook-1");
                Some(button)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn clicking_a_button_enter_and_esc_each_answer_the_notice() {
    let mut f = window();
    let notice = delete_notice();

    f.window.show_notice(Some(notice.clone()));
    assert!(f.window.probe().notice);
    let (x, y) = notice_button(&f, 6, &notice, 1);
    f.send(WM_LBUTTONDOWN, 0, f.client(x, y));
    assert!(answers(&f).is_empty(), "on the release, not the press");
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    assert_eq!(answers(&f), [Some(1)]);
    assert!(!f.window.probe().notice, "the window took it away");

    f.window.show_notice(Some(notice.clone()));
    f.send(WM_KEYDOWN, VK_RETURN, 0);
    assert_eq!(answers(&f), [Some(1), Some(0)]);

    f.window.show_notice(Some(notice.clone()));
    f.send(WM_KEYDOWN, VK_ESCAPE, 0);
    assert_eq!(answers(&f), [Some(1), Some(0), Some(1)]);

    // With no cancel button, Esc dismisses it.
    f.window.show_notice(Some(Notice {
        buttons: vec!["OK".into()],
        cancel: None,
        ..notice.clone()
    }));
    f.send(WM_KEYDOWN, VK_ESCAPE, 0);
    assert_eq!(answers(&f), [Some(1), Some(0), Some(1), None]);

    // A press on one button and a release on the other answers nothing.
    f.window.show_notice(Some(notice.clone()));
    let (x0, y0) = notice_button(&f, 6, &notice, 0);
    f.send(WM_LBUTTONDOWN, 0, f.client(x0, y0));
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    assert_eq!(answers(&f).len(), 4);
    assert!(f.window.probe().notice);
}

#[test]
fn clicks_keys_and_the_wheel_on_the_list_do_nothing_while_a_notice_shows() {
    let mut f = window();
    f.window.show_notice(Some(delete_notice()));
    let (x, y) = first_item_centre();
    f.send(WM_LBUTTONDOWN, 0, f.client(x, y));
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    f.send(WM_LBUTTONDBLCLK, 0, f.client(x, y));
    f.send(WM_LBUTTONUP, 0, f.client(x, y));
    f.send(WM_RBUTTONUP, 0, f.client(x, y));
    f.send(WM_KEYDOWN, VK_HOME, 0);
    f.send(WM_KEYDOWN, VK_DELETE, 0);
    f.send(WM_KEYDOWN, VK_APPS, 0);
    f.send(WM_MOUSEWHEEL, (-120i16 as u16 as WPARAM) << 16, 0);
    // The chevron doesn't roll the nook, nor does a click or double-click on the title.
    let w = START.width * f.scale / f.dpi_scale();
    f.send(WM_LBUTTONDOWN, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    f.send(WM_LBUTTONUP, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    press_title(&f, 60.0, 15.0, false);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    press_title(&f, 60.0, 15.0, true);
    f.send(WM_LBUTTONUP, 0, f.client(60.0, 15.0));
    assert_eq!(f.calls(), []);
    let p = f.window.probe();
    assert!(p.selected.is_empty() && !p.menu_open && p.notice);
    assert_eq!(p.scroll, 0.0);
}

#[test]
fn the_delete_key_asks_to_recycle_the_selection() {
    let f = window();
    f.send(WM_KEYDOWN, VK_DELETE, 0);
    assert_eq!(f.calls(), [], "nothing selected");
    f.send(WM_KEYDOWN, VK_HOME, 0);
    holding(&[VK_SHIFT], || f.send(WM_KEYDOWN, VK_RIGHT, 0));
    f.send(WM_KEYDOWN, VK_DELETE, 0);
    assert_eq!(
        f.calls(),
        [Call::Recycle("nook-1".into(), vec![path(0), path(1)])]
    );
}

#[test]
fn a_rolled_up_nook_opens_while_a_notice_shows_and_rolls_back_once_it_is_answered() {
    let mut f = window_with(6, true, false);
    let open = to_px(START, f.scale);
    let (open_h, title_h) = (
        open.bottom - open.top,
        (TITLE_HEIGHT * f.dpi_scale()).round() as i32,
    );
    assert_eq!(f.window_rect().bottom - f.window_rect().top, title_h);
    // The pointer is nowhere near.
    f.pointer(POINT {
        x: -30000,
        y: -30000,
    });

    f.window.show_notice(Some(delete_notice()));
    let p = f.window.probe();
    assert!(p.peeking && p.animating && p.notice);
    f.finish_animations();
    assert_eq!(f.window_rect().bottom - f.window_rect().top, open_h);
    // It stays open while the notice shows, pointer or not.
    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    assert!(f.window.probe().peeking, "held open by the notice");

    f.send(WM_KEYDOWN, VK_ESCAPE, 0);
    assert_eq!(answers(&f), [Some(1)]);
    assert!(f.window.probe().peek_timer);
    std::thread::sleep(Duration::from_millis(400));
    f.send(WM_TIMER, nook_window::PEEK_TIMER, 0);
    assert!(!f.window.probe().peeking, "closes once answered");
    f.finish_animations();
    assert_eq!(f.window_rect().bottom - f.window_rect().top, title_h);
}

// ---- renaming in place ---------------------------------------------------------------------------

const VK_F2: WPARAM = 0x71;

fn editor(f: &Fixture) -> nook_window::EditorProbe {
    f.window.probe().editor.expect("an editor")
}

/// A rectangle in the window's DIPs, in screen pixels.
fn on_screen(f: &Fixture, r: Rect) -> (i32, i32, i32, i32) {
    let w = f.window_rect();
    let s = f.dpi_scale();
    (
        w.left + px(r.x, s),
        w.top + px(r.y, s),
        w.left + px(r.x + r.width, s),
        w.top + px(r.y + r.height, s),
    )
}

/// The window's DPI becomes `dpi`, at the same place.
fn set_dpi(f: &Fixture, dpi: u32) {
    let mut suggested = f.window_rect();
    f.send(
        WM_DPICHANGED,
        (dpi | dpi << 16) as WPARAM,
        &mut suggested as *mut RECT as LPARAM,
    );
    assert_eq!(f.window.probe().dpi, dpi);
}

/// Types `text` into the editor, replacing what it holds.
fn type_in_editor(f: &Fixture, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SetWindowTextW(editor(f).edit, wide.as_ptr()) };
}

fn key_in_editor(f: &Fixture, vk: WPARAM) {
    unsafe { SendMessageW(editor(f).edit, WM_KEYDOWN, vk, 0) };
}

fn renames(f: &Fixture) -> Vec<Call> {
    f.calls()
        .into_iter()
        .filter(|c| matches!(c, Call::RenameItem(..) | Call::RenameNook(..)))
        .collect()
}

fn renamed_item(label: &str) -> Call {
    Call::RenameItem("nook-1".into(), path(1), label.into())
}

#[test]
fn the_editor_sits_over_the_label_or_the_title_at_96_and_144_dpi_holding_it_all_selected() {
    let mut f = window();
    for dpi in [96, 144] {
        set_dpi(&f, dpi);
        f.window.start_item_rename(&path(1));
        let e = editor(&f);
        assert_eq!(
            ltrb(e.rect),
            on_screen(&f, view_of(&f, 6).label_edit_rect(1)),
            "at {dpi} DPI"
        );
        assert_eq!(
            (e.text.as_str(), e.selection, e.title),
            ("Item 1", (0, 6), false)
        );
        assert!(!e.visible, "a hidden nook's editor stays hidden");

        f.window.start_title_rename();
        let e = editor(&f);
        assert_eq!(
            ltrb(e.rect),
            on_screen(&f, view_of(&f, 6).title_edit_rect()),
            "at {dpi} DPI"
        );
        assert_eq!(
            (e.text.as_str(), e.selection, e.title),
            ("Projects", (0, 8), true)
        );
        key_in_editor(&f, VK_ESCAPE);
        pump(Duration::from_millis(50));
        assert!(f.window.probe().editor.is_none());
    }
    assert_eq!(renames(&f), [], "nothing was changed");
}

#[test]
fn enter_saves_esc_cancels_and_losing_the_focus_saves() {
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS;
    let mut f = window();

    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Plans");
    key_in_editor(&f, VK_RETURN);
    pump(Duration::from_millis(50));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), [renamed_item("Plans")]);

    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Not this");
    key_in_editor(&f, VK_ESCAPE);
    pump(Duration::from_millis(50));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f).len(), 1, "Esc cancels");

    f.window.start_title_rename();
    type_in_editor(&f, "  Work  ");
    unsafe { SendMessageW(editor(&f).edit, WM_KILLFOCUS, 0, 0) };
    pump(Duration::from_millis(50));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(
        renames(&f),
        [
            renamed_item("Plans"),
            Call::RenameNook("nook-1".into(), "Work".into())
        ]
    );

    // An unchanged label and a blank title change nothing.
    f.window.start_item_rename(&path(1));
    key_in_editor(&f, VK_RETURN);
    f.window.start_title_rename();
    type_in_editor(&f, "   ");
    key_in_editor(&f, VK_RETURN);
    pump(Duration::from_millis(50));
    assert_eq!(renames(&f).len(), 2);
}

#[test]
fn starting_a_second_editor_finishes_the_first() {
    let mut f = window();
    f.window.start_item_rename(&path(1));
    let first = editor(&f);
    type_in_editor(&f, "Plans");
    f.window.start_title_rename();
    pump(Duration::from_millis(50));
    assert_eq!(renames(&f), [renamed_item("Plans")]);
    let second = editor(&f);
    assert!(second.title && second.popup != first.popup);
    assert_eq!(
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(first.popup) },
        0,
        "the first editor is gone"
    );
    key_in_editor(&f, VK_ESCAPE);
    pump(Duration::from_millis(50));
}

#[test]
fn moving_rolling_hiding_or_a_dpi_change_closes_the_editor_and_saves() {
    let mut f = window();
    let mut saved = Vec::new();

    // Moving.
    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Moved");
    f.send(WM_ENTERSIZEMOVE, 0, 0);
    f.send(WM_EXITSIZEMOVE, 0, 0);
    pump(Duration::from_millis(50));
    saved.push(renamed_item("Moved"));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), saved);

    // Rolling, with the chevron.
    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Rolled");
    let w = START.width * f.scale / f.dpi_scale();
    f.send(WM_LBUTTONDOWN, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    f.send(WM_LBUTTONUP, 0, f.client(w - 1.0 - 8.0 - 11.0, 18.0));
    pump(Duration::from_millis(50));
    saved.push(renamed_item("Rolled"));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), saved);
    assert!(f.calls().contains(&Call::Toggle("nook-1".into())));

    // Rolling, as the app does it.
    f.window.start_title_rename();
    type_in_editor(&f, "Rolled up");
    f.window.update(&nook(6, true), items(6, false));
    f.window.animate_roll();
    pump(Duration::from_millis(50));
    saved.push(Call::RenameNook("nook-1".into(), "Rolled up".into()));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), saved);
    f.window.update(&nook(6, false), items(6, false));
    f.window.animate_roll();
    f.finish_animations();

    // Hiding.
    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Hidden");
    f.window.show(false);
    pump(Duration::from_millis(50));
    saved.push(renamed_item("Hidden"));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), saved);

    // A DPI change.
    f.window.start_item_rename(&path(1));
    type_in_editor(&f, "Sharper");
    set_dpi(&f, other_dpi(f.window.probe().dpi));
    pump(Duration::from_millis(50));
    saved.push(renamed_item("Sharper"));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(renames(&f), saved);
}

#[test]
fn f2_renames_the_focused_selected_item_and_nothing_starts_while_a_notice_shows() {
    let mut f = window();
    f.send(WM_KEYDOWN, VK_F2, 0);
    assert!(f.window.probe().editor.is_none(), "nothing selected");
    f.send(WM_KEYDOWN, VK_HOME, 0);
    f.send(WM_KEYDOWN, VK_RIGHT, 0);
    f.send(WM_KEYDOWN, VK_F2, 0);
    let e = editor(&f);
    assert_eq!(e.text, "Item 1");
    key_in_editor(&f, VK_ESCAPE);
    pump(Duration::from_millis(50));

    f.window.show_notice(Some(delete_notice()));
    f.send(WM_KEYDOWN, VK_F2, 0);
    f.window.start_item_rename(&path(1));
    f.window.start_title_rename();
    assert!(
        f.window.probe().editor.is_none(),
        "a notice is answered first"
    );

    // A notice that appears closes an editor, saving it.
    f.send(WM_KEYDOWN, VK_ESCAPE, 0);
    f.window.start_title_rename();
    type_in_editor(&f, "Asked");
    f.window.show_notice(Some(delete_notice()));
    pump(Duration::from_millis(50));
    assert!(f.window.probe().editor.is_none());
    assert_eq!(
        renames(&f),
        [Call::RenameNook("nook-1".into(), "Asked".into())]
    );
}

#[test]
fn the_editor_limits_its_text_takes_ctrl_keys_and_drops_line_breaks_from_a_name() {
    use windows_sys::Win32::UI::Controls::{EM_GETLIMITTEXT, EM_SETSEL};
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_CHAR;
    let mut f = window();
    let char_in_editor =
        |f: &Fixture, c: WPARAM| unsafe { SendMessageW(editor(f).edit, WM_CHAR, c, 0) };

    f.window.start_title_rename();
    assert_eq!(
        unsafe { SendMessageW(editor(&f).edit, EM_GETLIMITTEXT, 0, 0) },
        128
    );
    key_in_editor(&f, VK_ESCAPE);
    pump(Duration::from_millis(50));

    f.window.start_item_rename(&path(1));
    let e = editor(&f);
    assert_eq!(unsafe { SendMessageW(e.edit, EM_GETLIMITTEXT, 0, 0) }, 255);

    // Ctrl+Backspace deletes the word before the caret; nothing is typed.
    type_in_editor(&f, "Old plans  draft");
    unsafe { SendMessageW(e.edit, EM_SETSEL, 16, 16) };
    char_in_editor(&f, 0x7F);
    assert_eq!(editor(&f).text, "Old plans  ");
    char_in_editor(&f, 0x7F);
    assert_eq!(editor(&f).text, "Old ");

    // Ctrl+A selects everything; nothing is typed.
    type_in_editor(&f, "Plans");
    unsafe { SendMessageW(e.edit, EM_SETSEL, 0, 0) };
    char_in_editor(&f, 0x01);
    let e = editor(&f);
    assert_eq!((e.text.as_str(), e.selection), ("Plans", (0, 5)));

    // A pasted line break never reaches the name.
    type_in_editor(&f, "Pl\r\nans\n");
    key_in_editor(&f, VK_RETURN);
    pump(Duration::from_millis(50));
    assert_eq!(renames(&f), [renamed_item("Plans")]);
}

#[test]
fn an_editor_windows_wont_bring_forward_closes_unsaved() {
    let mut f = window();
    nook_window::set_focus_for_tests(nook_window::FocusForTests::Refuse);
    f.window.start_item_rename(&path(1));
    assert!(f.window.probe().editor.is_none(), "from the app");
    f.window.start_title_rename();
    assert!(f.window.probe().editor.is_none());
    f.send(WM_KEYDOWN, VK_HOME, 0);
    f.send(WM_KEYDOWN, VK_F2, 0);
    assert!(f.window.probe().editor.is_none(), "from F2");
    pump(Duration::from_millis(50));
    assert_eq!(renames(&f), []);

    nook_window::set_focus_for_tests(nook_window::FocusForTests::Real);
    f.window.start_title_rename();
    assert!(
        f.window.probe().editor.is_some(),
        "a hidden nook's editor stays"
    );
}
