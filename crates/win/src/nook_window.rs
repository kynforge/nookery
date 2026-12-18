//! One nook on the desktop: a plain Win32 layered popup (ported from the spike's measured
//! `window.rs`) in 0.1.4's order: glass, then the desktop layer. It draws its [`NookView`]
//! with the [`Renderer`] into a DIB and puts it on screen with `UpdateLayeredWindow`, and it
//! handles its own input: moving and resizing with snapping, roll-up and peek, selection,
//! opening, the wheel, the keyboard and tooltips. Everything it can't decide alone goes to the
//! app through [`NookHost`].
//!
//! Coordinates: the layout's rectangles are layout units (physical pixels over the **system**
//! DPI scale, see [`displays`](crate::displays)); the window draws at its own monitor's DPI,
//! and the view's DIPs are client pixels over that monitor's scale.
//!
//! Messages reach [`State::handle`] through `wndproc`, which borrows the window's state only
//! for the handling itself. What the app must do (commit a move, toggle the roll, open items,
//! the nook's menu) comes back as effects that run after the borrow ends, so the app may call
//! back into the window from them. `WM_MOVING`/`WM_SIZING` ask the host for the other nooks
//! with the state free too. A message sent while the state is busy (`UpdateLayeredWindow` sends
//! some) only gets the default handling, plus keep-at-bottom.
//!
//! `WS_EX_NOACTIVATE` is not used: the keyboard (and, later, rename) needs focus, and 0.1.4's
//! window could activate too. Keep-at-bottom stops activation from lifting it over apps.
//!
//! Animations play from [`run_message_loop`], paced by the compositor clock (see `frames`);
//! no timer runs while nothing animates. The peek timer is armed only while
//! [`Peek::deadline`] is set, the tooltip and hover timers only while the pointer rests on an
//! item.
//!
//! A click anywhere on the title rolls the nook up or opens it, as the chevron does, on the
//! button-up. The window takes the title's press itself ([`TitlePress`]): only once the
//! pointer passes the system's drag distance does it hand over to the system's move loop
//! (`SC_MOVE`), so a drag moves the nook without toggling it. The second press of a
//! double-click doesn't toggle again, so a double-click still rolls the nook once.
//!
//! A right-click on an item (or the menu key) asks the host for the item menu
//! ([`NookHost::item_menu`]), which returns at once; the window counts the menu as open, so a
//! peek stays open and no hover warm-up fires, until the host calls
//! [`NookWindow::menu_closed`].
//!
//! A [`Notice`] ([`NookWindow::show_notice`]) makes the nook modal until it is answered:
//! only its buttons, Enter, Esc and moving the nook by its title work. A rolled-up nook opens
//! to show one and stays open, as for a peek, until it is answered.
//!
//! Renaming ([`NookWindow::start_item_rename`], [`NookWindow::start_title_rename`], F2) opens
//! an editor over the label or the title (see `editor`). Enter or losing the focus saves, Esc
//! cancels; moving, rolling, hiding, scrolling, a DPI change, a notice or another editor
//! closes it and saves. A save reaches the host as [`NookHost::rename_item`] or
//! [`NookHost::rename_nook`], with the window free.
//!
//! Drag and drop (0.1.4's `OnListMouseMove`, `OnDragEnter/Over/Leave`, `OnDrop`): each window
//! is an OLE drop target ([`dragdrop::register`]), revoked when it goes. A drag over it asks
//! [`NookHost::drop_effect`]; a rolled-up nook opens while something is dragged over it. A
//! drop answers `DROPEFFECT_NONE` and reaches [`NookHost::dropped`] from a posted message,
//! after OLE's `Drop` has returned. While a notice shows, every drop is refused. Pressing an
//! item and moving past the system's drag distance drags the selection (or just that item)
//! out with [`dragdrop::drag_out`], which runs with neither the window nor the host borrowed,
//! between [`NookHost::prepare_drag_out`] and [`NookHost::finish_drag_out`]; it closes the
//! rename editor first.

mod editor;
mod frames;
mod tip;

#[cfg(debug_assertions)]
pub use editor::FocusForTests;
use editor::{Editor, Target, WM_NOOK_EDIT};

/// How rename editors on this thread treat a refused focus (development builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_focus_for_tests(mode: FocusForTests) {
    editor::FOCUS_FOR_TESTS.with(|m| m.set(mode));
}

pub use frames::{FrameClock, frame_clock, run_message_loop, wait_for_frame};

use crate::desktop_layer::{self, GLASS_TINT};
use crate::displays::{from_px, monitor_dpi, system_scale, to_px};
use crate::dragdrop::{self, DropData, DropHandler, Registration};
use crate::render::{IconPixels, Icons, Renderer, Surface};
use nookery_core::appearance::{self, AccentMode};
use nookery_core::clicks::TitlePress;
use nookery_core::drops::DropEffect;
use nookery_core::model::{Nook, Rect};
use nookery_core::placements::{MIN_HEIGHT, MIN_WIDTH};
use nookery_core::snapping::{self, Edges};
use nookery_core::view::Action;
use nookery_core::view::{
    Hit, Key, NookView, Notice, Peek, TITLE_HEIGHT, ViewItem, roll_done, roll_height,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::Once;
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE;
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_LBUTTON, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GetAncestor, GetCursorPos,
    GetSystemMetrics, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
    HTLEFT, HTNOWHERE, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOPMOST, IDC_ARROW,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SC_MOVE, SM_CXDRAG,
    SM_CYDRAG, SPI_GETWHEELSCROLLLINES, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WINDOWPOS, WM_CAPTURECHANGED,
    WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_MOVING, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCMOUSELEAVE,
    WM_NCMOUSEMOVE, WM_NCRBUTTONUP, WM_RBUTTONUP, WM_SETFOCUS, WM_SIZING, WM_SYSCOMMAND,
    WM_SYSKEYDOWN, WM_TIMER, WM_USER, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WMSZ_BOTTOM,
    WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT,
    WMSZ_TOPRIGHT, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP, WindowFromPoint,
};
use windows_sys::core::w;

/// The app's side of a nook window. Called on the UI thread. `commit`, `toggle_rolled_up`,
/// `open`, `hide_shared_now`, `nook_menu`, `item_menu`, `hover_item`, `notice_answered`,
/// `recycle`, `rename_item`, `rename_nook`, `dropped`, `prepare_drag_out` and
/// `finish_drag_out` run with the window free, so they may call back into it; `others`,
/// `work_area`, `icon`, `drop_effect` and `sandboxed` run while it is busy and must not.
pub trait NookHost {
    /// The other visible nooks, in layout units.
    fn others(&self, id: &str) -> Vec<Rect>;
    /// The work area of the monitor `r` (layout units) is on.
    fn work_area(&self, r: Rect) -> Rect;
    /// A move or resize finished: the nook's open rectangle, in layout units.
    fn commit(&mut self, id: &str, r: Rect);
    fn toggle_rolled_up(&mut self, id: &str);
    fn open(&mut self, paths: &[String]);
    fn hide_shared_now(&mut self);
    /// A right-click on the title, the banner or empty space, at a screen point.
    fn nook_menu(&mut self, id: &str, at_px: POINT);
    /// A right-click on an item, or the menu key: the menu for `paths` (the item clicked, or
    /// the focused one, first; then the rest of the selection in the nook's order) at a screen
    /// point. `extended` (Shift) asks for Explorer's extended verbs. Returns at once; the app
    /// calls [`NookWindow::menu_closed`] when the menu is over.
    fn item_menu(&mut self, id: &str, paths: &[String], at_px: POINT, extended: bool);
    /// The pointer rested on an item ([`HOVER_MS`]), once per resting spot, never while a menu
    /// is open: time to warm up its menu.
    fn hover_item(&mut self, id: &str, path: &str);
    /// The notice shown with [`NookWindow::show_notice`] was answered: the button pressed
    /// (by a click, Enter or Esc), or `None` when Esc dismissed one with no cancel button. The
    /// window has already taken the notice away.
    fn notice_answered(&mut self, id: &str, button: Option<usize>);
    /// The Delete key: send these items to the Recycle Bin.
    fn recycle(&mut self, id: &str, paths: &[String]);
    /// The rename editor over item `path` was saved with `label` (as typed: not yet checked,
    /// and different from the label it showed).
    fn rename_item(&mut self, id: &str, path: &str, label: &str);
    /// The title's rename editor was saved: `title` is trimmed and not empty.
    fn rename_nook(&mut self, id: &str, title: &str);
    /// An icon from the cache, requesting it if missing (call [`NookWindow::redraw`] when it
    /// arrives).
    fn icon(&self, path: &str, px: u32) -> Option<Arc<IconPixels>>;
    /// Something went wrong that the window got over (a failed draw, say), for the log.
    fn report(&self, _message: &str) {}
    /// What dropping `data` on the nook would do (0.1.4's `NookManager.DropEffect`); `ctrl`
    /// asks for a copy. None by default.
    fn drop_effect(&self, _id: &str, _data: &DropData, _ctrl: bool) -> DropEffect {
        DropEffect::None
    }
    /// `data` was dropped on the nook, at `index` in its items (where the pointer was, for a
    /// nook in the user's own order). Runs after OLE's `Drop` has returned.
    fn dropped(&mut self, _id: &str, _data: DropData, _index: Option<usize>, _ctrl: bool) {}
    /// A drag of `paths` out of the nook is about to start (0.1.4's `PrepareDragOut`): true
    /// when it may carry real files (`CF_HDROP`) to other apps.
    fn prepare_drag_out(&mut self, _paths: &[String]) -> bool {
        false
    }
    /// The drag out of the nook is over (`FinishDragOut`), ended as `outcome` says.
    fn finish_drag_out(&mut self, _paths: &[String], _outcome: dragdrop::DragOutcome) {}
    /// A sandbox run: a drag out that is released over the real desktop cancels itself.
    fn sandboxed(&self) -> bool {
        false
    }
}

/// The peek timer's id, for `WM_TIMER`.
pub const PEEK_TIMER: usize = 1;
/// The tooltip timer's id.
pub const TIP_TIMER: usize = 2;
/// Tries again, every 50 ms while the host stays busy, to run waiting effects and draw the
/// icons a busy draw left out. Armed only while there is such work.
pub const RETRY_TIMER: usize = 3;
const RETRY_MS: u32 = 50;
/// The hover timer's id: armed only while the pointer rests on an item.
pub const HOVER_TIMER: usize = 4;
/// How long the pointer rests on an item before [`NookHost::hover_item`]: well under the
/// 575 ms a cold menu takes, which the warm-up saves.
pub const HOVER_MS: u32 = 300;
/// Runs effects that waited for the host to be free.
const WM_NOOK_FLUSH: u32 = WM_USER + 1;
/// Redraws after a draw that couldn't ask the host for icons.
const WM_NOOK_REDRAW: u32 = WM_USER + 2;
/// Applies a `WM_DPICHANGED` that arrived while the window was busy.
const WM_NOOK_DPI: u32 = WM_USER + 3;
/// A drop waits in the state for this, so the app hears of it after OLE's `Drop` returned.
/// (`WM_USER + 4` is the editor's.)
const WM_NOOK_DROP: u32 = WM_USER + 5;

/// A mouse message's wParam flag: Shift was down.
const MK_SHIFT: WPARAM = 0x0004;
const MK_LBUTTON_DOWN: WPARAM = 0x0001;
/// `MK_CONTROL` in OLE's key state.
const MK_CONTROL_KEY: u32 = 0x0008;

