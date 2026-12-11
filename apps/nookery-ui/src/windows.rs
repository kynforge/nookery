//! The windows: at most one of each kind. A request for a kind that is open brings it
//! forward; closing the last one calls `on_empty` (which ends the event loop).
//!
//! A window opens centred on the monitor under the pointer. Its title bar follows the Fluent
//! style's light or dark colours (`DWMWA_USE_IMMERSIVE_DARK_MODE`). No Mica: the software
//! renderer presents opaque pixels, so windows get the style's solid background.

use crate::present::{self, GENERAL};
use crate::ui::{self, SettingsModel, SettingsWindow, Shell, Theme, TidyWindow, WelcomeWindow};
use nookery_ipc::WindowRequest;
use nookery_ipc::{Command, NookChange, SettingChange, Status};
use slint::{
    CloseRequestResponse, ComponentHandle, ModelRc, PhysicalPosition, PhysicalSize, PlatformError,
    VecModel,
};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// A kind of window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Settings,
    Welcome,
    Tidy,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Settings, Kind::Welcome, Kind::Tidy];

    fn index(self) -> usize {
        self as usize
    }

    /// The kind a request opens, with the nook Settings opens at. `None` for a window this
    /// build doesn't know.
    pub fn of(request: &WindowRequest) -> Option<(Kind, Option<String>)> {
        match request {
            WindowRequest::Settings { nook } => Some((Kind::Settings, nook.clone())),
            WindowRequest::Welcome => Some((Kind::Welcome, None)),
            WindowRequest::Tidy => Some((Kind::Tidy, None)),
            WindowRequest::Unknown => None,
        }
    }
}

enum Slot {
    Settings(SettingsWindow),
    Welcome(WelcomeWindow),
    Tidy(TidyWindow),
}

impl Slot {
    fn window(&self) -> &slint::Window {
        match self {
            Slot::Settings(w) => w.window(),
            Slot::Welcome(w) => w.window(),
            Slot::Tidy(w) => w.window(),
        }
    }

    fn hide(&self) -> Result<(), PlatformError> {
        match self {
            Slot::Settings(w) => w.hide(),
            Slot::Welcome(w) => w.hide(),
            Slot::Tidy(w) => w.hide(),
        }
    }

    fn show(&self) -> Result<(), PlatformError> {
        match self {
            Slot::Settings(w) => w.show(),
            Slot::Welcome(w) => w.show(),
            Slot::Tidy(w) => w.show(),
        }
    }

    /// Runs `f` with the window's own `Shell` global.
    fn shell<R>(&self, f: impl FnOnce(&Shell<'_>) -> R) -> R {
        match self {
            Slot::Settings(w) => f(&w.global::<Shell>()),
            Slot::Welcome(w) => f(&w.global::<Shell>()),
            Slot::Tidy(w) => f(&w.global::<Shell>()),
        }
    }

    /// The window's natural size, in logical pixels, for placing it before it is shown.
    fn natural_size(&self) -> (f32, f32) {
        self.shell(|s| (s.get_natural_width(), s.get_natural_height()))
    }

    fn dark(&self) -> bool {
        self.shell(|s| s.get_dark())
    }

    fn set_font_family(&self, family: &str) {
        match self {
            Slot::Settings(w) => w.global::<Theme>().set_font_family(family.into()),
            Slot::Welcome(w) => w.global::<Theme>().set_font_family(family.into()),
            Slot::Tidy(w) => w.global::<Theme>().set_font_family(family.into()),
        }
    }

    fn font_family(&self) -> String {
        match self {
            Slot::Settings(w) => w.global::<Theme>().get_font_family().into(),
            Slot::Welcome(w) => w.global::<Theme>().get_font_family().into(),
            Slot::Tidy(w) => w.global::<Theme>().get_font_family().into(),
        }
    }
}

/// The process's windows. Lives on the Slint thread.
pub struct Windows {
    sandbox: bool,
    /// Each kind's component, once made. A closed window is hidden and kept, and shown again
    /// by the next request for its kind.
    slots: RefCell<[Option<Slot>; 3]>,
    open: Cell<[bool; 3]>,
    made: Cell<[u32; 3]>,
    /// Each kind has been shown once: later opens keep the size the user left it at.
    shown: Cell<[bool; 3]>,
    on_empty: Box<dyn Fn()>,
    /// Sends a command to the main process.
    send: Box<dyn Fn(Command)>,
    /// The latest `Status`, for windows made later.
    status: RefCell<Option<Status>>,
    /// Settings' list of nooks, replaced in place on each `Status`.
    nook_rows: Rc<VecModel<ui::NookRow>>,
    /// A page asked for that Settings can't show yet (it isn't made, or the nook isn't in a
    /// `Status` yet): shown as soon as it can be.
    pending_page: RefCell<Option<String>>,
    me: Weak<Windows>,
}

impl Windows {
    /// `on_empty` runs when the last open window closes, and on [`Windows::close_all`];
    /// `send` sends a command to the main process.
    pub fn new(
        sandbox: bool,
        on_empty: impl Fn() + 'static,
        send: impl Fn(Command) + 'static,
    ) -> Rc<Windows> {
        Rc::new_cyclic(|me| Windows {
            sandbox,
            slots: RefCell::new([None, None, None]),
            open: Cell::new([false; 3]),
            made: Cell::new([0; 3]),
            shown: Cell::new([false; 3]),
            on_empty: Box::new(on_empty),
            send: Box::new(send),
            status: RefCell::new(None),
            nook_rows: Rc::new(VecModel::default()),
            pending_page: RefCell::new(None),
            me: me.clone(),
        })
    }

