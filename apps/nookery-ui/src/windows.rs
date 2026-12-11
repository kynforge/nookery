//! The windows: at most one of each kind. A request for a kind that is open brings it
//! forward; closing the last one calls `on_empty` (which ends the event loop).
//!
//! A window opens centred on the monitor under the pointer. Its title bar follows the Fluent
//! style's light or dark colours (`DWMWA_USE_IMMERSIVE_DARK_MODE`). No Mica: the software
//! renderer presents opaque pixels, so windows get the style's solid background.

use crate::ui::{SettingsWindow, Shell, TidyWindow, WelcomeWindow};
use nookery_ipc::WindowRequest;
use slint::{CloseRequestResponse, ComponentHandle, PhysicalPosition, PlatformError};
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
}

/// The process's windows. Lives on the Slint thread.
pub struct Windows {
    sandbox: bool,
    /// Each kind's component, once made. A closed window is hidden and kept, and shown again
    /// by the next request for its kind.
    slots: RefCell<[Option<Slot>; 3]>,
    open: Cell<[bool; 3]>,
    made: Cell<[u32; 3]>,
    on_empty: Box<dyn Fn()>,
    me: Weak<Windows>,
}

impl Windows {
    /// `on_empty` runs when the last open window closes, and on [`Windows::close_all`].
    pub fn new(sandbox: bool, on_empty: impl Fn() + 'static) -> Rc<Windows> {
        Rc::new_cyclic(|me| Windows {
            sandbox,
            slots: RefCell::new([None, None, None]),
            open: Cell::new([false; 3]),
            made: Cell::new([0; 3]),
            on_empty: Box::new(on_empty),
            me: me.clone(),
        })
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
        let slots = self.slots.borrow();
        let slot = slots[i].as_ref().expect("made above");
        place_under_pointer(slot.window(), slot.natural_size());
        slot.show()?;
        let mut open = self.open.get();
        open[i] = true;
        self.open.set(open);
        use_dark_title_bar(slot.window(), slot.dark());
        bring_forward(slot.window());
        Ok(())
    }

    fn make(&self, kind: Kind) -> Result<Slot, PlatformError> {
        let slot = match kind {
            Kind::Settings => Slot::Settings(SettingsWindow::new()?),
            Kind::Welcome => Slot::Welcome(WelcomeWindow::new()?),
            Kind::Tidy => Slot::Tidy(TidyWindow::new()?),
        };
        slot.shell(|s| s.set_sandbox(self.sandbox));
        let me = self.me.clone();
        slot.window().on_close_requested(move || {
            if let Some(windows) = me.upgrade() {
                windows.closed(kind);
            }
            CloseRequestResponse::HideWindow
        });
        Ok(slot)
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

    /// Runs `f` with the window of `kind`, if one was made.
    pub fn with_window<R>(&self, kind: Kind, f: impl FnOnce(&slint::Window) -> R) -> Option<R> {
        self.slots.borrow()[kind.index()]
            .as_ref()
            .map(|s| f(s.window()))
    }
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

/// Places the window, before it is shown, centred on the work area of the monitor under the
/// pointer.
fn place_under_pointer(window: &slint::Window, (width, height): (f32, f32)) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pointer = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls with valid out pointers.
    unsafe {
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
        let scale = dpi_x as f32 / 96.0;
        let work = info.rcWork;
        let (w, h) = ((width * scale) as i32, (height * scale) as i32);
        let x = work.left + ((work.right - work.left - w) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - h) / 2).max(0);
        window.set_position(PhysicalPosition::new(x, y));
    }
}

/// Darkens the title bar when the Fluent style is dark (winit does it too, through an
/// undocumented call; this is the documented one). Retried once the event loop has made the
/// window, if it hasn't yet.
fn use_dark_title_bar(window: &slint::Window, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let set = move |hwnd| {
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
    };
    if let Some(hwnd) = hwnd(window) {
        set(hwnd);
        return;
    }
    let handle = window.window_handle();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let Some(hwnd) = hwnd_of(&handle) {
            set(hwnd);
        }
    });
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
