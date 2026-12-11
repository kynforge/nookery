//! Guard mode: Clearpane Nooks 0.1.4 is installed, so Nookery changes nothing.
//!
//! It starts no engine, reads and writes no data file, and hides or shows nothing: it never
//! touches 0.1.4's data, its hidden files or Explorer's icons. It holds the single-instance
//! lock, keeps a hidden window, and shows Welcome (in the UI process), which says why. It has
//! no tray icon and no nooks.
//!
//! - Welcome is served a [`Status`] with `old_nooks` set and no nooks. Every command but
//!   `Welcomed` is refused, `BringNooksOver` and `ShowLeftovers` too: 0.1.4's layout isn't
//!   imported (decided 2026-12-11), so Welcome never offers them.
//! - A second start brings Welcome forward; `--release-all` and the uninstall hook ask it to
//!   exit, and it does at once.
//! - It exits with [`OLD_NOOKS_EXIT`] when Welcome closes, when the UI dies or can't start
//!   (logged, with no message box), and when asked to.
//! - A `--background` start (Start with Windows, at sign-in) doesn't reach it: `main.rs`
//!   exits 2 at once, so no invisible copy waits in the background with no tray icon.
//!
//! 0.1.4 counts as installed only while its exe is there (`places::old_nooks_installed`), so a
//! `Clearpane.Nooks` folder that an uninstall left partly behind doesn't keep guard mode on.

use crate::app::{Signals, WM_WAKE};
use crate::commands::{Command, Outcome, Status, WindowRequest};
use crate::log;
use crate::places::{self, OLD_NOOKS_EXIT};
use crate::ui_host::{self, UiEvent, UiHost};
use nookery_ipc::{OldNooks, ToUi};
use nookery_win::instance::Instance;
use std::cell::RefCell;
use std::sync::Arc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
    PostQuitMessage, RegisterClassExW, TranslateMessage, WM_APP, WM_ENDSESSION, WM_QUERYENDSESSION,
    WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::w;

/// The UI's messages arrived.
const WM_UI: u32 = WM_APP + 6;

/// Development builds: what the tests ask of guard mode.
#[cfg(debug_assertions)]
mod test_messages {
    use super::WM_APP;
    /// The UI process's id, or 0 when none runs (as the app's).
    pub const UI_PID: u32 = WM_APP + 47;
    /// What runs (`app::what_runs`): bit 0 guard mode, bit 1 a tray icon, bit 2 an engine,
    /// bit 3 a nook window.
    pub const WHAT_RUNS: u32 = WM_APP + 49;
}

/// Why commands are refused.
const INSTALLED: &str = "Nooks 0.1.4 is still installed";

struct Guard {
    signals: Arc<Signals>,
    ui: UiHost,
}

thread_local! {
    static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) };
}

/// Runs guard mode until Welcome closes or it's asked to exit. `instance` is the
/// single-instance lock, held until this returns. Always [`OLD_NOOKS_EXIT`], or 1 if its
/// window can't be made.
pub fn run(instance: Instance, signals: Arc<Signals>) -> i32 {
    let sandbox = places::is_sandbox();
    let hwnd = match create_window() {
        Ok(hwnd) => hwnd,
        Err(e) => {
            log::report(
                "Couldn't make guard mode's window.",
                e.raw_os_error().map(|c| c as u32),
            );
            return 1;
        }
    };
    signals.set_window(hwnd);
    let mut ui = UiHost::new(hwnd, WM_UI, sandbox);
    if signals.exit_requested() {
        unsafe { DestroyWindow(hwnd) };
        return OLD_NOOKS_EXIT;
    }
    if let Err(e) = ui.open(WindowRequest::Welcome) {
        log::report(
            "Couldn't start the UI process.",
            e.raw_os_error().map(|c| c as u32),
        );
        unsafe { DestroyWindow(hwnd) };
        return OLD_NOOKS_EXIT;
    }
    GUARD.with(|g| *g.borrow_mut() = Some(Guard { signals, ui }));
    // A request that came in before the window was known.
    with_guard(Guard::wake);

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if let Some(mut guard) = GUARD.with(|g| g.borrow_mut().take()) {
        guard.ui.close();
    }
    unsafe { DestroyWindow(hwnd) };
    drop(instance);
    OLD_NOOKS_EXIT
}