    /// Shows a new `Status` in every window made (and keeps it for those made later).
    pub fn show_status(&self, status: Status) {
        *self.status.borrow_mut() = Some(status);
        if let Some(Slot::Settings(w)) = &self.slots.borrow()[Kind::Settings.index()] {
            self.fill_settings(w);
        }
    }

    /// The page Settings shows: [`GENERAL`], [`present::ABOUT`] or a nook's id. A nook not
    /// yet known is shown once a `Status` has it; until then the page stays as it is.
    pub fn set_settings_page(&self, page: &str) {
        *self.pending_page.borrow_mut() = Some(page.into());
        if let Some(Slot::Settings(w)) = &self.slots.borrow()[Kind::Settings.index()] {
            self.show_pending_page(w, &self.rows());
        }
    }

    fn show_pending_page(&self, w: &SettingsWindow, rows: &[present::Row]) {
        let mut pending = self.pending_page.borrow_mut();
        if let Some(page) = pending.as_deref()
            && present::page_exists(page, rows)
        {
            w.global::<SettingsModel>().set_page(page.into());
            *pending = None;
        }
    }

    /// The Settings window, once made (for tests).
    pub fn settings(&self) -> Option<SettingsWindow> {
        match &self.slots.borrow()[Kind::Settings.index()] {
            Some(Slot::Settings(w)) => Some(w.clone_strong()),
            _ => None,
        }
    }

    fn rows(&self) -> Vec<present::Row> {
        self.status
            .borrow()
            .as_ref()
            .map(present::nook_rows)
            .unwrap_or_default()
    }

    fn send(&self, command: Command) {
        (self.send)(command);
    }

    /// Puts the latest `Status` into Settings: rows in place, the switches and notes; a page,
    /// rename or confirmation about a nook that is gone ends.
    fn fill_settings(&self, w: &SettingsWindow) {
        let status = self.status.borrow();
        let Some(status) = status.as_ref() else {
            return;
        };
        let rows = present::nook_rows(status);
        present::sync_rows(&self.nook_rows, &rows);
        let g = present::general(status);
        let m = w.global::<SettingsModel>();
        m.set_summary(g.summary.into());
        m.set_keep_tidy(g.keep_tidy);
        m.set_quick_hide(g.quick_hide);
        m.set_start_shown(g.start_with_windows.is_some());
        m.set_start_with_windows(g.start_with_windows.unwrap_or(false));
        m.set_hidden_note(g.hidden_note);
        m.set_stuck_note(g.stuck_note.into());
        m.set_default_look(present::look_index(g.default_look));
        m.set_about(g.about.into());
        let gone = |id: &str| !id.is_empty() && !rows.iter().any(|r| r.id == id);
        if !present::page_exists(&m.get_page(), &rows) {
            m.set_page(GENERAL.into());
        }
        self.show_pending_page(w, &rows);
        if gone(&m.get_renaming()) {
            m.set_renaming("".into());
            m.set_rename_draft("".into());
        }
        if m.get_confirm() == "delete" && gone(&m.get_confirm_id()) {
            m.set_confirm("".into());
        }
    }