const CLASS: windows_sys::core::PCWSTR = w!("Nookery.Nook");
/// WPF's `ScrollViewer` scrolls a line of 16 DIPs, `WheelScrollLines` lines a notch.
const LINE_DIPS: f64 = 16.0;

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, Weak<RefCell<State>>>> = RefCell::new(HashMap::new());
    static ANIMATING: RefCell<Vec<Weak<RefCell<State>>>> = const { RefCell::new(Vec::new()) };
    /// Made by the first nook, kept for the rest, and let go by [`release_renderer`].
    static RENDERER: RefCell<Option<Rc<Renderer>>> = const { RefCell::new(None) };
    /// DPI changes that arrived while their window was busy: (dpi, suggested rectangle).
    static DPI_LATER: RefCell<HashMap<isize, (u32, RECT)>> = RefCell::new(HashMap::new());
    /// Windows told their menu closed while they were busy: applied once they're free.
    static MENU_CLOSED_LATER: RefCell<std::collections::HashSet<isize>> =
        RefCell::new(std::collections::HashSet::new());
}

/// Development only (and sandbox measurement builds): `NOOKERY_TOPMOST=1` floats nooks above
/// windows (0.1.4's `NOOKS_TOPMOST`).
fn floating() -> bool {
    cfg!(any(debug_assertions, feature = "measure"))
        && std::env::var("NOOKERY_TOPMOST").is_ok_and(|v| v == "1")
}

fn renderer() -> io::Result<Rc<Renderer>> {
    RENDERER.with(|cell| {
        if let Some(r) = &*cell.borrow() {
            return Ok(r.clone());
        }
        let r = Rc::new(Renderer::new()?);
        *cell.borrow_mut() = Some(r.clone());
        Ok(r)
    })
}

/// Lets go of the nooks' renderer once their windows have closed, so its Direct2D factory,
/// and the WARP device inside it, are released before the process ends. A thread-local's
/// destructor doesn't run on the main thread before `ExitProcess`, and WARP's own detach,
/// with a device still alive, waits about two seconds for worker threads `ExitProcess` has
/// already ended: the copy that was asked to close would hold its files that long.
pub fn release_renderer() {
    let r = RENDERER.with(|cell| cell.borrow_mut().take());
    drop(r);
}

fn register_class() -> io::Result<()> {
    static REGISTER: Once = Once::new();
    let mut result = Ok(());
    REGISTER.call_once(|| unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            result = Err(io::Error::last_os_error());
        }
    });
    result
}

/// True while any window on this thread animates.
pub fn animating() -> bool {
    ANIMATING.with(|a| {
        let mut a = a.borrow_mut();
        a.retain(|w| w.strong_count() > 0);
        !a.is_empty()
    })
}

/// Plays one frame of every animation on this thread. [`run_message_loop`] calls this after
/// each [`wait_for_frame`]; an app with its own loop does the same while [`animating`].
pub fn tick_animations() {
    let now = Instant::now();
    #[cfg(feature = "measure")]
    crate::measure::frame_ticked(now);
    let list: Vec<Rc<RefCell<State>>> =
        ANIMATING.with(|a| a.borrow().iter().filter_map(Weak::upgrade).collect());
    per_monitor_v2(|| {
        for state in &list {
            if let Ok(mut s) = state.try_borrow_mut() {
                s.frame(now);
            }
        }
    });
    ANIMATING.with(|a| {
        a.borrow_mut().retain(|w| {
            w.upgrade()
                .is_some_and(|s| s.try_borrow().map_or(true, |s| s.anim.is_some()))
        })
    });
    #[cfg(feature = "measure")]
    crate::measure::frame_done(now, !animating());
}

/// What the window looks like inside, for tests (development builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Clone)]
pub struct Probe {
    pub dpi: u32,
    /// The surface's (width, height, dpi), if one is held: only while the nook animates or
    /// the pointer is over it.
    pub surface: Option<(u32, u32, u32)>,
    /// The (width, height, dpi) of the surface the last draw used.
    pub drawn: Option<(u32, u32, u32)>,
    /// The window's rectangle in physical pixels.
    pub window: RECT,
    /// The current height in the view's DIPs.
    pub height: f64,
    pub animating: bool,
    pub peeking: bool,
    pub peek_timer: bool,
    pub tip_timer: bool,
    pub hover_timer: bool,
    /// An item menu (or the nook's) counts as open.
    pub menu_open: bool,
    pub scroll: f64,
    pub selected: Vec<usize>,
    pub draws: u64,
    /// A draw left the icons out (the host was busy) and waits to be done again.
    pub needs_redraw: bool,
    /// How many icons the last draw showed.
    pub icons_shown: usize,
    /// Effects waiting for the host to be free.
    pub pending: usize,
    /// A notice shows.
    pub notice: bool,
    /// The rename editor, if one is open.
    pub editor: Option<EditorProbe>,
    /// Something is being dragged over the nook.
    pub drag_over: bool,
    /// The blur DWM was last given for the nook's look.
    pub accent: AccentMode,
    /// DWM's corner, as last given.
    pub corner: DWM_WINDOW_CORNER_PREFERENCE,
    /// How many times the glass was applied.
    pub glass_applied: u64,
}

/// The rename editor, for tests (development builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Clone)]
pub struct EditorProbe {
    pub popup: HWND,
    pub edit: HWND,
    /// The popup's rectangle in physical pixels.
    pub rect: RECT,
    pub text: String,
    /// The selection, as UTF-16 offsets.
    pub selection: (u32, u32),
    /// It renames the title (else an item).
    pub title: bool,
    pub visible: bool,
}

/// One nook window. Dropping it destroys the window.
pub struct NookWindow {
    state: Rc<RefCell<State>>,
    hwnd: HWND,
    /// The window as a drop target; `None` if OLE wasn't initialised on this thread.
    drops: Option<Registration>,
}

impl NookWindow {
    /// A hidden window on the desktop layer, drawn and ready to [`show`](Self::show).
    pub fn create(
        nook: &Nook,
        items: Vec<ViewItem>,
        rect: Rect,
        dark: bool,
        host: Rc<RefCell<dyn NookHost>>,
    ) -> io::Result<Self> {
        Self::make(nook, items, rect, dark, host, true, None)
    }

    /// As [`create`](Self::create), but never put on the desktop layer (not owned by
    /// Progman), for tests and tools.
    pub fn create_unattached(
        nook: &Nook,
        items: Vec<ViewItem>,
        rect: Rect,
        dark: bool,
        host: Rc<RefCell<dyn NookHost>>,
    ) -> io::Result<Self> {
        Self::make(nook, items, rect, dark, host, false, None)
    }

    /// As [`create_unattached`](Self::create_unattached), with `scale` physical pixels per
    /// layout unit in place of the system's, for tests (development builds only).
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn create_unattached_at_scale(
        nook: &Nook,
        items: Vec<ViewItem>,
        rect: Rect,
        dark: bool,
        host: Rc<RefCell<dyn NookHost>>,
        scale: f64,
    ) -> io::Result<Self> {
        Self::make(nook, items, rect, dark, host, false, Some(scale))
    }