/// What Welcome is told: 0.1.4 is installed, nothing to import, no nooks.
fn status() -> Status {
    Status {
        old_nooks: Some(OldNooks {
            import_available: false,
            copy_taken: false,
            leftovers: 0,
        }),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        ..Status::default()
    }
}

impl Guard {
    /// A second start asked for Welcome, or `--release-all` for an exit.
    fn wake(&mut self) {
        if self.signals.exit_requested() {
            log::line("Asked to close while Nooks 0.1.4 is installed.");
            self.quit();
            return;
        }
        if self.signals.take_show() {
            self.open_welcome();
        }
    }

    /// Brings Welcome forward. A UI that stopped answering is replaced by a fresh one; guard
    /// mode ends only if none can start.
    fn open_welcome(&mut self) {
        self.ui.replace_if_stuck();
        if self.ui.open(WindowRequest::Welcome).is_err() {
            log::line("Couldn't bring Welcome forward, so guard mode ends.");
            self.quit();
        }
    }

    fn take_ui(&mut self) {
        for event in self.ui.take_events() {
            match event {
                UiEvent::Hello(protocol) => match nookery_ipc::check_hello(protocol) {
                    Ok(()) => {
                        self.ui.greet(status());
                    }
                    Err(_) => self.ui.refuse(),
                },
                UiEvent::Command { seq, command } => {
                    let outcome = match command {
                        // Welcome closed. Nothing is saved: guard mode writes no data file.
                        Command::Welcomed => Outcome::Done,
                        _ => Outcome::Refused(INSTALLED.to_owned()),
                    };
                    self.ui.send(ToUi::Status(status()));
                    self.ui.send(ToUi::Outcome { seq, outcome });
                }
                UiEvent::Closed(end) => self.ui.closed(end),
            }
        }
        self.quit_without_ui();
    }

    /// Welcome closed, or its process died or was given up on: guard mode ends with it.
    fn quit_without_ui(&mut self) {
        if !self.ui.running() {
            self.quit();
        }
    }

    fn quit(&mut self) {
        self.ui.close();
        unsafe { PostQuitMessage(OLD_NOOKS_EXIT) };
    }
}

/// Whether guard mode runs in this process.
#[cfg(debug_assertions)]
pub fn running() -> bool {
    GUARD.with(|g| g.try_borrow().map_or(true, |g| g.is_some()))
}

/// Runs `f` with guard mode's state, if it's free (the window procedure can be reentered).
fn with_guard(f: impl FnOnce(&mut Guard)) {
    GUARD.with(|g| {
        if let Ok(mut g) = g.try_borrow_mut()
            && let Some(guard) = g.as_mut()
        {
            f(guard);
        }
    });
}

fn create_window() -> std::io::Result<HWND> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: w!("Nookery.Guard"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("Nookery.Guard"),
            w!("Nookery"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(hwnd)
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_WAKE => with_guard(Guard::wake),
        WM_UI => with_guard(Guard::take_ui),
        WM_TIMER if wparam == ui_host::HELLO_TIMER => with_guard(|g| {
            g.ui.hello_overdue();
            g.quit_without_ui();
        }),
        // Nothing to save: guard mode has no data of its own.
        WM_QUERYENDSESSION => return 1,
        WM_ENDSESSION => {
            if wparam != 0 {
                with_guard(Guard::quit);
            }
        }
        #[cfg(debug_assertions)]
        test_messages::UI_PID => {
            let mut pid = 0;
            with_guard(|g| pid = g.ui.pid().unwrap_or(0));
            return pid as LRESULT;
        }
        #[cfg(debug_assertions)]
        test_messages::WHAT_RUNS => return crate::app::what_runs(),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}