    /// Sets up a new Settings window: its models, its callbacks, the latest `Status`.
    fn setup_settings(&self, w: &SettingsWindow) {
        let m = w.global::<SettingsModel>();
        m.set_nooks(ModelRc::from(self.nook_rows.clone()));
        let cards = |dark| {
            let cards: Vec<ui::LookCard> = present::look_cards(dark)
                .iter()
                .map(ui::LookCard::from)
                .collect();
            ModelRc::new(VecModel::from(cards))
        };
        m.set_looks_dark(cards(true));
        m.set_looks_light(cards(false));

        let me = self.me.clone();
        let send = move |command: Command| {
            if let Some(windows) = me.upgrade() {
                windows.send(command);
            }
        };
        let s = send.clone();
        m.on_new_nook(move || s(Command::NewNook));
        let s = send.clone();
        m.on_new_folder_view(move || s(Command::NewFolderView));
        let s = send.clone();
        m.on_tidy(move || s(Command::OpenTidy));
        let s = send.clone();
        m.on_set_keep_tidy(move |on| s(Command::SetSetting(SettingChange::KeepTidy(on))));
        let s = send.clone();
        m.on_set_quick_hide(move |on| s(Command::SetSetting(SettingChange::QuickHide(on))));
        let s = send.clone();
        m.on_set_start_with_windows(move |on| s(Command::SetStartWithWindows(on)));
        let s = send.clone();
        m.on_set_default_look(move |i| {
            if let Some(look) = present::look_from_index(i) {
                s(Command::SetSetting(SettingChange::DefaultLook(look)));
            }
        });
        // The look Settings shows as chosen: it may be ahead of the main process's.
        let s = send.clone();
        let model = w.as_weak();
        m.on_apply_look_to_all(move || {
            let look = model.upgrade().and_then(|w| {
                present::look_from_index(w.global::<SettingsModel>().get_default_look())
            });
            if let Some(look) = look {
                s(Command::ApplyLookToAll(look));
            }
        });
        m.on_apply_look_title(|look, nooks| {
            crate::words::apply_look_title(&look, usize::try_from(nooks).unwrap_or(0)).into()
        });
        let me = self.me.clone();
        m.on_close_window(move || {
            if let Some(windows) = me.upgrade() {
                windows.close(Kind::Settings);
            }
        });
        let s = send.clone();
        m.on_release_everything(move || s(Command::ReleaseEverything));
        let s = send.clone();
        m.on_delete_nook(move |id| s(Command::DeleteNookNow { id: id.into() }));
        let s = send.clone();
        let me = self.me.clone();
        m.on_rename_nook(move |id, title| {
            let title = title.trim();
            let current = me.upgrade().and_then(|w| {
                w.status.borrow().as_ref().and_then(|st| {
                    st.nooks
                        .iter()
                        .find(|n| n.id == id.as_str())
                        .map(|n| n.title.clone())
                })
            });
            // Nothing typed, or nothing changed: nothing to ask for.
            if title.is_empty() || current.as_deref() == Some(title) {
                return;
            }
            s(Command::SetNook {
                id: id.into(),
                change: NookChange::Title(title.into()),
            });
        });
        let s = send.clone();
        m.on_open_data_folder(move || s(Command::OpenDataFolder));
        m.on_open_log_folder(move || send(Command::OpenLogFolder));

        self.fill_settings(w);
        self.show_pending_page(w, &self.rows());
    }

    /// Opens a window of `kind`, or brings the open one forward.
    pub fn open(&self, kind: Kind) -> Result<(), PlatformError> {
        let i = kind.index();
        if self.open.get()[i] {
            if let Some(slot) = &self.slots.borrow()[i] {
                bring_forward(slot.window());
            }
            return Ok(());
        }
        if self.slots.borrow()[i].is_none() {
            let slot = self.make(kind)?;
            self.slots.borrow_mut()[i] = Some(slot);
            let mut made = self.made.get();
            made[i] += 1;
            self.made.set(made);
        }
        let first = self.made.get()[i] == 1 && !self.shown.get()[i];
        let slots = self.slots.borrow();
        let slot = slots[i].as_ref().expect("made above");
        place_under_pointer(slot.window(), slot.natural_size(), first);
        let mut shown = self.shown.get();
        shown[i] = true;
        self.shown.set(shown);
        slot.show()?;
        let mut open = self.open.get();
        open[i] = true;
        self.open.set(open);
        bring_forward(slot.window());
        drop(slots);
        self.match_title_bar(kind, 0);
        Ok(())
    }