    fn make(
        nook: &Nook,
        items: Vec<ViewItem>,
        rect: Rect,
        dark: bool,
        host: Rc<RefCell<dyn NookHost>>,
        attach: bool,
        scale: Option<f64>,
    ) -> io::Result<Self> {
        register_class()?;
        let renderer = renderer()?;
        let floating = floating();
        // The window is Per-Monitor v2 whatever the thread runs (tests have no manifest), so
        // it gets physical pixels and WM_DPICHANGED.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let scale = scale
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or_else(system_scale);
        let open = sanitize(rect);
        let px = to_px(open, scale);
        let dpi = monitor_dpi(px);
        let title: Vec<u16> = nook
            .title
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                CLASS,
                title.as_ptr(),
                WS_POPUP,
                px.left,
                px.top,
                (px.right - px.left).max(1),
                (px.bottom - px.top).max(1),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        let error = io::Error::last_os_error();
        if !previous.is_null() {
            unsafe { SetThreadDpiAwarenessContext(previous) };
        }
        if hwnd.is_null() {
            return Err(error);
        }

        // 0.1.4's order: glass, then the desktop layer.
        let style = appearance::style(nook, dark);
        let (accent, corner) = (style.accent, desktop_layer::corner_for(style.radius));
        desktop_layer::apply_glass(hwnd, dark, GLASS_TINT, accent, corner, false);
        if floating {
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
        } else if attach {
            desktop_layer::attach(hwnd);
        }

        let s = f64::from(dpi) / 96.0;
        let open_height = f64::from(px.bottom - px.top) / s;
        let peek = Peek::new(nook.rolled_up);
        let height = peek.height(open_height);
        let view = NookView::new(nook, items, dark, f64::from(px.right - px.left) / s, height);
        let state = Rc::new(RefCell::new(State {
            hwnd,
            id: nook.id.clone(),
            host: Rc::downgrade(&host),
            me: Weak::new(),
            renderer,
            surface: None,
            drawn: None,
            opacity: 255,
            icons: Icons::new(),
            pixels: HashMap::new(),
            view,
            peek,
            rolled: nook.rolled_up,
            scale,
            dpi,
            open,
            height,
            anim: None,
            attached: attach,
            floating,
            visible: false,
            over: false,
            tracking: (false, false),
            in_size_move: false,
            drag_from: open,
            pointer_from: (0.0, 0.0),
            pressed: None,
            press_at: None,
            marquee: false,
            title_press: None,
            drag: None,
            drops: VecDeque::new(),
            focused: false,
            keyboard: false,
            peek_timer: false,
            tip_timer: false,
            tip_target: None,
            tip: tip::Tip::default(),
            hover_timer: false,
            warm_hover: false,
            hover_target: None,
            hover_fired: false,
            menu_open: false,
            pending: VecDeque::new(),
            flush_posted: false,
            redraw_posted: false,
            needs_redraw: false,
            moved: false,
            retry_timer: false,
            editor: None,
            editor_serial: 0,
            #[cfg(debug_assertions)]
            pointer_for_tests: None,
            draws: 0,
            accent,
            corner,
            glass_applied: 1,
        }));
        state.borrow_mut().me = Rc::downgrade(&state);
        WINDOWS.with(|w| w.borrow_mut().insert(hwnd as isize, Rc::downgrade(&state)));
        state.borrow_mut().paint();
        let drops = match dragdrop::register(
            hwnd,
            Rc::new(Drops {
                state: Rc::downgrade(&state),
            }),
        ) {
            Ok(r) => Some(r),
            Err(e) => {
                state
                    .borrow()
                    .report(&format!("a nook couldn't take drops: {e}"));
                None
            }
        };
        Ok(NookWindow { state, hwnd, drops })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// False once the window was destroyed by something other than dropping this (the app
    /// then makes it again). A dead window ignores every call.
    pub fn is_alive(&self) -> bool {
        alive(self.hwnd)
    }

    /// A fresh nook and item list. Selection follows items by path. If the nook rolled up or
    /// down, call [`animate_roll`](Self::animate_roll) (or [`place`](Self::place)) next.
    pub fn update(&mut self, nook: &Nook, items: Vec<ViewItem>) {
        self.with(|s| {
            s.view.update(nook, items);
            let style = appearance::style(nook, s.view.dark());
            let corner = desktop_layer::corner_for(style.radius);
            if style.accent != s.accent || corner != s.corner {
                s.accent = style.accent;
                s.corner = corner;
                s.apply_glass();
            }
            s.id = nook.id.clone();
            if nook.rolled_up != s.rolled {
                s.finish_editor(true);
            } else {
                s.place_editor();
            }
            if nook.rolled_up != s.rolled {
                s.rolled = nook.rolled_up;
                s.peek.rolled(nook.rolled_up);
                s.arm_peek();
            }
            s.paint();
        });
    }

    /// Puts the window where the layout says (its open rectangle, in layout units), rolled
    /// up or not, at once. A rectangle smaller than a nook's minimum (or not finite) is held at
    /// the minimum, so the window never disappears.
    pub fn place(&mut self, rect: Rect) {
        self.with(|s| {
            s.finish_editor(true);
            s.stop_animation();
            s.open = sanitize(rect);
            s.dpi = monitor_dpi(to_px(s.open, s.scale));
            s.height = s.peek.height(s.open_height_dips());
            s.paint();
        });
    }

    /// Rolls up or down with the 170 ms animation, after the layout changed (and
    /// [`update`](Self::update) brought the new state). Any peek is over.
    pub fn animate_roll(&mut self) {
        self.with(|s| {
            s.finish_editor(true);
            s.rolled = s.view.nook().rolled_up;
            s.peek.rolled(s.rolled);
            s.arm_peek();
            let to = s.peek.height(s.open_height_dips());
            s.animate_to(to);
        });
    }

    /// Explorer restarted: belong to its new desktop.
    pub fn reattach(&mut self) {
        self.with(|s| {
            s.apply_glass();
            if s.attached && !s.floating {
                desktop_layer::attach(s.hwnd);
            }
        });
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.with(|s| {
            s.view.set_dark(dark);
            s.apply_glass();
            s.paint();
        });
    }

    pub fn show(&mut self, visible: bool) {
        self.with(|s| {
            s.visible = visible;
            if visible {
                if s.draws == 0 {
                    s.paint();
                }
                unsafe { ShowWindow(s.hwnd, SW_SHOWNOACTIVATE) };
                if s.attached && !s.floating {
                    desktop_layer::send_to_bottom(s.hwnd);
                }
            } else {
                s.finish_editor(true);
                s.tip.hide(s.hwnd);
                unsafe { ShowWindow(s.hwnd, SW_HIDE) };
            }
        });
    }

    /// Sets the whole window's opacity (0 clear, 255 as drawn), for quick-hide's fade. Only
    /// the window's alpha changes: nothing is drawn again.
    pub fn set_opacity(&mut self, opacity: u8) {
        self.with(|s| {
            if s.opacity == opacity {
                return;
            }
            s.opacity = opacity;
            if s.draws == 0 {
                return;
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: opacity,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            // No source: the window keeps its pixels, position and size.
            unsafe {
                UpdateLayeredWindow(
                    s.hwnd,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &blend,
                    ULW_ALPHA,
                )
            };
        });
    }

    /// Draws again (an icon arrived, say).
    pub fn redraw(&mut self) {
        self.with(State::paint);
    }

    /// `path`'s icon changed: forget the bitmaps made from the old one and draw again.
    pub fn icon_changed(&mut self, path: &str) {
        self.with(|s| {
            s.icons.forget(path);
            s.pixels.retain(|(p, _), _| p != path);
            s.paint();
        });
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn probe(&self) -> Probe {
        let s = self.state.borrow();
        Probe {
            dpi: s.dpi,
            surface: s.surface.as_ref().map(|x| (x.width(), x.height(), x.dpi())),
            drawn: s.drawn,
            window: window_rect(s.hwnd),
            height: s.height,
            animating: s.anim.is_some(),
            peeking: s.peek.peeking(),
            peek_timer: s.peek_timer,
            tip_timer: s.tip_timer,
            hover_timer: s.hover_timer,
            menu_open: s.menu_open,
            scroll: s.view.scroll(),
            selected: (0..s.view.items().len())
                .filter(|&i| s.view.is_selected(i))
                .collect(),
            draws: s.draws,
            needs_redraw: s.needs_redraw,
            icons_shown: s.pixels.len(),
            pending: s.pending.len(),
            notice: s.view.notice().is_some(),
            editor: s.editor.as_ref().map(|e| EditorProbe {
                popup: e.popup,
                edit: e.edit,
                rect: window_rect(e.popup),
                text: e.text(),
                selection: e.selection(),
                title: e.target == Target::Title,
                visible: unsafe { IsWindowVisible(e.popup) } != 0,
            }),
            drag_over: s.drag.is_some(),
            accent: s.accent,
            corner: s.corner,
            glass_applied: s.glass_applied,
        }
    }

    /// The window's drop target, so tests can drive its `IDropTarget` methods directly with a
    /// data object of their own (development builds only).
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn drop_target_for_tests(&self) -> Option<windows::Win32::System::Ole::IDropTarget> {
        self.drops.as_ref().map(Registration::target)
    }

    /// Opens the rename editor over item `path`'s label, scrolled into view and holding the
    /// label all selected (0.1.4's `StartItemRename`). Any open editor is finished (saved)
    /// first. Nothing happens while a notice shows, nor for an item the nook doesn't show.
    pub fn start_item_rename(&mut self, path: &str) {
        self.start_editor(Some(path));
    }

    /// Opens the rename editor over the title (0.1.4's `StartTitleRename`), as
    /// [`start_item_rename`](Self::start_item_rename) does for an item.
    pub fn start_title_rename(&mut self) {
        self.start_editor(None);
    }

    fn start_editor(&mut self, path: Option<&str>) {
        let mut started = false;
        self.with(|s| started = s.start_editor(path));
        // The focus moves with the window free, so the nook sees its own focus change. An
        // editor Windows wouldn't bring forward can't be typed in: it goes, unsaved.
        let editor = match self.state.try_borrow() {
            Ok(s) if started => s.editor.as_ref().map(|e| (e.popup, e.edit, e.serial)),
            _ => None,
        };
        {
            if let Some((popup, edit, serial)) = editor
                && !editor::focus(popup, edit)
            {
                self.with(|s| {
                    if s.editor.as_ref().is_some_and(|e| e.serial == serial) {
                        s.finish_editor(false);
                    }
                });
            }
        }
    }

    /// Shows a notice inside the nook (or, with `None`, takes it away). While it shows the
    /// nook is modal, and a rolled-up nook stays open. The answer comes back through
    /// [`NookHost::notice_answered`], with the notice already gone.
    ///
    /// A notice that appears takes the keyboard focus, so Enter and Esc answer it (only for a
    /// window on screen: a hidden one has nothing to focus).
    pub fn show_notice(&mut self, notice: Option<Notice>) {
        let showing = notice.is_some();
        self.with(|s| s.set_notice(notice));
        if showing && self.is_alive() && unsafe { IsWindowVisible(self.hwnd) } != 0 {
            unsafe {
                SetForegroundWindow(self.hwnd);
                SetFocus(self.hwnd);
            }
        }
    }

    /// The item menu asked for with [`NookHost::item_menu`] is over (its reply arrived, or the
    /// helper failed): a peek may close again and hovering warms up menus again.
    ///
    /// Called while the window is busy (from inside one of its host calls), it is noted and
    /// applied as soon as the window is free, so the menu state never sticks.
    pub fn menu_closed(&mut self) {
        if !self.is_alive() {
            return;
        }
        match self.state.try_borrow_mut() {
            Ok(mut s) => per_monitor_v2(|| s.close_menu()),
            Err(_) => close_menu_later(self.hwnd),
        }
    }

    /// Whether resting on an item warms up its menu ([`NookHost::hover_item`]): only where
    /// the menu is Explorer's (folder views). Off, the hover timer never runs. Off at first.
    pub fn set_warm_hover(&mut self, on: bool) {
        self.with(|s| {
            s.warm_hover = on;
            let target = s.hover_target;
            s.set_hover_target(target);
        });
    }

    /// Makes the window see the pointer at `p` (screen pixels) instead of where it is.
    /// Development builds only.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_pointer_for_tests(&self, p: Option<POINT>) {
        self.state.borrow_mut().pointer_for_tests = p;
    }

    /// Runs `f` on the state, unless a handler further up the stack has it (the host called
    /// back from `others`, `work_area` or `icon`, which it mustn't): then it's skipped.
    fn with(&mut self, f: impl FnOnce(&mut State)) {
        if !self.is_alive() {
            return;
        }
        let Ok(mut s) = self.state.try_borrow_mut() else {
            debug_assert!(false, "a nook window was called back while busy");
            return;
        };
        per_monitor_v2(|| f(&mut s));
    }
}

impl Drop for NookWindow {
    fn drop(&mut self) {
        // A window destroyed elsewhere is gone already (its WM_DESTROY revoked it), and its
        // handle may be reused: only a live one is revoked, while it's still there.
        let alive = alive(self.hwnd);
        if let Some(drops) = &mut self.drops
            && !alive
        {
            drops.disarm();
        }
        self.drops = None;
        forget(self.hwnd);
        if alive {
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

fn alive(hwnd: HWND) -> bool {
    WINDOWS.with(|w| w.borrow().contains_key(&(hwnd as isize)))
}

/// Drops a window from this thread's map and its animation from the list.
fn forget(hwnd: HWND) {
    let gone = WINDOWS.with(|w| w.borrow_mut().remove(&(hwnd as isize)));
    if let Some(gone) = gone {
        ANIMATING.with(|a| a.borrow_mut().retain(|w| !w.ptr_eq(&gone)));
    }
}

/// Runs `f` with this thread Per-Monitor v2, so window rectangles are physical pixels
/// whatever the thread otherwise runs (the window itself is Per-Monitor v2).
fn per_monitor_v2<R>(f: impl FnOnce() -> R) -> R {
    let previous =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let r = f();
    if !previous.is_null() {
        unsafe { SetThreadDpiAwarenessContext(previous) };
    }
    r
}

// ---- the window's state ------------------------------------------------------------------------

struct Anim {
    from: f64,
    to: f64,
    start: Instant,
}

/// What the app is asked to do, after the state's borrow ends.
enum Effect {
    Commit(Rect),
    Toggle,
    /// The title was dragged: the system's move loop takes over (while the button is down).
    Move,
    Open(Vec<String>),
    HideShared,
    Menu(POINT),
    ItemMenu {
        paths: Vec<String>,
        at: POINT,
        extended: bool,
    },
    Hover(String),
    NoticeAnswered(Option<usize>),
    Recycle(Vec<String>),
    RenameItem {
        path: String,
        label: String,
    },
    RenameNook(String),
    Dropped {
        data: DropData,
        index: Option<usize>,
        ctrl: bool,
    },
    DragOut {
        paths: Vec<String>,
        image: Option<Arc<IconPixels>>,
    },
    /// A drag out ended while the host was busy: tell it once it's free.
    FinishDragOut(Vec<String>, dragdrop::DragOutcome),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TipTarget {
    Item(usize),
    Chevron,
}

#[derive(Default)]
struct Handled {
    result: Option<LRESULT>,
    effects: Vec<Effect>,
}

impl Handled {
    fn with(result: LRESULT) -> Option<Handled> {
        Some(Handled {
            result: Some(result),
            effects: Vec::new(),
        })
    }

    fn effect(result: LRESULT, e: Effect) -> Option<Handled> {
        Some(Handled {
            result: Some(result),
            effects: vec![e],
        })
    }
}

struct State {
    hwnd: HWND,
    id: String,
    host: Weak<RefCell<dyn NookHost>>,
    me: Weak<RefCell<State>>,
    renderer: Rc<Renderer>,
    /// Held only while the nook animates or the pointer is over it (see
    /// [`State::release_if_idle`]); made again for the next draw.
    surface: Option<Surface>,
    /// The (width, height, dpi) of the surface the last draw used, for tests.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    drawn: Option<(u32, u32, u32)>,
    /// The whole window's opacity, 0 to 255: quick-hide fades every nook with it.
    opacity: u8,
    /// Bitmaps bound to `surface`'s target: dropped with it.
    icons: Icons,
    /// The pixels of the icons on show, kept across a release (they're shared with the host's
    /// cache), for a draw while the host is busy.
    pixels: HashMap<(String, u32), Arc<IconPixels>>,
    view: NookView,
    peek: Peek,
    /// The nook's rolled-up state as last seen, to tell when it changes.
    rolled: bool,
    /// Physical pixels per layout unit.
    scale: f64,
    /// The window's own DPI.
    dpi: u32,
    /// The open rectangle, in layout units.
    open: Rect,
    /// The current height, in view DIPs.
    height: f64,
    anim: Option<Anim>,
    attached: bool,
    floating: bool,
    visible: bool,
    /// The pointer is over the window.
    over: bool,
    /// `TrackMouseEvent` armed for (client, non-client) leaves.
    tracking: (bool, bool),
    in_size_move: bool,
    /// Where the current move or resize started (layout units), and the pointer then.
    drag_from: Rect,
    pointer_from: (f64, f64),
    /// What the left button went down on.
    pressed: Option<Hit>,
    /// Where (client pixels) it went down on an item or empty space, to tell a drag from a
    /// click.
    press_at: Option<(i32, i32)>,
    /// The drag-to-select box shows (the pointer went past the drag distance).
    marquee: bool,
    /// A press on the title, until its release (a click toggles the roll) or a drag.
    title_press: Option<TitlePress>,
    /// What is being dragged over the nook, from `DragEnter` until it leaves or drops.
    drag: Option<DropData>,
    /// Drops waiting for `WM_NOOK_DROP`: (data, index, ctrl).
    drops: VecDeque<(DropData, Option<usize>, bool)>,
    focused: bool,
    /// The keyboard was used since the last click: show the focus ring.
    keyboard: bool,
    peek_timer: bool,
    tip_timer: bool,
    tip_target: Option<TipTarget>,
    tip: tip::Tip,
    hover_timer: bool,
    /// Resting on an item warms up its menu (see [`NookWindow::set_warm_hover`]).
    warm_hover: bool,
    /// The item the pointer rests on, for the hover warm-up.
    hover_target: Option<usize>,
    /// The warm-up for `hover_target` has been asked for.
    hover_fired: bool,
    /// A menu (the item menu or the nook's) is open.
    menu_open: bool,
    /// Effects waiting for the host to be free.
    pending: VecDeque<Effect>,
    flush_posted: bool,
    /// A redraw message is on its way; no more are posted until a draw gets the icons.
    redraw_posted: bool,
    /// The last draw couldn't ask the host for icons: draw again once it's free.
    needs_redraw: bool,
    /// A move or resize actually moved or sized (a click on the title doesn't).
    moved: bool,
    retry_timer: bool,
    /// The rename editor, if one is open.
    editor: Option<Editor>,
    /// Counts editors, so a message from one that has gone is ignored.
    editor_serial: usize,
    #[cfg(debug_assertions)]
    pointer_for_tests: Option<POINT>,
    draws: u64,
    /// The blur DWM was last given for the nook's look.
    accent: AccentMode,
    /// DWM's corner for the look's radius.
    corner: DWM_WINDOW_CORNER_PREFERENCE,
    /// How many times the glass was applied (for tests).
    glass_applied: u64,
}

impl State {
    /// The look's blur, or the plain blur while the window is being moved or sized.
    fn apply_glass(&mut self) {
        let moving = self.in_size_move && self.moved;
        desktop_layer::apply_glass(
            self.hwnd,
            self.view.dark(),
            GLASS_TINT,
            self.accent,
            self.corner,
            moving,
        );
        self.glass_applied += 1;
    }

    fn s(&self) -> f64 {
        f64::from(self.dpi) / 96.0
    }

    fn open_px(&self) -> RECT {
        to_px(self.open, self.scale)
    }

    fn open_height_dips(&self) -> f64 {
        let r = self.open_px();
        f64::from((r.bottom - r.top).max(1)) / self.s()
    }

    /// Open and still: the window's height is the open height.
    fn shows_open(&self) -> bool {
        self.anim.is_none() && self.peek.height(f64::INFINITY) == f64::INFINITY
    }

    fn host_busy(&self) -> bool {
        self.host.upgrade().is_some_and(|h| h.try_borrow().is_err())
    }

    /// Draws again if a draw while the host was busy left icons out, now that it's free.
    fn catch_up(&mut self) {
        if self.needs_redraw && !self.host_busy() {
            self.paint();
        }
    }

    fn report(&self, message: &str) {
        if let Some(host) = self.host.upgrade()
            && let Ok(h) = host.try_borrow()
        {
            h.report(message);
        }
    }

    /// Where tests say the pointer is (development builds only).
    fn pointer_for_tests(&self) -> Option<POINT> {
        #[cfg(debug_assertions)]
        return self.pointer_for_tests;
        #[cfg(not(debug_assertions))]
        None
    }

    /// Whether the left mouse button is down now. A test that sets the pointer
    /// (`set_pointer_for_tests`) has it up: otherwise this reads the real
    /// button, which someone using the computer while the tests run may be holding.
    fn left_button_down(&self) -> bool {
        self.pointer_for_tests().is_none() && unsafe { GetKeyState(i32::from(VK_LBUTTON)) } < 0
    }

    fn cursor(&self) -> POINT {
        if let Some(p) = self.pointer_for_tests() {
            return p;
        }
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        p
    }

    /// The pointer is over this window (not over another window covering it, nor a
    /// see-through corner).
    fn pointer_over(&self) -> bool {
        let p = self.cursor();
        if self.pointer_for_tests().is_some() {
            let r = window_rect(self.hwnd);
            return p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        }
        unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) == self.hwnd }
    }

    /// A screen point in the view's DIPs.
    fn screen_to_dips(&self, x: i32, y: i32) -> (f64, f64) {
        let r = window_rect(self.hwnd);
        self.client_to_dips(x - r.left, y - r.top)
    }

    fn client_to_dips(&self, x: i32, y: i32) -> (f64, f64) {
        (f64::from(x) / self.s(), f64::from(y) / self.s())
    }

    fn client_to_screen(&self, x: i32, y: i32) -> POINT {
        let r = window_rect(self.hwnd);
        POINT {
            x: r.left + x,
            y: r.top + y,
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// Draws the view at the current height and puts it on screen. Never panics: a failed
    /// draw makes the surface again and tries once more; a failed push is reported.
    fn paint(&mut self) {
        let s = self.s();
        let r = self.open_px();
        let width = (r.right - r.left).max(1);
        let open_height = (r.bottom - r.top).max(1);
        let height = ((self.height * s).round() as i32).clamp(1, open_height);
        self.view.set_size(f64::from(width) / s, self.height);
        if let Err(e) = self.renderer.measure_banner(&mut self.view) {
            self.report(&format!("measuring a nook's banner failed: {e}"));
        }

        let host = self.host.upgrade();
        let guard = host.as_ref().and_then(|h| h.try_borrow().ok());
        let busy = host.is_some() && guard.is_none();
        // The icons this draw shows, kept for the next one: while the host is busy (it called
        // in here, or runs a modal loop) a draw uses the ones it had, so an idle nook, which
        // keeps no bitmaps, still draws its icons.
        let kept = std::mem::take(&mut self.pixels);
        let shown: RefCell<HashMap<(String, u32), Arc<IconPixels>>> = RefCell::default();
        let missed = std::cell::Cell::new(false);
        let source = |path: &str, px: u32| {
            let key = (path.to_owned(), px);
            let icon = match &guard {
                Some(g) => g.icon(path, px),
                None => kept.get(&key).cloned(),
            };
            match &icon {
                Some(icon) => {
                    shown.borrow_mut().insert(key, icon.clone());
                }
                None if busy => missed.set(true),
                None => {}
            }
            icon
        };

        let mut drawn = false;
        for _ in 0..2 {
            let fits = self.surface.as_ref().is_some_and(|x| {
                x.width() == width as u32 && x.height() == open_height as u32 && x.dpi() == self.dpi
            });
            if !fits {
                self.surface = None;
                match self
                    .renderer
                    .surface(width as u32, open_height as u32, self.dpi)
                {
                    Ok(x) => self.surface = Some(x),
                    Err(e) => {
                        drop(guard);
                        self.pixels = kept;
                        self.report(&format!("making a nook's surface failed: {e}"));
                        return;
                    }
                }
            }
            let surface = self.surface.as_mut().expect("made above");
            surface.set_focus_visible(self.focused && self.keyboard);
            match self
                .renderer
                .draw(surface, &self.view, &mut self.icons, &source)
            {
                Ok(()) => {
                    drawn = true;
                    break;
                }
                Err(_) => {
                    // The surface can't be trusted: make it and the icons again.
                    self.surface = None;
                    self.icons.clear();
                }
            }
        }
        drop(guard);
        let missed = missed.get();
        self.pixels = if drawn { shown.into_inner() } else { kept };
        if busy && missed {
            // Icons it never had wait until the host is free. One message at most, so a long
            // modal loop doesn't spin on it.
            self.needs_redraw = true;
            if !self.redraw_posted {
                self.redraw_posted = true;
                unsafe { PostMessageW(self.hwnd, WM_NOOK_REDRAW, 0, 0) };
            }
        } else if !busy {
            self.needs_redraw = false;
            self.redraw_posted = false;
        }
        if !drawn {
            self.report("drawing a nook failed twice");
            return;
        }
        self.draws += 1;
        self.drawn = self
            .surface
            .as_ref()
            .map(|x| (x.width(), x.height(), x.dpi()));
        self.push(
            POINT {
                x: r.left,
                y: r.top,
            },
            width,
            height,
        );
        self.release_if_idle();
    }

    /// Between redraws an idle nook keeps no surface: `UpdateLayeredWindow` has its pixels,
    /// so the DIB, its render target and the icon bitmaps bound to that target are dropped
    /// together and made again for the next draw. Kept while the nook animates or the
    /// pointer is over it, when redraws come often.
    fn release_if_idle(&mut self) {
        if self.anim.is_none() && !self.over && self.surface.is_some() {
            self.surface = None;
            self.icons.clear();
        }
    }

    fn push(&self, pos: POINT, width: i32, height: i32) {
        let Some(surface) = &self.surface else {
            return;
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: self.opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ok = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                std::ptr::null_mut(),
                &pos,
                &size,
                surface.hdc(),
                &src,
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if ok == 0 {
            self.report(&format!(
                "UpdateLayeredWindow failed: {}",
                io::Error::last_os_error()
            ));
        }
    }

    // ---- animation -----------------------------------------------------------------------------

    fn animate_to(&mut self, to: f64) {
        if (self.height - to).abs() < 1.0 {
            self.stop_animation();
            self.height = to;
            self.paint();
            return;
        }
        self.anim = Some(Anim {
            from: self.height,
            to,
            start: Instant::now(),
        });
        let me = self.me.clone();
        ANIMATING.with(|a| {
            let mut a = a.borrow_mut();
            if !a.iter().any(|w| w.ptr_eq(&me)) {
                a.push(me);
            }
        });
        // Wake the message loop: an animation started from a sent message (another thread's
        // or process's `SendMessage`) would otherwise wait in `GetMessageW` for the next
        // posted message before its first frame, and then jump to its end.
        unsafe {
            PostMessageW(
                self.hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_NULL,
                0,
                0,
            )
        };
    }

    fn stop_animation(&mut self) {
        self.anim = None;
    }

    /// One frame of the animation.
    fn frame(&mut self, now: Instant) {
        let Some(a) = &self.anim else {
            return;
        };
        let elapsed = now.saturating_duration_since(a.start);
        let (from, to) = (a.from, a.to);
        if roll_done(elapsed, from, to) {
            self.anim = None;
            self.height = to;
        } else {
            self.height = roll_height(elapsed, from, to);
        }
        #[cfg(feature = "measure")]
        let started = Instant::now();
        self.paint();
        #[cfg(feature = "measure")]
        crate::measure::painted(started.elapsed());
    }

    // ---- timers --------------------------------------------------------------------------------

    /// Arms the peek timer for [`Peek::deadline`], or stops it.
    fn arm_peek(&mut self) {
        match self.peek.deadline() {
            Some(d) => {
                let ms = d
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, u128::from(u32::MAX)) as u32;
                unsafe { SetTimer(self.hwnd, PEEK_TIMER, ms, None) };
                self.peek_timer = true;
            }
            None if self.peek_timer => {
                unsafe { KillTimer(self.hwnd, PEEK_TIMER) };
                self.peek_timer = false;
            }
            None => {}
        }
    }

    fn on_peek_timer(&mut self) {
        unsafe { KillTimer(self.hwnd, PEEK_TIMER) };
        self.peek_timer = false;
        if let Some(open) = self.peek.poll(Instant::now(), self.left_button_down()) {
            let to = if open {
                self.open_height_dips()
            } else {
                TITLE_HEIGHT
            };
            self.animate_to(to);
        }
        // A timer can fire a little early: poll leaves the deadline, so arm again.
        self.arm_peek();
    }

    fn set_tip_target(&mut self, target: Option<TipTarget>) {
        if target == self.tip_target {
            return;
        }
        self.tip.hide(self.hwnd);
        self.tip_target = target;
        if target.is_some() {
            unsafe { SetTimer(self.hwnd, TIP_TIMER, tip::DELAY_MS, None) };
            self.tip_timer = true;
        } else if self.tip_timer {
            unsafe { KillTimer(self.hwnd, TIP_TIMER) };
            self.tip_timer = false;
        }
    }

    fn on_tip_timer(&mut self) {
        unsafe { KillTimer(self.hwnd, TIP_TIMER) };
        self.tip_timer = false;
        let text = match self.tip_target {
            Some(TipTarget::Item(i)) => match self.view.items().get(i) {
                Some(item) => item.info.path.clone(),
                None => return,
            },
            Some(TipTarget::Chevron) => self.view.roll_tip().to_owned(),
            None => return,
        };
        if !self.visible {
            return;
        }
        let at = self.cursor();
        let below = (20.0 * self.s()).round() as i32;
        self.tip.show(
            self.hwnd,
            &text,
            POINT {
                x: at.x,
                y: at.y + below,
            },
        );
    }

    /// The pointer is on item `target` (or none): the hover timer restarts while it rests on an
    /// item whose warm-up hasn't been asked for, and stops otherwise.
    fn set_hover_target(&mut self, target: Option<usize>) {
        if target != self.hover_target {
            self.hover_target = target;
            self.hover_fired = false;
        }
        if self.warm_hover && self.hover_target.is_some() && !self.hover_fired && !self.menu_open {
            // Setting it again restarts the wait: the pointer must rest.
            unsafe { SetTimer(self.hwnd, HOVER_TIMER, HOVER_MS, None) };
            self.hover_timer = true;
        } else {
            self.stop_hover_timer();
        }
    }

    fn stop_hover_timer(&mut self) {
        if self.hover_timer {
            unsafe { KillTimer(self.hwnd, HOVER_TIMER) };
            self.hover_timer = false;
        }
    }

    fn on_hover_timer(&mut self) -> Option<Effect> {
        unsafe { KillTimer(self.hwnd, HOVER_TIMER) };
        self.hover_timer = false;
        if self.menu_open || self.hover_fired || !self.warm_hover {
            return None;
        }
        let path = self.view.items().get(self.hover_target?)?.info.path.clone();
        self.hover_fired = true;
        Some(Effect::Hover(path))
    }

    /// The menu is over: a peek may close again, and hovering warms up menus again.
    fn close_menu(&mut self) {
        self.menu_open = false;
        self.peek.menu_closed(Instant::now());
        self.arm_peek();
        // The menu's loop may have taken the leave message.
        self.maybe_left();
    }

    /// A menu opens: a peek stays open and no warm-up fires until it closes.
    fn menu_opened(&mut self) {
        self.menu_open = true;
        self.peek.menu_opened();
        self.stop_hover_timer();
    }

    // ---- notices --------------------------------------------------------------------------------

    fn set_notice(&mut self, notice: Option<Notice>) {
        let was = self.view.notice().is_some();
        let showing = notice.is_some();
        if showing {
            self.finish_editor(true);
        }
        self.view.set_notice(notice);
        if matches!(self.pressed, Some(Hit::NoticeButton(_) | Hit::Item(_))) {
            self.pressed = None;
        }
        self.set_tip_target(None);
        self.set_hover_target(None);
        if showing && !was {
            if self.peek.notice_shown() {
                let to = self.open_height_dips();
                self.animate_to(to);
            }
            self.arm_peek();
        } else if was && !showing {
            self.peek.notice_answered(Instant::now());
            self.arm_peek();
        }
        self.paint();
    }

    /// The notice was answered here: it goes, and the host is told.
    fn answer_notice(&mut self, button: Option<usize>) -> Option<Handled> {
        self.view.notice()?;
        self.set_notice(None);
        Handled::effect(0, Effect::NoticeAnswered(button))
    }

    /// The item menu for the selection, with item `first` first, at a screen point.
    fn item_menu(&mut self, first: usize, at: POINT, extended: bool) -> Option<Handled> {
        let first_path = self.view.items().get(first)?.info.path.clone();
        let mut paths = vec![first_path.clone()];
        paths.extend(
            self.view
                .selected_paths()
                .into_iter()
                .filter(|p| *p != first_path),
        );
        self.menu_opened();
        Handled::effect(
            0,
            Effect::ItemMenu {
                paths,
                at,
                extended,
            },
        )
    }

    /// The menu key: the menu at the centre of the focused item if it is selected, else of the
    /// first selected one.
    fn item_menu_from_keyboard(&mut self) -> Option<Handled> {
        let i = self
            .view
            .focused()
            .filter(|&f| self.view.is_selected(f))
            .or_else(|| (0..self.view.items().len()).find(|&i| self.view.is_selected(i)))?;
        self.view.scroll_into_view(i);
        self.paint();
        let r = self.view.item_rect(i);
        let s = self.s();
        let at = self.client_to_screen(
            ((r.x + r.width / 2.0) * s).round() as i32,
            ((r.y + r.height / 2.0) * s).round() as i32,
        );
        self.item_menu(i, at, false)
    }

    // ---- renaming --------------------------------------------------------------------------------

    /// A rectangle in the view's DIPs, in screen pixels.
    fn dips_to_screen(&self, r: Rect) -> RECT {
        let w = window_rect(self.hwnd);
        let s = self.s();
        let px = |v: f64| (v * s).round() as i32;
        RECT {
            left: w.left + px(r.x),
            top: w.top + px(r.y),
            right: w.left + px(r.x + r.width),
            bottom: w.top + px(r.y + r.height),
        }
    }

    /// Opens the rename editor over item `path` (or the title, with `None`), finishing any
    /// open one first. Not while a notice shows, nor for an item of a rolled-up nook that
    /// isn't peeking. While an item's editor is open a peek stays open, as for a menu. The
    /// caller gives it the focus.
    fn start_editor(&mut self, path: Option<&str>) -> bool {
        if self.view.notice().is_some() {
            return false;
        }
        self.finish_editor(true);
        let (target, text, rect) = match path {
            Some(path) => {
                let Some(i) = self.view.index_of(path) else {
                    return false;
                };
                if self.rolled && !self.peek.peeking() {
                    return false;
                }
                self.view.scroll_into_view(i);
                self.paint();
                let info = &self.view.items()[i].info;
                let target = Target::Item {
                    path: info.path.clone(),
                    shown: info.name.clone(),
                };
                (target, info.name.clone(), self.view.label_edit_rect(i))
            }
            None => (
                Target::Title,
                self.view.nook().title.clone(),
                self.view.title_edit_rect(),
            ),
        };
        self.set_tip_target(None);
        self.set_hover_target(None);
        self.editor_serial += 1;
        let at = self.dips_to_screen(rect);
        let item = matches!(target, Target::Item { .. });
        let Some(editor) = per_monitor_v2(|| {
            Editor::open(
                self.hwnd,
                target,
                &text,
                at,
                self.dpi,
                self.view.dark(),
                self.editor_serial,
                self.visible,
            )
        }) else {
            self.report("making a rename editor failed");
            return false;
        };
        if item && self.rolled {
            self.peek.menu_opened();
            self.arm_peek();
        }
        self.editor = Some(editor);
        true
    }

    /// Puts the open editor back over its label or the title (the items or the size changed),
    /// or cancels it if its item has gone.
    fn place_editor(&mut self) {
        let Some(editor) = &self.editor else {
            return;
        };
        let rect = match &editor.target {
            Target::Item { path, .. } => match self.view.index_of(path) {
                Some(i) => self.view.label_edit_rect(i),
                None => return self.finish_editor(false),
            },
            Target::Title => self.view.title_edit_rect(),
        };
        let at = self.dips_to_screen(rect);
        if let Some(editor) = &self.editor {
            editor.place(at);
        }
    }

    /// Closes the editor, if one is open. Saving asks the host (once it's free) to rename,
    /// unless nothing changed: an item whose trimmed label is the one it showed, or a title
    /// that is blank or the same. The focus comes back to the nook if the editor had it.
    fn finish_editor(&mut self, save: bool) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        let text = editor.text();
        let had_focus = editor.has_focus();
        let target = editor.target.clone();
        editor.close();
        if matches!(target, Target::Item { .. }) && self.rolled {
            self.peek.menu_closed(Instant::now());
            self.arm_peek();
        }
        if had_focus && self.visible {
            // The nook's own focus message comes while it is busy: noted here.
            unsafe { SetFocus(self.hwnd) };
            self.focused = true;
            self.paint();
        }
        if !save {
            return;
        }
        let effect = match target {
            Target::Item { path, shown } => {
                // A name is one line: a pasted line break goes.
                let label: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
                (label.trim() != shown).then_some(Effect::RenameItem { path, label })
            }
            Target::Title => {
                let title = text.trim();
                (!title.is_empty() && title != self.view.nook().title)
                    .then(|| Effect::RenameNook(title.to_owned()))
            }
        };
        if let Some(effect) = effect {
            self.queue_effect(effect);
        }
    }

    /// An effect that runs once the window and the host are free (see `catch_up`).
    fn queue_effect(&mut self, effect: Effect) {
        self.pending.push_back(effect);
        if !self.flush_posted {
            self.flush_posted = true;
            unsafe { PostMessageW(self.hwnd, WM_NOOK_FLUSH, 0, 0) };
        }
    }

    // ---- drag and drop ---------------------------------------------------------------------------

    /// `DragEnter`: a rolled-up nook opens (0.1.4), and the effect is the host's.
    fn drag_entered(&mut self, data: &DropData, keys: u32) -> u32 {
        self.drag = Some(data.clone());
        self.set_tip_target(None);
        self.set_hover_target(None);
        if self.peek.drag_enter(Instant::now()) {
            let to = self.open_height_dips();
            self.animate_to(to);
        }
        self.arm_peek();
        self.drag_effect(keys)
    }

    /// The effect of dropping what's dragged over the nook now: none while a notice shows or
    /// the host is busy.
    fn drag_effect(&self, keys: u32) -> u32 {
        if self.view.notice().is_some() {
            return 0;
        }
        let (Some(data), Some(host)) = (&self.drag, self.host.upgrade()) else {
            return 0;
        };
        let Ok(h) = host.try_borrow() else {
            return 0;
        };
        match h.drop_effect(&self.id, data, keys & MK_CONTROL_KEY != 0) {
            DropEffect::None => 0,
            DropEffect::Copy => 1,
            DropEffect::Move => 2,
        }
    }

    /// `DragLeave`: a peek closes after the usual delay.
    fn drag_left(&mut self) {
        self.drag = None;
        self.peek.drag_leave(Instant::now());
        self.arm_peek();
    }

    /// `Drop`: noted with the drop index, for the host once `Drop` has returned. Refused while
    /// a notice shows.
    fn drag_dropped(&mut self, data: DropData, pt: POINT, keys: u32) {
        self.drag_left();
        if self.view.notice().is_some() || data.paths.is_empty() {
            return;
        }
        let (x, y) = self.screen_to_dips(pt.x, pt.y);
        let index = self.view.drop_index(x, y);
        self.drops
            .push_back((data, index, keys & MK_CONTROL_KEY != 0));
        unsafe { PostMessageW(self.hwnd, WM_NOOK_DROP, 0, 0) };
    }

    /// The pointer moved with the left button down: past the system's drag distance from a
    /// press on an item, the drag out starts (0.1.4's `OnListMouseMove`). It takes the
    /// selection if the pressed item is in it, else just that item.
    fn maybe_drag_out(&mut self, x: i32, y: i32) -> Option<Effect> {
        let (Some(Hit::Item(i)), Some((from_x, from_y))) = (self.pressed, self.press_at) else {
            return None;
        };
        let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
        if (x - from_x).abs() < cx && (y - from_y).abs() < cy {
            return None;
        }
        if self.view.notice().is_some() {
            return None;
        }
        let pressed = self.view.items().get(i)?.info.path.clone();
        let paths = if self.view.is_selected(i) {
            self.view.selected_paths()
        } else {
            vec![pressed.clone()]
        };
        self.pressed = None;
        self.press_at = None;
        self.view.drag_started();
        self.finish_editor(true);
        self.set_tip_target(None);
        self.set_hover_target(None);
        // OLE's drag loop takes the mouse from here.
        unsafe { ReleaseCapture() };
        let image = self
            .pixels
            .iter()
            .filter(|((p, _), _)| *p == pressed)
            .max_by_key(|((_, px), _)| *px)
            .map(|(_, icon)| icon.clone());
        self.paint();
        Some(Effect::DragOut { paths, image })
    }

    /// The pointer moved with the left button down after a press on empty space: past the
    /// system's drag distance the drag-to-select box shows and follows it.
    fn maybe_marquee(&mut self, x: i32, y: i32) {
        let (Some(Hit::Empty), Some((from_x, from_y))) = (self.pressed, self.press_at) else {
            return;
        };
        if !self.marquee {
            let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
            if (x - from_x).abs() < cx && (y - from_y).abs() < cy {
                return;
            }
            self.marquee = true;
            self.finish_editor(true);
            self.set_tip_target(None);
        }
        let (x, y) = self.client_to_dips(x, y);
        self.view.marquee_to(x, y);
        self.paint();
    }

    // ---- the pointer ---------------------------------------------------------------------------

    fn track(&mut self, nonclient: bool) {
        let armed = if nonclient {
            &mut self.tracking.1
        } else {
            &mut self.tracking.0
        };
        if *armed {
            return;
        }
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: if nonclient {
                TME_LEAVE | TME_NONCLIENT
            } else {
                TME_LEAVE
            },
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        *armed = unsafe { TrackMouseEvent(&mut t) } != 0;
    }

    fn pointer_moved(&mut self, x: f64, y: f64) {
        if !self.over {
            self.over = true;
            self.peek.enter(Instant::now());
            self.arm_peek();
        }
        if self.view.hover_at(x, y) {
            self.paint();
        }
        let hit = self.view.hit(x, y);
        let target = match hit {
            Hit::Item(i) => Some(TipTarget::Item(i)),
            Hit::Chevron => Some(TipTarget::Chevron),
            _ => None,
        };
        self.set_tip_target(target);
        self.set_hover_target(match hit {
            Hit::Item(i) => Some(i),
            _ => None,
        });
    }

    /// A leave message: the pointer may only have crossed between the title and the list.
    fn maybe_left(&mut self) {
        if !self.over || self.pointer_over() {
            return;
        }
        self.over = false;
        self.peek.leave(Instant::now());
        self.arm_peek();
        self.set_tip_target(None);
        self.set_hover_target(None);
        if self.view.pointer_left() {
            self.paint();
        }
        self.release_if_idle();
    }

    // ---- messages ------------------------------------------------------------------------------

    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<Handled> {
        match msg {
            WM_NCHITTEST => {
                let (x, y) = self.screen_to_dips(x_of(lparam), y_of(lparam));
                Handled::with(hit_code(self.view.hit(x, y)) as LRESULT)
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam == HTCAPTION as WPARAM => {
                // Pressing the title is for clicking or dragging, not hovering. A click rolls
                // the nook up or opens it on the release; a drag past the system's distance
                // hands over to the system's move loop (see `TitlePress`).
                self.peek.title_pressed();
                self.arm_peek();
                self.set_tip_target(None);
                let p = point_of(lparam);
                let r = window_rect(self.hwnd);
                let drag = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
                let second = msg == WM_NCLBUTTONDBLCLK;
                self.title_press = Some(TitlePress::new(p.x - r.left, p.y - r.top, drag, second));
                // The button-up comes here even if the pointer leaves the nook first.
                unsafe { SetCapture(self.hwnd) };
                Handled::with(0)
            }
            // While a notice shows, no menu: it's answered first.
            WM_NCRBUTTONUP if wparam == HTCAPTION as WPARAM && self.view.notice().is_some() => {
                Handled::with(0)
            }
            WM_NCRBUTTONUP if wparam == HTCAPTION as WPARAM => {
                self.menu_opened();
                Handled::effect(0, Effect::Menu(point_of(lparam)))
            }
            WM_CONTEXTMENU => Handled::with(0), // no system menu
            WM_NCMOUSEMOVE => {
                let p = point_of(lparam);
                let (x, y) = self.screen_to_dips(p.x, p.y);
                self.track(true);
                self.pointer_moved(x, y);
                None
            }
            WM_MOUSEMOVE => {
                if wparam & MK_LBUTTON_DOWN != 0
                    && let Some(press) = &mut self.title_press
                    && press.moved(x_of(lparam), y_of(lparam))
                {
                    self.title_press = None;
                    // The system's move loop takes the mouse from here.
                    unsafe { ReleaseCapture() };
                    return Handled::effect(0, Effect::Move);
                }
                if wparam & MK_LBUTTON_DOWN != 0
                    && let Some(drag) = self.maybe_drag_out(x_of(lparam), y_of(lparam))
                {
                    return Handled::effect(0, drag);
                }
                if wparam & MK_LBUTTON_DOWN != 0 {
                    self.maybe_marquee(x_of(lparam), y_of(lparam));
                }
                let (x, y) = self.client_to_dips(x_of(lparam), y_of(lparam));
                self.track(false);
                self.pointer_moved(x, y);
                Handled::with(0)
            }
            WM_MOUSELEAVE => {
                self.tracking.0 = false;
                self.maybe_left();
                Handled::with(0)
            }
            WM_NCMOUSELEAVE => {
                self.tracking.1 = false;
                self.maybe_left();
                Handled::with(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = self.client_to_dips(x_of(lparam), y_of(lparam));
                Some(self.left_down(x, y, msg == WM_LBUTTONDBLCLK))
            }
            WM_LBUTTONUP if self.title_press.is_some() => {
                let click = self
                    .title_press
                    .take()
                    .is_some_and(|p| p.released(x_of(lparam), y_of(lparam)));
                unsafe { ReleaseCapture() };
                // A notice holds the nook open until it is answered.
                if !click || self.view.notice().is_some() {
                    return Handled::with(0);
                }
                // As the chevron does.
                self.finish_editor(true);
                self.peek.chevron_clicked();
                self.arm_peek();
                Handled::effect(0, Effect::Toggle)
            }
            WM_LBUTTONUP => {
                let (x, y) = self.client_to_dips(x_of(lparam), y_of(lparam));
                self.press_at = None;
                let pressed = self.pressed.take();
                self.marquee = false;
                unsafe { ReleaseCapture() };
                self.view.release();
                self.paint();
                match (pressed, self.view.hit(x, y)) {
                    (Some(Hit::BannerButton), Hit::BannerButton) => {
                        Handled::effect(0, Effect::HideShared)
                    }
                    (Some(Hit::NoticeButton(a)), Hit::NoticeButton(b)) if a == b => {
                        self.answer_notice(Some(a)).or_else(|| Handled::with(0))
                    }
                    _ => Handled::with(0),
                }
            }
            WM_CAPTURECHANGED => {
                // The press is over without a release here (another window took the mouse).
                self.press_at = None;
                self.title_press = None;
                self.marquee = false;
                self.view.marquee_end();
                if self.pressed.take().is_some() {
                    self.view.drag_started();
                }
                Handled::with(0)
            }
            WM_RBUTTONUP => {
                #[cfg(feature = "measure")]
                crate::measure::stamp("right-click");
                let (x, y) = self.client_to_dips(x_of(lparam), y_of(lparam));
                let at = self.client_to_screen(x_of(lparam), y_of(lparam));
                match self.view.hit(x, y) {
                    // 0.1.4's `OnListRightClick`: the item joins the selection, or becomes it.
                    Hit::Item(i) if self.view.notice().is_none() => {
                        self.view.context_select(i);
                        self.set_tip_target(None);
                        self.paint();
                        let extended = wparam & MK_SHIFT != 0;
                        self.item_menu(i, at, extended).or_else(|| Handled::with(0))
                    }
                    Hit::Item(_) | Hit::Edge(_) | Hit::None => Handled::with(0),
                    _ if self.view.notice().is_some() => Handled::with(0),
                    _ => {
                        self.menu_opened();
                        Handled::effect(0, Effect::Menu(at))
                    }
                }
            }
            WM_MOUSEWHEEL if self.view.notice().is_some() => Handled::with(0),
            WM_MOUSEWHEEL => {
                let delta = f64::from((wparam >> 16) as u16 as i16);
                let viewport = self.view.viewport().height;
                let lines = wheel_lines();
                let per_notch = if lines == u32::MAX {
                    viewport
                } else {
                    f64::from(lines) * LINE_DIPS
                };
                let before = self.view.scroll();
                self.view.scroll_by(-delta / 120.0 * per_notch);
                if self.view.scroll() != before {
                    self.finish_editor(true);
                    self.set_tip_target(None);
                    self.set_hover_target(None);
                    self.paint();
                }
                Handled::with(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
                let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;
                // F10 comes as a system key; Shift+F10 is the menu key's other way.
                let key = match (msg, wparam as u32) {
                    (WM_SYSKEYDOWN, 0x79) if shift => Key::Menu,
                    (WM_SYSKEYDOWN, _) => return None,
                    _ => key_of(wparam)?,
                };
                let action = self.view.key(key, ctrl, shift);
                self.keyboard = true;
                self.set_tip_target(None);
                self.paint();
                match action {
                    Some(Action::Open(paths)) => Handled::effect(0, Effect::Open(paths)),
                    Some(Action::ItemMenu(_)) => {
                        self.item_menu_from_keyboard().or_else(|| Handled::with(0))
                    }
                    Some(Action::Recycle(paths)) => Handled::effect(0, Effect::Recycle(paths)),
                    Some(Action::NoticeAnswer(button)) => {
                        self.answer_notice(button).or_else(|| Handled::with(0))
                    }
                    Some(Action::Rename(path)) => {
                        if self.start_editor(Some(&path))
                            && let Some(e) = &self.editor
                        {
                            if e.focus() {
                                // The nook's own focus messages came while it was busy.
                                self.focused = false;
                                self.paint();
                            } else {
                                self.finish_editor(false);
                            }
                        }
                        Handled::with(0)
                    }
                    // Nothing else in a nook takes the focus.
                    Some(Action::TabOut { .. }) | None => Handled::with(0),
                }
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.focused = msg == WM_SETFOCUS;
                self.paint();
                None
            }
            WM_ENTERSIZEMOVE => {
                self.finish_editor(true);
                self.in_size_move = true;
                self.peek.enter_size_move();
                self.arm_peek();
                self.set_tip_target(None);
                self.drag_from = from_px(window_rect(self.hwnd), self.scale);
                let p = self.cursor();
                self.pointer_from = (f64::from(p.x) / self.scale, f64::from(p.y) / self.scale);
                // The glass turns to plain blur on the first step (see `started_moving`).
                self.moved = false;
                None
            }
            WM_MOVING | WM_SIZING => {
                // Here only when snapping couldn't run (the host was busy).
                if self.in_size_move {
                    self.started_moving();
                }
                None
            }
            WM_EXITSIZEMOVE => {
                self.in_size_move = false;
                self.peek.exit_size_move(Instant::now());
                self.arm_peek();
                if !std::mem::take(&mut self.moved) {
                    return Handled::with(0); // a click on the title: nothing moved
                }
                self.apply_glass();
                let now = from_px(window_rect(self.hwnd), self.scale);
                // Unless the nook is open and still, it keeps its open height: a rolled-up
                // nook's peek is only for the moment, and an animation may be mid-way.
                let height = if self.shows_open() {
                    now.height
                } else {
                    self.open.height
                };
                self.open = sanitize(Rect {
                    height: height.max(MIN_HEIGHT),
                    ..now
                });
                Handled::effect(0, Effect::Commit(self.open))
            }
            WM_WINDOWPOSCHANGED => {
                // The system moved or sized the window (a drag): follow it.
                // SAFETY: WM_WINDOWPOSCHANGED's lParam is a WINDOWPOS.
                let pos = unsafe { &*(lparam as *const WINDOWPOS) };
                if pos.flags & SWP_NOMOVE == 0 || pos.flags & SWP_NOSIZE == 0 {
                    self.follow_window();
                }
                None
            }
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED's lParam is the suggested RECT.
                let suggested = unsafe { *(lparam as *const RECT) };
                self.dpi_changed((wparam & 0xFFFF) as u32, suggested);
                Handled::with(0)
            }
            WM_TIMER if wparam == PEEK_TIMER => {
                self.on_peek_timer();
                Handled::with(0)
            }
            WM_TIMER if wparam == RETRY_TIMER => {
                unsafe { KillTimer(self.hwnd, RETRY_TIMER) };
                self.retry_timer = false;
                Handled::with(0) // `catch_up` follows
            }
            WM_TIMER if wparam == TIP_TIMER => {
                self.on_tip_timer();
                Handled::with(0)
            }
            WM_TIMER if wparam == HOVER_TIMER => match self.on_hover_timer() {
                Some(e) => Handled::effect(0, e),
                None => Handled::with(0),
            },
            WM_NOOK_REDRAW => {
                // Still busy (a modal loop of the host's): don't draw, and don't post again;
                // the draw happens once the host is free (see `catch_up`).
                if !self.host_busy() {
                    self.paint();
                }
                Handled::with(0)
            }
            WM_NOOK_DPI => {
                if let Some((dpi, suggested)) =
                    DPI_LATER.with(|d| d.borrow_mut().remove(&(self.hwnd as isize)))
                {
                    self.dpi_changed(dpi, suggested);
                }
                Handled::with(0)
            }
            // The waiting effects run in `catch_up` once the host is free; while it stays
            // busy no further flush is posted.
            WM_NOOK_FLUSH => Handled::with(0),
            WM_NOOK_DROP => Some(Handled {
                result: Some(0),
                effects: self
                    .drops
                    .drain(..)
                    .map(|(data, index, ctrl)| Effect::Dropped { data, index, ctrl })
                    .collect(),
            }),
            WM_NOOK_EDIT => {
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.serial == lparam as usize)
                {
                    self.finish_editor(wparam != 0);
                }
                Handled::with(0)
            }
            _ => None,
        }
    }

    /// The first step of a move or resize: acrylic makes a dragged window trail behind the
    /// pointer, so plain blur until it's done.
    fn started_moving(&mut self) {
        if !self.moved {
            self.moved = true;
            self.apply_glass();
        }
    }

    fn left_down(&mut self, x: f64, y: f64, double: bool) -> Handled {
        self.set_tip_target(None);
        self.keyboard = false;
        let hit = self.view.hit(x, y);
        self.pressed = Some(hit);
        self.press_at = matches!(hit, Hit::Item(_) | Hit::Empty).then(|| {
            let s = self.s();
            ((x * s).round() as i32, (y * s).round() as i32)
        });
        // The button-up comes here even if the pointer leaves the nook first.
        unsafe { SetCapture(self.hwnd) };
        let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
        let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;
        let mut effects = Vec::new();
        match hit {
            Hit::Chevron => {
                self.finish_editor(true);
                self.peek.chevron_clicked();
                self.arm_peek();
                effects.push(Effect::Toggle);
            }
            Hit::Item(i) if double && !ctrl && !shift => {
                if let Some(Action::Open(paths)) = self.view.double_click(i) {
                    effects.push(Effect::Open(paths));
                }
            }
            Hit::Item(i) => self.view.click(Some(i), ctrl, shift),
            Hit::Empty => self.view.marquee_start(x, y, ctrl, shift),
            _ => {}
        }
        self.marquee = false;
        self.paint();
        Handled {
            result: Some(0),
            effects,
        }
    }

    /// After the system moved or sized the window: take its rectangle (a rolled-up nook only
    /// its width), and draw at the new size.
    fn follow_window(&mut self) {
        let r = window_rect(self.hwnd);
        let s = self.s();
        let height = ((self.height * s).round() as i32).max(1);
        let ours = self.open_px();
        let same_place = r.left == ours.left && r.top == ours.top;
        let same_size = r.right - r.left == ours.right - ours.left && r.bottom - r.top == height;
        if same_place && same_size {
            return;
        }
        let now = from_px(r, self.scale);
        let showing_open = self.shows_open();
        self.open = sanitize(Rect {
            height: if showing_open {
                now.height
            } else {
                self.open.height
            },
            ..now
        });
        if showing_open {
            self.height = self.open_height_dips();
        }
        if !same_size {
            self.paint();
        }
    }

    /// The window moved to a monitor of another DPI (or that monitor's scale changed): draw at
    /// the new DPI and take the rectangle Windows suggests.
    fn dpi_changed(&mut self, dpi: u32, suggested: RECT) {
        let dpi = if dpi == 0 { 96 } else { dpi };
        if dpi == self.dpi {
            // Already drawn at this DPI (`place` picks the target monitor's DPI itself, and
            // Windows may still report the move).
            return;
        }
        self.finish_editor(true);
        let old = self.s();
        self.dpi = dpi;
        let new = self.s();
        let showing_open = self.shows_open();
        let old_open = self.open_px();
        let open_height = if showing_open {
            suggested.bottom - suggested.top
        } else {
            (f64::from(old_open.bottom - old_open.top) * new / old).round() as i32
        };
        self.open = sanitize(from_px(
            RECT {
                bottom: suggested.top + open_height,
                ..suggested
            },
            self.scale,
        ));
        let current = f64::from((suggested.bottom - suggested.top).max(1)) / new;
        self.height = if showing_open {
            self.open_height_dips()
        } else {
            current.min(self.open_height_dips())
        };
        if self.anim.is_some() {
            // Carry on from here to the same end, at the new scale.
            let to = self.peek.height(self.open_height_dips());
            self.stop_animation();
            self.animate_to(to);
        }
        self.paint();
    }
}

// ---- drops -------------------------------------------------------------------------------------

/// The window's side of OLE's calls (see `dragdrop`). Each borrows the window's state only
/// for the call; a window busy at that moment (inside one of its own handlers) refuses.
struct Drops {
    state: Weak<RefCell<State>>,
}

impl Drops {
    fn with<R>(&self, otherwise: R, f: impl FnOnce(&mut State) -> R) -> R {
        let Some(state) = self.state.upgrade() else {
            return otherwise;
        };
        let Ok(mut s) = state.try_borrow_mut() else {
            return otherwise;
        };
        per_monitor_v2(|| f(&mut s))
    }
}

impl DropHandler for Drops {
    fn enter(&self, data: &DropData, _pt: POINT, keys: u32) -> u32 {
        self.with(0, |s| s.drag_entered(data, keys))
    }

    fn over(&self, _pt: POINT, keys: u32) -> u32 {
        self.with(0, |s| s.drag_effect(keys))
    }

    fn leave(&self) {
        self.with((), State::drag_left)
    }

    fn drop(&self, data: DropData, pt: POINT, keys: u32) {
        self.with((), |s| s.drag_dropped(data, pt, keys))
    }
}

// ---- the window procedure ------------------------------------------------------------------------

fn lookup(hwnd: HWND) -> Option<Rc<RefCell<State>>> {
    WINDOWS.with(|w| w.borrow().get(&(hwnd as isize)).and_then(Weak::upgrade))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    #[cfg(feature = "measure")]
    if msg == WM_TIMER {
        crate::measure::timer_fired();
    }
    if msg == WM_WINDOWPOSCHANGING && !floating() {
        // SAFETY: WM_WINDOWPOSCHANGING's lParam is a WINDOWPOS.
        desktop_layer::keep_at_bottom(unsafe { &mut *(lparam as *mut WINDOWPOS) });
    }
    if msg == WM_DESTROY {
        // Revoked here too for a window destroyed by something other than its owner (the
        // registration's own revoke then fails harmlessly).
        let _ = unsafe {
            windows::Win32::System::Ole::RevokeDragDrop(windows::Win32::Foundation::HWND(hwnd))
        };
    }
    if msg == WM_NCDESTROY {
        // Destroyed, by `Drop` or by anything else: the window is gone.
        forget(hwnd);
        DPI_LATER.with(|d| d.borrow_mut().remove(&(hwnd as isize)));
        MENU_CLOSED_LATER.with(|m| m.borrow_mut().remove(&(hwnd as isize)));
    }
    if let Some(state) = lookup(hwnd) {
        if (msg == WM_MOVING || msg == WM_SIZING)
            && let Some(result) = snap(&state, msg, wparam, lparam)
        {
            return result;
        }
        let handled = match state.try_borrow_mut() {
            Ok(mut s) => s.handle(msg, wparam, lparam),
            // Sent from inside a handler (UpdateLayeredWindow, say).
            Err(_) if msg == WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED's lParam is the suggested RECT.
                let suggested = unsafe { *(lparam as *const RECT) };
                let dpi = (wparam & 0xFFFF) as u32;
                DPI_LATER.with(|d| d.borrow_mut().insert(hwnd as isize, (dpi, suggested)));
                unsafe { PostMessageW(hwnd, WM_NOOK_DPI, 0, 0) };
                return 0;
            }
            // An editor's word, which mustn't be lost: again once the window is free.
            Err(_) if msg == WM_NOOK_EDIT => {
                unsafe { PostMessageW(hwnd, msg, wparam, lparam) };
                return 0;
            }
            Err(_) => None,
        };
        let result = handled.and_then(|h| {
            run_effects(&state, h.effects);
            h.result
        });
        catch_up(&state);
        if let Some(result) = result {
            return result;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// `WM_MOVING`/`WM_SIZING`: the rectangle Windows proposes is the last one plus this mouse
/// step, so it's replaced by where the drag started plus how far the pointer has gone,
/// snapped (0.1.4's `SnapRect`). The host is asked with the state free.
fn snap(state: &Rc<RefCell<State>>, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let (id, host, from, pointer_from, pointer, rolled, scale) = {
        let s = state.try_borrow().ok()?;
        if !s.in_size_move {
            return None;
        }
        let p = s.cursor();
        (
            s.id.clone(),
            s.host.upgrade()?,
            s.drag_from,
            s.pointer_from,
            (f64::from(p.x) / s.scale, f64::from(p.y) / s.scale),
            s.rolled,
            s.scale,
        )
    };
    // SAFETY: both messages' lParam is the proposed RECT, which may be changed.
    let rect = unsafe { &mut *(lparam as *mut RECT) };
    let proposed = from_px(*rect, scale);
    let host = host.try_borrow().ok()?;
    let others = host.others(&id);
    let area = host.work_area(proposed);
    drop(host);
    let (dx, dy) = (pointer.0 - pointer_from.0, pointer.1 - pointer_from.1);

    let snapped = if msg == WM_SIZING {
        let mut edges = edges_of(wparam as u32);
        if rolled {
            // A rolled-up nook, even while peeking, only gets wider or narrower.
            edges = only_sides(edges);
        }
        let snapped = if edges == Edges::NONE {
            from
        } else {
            snapping::follow(from, dx, dy, edges, &others, area)
        };
        if rolled {
            Rect {
                y: from.y,
                height: from.height,
                ..snapped
            }
        } else {
            snapped
        }
    } else {
        let from = Rect {
            width: proposed.width,
            height: proposed.height,
            ..from
        };
        snapping::follow(from, dx, dy, Edges::NONE, &others, area)
    };
    *rect = to_px(snapped, scale);
    if let Ok(mut s) = state.try_borrow_mut() {
        s.started_moving();
    }
    Some(1)
}

/// Once the host is free: runs effects that waited for it and draws the icons a busy draw
/// left out.
fn catch_up(state: &Rc<RefCell<State>>) {
    // A menu that closed while the window was busy.
    if let Ok(mut s) = state.try_borrow_mut()
        && MENU_CLOSED_LATER.with(|m| m.borrow_mut().remove(&(s.hwnd as isize)))
    {
        per_monitor_v2(|| s.close_menu());
    }
    let pending: Vec<Effect> = match state.try_borrow_mut() {
        Ok(mut s) if !s.host_busy() => {
            s.flush_posted = false;
            s.pending.drain(..).collect()
        }
        Ok(mut s) => {
            if (s.needs_redraw || !s.pending.is_empty()) && !s.retry_timer {
                unsafe { SetTimer(s.hwnd, RETRY_TIMER, RETRY_MS, None) };
                s.retry_timer = true;
            }
            return;
        }
        Err(_) => return,
    };
    run_effects(state, pending);
    if let Ok(mut s) = state.try_borrow_mut() {
        per_monitor_v2(|| s.catch_up());
    }
}

/// Runs the effects of a message, with the state free. If the host is busy (a message sent
/// from inside one of its calls), they wait for a posted flush.
fn run_effects(state: &Rc<RefCell<State>>, effects: Vec<Effect>) {
    if effects.is_empty() {
        return;
    }
    let Ok(s) = state.try_borrow() else {
        return;
    };
    let (host, id, hwnd) = (s.host.upgrade(), s.id.clone(), s.hwnd);
    drop(s);
    let Some(host) = host else {
        return;
    };
    let mut queue: VecDeque<Effect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        let Ok(mut h) = host.try_borrow_mut() else {
            queue.push_front(effect);
            if let Ok(mut s) = state.try_borrow_mut() {
                s.pending.extend(queue);
                if !s.flush_posted {
                    s.flush_posted = true;
                    unsafe { PostMessageW(hwnd, WM_NOOK_FLUSH, 0, 0) };
                }
            }
            return;
        };
        match effect {
            Effect::Commit(r) => h.commit(&id, r),
            Effect::Toggle => h.toggle_rolled_up(&id),
            Effect::Move => {
                drop(h);
                // Neither the window nor the host is borrowed: the move loop sends
                // WM_MOVING and friends. Only while the button is still down: without it
                // the loop would wait for the keyboard.
                if unsafe { GetKeyState(i32::from(VK_LBUTTON)) } < 0 {
                    unsafe {
                        SendMessageW(hwnd, WM_SYSCOMMAND, (SC_MOVE | HTCAPTION) as WPARAM, 0)
                    };
                }
                // The move loop took the pointer's messages.
                if let Ok(mut s) = state.try_borrow_mut() {
                    per_monitor_v2(|| s.maybe_left());
                }
            }
            Effect::Open(paths) => h.open(&paths),
            Effect::HideShared => h.hide_shared_now(),
            Effect::ItemMenu {
                paths,
                at,
                extended,
            } => h.item_menu(&id, &paths, at, extended),
            Effect::Hover(path) => h.hover_item(&id, &path),
            Effect::NoticeAnswered(button) => h.notice_answered(&id, button),
            Effect::Recycle(paths) => h.recycle(&id, &paths),
            Effect::RenameItem { path, label } => h.rename_item(&id, &path, &label),
            Effect::RenameNook(title) => h.rename_nook(&id, &title),
            Effect::Dropped { data, index, ctrl } => h.dropped(&id, data, index, ctrl),
            Effect::FinishDragOut(paths, outcome) => h.finish_drag_out(&paths, outcome),
            Effect::DragOut { paths, image } => {
                let with_files = h.prepare_drag_out(&paths);
                let sandboxed = h.sandboxed();
                drop(h);
                // Neither the window nor the host is borrowed: DoDragDrop pumps messages.
                let outcome = dragdrop::drag_out(
                    &paths,
                    with_files,
                    image.as_deref(),
                    Box::new(move |p| {
                        dragdrop::release_cancelled(sandboxed, unsafe { WindowFromPoint(p) })
                    }),
                );
                match host.try_borrow_mut() {
                    Ok(mut h) => h.finish_drag_out(&paths, outcome),
                    Err(_) => queue.push_front(Effect::FinishDragOut(paths, outcome)),
                }
                // The drag's loop took the pointer's messages.
                if let Ok(mut s) = state.try_borrow_mut() {
                    per_monitor_v2(|| s.maybe_left());
                }
            }
            Effect::Menu(at) => {
                h.nook_menu(&id, at);
                drop(h);
                match state.try_borrow_mut() {
                    Ok(mut s) => s.close_menu(),
                    Err(_) => close_menu_later(hwnd),
                }
            }
        }
    }
}

// ---- small helpers -------------------------------------------------------------------------------

/// Notes that `hwnd`'s menu closed while it was busy, and wakes it to apply that (see
/// `catch_up`).
fn close_menu_later(hwnd: HWND) {
    MENU_CLOSED_LATER.with(|m| m.borrow_mut().insert(hwnd as isize));
    unsafe { PostMessageW(hwnd, WM_NOOK_FLUSH, 0, 0) };
}

/// A rectangle a window can show: finite, within reach, and at least a nook's minimum size.
fn sanitize(r: Rect) -> Rect {
    const FAR: f64 = 1.0e6;
    let finite = |v: f64, or: f64| {
        if v.is_finite() {
            v.clamp(-FAR, FAR)
        } else {
            or
        }
    };
    Rect {
        x: finite(r.x, 0.0),
        y: finite(r.y, 0.0),
        width: finite(r.width, MIN_WIDTH).max(MIN_WIDTH),
        height: finite(r.height, MIN_HEIGHT).max(MIN_HEIGHT),
    }
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetWindowRect(hwnd, &mut r) };
    r
}

fn x_of(lparam: LPARAM) -> i32 {
    i32::from(lparam as u16 as i16)
}

fn y_of(lparam: LPARAM) -> i32 {
    i32::from((lparam >> 16) as u16 as i16)
}

fn point_of(lparam: LPARAM) -> POINT {
    POINT {
        x: x_of(lparam),
        y: y_of(lparam),
    }
}

fn hit_code(hit: Hit) -> u32 {
    match hit {
        Hit::Title => HTCAPTION,
        Hit::Edge(e) => {
            let (l, t, r, b) = (
                e.contains(Edges::LEFT),
                e.contains(Edges::TOP),
                e.contains(Edges::RIGHT),
                e.contains(Edges::BOTTOM),
            );
            match (l, t, r, b) {
                (true, true, _, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, _, true, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTTOP,
                (_, _, true, _) => HTRIGHT,
                _ => HTBOTTOM,
            }
        }
        Hit::None => HTNOWHERE,
        Hit::Chevron
        | Hit::Item(_)
        | Hit::Empty
        | Hit::Banner
        | Hit::BannerButton
        | Hit::NoticeButton(_)
        | Hit::Notice => HTCLIENT,
    }
}

fn edges_of(wmsz: u32) -> Edges {
    match wmsz {
        WMSZ_LEFT => Edges::LEFT,
        WMSZ_RIGHT => Edges::RIGHT,
        WMSZ_TOP => Edges::TOP,
        WMSZ_TOPLEFT => Edges::TOP | Edges::LEFT,
        WMSZ_TOPRIGHT => Edges::TOP | Edges::RIGHT,
        WMSZ_BOTTOM => Edges::BOTTOM,
        WMSZ_BOTTOMLEFT => Edges::BOTTOM | Edges::LEFT,
        WMSZ_BOTTOMRIGHT => Edges::BOTTOM | Edges::RIGHT,
        _ => Edges::NONE,
    }
}

fn only_sides(e: Edges) -> Edges {
    let mut sides = Edges::NONE;
    if e.contains(Edges::LEFT) {
        sides = sides | Edges::LEFT;
    }
    if e.contains(Edges::RIGHT) {
        sides = sides | Edges::RIGHT;
    }
    sides
}

fn key_of(vk: WPARAM) -> Option<Key> {
    Some(match vk as u32 {
        0x25 => Key::Left,
        0x27 => Key::Right,
        0x26 => Key::Up,
        0x28 => Key::Down,
        0x24 => Key::Home,
        0x23 => Key::End,
        0x20 => Key::Space,
        0x0D => Key::Enter,
        0x1B => Key::Escape,
        0x09 => Key::Tab,
        0x41 => Key::A,
        0x5D => Key::Menu, // VK_APPS
        0x2E => Key::Delete,
        0x71 => Key::F2,
        _ => return None,
    })
}

/// `SPI_GETWHEELSCROLLLINES`: lines a notch (3 unless changed), `u32::MAX` for a page.
fn wheel_lines() -> u32 {
    let mut lines = 3u32;
    unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut lines).cast(), 0) };
    lines
}