    /// Darkens the window's title bar when its Fluent colours are dark, or lightens it. Until
    /// winit has made the window there is no HWND: it tries again shortly, a few times.
    fn match_title_bar(&self, kind: Kind, tries: u32) {
        const RETRIES: u32 = 20;
        let done = self.slots.borrow()[kind.index()]
            .as_ref()
            .is_none_or(|slot| match hwnd(slot.window()) {
                Some(hwnd) => {
                    use_dark_title_bar(hwnd, slot.dark());
                    true
                }
                None => false,
            });
        if !done && tries < RETRIES {
            let me = self.me.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(25), move || {
                if let Some(windows) = me.upgrade() {
                    windows.match_title_bar(kind, tries + 1);
                }
            });
        }
    }

    fn make(&self, kind: Kind) -> Result<Slot, PlatformError> {
        let slot = match kind {
            Kind::Settings => {
                let w = SettingsWindow::new()?;
                self.setup_settings(&w);
                Slot::Settings(w)
            }
            Kind::Welcome => Slot::Welcome(WelcomeWindow::new()?),
            Kind::Tidy => Slot::Tidy(TidyWindow::new()?),
        };
        slot.shell(|s| {
            s.set_sandbox(self.sandbox);
            s.set_scheme_override(scheme_override(self.sandbox));
        });
        slot.set_font_family(font_family());
        let me = self.me.clone();
        slot.shell(|s| {
            s.on_dark_changed(move |_| {
                if let Some(windows) = me.upgrade() {
                    windows.match_title_bar(kind, 0);
                }
            })
        });
        let me = self.me.clone();
        slot.window().on_close_requested(move || {
            if let Some(windows) = me.upgrade() {
                windows.closed(kind);
            }
            CloseRequestResponse::HideWindow
        });
        Ok(slot)
    }

    /// Closes the window of `kind`, as its close button would.
    pub fn close(&self, kind: Kind) {
        if !self.is_open(kind) {
            return;
        }
        if let Some(slot) = &self.slots.borrow()[kind.index()] {
            let _ = slot.hide();
        }
        self.closed(kind);
    }

    /// The user closed a window.
    fn closed(&self, kind: Kind) {
        let mut open = self.open.get();
        open[kind.index()] = false;
        self.open.set(open);
        if !open.contains(&true) {
            (self.on_empty)();
        }
    }

    /// Closes every window (the main process said `Close`, or went away), then `on_empty`.
    pub fn close_all(&self) {
        for slot in self.slots.borrow().iter().flatten() {
            let _ = slot.hide();
        }
        self.open.set([false; 3]);
        (self.on_empty)();
    }

    pub fn is_open(&self, kind: Kind) -> bool {
        self.open.get()[kind.index()]
    }

    /// How many open windows there are.
    pub fn open_count(&self) -> usize {
        self.open.get().iter().filter(|o| **o).count()
    }

    /// How many components of `kind` were ever made (at most one).
    pub fn made(&self, kind: Kind) -> u32 {
        self.made.get()[kind.index()]
    }

    /// The font family the window of `kind` draws in, if one was made.
    pub fn font_family(&self, kind: Kind) -> Option<String> {
        self.slots.borrow()[kind.index()]
            .as_ref()
            .map(|s| s.font_family())
    }

    /// Runs `f` with the window of `kind`, if one was made.
    pub fn with_window<R>(&self, kind: Kind, f: impl FnOnce(&slint::Window) -> R) -> Option<R> {
        self.slots.borrow()[kind.index()]
            .as_ref()
            .map(|s| f(s.window()))
    }
}

/// A development build's sandbox run can preview the other theme with `NOOKERY_THEME=Light`
/// or `Dark`, as the main process's nooks can: 1 light, 2 dark, 0 the system's.
fn scheme_override(sandbox: bool) -> i32 {
    if !(cfg!(any(debug_assertions, feature = "measure")) && sandbox) {
        return 0;
    }
    match std::env::var("NOOKERY_THEME").as_deref() {
        Ok("Light") => 1,
        Ok("Dark") => 2,
        _ => 0,
    }
}

/// The family the windows draw in: Segoe UI Variable Text, or Segoe UI where it isn't
/// installed (before Windows 11). Slint's font lookup takes one name and falls back to the
/// system's default, so the check is made here, once, through GDI's list of families.
pub fn font_family() -> &'static str {
    static FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        if font_installed("Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        }
    })
}

fn font_installed(family: &str) -> bool {
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        seen: LPARAM,
    ) -> i32 {
        // SAFETY: `seen` is the `bool` passed below, alive for the call.
        unsafe { *(seen as *mut bool) = true };
        0 // one is enough
    }
    let mut font: LOGFONTW = unsafe { std::mem::zeroed() };
    font.lfCharSet = DEFAULT_CHARSET;
    for (slot, c) in font
        .lfFaceName
        .iter_mut()
        .zip(family.encode_utf16().take(31))
    {
        *slot = c;
    }
    let mut seen = false;
    // SAFETY: the screen DC, released below; a callback that only sets `seen`.
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        EnumFontFamiliesExW(dc, &font, Some(found), &mut seen as *mut bool as LPARAM, 0);
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    seen
}

/// The window's HWND, once winit has made it (`None` on the testing backend).
fn hwnd(window: &slint::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    hwnd_of(&window.window_handle())
}

fn hwnd_of(handle: &slint::WindowHandle) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as _),
        _ => None,
    }
}

/// Where a window goes and how big it is, in physical pixels: `natural` (logical pixels) at
/// `scale`, made smaller where the monitor's work area (left, top, right, bottom) can't hold
/// it with its frame, and centred on that work area.
pub fn placement(
    natural: (f32, f32),
    scale: f32,
    (left, top, right, bottom): (i32, i32, i32, i32),
) -> (PhysicalPosition, PhysicalSize) {
    // The title bar and borders around the client area, and a little air.
    const FRAME: (f32, f32) = (16.0, 40.0);
    const AIR: f32 = 16.0;
    let fit = |natural: f32, frame: f32, room: i32| {
        let most = room as f32 - (frame + AIR) * scale;
        (natural * scale).min(most).max(1.0).round() as u32
    };
    let (work_w, work_h) = (right - left, bottom - top);
    let w = fit(natural.0, FRAME.0, work_w);
    let h = fit(natural.1, FRAME.1, work_h);
    let outer_w = w as i32 + (FRAME.0 * scale) as i32;
    let outer_h = h as i32 + (FRAME.1 * scale) as i32;
    let x = left + ((work_w - outer_w) / 2).max(0);
    let y = top + ((work_h - outer_h) / 2).max(0);
    (PhysicalPosition::new(x, y), PhysicalSize::new(w, h))
}

/// Places the window, before it is shown, centred on the work area of the monitor under the
/// pointer. The first time it also gets its natural size (made to fit a small or scaled-up
/// screen), so it never opens at whatever size its content would like.
fn place_under_pointer(window: &slint::Window, natural: (f32, f32), first: bool) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pointer = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls with valid out pointers.
    let (scale, work) = unsafe {
        if GetCursorPos(&mut pointer) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 {
            dpi_x = 96;
        }
        let w = info.rcWork;
        (dpi_x as f32 / 96.0, (w.left, w.top, w.right, w.bottom))
    };
    let natural = if first {
        natural
    } else {
        let size = window.size().to_logical(window.scale_factor());
        (size.width, size.height)
    };
    let (position, size) = placement(natural, scale, work);
    if first {
        window.set_size(size);
    }
    window.set_position(position);
}

/// Darkens the title bar when the Fluent style is dark (winit does it too, through an
/// undocumented call; this is the documented one), or lightens it.
fn use_dark_title_bar(hwnd: windows_sys::Win32::Foundation::HWND, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let on: i32 = dark.into();
    // SAFETY: a live HWND and a 4-byte BOOL.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&on as *const i32).cast(),
            size_of::<i32>() as u32,
        )
    };
}

/// Restores a minimised window and asks for the foreground (which the main process allowed
/// with `AllowSetForegroundWindow` before asking for the window).
fn bring_forward(window: &slint::Window) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // SAFETY: a live HWND.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}
