//! The running app (0.1.4's `App.xaml.cs` and `NookManager.cs`): one window per nook, the
//! tray, the nook menus, saving, and the desktop engine behind them. Everything runs on the
//! UI thread.
//!
//! A hidden window of the app's own takes the UI thread's messages: wake-ups posted from
//! other threads (the desktop and folder watchers, the shell helper's answers, the
//! single-instance requests), the timers, and Windows' broadcasts (`TaskbarCreated`, display,
//! setting and power changes, signing out). It is a top-level window, never shown, rather than
//! a message-only one: those don't receive broadcasts.
//!
//! The app's state lives in `Rc<RefCell<App>>`, which is also every nook window's
//! [`NookHost`]. The hidden window borrows it only when it is free: what arrives while it is
//! busy waits in [`Inbox`] and a short retry timer brings it back (a nook's menu is shown from
//! inside its host call, so the state is busy while it's open; the tray's menu is shown with
//! the state free).
//!
//! Items get menus (`item_menu`): a group nook's are Nookery's own, shown here as the nook's
//! menu is; a folder view's are Explorer's, shown by the shell helper, which starts when the
//! pointer rests on one of its items (`hover_item`). Open and shell answers come back as
//! `WM_SHELL`; one-off failures become notifications from the tray icon.
//!
//! Questions ("Delete this nook?") are notices drawn inside the nook, never dialog windows:
//! the app shows one with `NookWindow::show_notice` and acts on the answer
//! (`notice_answered`). Deleting items (`recycle`) shows Nookery's own first, sends them to
//! the Recycle Bin in the shell helper, and hides again whatever the user kept.
//!
//! Quick-hide (a double-click on an empty spot of the desktop hides or shows the nooks, and
//! outside a sandbox the desktop's icons) is watched for on a thread of its own
//! ([`QuickHide`]), which runs only while the setting is on. Settings apply at once
//! (`update_settings`).
//!
//! What a person asks for (the tray, a nook's menu, and the UI process's windows) goes
//! through one entry point, [`App::run_command`], with [`App::status`],
//! [`App::tidy_plan`] and [`App::on_status_changed`] to report back (see `commands`).
//! "New folder view…" asks the shell helper's folder picker and makes the nook when it
//! answers.
//!
//! Settings, Welcome and "Tidy my desktop…" are windows of the UI process
//! ([`UiHost`](crate::ui_host::UiHost)), started when one is asked for: by the tray (its
//! Settings, or a left-click on the icon), a nook's menu, a second start, or the UI itself.
//! Its commands arrive at the hidden window (`WM_UI`) and run when the app is free, as the
//! tray's do; each new [`Status`] is sent to it from `on_status_changed`. If the UI can't be
//! started, the tray says which window ("Nookery couldn't open its Welcome window") and the
//! log has the code: the main process itself shows no dialog. Welcome opens at the start
//! when Nookery hasn't welcomed anyone yet, or when there are no nooks and the start isn't
//! `--background`.
//!
//! Start with Windows (`autostart`) is the main process's: Settings' switch, and once, with
//! the first nook, the installed copy turns it on by itself (`turn_on_start_with_windows_once`).
//! The installed copy also takes the Run value over from another copy at the start. Under the
//! development rules it is the sandbox's registry file. Bringing 0.1.4's nooks over is refused.

use crate::commands::{
    Command, ListenerId, NookChange, NookColour, NookSummary, Outcome, SettingChange, Status,
    TidyPlan, WindowRequest,
};
use crate::menus::{self, ItemCommand, NookCommand, TrayCommand};
use crate::stats_host::StatsHost;
use crate::tray::{self, Tray};
use crate::ui_host::{self, UiEvent, UiHost};
use crate::updates::{self, Updates};
use crate::{log, places};
use nookery_core::drops::{self, DropContext, DropEffect, DropPlan};
use nookery_core::items::{self, ItemInfo, ItemMetrics};
use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{
    Display, Gradient, IconSize, Layout, Look, Nook, NookKind, NookTint, Placement, Rect, Settings,
    SortOrder,
};
use nookery_core::paths::{PathKey, PathSet, fold};
use nookery_core::placements;
use nookery_core::setups::{Setups, setup_key};
use nookery_core::tidy;
use nookery_core::view::{Notice, ViewItem};
use nookery_win::autostart::AutoStart;
use nookery_win::collate::natural_names;
use nookery_win::desktop_layer;
use nookery_win::displays;
use nookery_win::dragdrop::{DragOutcome, DropData};
use nookery_win::elevated;
use nookery_win::engine::{DesktopEngine, EngineDeps, EngineEvent};
use nookery_win::hider;
use nookery_win::install;
use nookery_win::instance::Instance;
use nookery_win::nook_window::{self, NookHost, NookWindow};
use nookery_win::quick_hide::QuickHide;
use nookery_win::render::IconPixels;
use nookery_win::shell_host::{IconCache, MenuOutcome, Reply, ShellHost, Ticket, Verb};
use nookery_win::watcher::{DesktopChange, DesktopWatcher};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EndMenu, GetCursorPos, GetWindowRect,
    IsWindowVisible, KillTimer, PBT_APMRESUMEAUTOMATIC, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetTimer, WM_APP, WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_HOTKEY,
    WM_LBUTTONUP, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::core::w;

// ---- messages and timers of the hidden window ----------------------------------------------------

/// Something is waiting: desktop changes, a folder nook's folder changed, or a request from
/// another start.
pub(crate) const WM_WAKE: u32 = WM_APP + 1;
/// The shell helper has answers.
const WM_ICONS: u32 = WM_APP + 2;
/// The tray icon was clicked; lParam is the mouse message.
const WM_TRAY: u32 = WM_APP + 3;
/// The shell helper has open or shell answers (menus, verbs).
const WM_SHELL: u32 = WM_APP + 4;
/// Posted by quick-hide's thread: a double-click on an empty spot of the desktop (wParam 0),
/// or log lines waiting (wParam 1), which are written here so that thread never waits on
/// the log file.
const WM_QUICK_HIDE: u32 = WM_APP + 5;
/// The UI process sent something, or its connection ended.
const WM_UI: u32 = WM_APP + 6;
/// The update fetch process answered (`updates`).
const WM_UPDATE: u32 = WM_APP + 7;
/// `NIN_BALLOONUSERCLICK`: the tray's notification was clicked.
const NIN_BALLOONUSERCLICK: u32 = 0x0405;

/// `ERROR_CANCELLED`: the user said no (at the admin prompt, say). Not a failure.
const CANCELLED: u32 = 1223;

/// 0.1.4's `TellSharedStayPut`.
const SHARED_STAY_PUT: (&str, &str) = (
    "Shared shortcuts stay put",
    "Windows needs your OK to put shortcuts that are shared with everyone on this PC back on the desktop, so they're staying in their nook for now.",
);

/// 0.1.4's words for a name `RenameTarget` refuses.
const BAD_NAME: (&str, &str) = (
    "That name won't work",
    "File names can't be empty, end with a dot, or contain any of these: \\ / : * ? \" < > |",
);

/// The failure Windows gives a rename of a shared shortcut without admin rights.
const ERROR_ACCESS_DENIED: u32 = 5;
/// 0.1.4's words for that failure.
const SHARED_RENAME: &str = "It's a shortcut shared with everyone on this PC, so Windows only lets an administrator rename it.";

/// The layout is saved this long after the last change (0.1.4's `_saveTimer`).
const SAVE_TIMER: usize = 1;
const SAVE_MS: u32 = 400;
/// The engine's housekeeping, only while it has work waiting.
const TICK_TIMER: usize = 2;
const TICK_MS: u32 = 1000;
/// Folder nooks are refreshed this long after their folder last changed.
const REFRESH_TIMER: usize = 3;
const REFRESH_MS: u32 = 250;
/// Brings back what arrived while the app was busy.
const RETRY_TIMER: usize = 4;
const RETRY_MS: u32 = 100;
/// Development builds in a sandbox, with `NOOKERY_TEST_MENU_CLOSE_MS`: ends a nook's menu that
/// long after it shows.
#[cfg(debug_assertions)]
const TEST_MENU_CLOSE_TIMER: usize = 5;
// 6 is the UI host's `HELLO_TIMER`.
/// The status listeners hear of changes this long after the first, so a burst of changes
/// builds one status. Runs only while a change waits to be told.
const STATUS_TIMER: usize = 7;
const STATUS_MS: u32 = 50;
/// The "Find in nooks" hotkey's id, and its keys: Ctrl+Alt+F.
const FIND_HOTKEY: i32 = 1;

/// Quick-hide fades the nooks out and in: one opacity step this often.
const FADE_TIMER: usize = 10;
const FADE_MS: u32 = 15;
/// Opacity per step: about 120 ms from clear to solid.
const FADE_STEP: u8 = 32;
/// Tidy's refusal when the desktop changed since its plan was told (the UI shows the new plan).
pub const DESKTOP_CHANGED: &str = "the desktop changed";
/// The longest nook title, in characters.
const MAX_TITLE: usize = 256;

/// 0.1.4's `FindFree` spacing.
const SPACING: f64 = 16.0;

/// An icon asked for and not answered this long is asked for again (the helper may have been
/// restarted meanwhile).
const ASK_AGAIN: Duration = Duration::from_secs(30);

/// Development (and measurement) builds, sandbox only: messages tests send to the app's
/// hidden window.
#[cfg(any(debug_assertions, feature = "measure"))]
#[allow(dead_code)] // some are for one kind of build only
mod test_messages {
    use super::WM_APP;
    /// Opens the first nook's menu, as a right-click on its title does.
    pub const MENU: u32 = WM_APP + 20;
    /// "Hide nooks" / "Show nooks", as the tray does.
    pub const TOGGLE_HIDDEN: u32 = WM_APP + 21;
    /// Rolls the first nook up or down.
    pub const ROLL: u32 = WM_APP + 22;
    /// Returns the app's state: bit 0 the tick timer runs, bit 1 nooks are hidden, bit 2 a
    /// menu is open, bit 3 a nook shows a notice, bit 4 quick-hide's watcher runs; -1 busy.
    pub const STATE: u32 = WM_APP + 23;
    /// Measurement builds: `WM_TIMER` messages since the start.
    pub const TIMERS: u32 = WM_APP + 24;
    /// Measurement builds: logs the frame times recorded so far and forgets them; returns
    /// how many frame intervals there were.
    pub const FRAMES: u32 = WM_APP + 25;
    /// Measurement builds: every nook's icon size (wParam 0 small, 1 medium, 2 large).
    pub const ICON_SIZE: u32 = WM_APP + 26;
    /// Measurement builds: the theme (wParam 0 light, 1 dark).
    pub const THEME: u32 = WM_APP + 27;
    /// "New nook", as the tray does.
    pub const NEW_NOOK: u32 = WM_APP + 28;
    /// Commits the first nook where its window is, as the end of a move does.
    pub const COMMIT: u32 = WM_APP + 29;
    /// Development builds: the shell helper's process id, or 0 when none runs.
    pub const SHELL_PID: u32 = WM_APP + 30;
    /// Development builds: the pointer rested on the first folder view's first item.
    pub const HOVER: u32 = WM_APP + 31;
    /// Development builds: chooses an item menu command (wParam, in `ItemCommand`'s order)
    /// for the first nook's first item.
    pub const ITEM_COMMAND: u32 = WM_APP + 32;
    /// Development builds: opens a file that doesn't exist, as the item menu's Open does.
    pub const OPEN_MISSING: u32 = WM_APP + 33;
    /// Development builds: "Delete nook…" from the first nook's menu.
    pub const DELETE_NOOK: u32 = WM_APP + 34;
    /// Development builds: presses button wParam of the notice the first nook shows, as a
    /// click does; -2 when it shows none.
    pub const NOTICE_BUTTON: u32 = WM_APP + 35;
    /// Development builds: brings every item's flags in step, as any change does.
    pub const REFRESH: u32 = WM_APP + 36;
    /// Development builds: 1 when a nook shows a rename editor, else 0. With wParam 1 the
    /// editor is also closed, as Esc does.
    pub const EDITOR: u32 = WM_APP + 37;
    /// Development builds: renames the first nook's first item to `TEST_LABELS[wParam]`, as
    /// its editor's Enter does; -2 when there is no such item or label.
    pub const RENAME_ITEM: u32 = WM_APP + 38;
    /// Development builds: renames the first nook to `TEST_LABELS[wParam]`, as its title
    /// editor's Enter does.
    pub const RENAME_NOOK: u32 = WM_APP + 39;
    /// Development builds: drops the paths listed in the sandbox's `data\test-drop.txt` (one
    /// a line) on a nook, as a drop target's `Drop` would. `wParam`: the nook's place in the
    /// layout (bits 0-7), Ctrl (bit 8), Nookery's own format (bit 9), and the drop index
    /// plus one (bits 16 and up; 0 for none).
    pub const DROP: u32 = WM_APP + 40;
    /// Development builds: a double-click on an empty spot of the desktop, as quick-hide's
    /// watcher reports one.
    pub const DOUBLE_CLICK: u32 = WM_APP + 41;
    /// Development builds: turns a setting on (bit 0 of wParam set) or off, as Settings will.
    /// The rest of wParam says which: 0 quick-hide, 1 Keep tidy.
    pub const SETTING: u32 = WM_APP + 42;
    /// Development builds: runs `COMMANDS[wParam]`, as the tray, a nook's menu or the UI
    /// process would.
    pub const COMMAND: u32 = WM_APP + 43;
    /// Development builds: writes `status()` to the sandbox's `data\test-status.txt`
    /// (`commands::status_test_line`).
    pub const STATUS: u32 = WM_APP + 44;
    /// Development builds: the tray's Settings, as its menu or a left-click on the icon does.
    pub const TRAY_SETTINGS: u32 = WM_APP + 45;
    /// Development builds: "Nook settings…" from the first nook's menu.
    pub const NOOK_SETTINGS: u32 = WM_APP + 46;
    /// Development builds: the UI process's id, or 0 when none runs.
    pub const UI_PID: u32 = WM_APP + 47;
    /// Development builds: the tray's "Tidy my desktop…".
    pub const TRAY_TIDY: u32 = WM_APP + 48;
    /// What runs: bit 0 guard mode, bit 1 a tray icon, bit 2 an engine, bit 3 a nook window
    /// (`guard.rs` answers 1).
    pub const WHAT_RUNS: u32 = WM_APP + 49;
    /// Development builds: a fingerprint of the tray's glyph (`tray::icon_fingerprint`), after
    /// showing the dark taskbar's (wParam 1) or the light one's (wParam 2); wParam 0 changes
    /// nothing.
    pub const TRAY_ICON: u32 = WM_APP + 60;
    /// Development builds: writes the tray menu's labels, one a line, to the sandbox's
    /// `data\test-tray-menu.txt`, as it would show now. Answers how many there are.
    pub const TRAY_MENU: u32 = WM_APP + 50;
    /// Development builds: a drag out of a nook starts (wParam 1) or ends (0), as OLE's
    /// loop would, with the app free meanwhile.
    pub const DRAG: u32 = WM_APP + 51;
    /// Development builds: a click on the tray's notification.
    pub const BALLOON_CLICK: u32 = WM_APP + 52;
    pub const LAST: u32 = TRAY_ICON;

    /// The commands `COMMAND` runs, by wParam.
    #[cfg(any(debug_assertions, feature = "measure"))]
    pub const COMMANDS: [fn() -> crate::commands::Command; 8] = {
        use crate::commands::Command as C;
        [
            || C::NewNook,
            || C::NewFolderView,
            || C::OpenTidy,
            // Run with the plan as it stands (see `COMMAND`).
            || C::Tidy { plan: 0 },
            || C::UndoTidy,
            || C::ReleaseEverything,
            || C::ToggleHidden,
            || C::Exit,
        ]
    };

    /// The labels `RENAME_ITEM` and `RENAME_NOOK` give: a good one, a bad one, one a test
    /// makes sure is taken, and a title with spaces around it.
    pub const TEST_LABELS: [&str; 4] = [
        "Renamed by test.txt",
        "bad|name.txt",
        "Taken by test.txt",
        "  Renamed nook  ",
    ];
}

/// Measurement builds: the theme set by `test_messages::THEME` (0 none, 1 light, 2 dark).
#[cfg(feature = "measure")]
static THEME_OVERRIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

// ---- requests from other threads -------------------------------------------------------------

/// Requests from the single-instance thread: another start asked this copy to show itself,
/// or release-all (or the uninstaller) asked it to close. Made before the lock is taken, so
/// nothing is lost if one arrives before the app's window exists.
#[derive(Default)]
pub struct Signals {
    hwnd: AtomicUsize,
    show: AtomicBool,
    exit: AtomicBool,
}

impl Signals {
    pub fn new() -> Arc<Signals> {
        Arc::new(Signals::default())
    }

    pub fn request_show(&self) {
        self.show.store(true, Ordering::SeqCst);
        self.wake();
    }

    pub fn request_exit(&self) {
        self.exit.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// The window the signals wake (posting it `WM_WAKE`).
    pub(crate) fn set_window(&self, hwnd: HWND) {
        self.hwnd.store(hwnd as usize, Ordering::SeqCst);
    }

    /// Another start asked for a window: true once per request.
    pub(crate) fn take_show(&self) -> bool {
        self.show.swap(false, Ordering::SeqCst)
    }

    /// `--release-all` or the uninstall hook asked this copy to exit.
    pub(crate) fn exit_requested(&self) -> bool {
        self.exit.load(Ordering::SeqCst)
    }

    fn wake(&self) {
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            // SAFETY: posting to a window that has gone fails harmlessly.
            unsafe { PostMessageW(hwnd as HWND, WM_WAKE, 0, 0) };
        }
    }
}

/// What the hidden window saw while the app was busy, handled when it is next free.
#[derive(Default)]
struct Inbox {
    icons: Cell<bool>,
    shell: Cell<bool>,
    displays: Cell<bool>,
    settings: Cell<bool>,
    resumed: Cell<bool>,
    explorer: Cell<bool>,
    end_session: Cell<bool>,
    double_click: Cell<bool>,
    /// The UI process sent something, or its connection ended.
    ui: Cell<bool>,
    /// A left-click on the tray icon: Settings.
    tray_click: Cell<bool>,
    /// The "Find in nooks" hotkey was pressed.
    find: Cell<bool>,
    /// The update fetch process answered.
    updates: Cell<bool>,
    /// The tray's notification was clicked.
    balloon_click: Cell<bool>,
}

/// The layout waiting for the save timer, and where it goes: reachable without borrowing the
/// app, so signing out and the panic hook can write it.
struct Saver {
    path: PathBuf,
    pending: Rc<RefCell<Option<Layout>>>,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
    static INBOX: Inbox = Inbox::default();
    static SAVER: RefCell<Option<Saver>> = const { RefCell::new(None) };
}

/// This run's requests, for the console's Ctrl+C handler and for closing while busy.
static SIGNALS: OnceLock<Arc<Signals>> = OnceLock::new();
/// Set while this run has hidden Explorer's icon list (never in a sandbox), so a panic shows
/// it again.
static ICONS_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Writes the layout waiting for the save timer, if any, without borrowing the app.
fn flush_pending_save() {
    let _ = SAVER.try_with(|saver| {
        if let Ok(saver) = saver.try_borrow()
            && let Some(saver) = saver.as_ref()
            && let Ok(mut pending) = saver.pending.try_borrow_mut()
            && let Some(layout) = pending.take()
        {
            save_layout_to(&saver.path, &layout);
        }
    });
}

/// Whether a close (asked for, or Windows signing out) is waiting.
fn closing_requested() -> bool {
    SIGNALS.get().is_some_and(|s| s.exit.load(Ordering::SeqCst))
        || INBOX.with(|i| i.end_session.get())
}

/// A panic logs where it happened (the file's name and line, never the message, which could
/// hold a path), shows the desktop's icons if this run hid them, and writes a waiting layout.
fn install_panic_hook(sandbox: bool) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::line(&format!("Nookery panicked at {}.", log::panic_place(info)));
        if !sandbox && ICONS_HIDDEN.swap(false, Ordering::SeqCst) {
            desktop_layer::set_icons_visible(true);
        }
        flush_pending_save();
        previous(info);
    }));
}

/// Development builds run with a console: Ctrl+C (or closing it) closes the app cleanly.
#[cfg(debug_assertions)]
fn install_console_handler() {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    unsafe extern "system" fn on_ctrl(event: u32) -> windows_sys::core::BOOL {
        if let Some(signals) = SIGNALS.get() {
            signals.request_exit();
        }
        if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
            // Closing the console ends the process when this returns: give the app a moment
            // to close (the process ends sooner if it does).
            std::thread::sleep(Duration::from_secs(4));
        }
        1
    }
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
}

// ---- the start ---------------------------------------------------------------------------------

/// Runs the app until it exits: the start (as `App.OnStartup` and `NookManager.Start`), then
/// the message loop. `instance` is the single-instance lock, held until this returns.
/// Runs the app until it's closed. `background`: started with `--background` (as Start with
/// Windows will), so it opens no window: Welcome waits for a start someone asked for.
pub fn run(
    instance: Instance,
    signals: Arc<Signals>,
    background: bool,
    update_failed: Option<u32>,
) -> i32 {
    let sandbox = places::is_sandbox();
    if sandbox {
        log::line("Running in a sandbox (NOOKERY_SANDBOX).");
    }
    log::line(&format!(
        "Nookery {} started (Windows {}).",
        env!("CARGO_PKG_VERSION"),
        log::windows_build()
    ));
    install_panic_hook(sandbox);
    let _ = SIGNALS.set(signals.clone());
    #[cfg(debug_assertions)]
    install_console_handler();
    // Development builds in a sandbox: tests run while the user works elsewhere, so an
    // editor Windows won't bring forward stays (`NOOKERY_TEST_FOCUS=lenient`).
    #[cfg(debug_assertions)]
    if sandbox && std::env::var("NOOKERY_TEST_FOCUS").is_ok_and(|v| v == "lenient") {
        nook_window::set_focus_for_tests(nook_window::FocusForTests::Lenient);
    }

    let hwnd = match create_hidden_window() {
        Ok(hwnd) => hwnd,
        Err(e) => {
            log::report(
                "Couldn't make the app's window.",
                e.raw_os_error().map(|c| c as u32),
            );
            return 1;
        }
    };
    signals.hwnd.store(hwnd as usize, Ordering::SeqCst);
    let asked_to_close = || {
        let asked = signals.exit.load(Ordering::SeqCst);
        if asked {
            log::line("Asked to close while starting, so nothing was changed.");
        }
        asked
    };
    if asked_to_close() {
        unsafe { DestroyWindow(hwnd) };
        return 0;
    }

    let app = match App::new(hwnd, signals.clone(), sandbox) {
        Ok(app) => app,
        Err(e) => {
            log::report(
                "Couldn't read Nookery's data, so nothing was changed.",
                e.raw_os_error().map(|c| c as u32),
            );
            unsafe { DestroyWindow(hwnd) };
            return 1;
        }
    };
    // Before anything is hidden: a close asked for at launch changes nothing.
    if asked_to_close() {
        drop(app);
        unsafe { DestroyWindow(hwnd) };
        return 0;
    }
    SAVER.with(|s| {
        let a = app.borrow();
        *s.borrow_mut() = Some(Saver {
            path: a.layout_path.clone(),
            pending: a.pending_save.clone(),
        });
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    #[cfg(debug_assertions)]
    if sandbox && std::env::var("NOOKERY_TEST_STATUS").is_ok_and(|v| v == "record") {
        app.borrow_mut()
            .on_status_changed(Box::new(record_status_change));
    }
    app.borrow_mut().start(update_failed);
    app.borrow_mut().welcome_at_start(background);
    // A request that came in before the window existed.
    pump(hwnd);

    let code = nook_window::run_message_loop();

    // Ends whatever is left if the loop stopped some other way.
    if let Some(app) = APP.with(|a| a.borrow_mut().take()) {
        if let Ok(mut a) = app.try_borrow_mut() {
            a.shut_down("the message loop ended");
        }
        drop(app);
    }
    SAVER.with(|s| s.borrow_mut().take());
    // The nooks are gone: their renderer goes too, or the process takes seconds to end.
    nook_window::release_renderer();
    unsafe { DestroyWindow(hwnd) };
    drop(instance);
    code
}

fn create_hidden_window() -> std::io::Result<HWND> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: w!("Nookery.App"),
            ..Default::default()
        };
        // Registered once per process; a second registration fails harmlessly.
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("Nookery.App"),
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

// ---- the app -----------------------------------------------------------------------------------

/// What an open or shell request was for, so its answer can be acted on.
enum Waiting {
    /// A folder view's item menu, for the nook with this id, and the item it was for (whose
    /// editor Explorer's Rename starts).
    Menu {
        id: String,
        first: String,
    },
    Open,
    Verb,
    /// Items sent to the Recycle Bin from the nook with this id. They stay shown until the
    /// answer (see `recycled`).
    Recycle {
        id: String,
        paths: Vec<String>,
    },
    /// A drop on the group nook `id` that brings items from elsewhere onto the user Desktop
    /// first: once they arrive, they and `claim` (items already on the desktop) join the nook
    /// at `index`.
    DropOnGroup {
        id: String,
        claim: Vec<String>,
        index: Option<usize>,
    },
    /// A drop on a folder view: `sources` were shown first and stay shown until the answer.
    DropOnFolder {
        sources: Vec<String>,
    },
    /// The folder picker, for "New folder view…".
    PickFolder,
}

/// What `on_status_changed` keeps.
pub type StatusListener = Box<dyn FnMut(&Status)>;

/// A log line from another thread: a message and maybe an error code.
type LogLine = (String, Option<u32>);

/// A notice a nook shows, waiting for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asking {
    /// "Delete this nook?"
    DeleteNook,
    /// A failure, with only an OK button: any answer just takes it away.
    Told,
}

/// A nook window and the nook it last showed.
struct Shown {
    window: NookWindow,
    nook: Nook,
    /// What the window shows, so a change of looks repaints it without listing its items.
    items: Vec<ViewItem>,
}

/// How a nook looks: what Settings' sliders and swatches change many times a second. A change
/// of looks touches no item, so it takes [`App::set_looks`]' fast path.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Looks {
    look: Look,
    tint: NookTint,
    gradient: Option<Gradient>,
    transparency: u8,
}

impl Looks {
    fn of(n: &Nook) -> Self {
        Looks {
            look: n.look,
            tint: n.tint,
            gradient: n.gradient,
            transparency: n.transparency,
        }
    }

    fn colour(self) -> NookColour {
        match self.gradient {
            Some(g) => NookColour::Gradient(g),
            None => NookColour::Solid(self.tint),
        }
    }

    fn put(self, n: &mut Nook) {
        n.look = self.look;
        n.tint = self.tint;
        n.gradient = self.gradient;
        n.transparency = self.transparency;
    }
}

/// Icons from the shell helper, kept by path, size and the item's last change.
#[derive(Default)]
struct IconState {
    cache: IconCache,
    /// Each shown item's last change, by folded path: the cache's stamp.
    stamps: HashMap<String, u64>,
    /// Asked for and not answered yet: (folded path, px), the stamp asked with, and when.
    asked: HashMap<(String, u32), (u64, Instant)>,
    /// Answered with no icon: not asked again until the windows are next brought up to date.
    tried: HashSet<(String, u32, u64)>,
}

pub struct App {
    me: Weak<RefCell<App>>,
    hwnd: HWND,
    sandbox: bool,
    signals: Arc<Signals>,
    engine: DesktopEngine,
    events: Rc<RefCell<Vec<EngineEvent>>>,
    /// The layout the engine last asked to save, until the save timer writes it.
    pending_save: Rc<RefCell<Option<Layout>>>,
    layout_path: PathBuf,
    settings: Settings,
    settings_path: PathBuf,
    /// Where the nooks sat on each arrangement of monitors (`setups.json`).
    setups: Setups,
    setups_path: PathBuf,
    /// Keep tidy, as the engine reads it (afresh each time, so a change applies at once).
    keep_tidy: Rc<Cell<bool>>,
    /// Quick-hide's watcher: runs while the setting is on.
    quick_hide: Option<QuickHide>,
    /// Log lines from quick-hide's thread, written on this one.
    quick_hide_log: (mpsc::Sender<LogLine>, mpsc::Receiver<LogLine>),
    /// The always-on-top stats nook's process, while it shows.
    stats: StatsHost,
    windows: HashMap<String, Shown>,
    desktop_watcher: Option<DesktopWatcher>,
    changes: mpsc::Receiver<DesktopChange>,
    changes_sender: mpsc::Sender<DesktopChange>,
    /// Folder nooks' watchers, by nook id, with the folder each watches.
    folder_watchers: HashMap<String, (String, DesktopWatcher)>,
    folder_changed: Arc<AtomicBool>,
    shell: ShellHost,
    /// Open and shell requests not answered yet.
    waiting: HashMap<Ticket, Waiting>,
    /// The notices nooks show, by nook id.
    asking: HashMap<String, Asking>,
    /// Nooks to delete once the app is next free (not from inside their own window's call).
    to_delete: Vec<String>,
    /// The shell helper the hover warm-up last saw, and the kinds of item it has built a
    /// menu for.
    warmed: (Option<u32>, HashSet<String>),
    icons: RefCell<IconState>,
    tray: Tray,
    dark: bool,
    hide_extensions: bool,
    /// "Hide nooks" is on.
    hidden: bool,
    /// Quick-hide's fade: every nook's opacity while it runs.
    fade: Option<u8>,
    /// The paths the last "Find in nooks" listed, in its order.
    found: Vec<String>,
    /// The wallpaper whose small copy was asked of the shell helper, and when it last
    /// changed, so the Wallpaper gradient's colours are picked again only for a new one.
    wallpaper: Option<(String, u64)>,
    /// Put every window where the layout says on the next sync (monitors changed).
    force_place: bool,
    /// The housekeeping timer runs.
    ticking: bool,
    /// The last Tidy, for its Undo: the layout before it and the layout it made. Undo is
    /// offered only while the layout is still the one it made: any other change, a later
    /// Tidy that tidied nothing, a release or exit forgets it.
    before_tidy: Option<(Layout, Layout)>,
    /// Called with a fresh [`Status`] after each change (`on_status_changed`), by id.
    status_listeners: Vec<(ListenerId, StatusListener)>,
    next_listener: u64,
    /// The loose count the listeners last heard, so a desktop-only change that alters it is
    /// told too.
    last_plan: Option<TidyPlan>,
    /// A change waits for [`STATUS_TIMER`] to be told to the listeners.
    status_waiting: bool,
    /// Only looks changed since the listeners last heard: the last status, with the looks
    /// put in, is told rather than a fresh one (which lists the folders).
    status_looks_only: bool,
    /// The status the listeners last heard.
    last_status: Option<Status>,
    /// Looks set ahead of the layout, by nook id: the engine hears of them once, when the
    /// save timer fires or before anything else changes (Tidy, Undo, Put everything back,
    /// Explorer restarting, exit), rather than on every slider step. Only looks wait here:
    /// a crash can lose a colour or a transparency, never anything that decides what's hidden.
    looks_ahead: HashMap<String, Looks>,
    /// The UI process (Settings, Welcome, Tidy), while one runs.
    ui: UiHost,
    /// The status listener that sends the UI each new status.
    ui_listener: Option<ListenerId>,
    /// Start with Windows, or None if its registry couldn't be found.
    start_with_windows: Option<StartWithWindows>,
    /// Update checks and the waiting update.
    updates: Updates,
    /// The last notification was the update's: a click on it opens About.
    update_balloon: Cell<bool>,
    /// Items are being dragged out of a nook (OLE's loop runs with the app free).
    dragging: bool,
    closed: bool,
}

/// What Start with Windows needs: where the Run value lives, and which copy this is.
struct StartWithWindows {
    places: install::Places,
    exe: PathBuf,
    /// `nookery.exe` sits in the folder the Installed apps entry names.
    installed_copy: bool,
    /// The first nook's turn-on was tried this run: if Windows refused, it's tried again at
    /// the next start, not on every change.
    tried: bool,
}

impl StartWithWindows {
    fn find() -> std::io::Result<StartWithWindows> {
        let sandbox = places::sandbox_root();
        let places = install::places(places::dev_rules(), sandbox.as_deref().map(Path::new))?;
        let exe = std::env::current_exe()?;
        let installed_copy = nookery_win::autostart::is_installed_copy(&exe, &places);
        Ok(StartWithWindows {
            places,
            exe,
            installed_copy,
            tried: false,
        })
    }

    fn auto(&self) -> AutoStart<'_> {
        AutoStart::new(self.places.registry.as_ref())
    }
}

impl App {
    fn new(hwnd: HWND, signals: Arc<Signals>, sandbox: bool) -> std::io::Result<Rc<RefCell<App>>> {
        let data = places::data_dir()?;
        let folders = places::desktop_folders()?;
        let layout_path = data.join("layout.json");
        let journal_path = data.join("hidden.json");
        let settings_path = data.join("settings.json");
        let log_line = |m: &str| log::line(m);

        // A file that can't be read stops the start rather than being taken as empty: an
        // empty layout would show everything in nooks, and an empty journal would forget what
        // is hidden. One that can't be parsed is set aside (and logged) by `load`.
        let layout = json_file::load(&layout_path, Layout::default, &log_line)?;
        let journal = json_file::load(&journal_path, HiddenJournal::empty, &log_line)?;
        let settings =
            json_file::load(&settings_path, Settings::default, &log_line).unwrap_or_default();
        if let Some(colors) = settings.wallpaper_colors {
            nookery_core::wallpaper::set_colors(colors);
        }
        let setups_path = data.join("setups.json");
        let setups = json_file::load(&setups_path, Setups::default, &log_line).unwrap_or_default();
        log::line(&format!(
            "Nookery starting: {} nooks, {} journal entries.",
            layout.nooks.len(),
            journal.entries.len()
        ));

        let exe = std::env::current_exe()?;
        let events: Rc<RefCell<Vec<EngineEvent>>> = Rc::default();
        let pending_save: Rc<RefCell<Option<Layout>>> = Rc::default();
        let keep_tidy = Rc::new(Cell::new(settings.keep_tidy));
        let timer_window = hwnd as usize;
        let deps = EngineDeps {
            // Read afresh (the Desktop folder can move), keeping the last ones if that fails.
            folders: Box::new(move || {
                places::desktop_folders().unwrap_or_else(|_| folders.clone())
            }),
            save_layout: Box::new({
                let pending = pending_save.clone();
                move |l| {
                    *pending.borrow_mut() = Some(l.clone());
                    // Starting the timer again restarts its wait.
                    unsafe { SetTimer(timer_window as HWND, SAVE_TIMER, SAVE_MS, None) };
                    Ok(())
                }
            }),
            // A failed save is returned on purpose: the engine logs it and hides nothing more
            // until the list of hidden items can be saved.
            save_journal: Box::new(move |j| json_file::save(&journal_path, j)),
            run_admin: Box::new({
                let pending = pending_save.clone();
                let layout_path = layout_path.clone();
                move |hide, show| {
                    // The prompt can sit there a while, and the usual (slightly delayed) save
                    // can't run meanwhile.
                    if let Some(l) = pending.borrow_mut().take() {
                        save_layout_to(&layout_path, &l);
                    }
                    // Development builds: a sandbox test declines the prompt without one.
                    #[cfg(debug_assertions)]
                    if declines_admin() {
                        log::line("Admin helper declined (test).");
                        return false;
                    }
                    let outcome = elevated::run(&exe, hide, show, &log::report);
                    log::line(&format!(
                        "Admin helper (hide {}, show {}): {outcome:?}.",
                        hide.len(),
                        show.len()
                    ));
                    outcome == elevated::Outcome::Done
                }
            }),
            keep_tidy: Box::new({
                let keep_tidy = keep_tidy.clone();
                move || keep_tidy.get()
            }),
            clock: Box::new(Instant::now),
            log: Box::new(log::report),
            on_event: Box::new({
                let events = events.clone();
                move |e| events.borrow_mut().push(e)
            }),
        };
        let engine = DesktopEngine::new(layout, journal, deps);

        let shell_exe = std::env::current_exe()?;
        let shell = ShellHost::posting_with_shell(shell_exe, hwnd, WM_ICONS, WM_SHELL, log::report);
        let tray = Tray::new(
            hwnd,
            WM_TRAY,
            if sandbox {
                "Nookery (sandbox)"
            } else {
                "Nookery"
            },
        );
        let (changes_sender, changes) = mpsc::channel();
        let start_with_windows = match StartWithWindows::find() {
            Ok(s) => Some(s),
            Err(e) => {
                log::report(
                    "Couldn't find where Start with Windows is kept.",
                    e.raw_os_error().map(|c| c as u32),
                );
                None
            }
        };

        let updates = Updates::new(
            hwnd,
            WM_UPDATE,
            start_with_windows
                .as_ref()
                .map(|s| (s.places.dir(), s.installed_copy)),
        );

        Ok(Rc::new_cyclic(|me| {
            RefCell::new(App {
                me: me.clone(),
                hwnd,
                sandbox,
                signals,
                engine,
                events,
                pending_save,
                layout_path,
                settings,
                settings_path,
                setups,
                setups_path,
                keep_tidy,
                quick_hide: None,
                quick_hide_log: mpsc::channel(),
                stats: StatsHost::new(&data),
                windows: HashMap::new(),
                desktop_watcher: None,
                changes,
                changes_sender,
                folder_watchers: HashMap::new(),
                folder_changed: Arc::new(AtomicBool::new(false)),
                shell,
                waiting: HashMap::new(),
                asking: HashMap::new(),
                to_delete: Vec::new(),
                warmed: (None, HashSet::new()),
                icons: RefCell::default(),
                tray,
                dark: read_is_dark(),
                hide_extensions: read_hide_extensions(),
                hidden: false,
                fade: None,
                found: Vec::new(),
                wallpaper: None,
                force_place: false,
                ticking: false,
                before_tidy: None,
                status_listeners: Vec::new(),
                next_listener: 0,
                last_plan: None,
                status_waiting: false,
                status_looks_only: false,
                last_status: None,
                looks_ahead: HashMap::new(),
                ui: UiHost::new(hwnd, WM_UI, sandbox),
                ui_listener: None,
                start_with_windows,
                updates,
                update_balloon: Cell::new(false),
                dragging: false,
                closed: false,
            })
        }))
    }

    /// `NookManager.Start`.
    fn start(&mut self, update_failed: Option<u32>) {
        // If Nookery was stopped while nooks were hidden, the desktop's icons are still
        // hidden: always start with them showing. Never in a sandbox, which leaves the real
        // desktop alone.
        if !self.sandbox && !icons_visible() {
            desktop_layer::set_icons_visible(true);
        }
        // Watching first, so nothing changing during the start is missed: changes wait in
        // the channel until the app next drains it.
        self.watch_desktop();
        self.engine.start();
        self.after_engine();
        // Started on other monitors than last time: the nooks go where they were on these.
        let last = self.setups.last.clone();
        self.switch_setup(&last);
        self.save_now();
        self.sync_windows();
        self.apply_quick_hide();
        self.register_find_hotkey();
        self.read_wallpaper();
        self.repair_start_with_windows();
        self.turn_on_start_with_windows_once();
        self.start_updates(update_failed);
        self.stats.start_if_on();
    }

    /// Schedules the first update check. A failed install counts (after two, the waiting
    /// setup file is deleted): one that said so (`--update-failed`), or one tried at Exit or a
    /// restart (`tried_update`) that left this version still below it.
    fn start_updates(&mut self, update_failed: Option<u32>) {
        let mut settings = self.settings.clone();
        let tried = settings.tried_update.take();
        let tried_failed = tried
            .as_deref()
            .is_some_and(|v| self.updates.tried_failed(v));
        if let Some(code) = update_failed {
            log::report("The update couldn't be installed.", Some(code));
        } else if tried_failed {
            log::line("The update tried last time didn't install.");
        }
        let mut forget = false;
        if update_failed.is_some() || tried_failed {
            settings.update_failures += 1;
            if settings.update_failures >= 2 {
                forget = true;
                settings.update_failures = 0;
            }
        } else if tried.is_some() {
            // The update tried last time installed.
            settings.update_failures = 0;
        }
        self.updates.start(
            settings.check_for_updates,
            update_failed,
            settings.pending_update.as_deref().cloned(),
        );
        if forget {
            self.updates.forget_pending();
        }
        settings.pending_update = self.updates.waiting().cloned().map(Box::new);
        if settings != self.settings {
            self.update_settings(settings);
        }
    }

    /// The fetch process answered. A version newly ready is announced once, ever.
    fn take_update_answers(&mut self) {
        if let Some(version) = self.updates.take_answers()
            && self.settings.announced_update.as_deref() != Some(version.as_str())
        {
            self.notify(
                "Nookery update",
                &format!("Nookery {version} is ready to install."),
            );
            self.update_balloon.set(true);
            let mut settings = self.settings.clone();
            // A different version starts its count of failed tries afresh.
            settings.update_failures = 0;
            settings.announced_update = Some(version);
            self.update_settings(settings);
        }
        self.save_waiting_update();
        self.status_changed();
    }

    /// Keeps `settings.json`'s record of the waiting setup file in step.
    fn save_waiting_update(&mut self) {
        let waiting = self.updates.waiting();
        if self.settings.pending_update.as_deref() != waiting {
            let mut settings = self.settings.clone();
            settings.pending_update = waiting.cloned().map(Box::new);
            self.update_settings(settings);
        }
    }

    /// Something that a restart for an update must wait for: a drag, a notice in a nook,
    /// or the folder picker or another shell answer the user is in the middle of.
    fn update_must_wait(&self) -> bool {
        self.dragging
            || !self.asking.is_empty()
            || self
                .waiting
                .values()
                .any(|w| !matches!(w, Waiting::Open | Waiting::Verb))
    }

    /// Installs the waiting update: starts its setup file (outside this process's job, so
    /// it outlives it), which waits for this process to end, then closes as Exit does.
    /// `relaunch`: start Nookery again afterwards.
    fn apply_update(&mut self, relaunch: bool) -> Outcome {
        let version = self.updates.ready().map(str::to_owned);
        let command = self.updates.apply_command(relaunch);
        self.save_waiting_update();
        let (Some(version), Some((exe, args))) = (version, command) else {
            self.status_changed();
            return Outcome::Refused("no update is waiting".to_owned());
        };
        // Recorded first, so a setup that never brings the new version counts as a failure
        // at the next start.
        let mut settings = self.settings.clone();
        settings.tried_update = Some(version);
        self.update_settings(settings);
        if let Err(e) = updates::start_apply(&exe, &args) {
            let mut settings = self.settings.clone();
            settings.tried_update = None;
            self.update_settings(settings);
            log::report(
                "Couldn't start installing the update.",
                e.raw_os_error().map(|c| c as u32),
            );
            return Outcome::Refused("the update couldn't be started".to_owned());
        }
        log::line("Installing the update: closing.");
        self.shut_down(if relaunch {
            "restarting to update"
        } else {
            "Exit chosen, installing the update"
        });
        Outcome::Done
    }

    /// "Restart now" / "Restart to update": now, or once nothing holds it back.
    fn restart_to_update(&mut self) -> Outcome {
        if self.updates.ready().is_none() {
            return Outcome::Refused("no update is waiting".to_owned());
        }
        if self.update_must_wait() {
            self.updates.restart_waiting = true;
            unsafe { SetTimer(self.hwnd, updates::RESTART_TIMER, updates::RESTART_MS, None) };
            return Outcome::Started;
        }
        self.updates.restart_waiting = false;
        unsafe { KillTimer(self.hwnd, updates::RESTART_TIMER) };
        self.apply_update(true)
    }

    /// `AutoStart.RepairPath`: if the Run value starts another copy, the installed copy takes
    /// it over, and any copy does once that one is gone.
    fn repair_start_with_windows(&mut self) {
        let Some(s) = &self.start_with_windows else {
            return;
        };
        match s.auto().repair_path(&s.exe, s.installed_copy) {
            Ok(true) => log::line("Start with Windows now starts this copy."),
            Ok(false) => {}
            Err(e) => log::report(
                "Couldn't point Start with Windows at this copy.",
                e.raw_os_error().map(|c| c as u32),
            ),
        }
    }

    /// `TurnOnStartWithWindowsOnce`: while Nookery isn't running, items in nooks stay hidden,
    /// so with the first nook the installed copy starts with Windows by itself, once.
    fn turn_on_start_with_windows_once(&mut self) {
        if self.settings.auto_start_decided || self.engine.layout().nooks.is_empty() {
            return;
        }
        let Some(s) = &mut self.start_with_windows else {
            return;
        };
        if s.tried || !s.installed_copy {
            return;
        }
        s.tried = true;
        match s.auto().enable(&s.exe) {
            Ok(()) => {
                log::line("Start with Windows switched on with the first nook.");
                let mut settings = self.settings.clone();
                settings.auto_start_decided = true;
                self.update_settings(settings);
            }
            Err(e) => log::report(
                "Couldn't switch on Start with Windows.",
                e.raw_os_error().map(|c| c as u32),
            ),
        }
    }

    /// Settings' switch. Either way, Nookery won't turn it on by itself again.
    fn set_start_with_windows(&mut self, on: bool) -> Outcome {
        let Some(s) = &self.start_with_windows else {
            return Outcome::Refused("Start with Windows isn't available".to_owned());
        };
        let auto = s.auto();
        let result = if on {
            auto.enable(&s.exe)
        } else {
            auto.disable()
        };
        if let Err(e) = result {
            log::report(
                "Couldn't change Start with Windows.",
                e.raw_os_error().map(|c| c as u32),
            );
            self.status_changed();
            return Outcome::Refused("Windows didn't allow it".to_owned());
        }
        log::line(if on {
            "Start with Windows switched on."
        } else {
            "Start with Windows switched off."
        });
        let mut settings = self.settings.clone();
        settings.auto_start_decided = true;
        self.update_settings(settings);
        Outcome::Done
    }

    /// `OnStartup`'s rule: Welcome when no one has been welcomed yet, or when there are no
    /// nooks to show that Nookery runs. Never at a background start (sign-in): that start is
    /// silent, and Welcome waits for a start someone asked for.
    fn welcome_at_start(&mut self, background: bool) {
        if background {
            return;
        }
        if !self.settings.has_welcomed || self.engine.layout().nooks.is_empty() {
            self.open_window(WindowRequest::Welcome);
        }
    }

    // ---- the engine ---------------------------------------------------------------------------

    /// Brings everything in step with what the engine just did.
    fn after_engine(&mut self) {
        let mut any_change = false;
        loop {
            let events = std::mem::take(&mut *self.events.borrow_mut());
            if events.is_empty() {
                if any_change {
                    self.turn_on_start_with_windows_once();
                    // Undo only undoes the latest Tidy with nothing changed since, looks apart.
                    if self.before_tidy.as_ref().is_some_and(|(_, after)| {
                        without_looks(after) != without_looks(self.engine.layout())
                    }) {
                        self.before_tidy = None;
                    }
                    self.status_changed();
                }
                return;
            }
            let mut changed = false;
            for e in events {
                match e {
                    EngineEvent::Changed => changed = true,
                    EngineEvent::FoldersChanged => self.watch_desktop(),
                    EngineEvent::WorkQueued => {
                        if !self.ticking {
                            self.ticking = true;
                            unsafe { SetTimer(self.hwnd, TICK_TIMER, TICK_MS, None) };
                        }
                    }
                }
            }
            if changed {
                any_change = true;
                self.sync_windows();
            }
        }
    }

    /// Looks set ahead go in with the change, so the engine never undoes them.
    fn change(&mut self, f: impl FnOnce(&Layout) -> Layout, ask_for_admin: bool) {
        let looks = std::mem::take(&mut self.looks_ahead);
        if looks.is_empty() {
            self.engine.change(f, ask_for_admin);
        } else {
            self.engine
                .change(|l| f(&with_looks(l, &looks)), ask_for_admin);
        }
        self.after_engine();
    }

    /// Settings' fast path for a nook's looks (its look, colour and transparency), which a
    /// slider changes many times a second: only that nook's window repaints, from the items
    /// it already shows, and the listeners hear the last status with the looks put in. The
    /// engine (which checks every item's Hidden flag) hears of them once, with the next save.
    fn set_looks(&mut self, id: &str, f: impl FnOnce(&mut Nook)) {
        let Some(mut nook) = self.engine.layout().find(id).cloned() else {
            return;
        };
        if let Some(looks) = self.looks_ahead.get(id) {
            looks.put(&mut nook);
        }
        let before = Looks::of(&nook);
        f(&mut nook);
        let looks = Looks::of(&nook);
        if looks != before {
            self.looks_ahead.insert(id.to_owned(), looks);
            if let Some(shown) = self.windows.get_mut(id) {
                looks.put(&mut shown.nook);
                shown.window.update(&shown.nook, shown.items.clone());
                #[cfg(feature = "measure")]
                nookery_win::measure::stamp("looks drawn");
            }
            // Restarting the timer restarts its wait, as the engine's saves do.
            unsafe { SetTimer(self.hwnd, SAVE_TIMER, SAVE_MS, None) };
        }
        self.looks_status_changed();
    }

    /// Hands the looks set ahead to the engine, which saves them.
    fn commit_looks(&mut self) {
        if !self.looks_ahead.is_empty() {
            self.change(Layout::clone, false);
        }
    }

    /// The looks a nook shows now: set ahead, or the layout's.
    fn looks_now(&self, nook: &Nook) -> Looks {
        self.looks_ahead
            .get(&nook.id)
            .copied()
            .unwrap_or_else(|| Looks::of(nook))
    }

    fn set(&mut self, id: &str, f: impl FnOnce(&mut Nook)) {
        self.change(
            |l| {
                l.update(id, |n| {
                    let mut n = n.clone();
                    f(&mut n);
                    n
                })
            },
            false,
        );
    }

    fn watch_desktop(&mut self) {
        // The old watcher stops first, so a change is never reported twice.
        self.desktop_watcher = None;
        let folders: Vec<String> = self
            .engine
            .folders()
            .all()
            .iter()
            .map(|s| s.to_string())
            .collect();
        let send = self.changes_sender.clone();
        let wake = self.hwnd as usize;
        match DesktopWatcher::start(
            &folders,
            Box::new(move |change| {
                if send.send(change).is_ok() {
                    unsafe { PostMessageW(wake as HWND, WM_WAKE, 0, 0) };
                }
            }),
        ) {
            Ok(w) => self.desktop_watcher = Some(w),
            Err(e) => log::report(
                "Couldn't watch the desktop folders.",
                e.raw_os_error().map(|c| c as u32),
            ),
        }
    }

    // ---- what arrives at the hidden window ------------------------------------------------------

    /// Handles everything waiting, in order: closing first, then what changed outside.
    fn drain(&mut self) {
        if self.closed {
            return;
        }
        let inbox = |f: fn(&Inbox) -> &Cell<bool>| INBOX.with(|i| f(i).replace(false));
        if self.signals.exit.swap(false, Ordering::SeqCst) {
            self.shut_down("asked to close, for an update or to put everything back");
            return;
        }
        if inbox(|i| &i.end_session) {
            self.shut_down("Windows is signing out");
            return;
        }
        if inbox(|i| &i.explorer) {
            self.on_explorer_restarted();
        }
        if inbox(|i| &i.resumed) {
            // Monitors can come back in a different arrangement, and the desktop may have
            // changed in ways the watcher didn't see.
            log::line("Woke from sleep: checking the desktop again.");
            self.engine.recheck();
            self.after_engine();
            self.displays_changed();
            self.force_place = true;
            self.sync_windows();
            self.updates.on_resume();
        }
        if inbox(|i| &i.displays) {
            self.displays_changed();
            self.force_place = true;
            self.sync_windows();
        }
        if inbox(|i| &i.settings) {
            self.on_settings_changed();
        }
        while let Ok((message, code)) = self.quick_hide_log.1.try_recv() {
            log::report(&message, code);
        }
        if inbox(|i| &i.double_click) {
            self.on_double_click();
        }
        let mut desktop_changed = false;
        while let Ok(change) = self.changes.try_recv() {
            self.engine.on_desktop_change(change);
            self.after_engine();
            desktop_changed = true;
        }
        // A file arriving or going on the desktop changes Tidy's plan without changing the
        // layout: the listeners hear of it too.
        if desktop_changed
            && !self.status_listeners.is_empty()
            && self.last_plan.as_ref() != Some(&self.tidy_plan())
        {
            self.status_changed();
        }
        if self.folder_changed.swap(false, Ordering::SeqCst) {
            unsafe { SetTimer(self.hwnd, REFRESH_TIMER, REFRESH_MS, None) };
        }
        if inbox(|i| &i.icons) {
            self.take_icons();
        }
        if inbox(|i| &i.shell) {
            self.take_shell_replies();
        }
        if inbox(|i| &i.ui) {
            self.take_ui();
        }
        if inbox(|i| &i.updates) {
            self.take_update_answers();
        }
        if inbox(|i| &i.balloon_click) && self.update_balloon.replace(false) {
            self.run_tray_command(TrayCommand::About);
        }
        for id in std::mem::take(&mut self.to_delete) {
            self.delete_nook(&id);
        }
        if self.closed {
            return;
        }
        if inbox(|i| &i.tray_click) {
            self.run_tray_command(TrayCommand::Settings);
        }
        if inbox(|i| &i.find) {
            self.open_find();
        }
        if self.signals.show.swap(false, Ordering::SeqCst) {
            // Started again while running (`OnOpenedAgain`): bring the nooks back if they're
            // hidden, then Welcome with no nooks, else Settings.
            log::line("Started again: showing the nooks.");
            if self.hidden {
                self.toggle_hidden();
            }
            self.open_window(if self.engine.layout().nooks.is_empty() {
                WindowRequest::Welcome
            } else {
                WindowRequest::Settings { nook: None }
            });
        }
    }

    /// What the UI process sent, in order: its hello, its commands (each answered with its
    /// outcome, after any status the command changed), and the end of its connection.
    fn take_ui(&mut self) {
        for event in self.ui.take_events() {
            if self.closed {
                return;
            }
            match event {
                UiEvent::Hello(protocol) => match nookery_ipc::check_hello(protocol) {
                    Ok(()) => {
                        let status = self.status();
                        let greeted = status.clone();
                        if let Some(sender) = self.ui.greet(status) {
                            if let Some(old) = self.ui_listener.take() {
                                self.remove_status_listener(old);
                            }
                            self.ui_listener =
                                Some(self.on_status_changed(Box::new(move |status: &Status| {
                                    sender.send_latest(nookery_ipc::ToUi::Status(status.clone()))
                                })));
                            // What it was greeted with, so a change of looks is told cheaply.
                            self.last_plan = Some(greeted.tidy.clone());
                            self.last_status = Some(greeted);
                        }
                    }
                    Err(_) => {
                        self.forget_ui_listener();
                        self.ui.refuse();
                    }
                },
                UiEvent::Command { seq, command } => {
                    let outcome = if self.ui.greeted() {
                        self.run_command(command)
                    } else {
                        Outcome::Refused("the UI process hasn't said hello".to_owned())
                    };
                    // A status always goes first: what the command changed, or, if it was
                    // refused or changed nothing, the status as it stands, so a switch the
                    // window moved ahead of time goes back.
                    self.status_waiting = true;
                    self.tell_status();
                    self.ui.send(nookery_ipc::ToUi::Outcome { seq, outcome });
                }
                UiEvent::Closed(end) => {
                    self.forget_ui_listener();
                    self.ui.closed(end);
                }
            }
        }
    }

    fn forget_ui_listener(&mut self) {
        if let Some(id) = self.ui_listener.take() {
            self.remove_status_listener(id);
        }
    }

    /// Opens a window of the UI process, starting it if needed. If it can't start, a
    /// notification says which window couldn't open, and the request is refused.
    fn open_window(&mut self, window: WindowRequest) -> Outcome {
        let window_for_notice = window.clone();
        if self.closed {
            return Outcome::Refused("Nookery is closing".to_owned());
        }
        if self.ui.replace_if_stuck() {
            self.forget_ui_listener();
        }
        match self.ui.open(window) {
            Ok(()) => Outcome::Started,
            Err(e) => {
                log::report(
                    "Couldn't start the UI process.",
                    e.raw_os_error().map(|c| c as u32),
                );
                // No dialog of the main process stands in for it.
                let (title, body) = couldnt_open(&window_for_notice);
                self.notify(title, body);
                Outcome::Refused("the window couldn't start".to_owned())
            }
        }
    }

    fn on_timer(&mut self, id: usize) {
        if self.closed {
            return;
        }
        match id {
            SAVE_TIMER => self.save_now(),
            TICK_TIMER => {
                self.engine.tick();
                self.after_engine();
                // Only runs while something is waiting.
                if !self.engine.has_pending_work() {
                    self.ticking = false;
                    unsafe { KillTimer(self.hwnd, TICK_TIMER) };
                }
            }
            REFRESH_TIMER => {
                unsafe { KillTimer(self.hwnd, REFRESH_TIMER) };
                self.sync_windows();
            }
            STATUS_TIMER => self.tell_status(),
            FADE_TIMER => self.fade_step(),
            ui_host::HELLO_TIMER => self.ui.hello_overdue(),
            updates::UPDATE_TIMER => {
                self.updates.on_timer();
                self.status_changed();
            }
            updates::RESTART_TIMER if self.updates.restart_waiting && !self.update_must_wait() => {
                self.restart_to_update();
            }
            _ => {}
        }
    }

    /// Explorer restarted. Windows only tells top-level windows that aren't hidden and owned,
    /// which rules out the nooks while they're hidden, so the hidden window listens for it.
    fn on_explorer_restarted(&mut self) {
        self.commit_looks();
        log::line("Explorer restarted: re-attaching the nooks to the new desktop.");
        for shown in self.windows.values_mut() {
            shown.window.reattach();
        }
        self.sync_windows();
        self.tray.add();
        // The new desktop always shows its icons, so show the nooks too.
        if self.hidden {
            self.toggle_hidden();
        }
    }

    // ---- settings and quick-hide -----------------------------------------------------------------

    /// `UpdateSettings`: changes the settings, saves them, and applies them at once.
    fn update_settings(&mut self, settings: Settings) {
        self.settings = settings;
        if let Err(e) = json_file::save(&self.settings_path, &self.settings) {
            log::report(
                "Couldn't save the settings.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
        self.keep_tidy.set(self.settings.keep_tidy);
        self.apply_quick_hide();
        self.status_changed();
    }

    /// `StartClickWatcher` and `StopClickWatcher`: quick-hide's watcher runs while the
    /// setting is on (and never once the app has closed).
    fn apply_quick_hide(&mut self) {
        let wanted = self.settings.quick_hide && !self.closed;
        if !wanted {
            if self.quick_hide.take().is_some() {
                log::line("Quick-hide off: stopped watching the desktop for double-clicks.");
            }
            return;
        }
        if self.quick_hide.is_some() {
            return;
        }
        let wake = self.hwnd as usize;
        let lines = self.quick_hide_log.0.clone();
        // SAFETY (both): posting to a window that has gone fails harmlessly.
        match QuickHide::start(
            move || unsafe {
                PostMessageW(wake as HWND, WM_QUICK_HIDE, 0, 0);
            },
            move |message, code| {
                if lines.send((message.to_owned(), code)).is_ok() {
                    unsafe { PostMessageW(wake as HWND, WM_QUICK_HIDE, 1, 0) };
                }
            },
        ) {
            Ok(watcher) => {
                self.quick_hide = Some(watcher);
                log::line("Quick-hide on: watching the desktop for double-clicks.");
            }
            Err(e) => log::report(
                "Couldn't start quick-hide.",
                e.raw_os_error().map(|c| c as u32),
            ),
        }
    }

    /// A double-click on an empty spot of the desktop hides or shows the nooks, only while
    /// quick-hide is on.
    fn on_double_click(&mut self) {
        if self.settings.quick_hide && !self.closed {
            self.toggle_hidden();
        }
    }

    fn on_settings_changed(&mut self) {
        self.tray.theme_changed();
        let dark = read_is_dark();
        if dark != self.dark {
            self.dark = dark;
            for shown in self.windows.values_mut() {
                shown.window.set_dark(dark);
            }
        }
        let hide = read_hide_extensions();
        if hide != self.hide_extensions {
            self.hide_extensions = hide;
            self.sync_windows();
        }
        self.read_wallpaper();
    }

    /// Asks the shell helper for a small copy of the wallpaper, if it is a new one: its
    /// colours become the Wallpaper gradient's when the copy arrives ([`App::take_icons`]).
    /// The helper decodes it, so no image codec loads here.
    fn read_wallpaper(&mut self) {
        let Some(path) = wallpaper_path() else {
            return;
        };
        let stamp = IconCache::stamp(&path);
        if self
            .wallpaper
            .as_ref()
            .is_some_and(|(p, s)| *p == path && *s == stamp)
        {
            return;
        }
        self.shell.request_icon(&path, WALLPAPER_PX);
        self.wallpaper = Some((path, stamp));
    }

    /// The wallpaper's small copy arrived: its colours are the Wallpaper gradient's now.
    fn wallpaper_arrived(&mut self, icon: &IconPixels) {
        let colors = nookery_core::wallpaper::palette(&icon.pixels, icon.width, icon.height);
        if self.settings.wallpaper_colors == Some(colors) {
            return;
        }
        log::line("The wallpaper changed: the Wallpaper gradient takes its colors.");
        nookery_core::wallpaper::set_colors(colors);
        self.settings.wallpaper_colors = Some(colors);
        if let Err(e) = json_file::save(&self.settings_path, &self.settings) {
            log::report(
                "Couldn't save settings.json.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
        for shown in self.windows.values_mut() {
            if shown.nook.gradient == Some(Gradient::Wallpaper) {
                shown.window.redraw();
            }
        }
        self.status_changed();
    }

    // ---- the windows ----------------------------------------------------------------------------

    /// `NookManager.SyncWindows`: a window for each nook, up to date, and none for nooks that
    /// have gone.
    fn sync_windows(&mut self) {
        if self.closed {
            return;
        }
        let displays = current_displays();
        let force = std::mem::take(&mut self.force_place);
        let still = self.engine.still_showing().clone();
        let mut nooks = self.engine.layout().nooks.clone();
        for n in &mut nooks {
            if let Some(looks) = self.looks_ahead.get(&n.id) {
                looks.put(n);
            }
        }
        self.icons.borrow_mut().tried.clear();
        // A window destroyed under the app (its owner went with an Explorer restart) is made
        // again below.
        self.windows.retain(|_, shown| shown.window.is_alive());

        let mut shown_paths: HashSet<String> = HashSet::new();
        for nook in &nooks {
            let (items, changed_icons) = self.items_for(nook, &still);
            shown_paths.extend(items.iter().map(|i| fold(&i.info.path)));
            let rect = placements::restore(&nook.placement, &displays);
            match self.windows.get_mut(&nook.id) {
                None => {
                    let Some(host) = self.me.upgrade() else {
                        return;
                    };
                    let host: Rc<RefCell<dyn NookHost>> = host;
                    // A new window shows no notice.
                    self.asking.remove(&nook.id);
                    match NookWindow::create(nook, items.clone(), rect, self.dark, host) {
                        Ok(mut window) => {
                            // Only folder views' menus are Explorer's, worth warming up.
                            window.set_warm_hover(nook.kind == NookKind::Folder);
                            if !self.hidden {
                                window.show(true);
                            }
                            self.windows.insert(
                                nook.id.clone(),
                                Shown {
                                    window,
                                    nook: nook.clone(),
                                    items,
                                },
                            );
                        }
                        Err(e) => log::report(
                            "Couldn't make a nook's window.",
                            e.raw_os_error().map(|c| c as u32),
                        ),
                    }
                }
                Some(shown) => {
                    let old = std::mem::replace(&mut shown.nook, nook.clone());
                    shown.window.update(nook, items.clone());
                    shown.items = items;
                    // "Delete this nook?" names its title and counts its items: kept true.
                    if self.asking.get(&nook.id) == Some(&Asking::DeleteNook)
                        && menus::delete_nook_notice(&old) != menus::delete_nook_notice(nook)
                    {
                        shown
                            .window
                            .show_notice(Some(menus::delete_nook_notice(nook)));
                    }
                    if old.kind != nook.kind {
                        shown.window.set_warm_hover(nook.kind == NookKind::Folder);
                    }
                    for path in &changed_icons {
                        shown.window.icon_changed(path);
                    }
                    if force || old.placement != nook.placement {
                        shown.window.place(rect);
                    }
                    if old.rolled_up != nook.rolled_up {
                        shown.window.animate_roll();
                    }
                }
            }
        }

        self.windows
            .retain(|id, _| nooks.iter().any(|n| &n.id == id));
        // A question only stands while its nook's window shows it.
        let windows = &self.windows;
        self.asking.retain(|id, _| windows.contains_key(id));
        // Stamps only for what's shown, so the map doesn't grow with every item ever seen.
        self.icons
            .borrow_mut()
            .stamps
            .retain(|path, _| shown_paths.contains(path));
        self.sync_folder_watchers(&nooks);
    }

    /// `ItemsFor`: the nook's items as it shows them, sorted. Also brings the icon stamps up
    /// to date, returning the paths whose item changed since its icon was made.
    fn items_for(&self, nook: &Nook, still: &PathSet) -> (Vec<ViewItem>, Vec<String>) {
        let infos = match nook.kind {
            NookKind::Folder => {
                let order = match nook.sort {
                    nookery_core::model::SortOrder::Manual => nookery_core::model::SortOrder::Name,
                    other => other,
                };
                items::sort(
                    folder_items(nook.folder_path.as_deref(), self.hide_extensions),
                    order,
                    &natural_names,
                )
            }
            NookKind::Group => items::sort(
                nook.items
                    .iter()
                    .filter_map(|p| info(p, self.hide_extensions))
                    .collect(),
                nook.sort,
                &natural_names,
            ),
        };

        let mut changed = Vec::new();
        let mut icons = self.icons.borrow_mut();
        for i in &infos {
            let stamp = i
                .modified
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            if let Some(old) = icons.stamps.insert(fold(&i.path), stamp)
                && old != stamp
            {
                changed.push(i.path.clone());
            }
        }
        let items = infos
            .into_iter()
            .map(|info| ViewItem {
                still_on_desktop: still.contains(&PathKey::from(info.path.as_str())),
                info,
            })
            .collect();
        (items, changed)
    }

    /// `SyncFolderWatchers`: one watcher per folder nook.
    fn sync_folder_watchers(&mut self, nooks: &[Nook]) {
        let wanted: HashMap<&str, &str> = nooks
            .iter()
            .filter(|n| n.kind == NookKind::Folder)
            .filter_map(|n| n.folder_path.as_deref().map(|f| (n.id.as_str(), f)))
            .collect();
        self.folder_watchers
            .retain(|id, (folder, _)| wanted.get(id.as_str()) == Some(&folder.as_str()));
        for (id, folder) in wanted {
            if self.folder_watchers.contains_key(id) {
                continue;
            }
            let flag = self.folder_changed.clone();
            let wake = self.hwnd as usize;
            match DesktopWatcher::start(
                &[folder.to_owned()],
                Box::new(move |_| {
                    flag.store(true, Ordering::SeqCst);
                    unsafe { PostMessageW(wake as HWND, WM_WAKE, 0, 0) };
                }),
            ) {
                Ok(w) => {
                    self.folder_watchers
                        .insert(id.to_owned(), (folder.to_owned(), w));
                }
                Err(e) => log::report(
                    "Couldn't watch a folder nook's folder.",
                    e.raw_os_error().map(|c| c as u32),
                ),
            }
        }
    }

    /// The shell helper's answers: keep the icons and draw them.
    fn take_icons(&mut self) {
        let replies = self.shell.take_replies();
        if replies.is_empty() {
            return;
        }
        let mut arrived: HashSet<String> = HashSet::new();
        let wallpaper = self.wallpaper.as_ref().map(|(p, _)| fold(p));
        let mut wallpaper_icon = None;
        {
            let mut icons = self.icons.borrow_mut();
            for reply in replies {
                if reply.px == WALLPAPER_PX && Some(fold(&reply.path)) == wallpaper {
                    wallpaper_icon = reply.icon;
                    continue;
                }
                let key = (fold(&reply.path), reply.px);
                let stamp = icons
                    .asked
                    .remove(&key)
                    .map(|(stamp, _)| stamp)
                    .or_else(|| icons.stamps.get(&key.0).copied())
                    .unwrap_or(0);
                match reply.icon {
                    Some(icon) => {
                        icons.cache.insert(&reply.path, reply.px, stamp, icon);
                        arrived.insert(key.0);
                    }
                    None => {
                        icons.tried.insert((key.0, key.1, stamp));
                    }
                }
            }
        }
        if let Some(icon) = wallpaper_icon {
            self.wallpaper_arrived(&icon);
        }
        if arrived.is_empty() {
            return;
        }
        for shown in self.windows.values_mut() {
            let mine = match shown.nook.kind {
                NookKind::Group => shown.nook.items.iter().any(|p| arrived.contains(&fold(p))),
                // A folder nook's items aren't listed in the layout: just draw it again.
                NookKind::Folder => true,
            };
            if mine {
                shown.window.redraw();
            }
        }
    }

    /// The open and shell lanes' answers: menus that closed, and failures to tell about.
    fn take_shell_replies(&mut self) {
        for (ticket, reply) in self.shell.take_shell_replies() {
            let Some(waiting) = self.waiting.remove(&ticket) else {
                continue;
            };
            match (waiting, reply) {
                (Waiting::Menu { id, first }, reply) => {
                    self.menu_over(&id);
                    match reply {
                        // The helper has let this process take the focus for the editor.
                        Reply::Menu(Ok(MenuOutcome::Rename)) => {
                            if let Some(shown) = self.windows.get_mut(&id) {
                                shown.window.start_item_rename(&first);
                            }
                        }
                        Reply::Menu(Err(code)) => {
                            log::report("Couldn't show an item's menu.", Some(code));
                            self.notify("Nookery couldn't show that menu", &tray::error_text(code));
                        }
                        _ => {}
                    }
                }
                // The client logs a failed open itself (with no path).
                (Waiting::Open, Reply::Opened(Err(code))) if code != CANCELLED => {
                    self.notify("Couldn't open that", &tray::error_text(code));
                }
                (Waiting::Verb, Reply::Verb(Err(code))) if code != CANCELLED => {
                    log::report("A menu action failed.", Some(code));
                    self.notify("That didn't work", &tray::error_text(code));
                }
                (Waiting::Recycle { id, paths }, Reply::Recycled(result)) => {
                    self.recycled(&id, &paths, result)
                }
                // A reply of another kind for a recycle (it can't happen): the items mustn't
                // stay shown for good.
                (Waiting::Recycle { id, paths }, _) => self.recycled(&id, &paths, Ok(false)),
                (Waiting::DropOnGroup { id, claim, index }, reply) => {
                    let arrived = self.transferred(reply);
                    self.claim_dropped(&id, claim, arrived, index);
                }
                (Waiting::DropOnFolder { sources }, reply) => {
                    self.transferred(reply);
                    self.dropped_in_folder(&sources);
                }
                // None: cancelled, or the helper went.
                (Waiting::PickFolder, Reply::Picked(Some(folder))) => {
                    self.create_folder_view(&folder)
                }
                _ => {}
            }
        }
    }

    /// The window of nook `id` is told its item menu is over.
    fn menu_over(&mut self, id: &str) {
        if let Some(shown) = self.windows.get_mut(id) {
            shown.window.menu_closed();
        }
    }

    /// A one-off failure, as a notification from the tray icon. Its text may name an item;
    /// the log line for the same failure never does. Development builds in a sandbox also
    /// keep the last few for tests, and with `NOOKERY_TEST_NOTIFY=record` only keep them.
    fn notify(&self, title: &str, body: &str) {
        self.update_balloon.set(false);
        #[cfg(debug_assertions)]
        if self.sandbox {
            record_notification(title, body);
            if std::env::var("NOOKERY_TEST_NOTIFY").is_ok_and(|v| v == "record") {
                return;
            }
        }
        self.tray.notify(title, body);
    }

    // ---- commands -------------------------------------------------------------------------------

    /// `Open`, for each path, in the open lane's helper.
    fn open_paths(&mut self, paths: &[String]) {
        for p in paths {
            let ticket = self.shell.open(p);
            self.waiting.insert(ticket, Waiting::Open);
        }
    }

    /// `Run`: one of the verbs on Nookery's own item menu, in the shell helper.
    fn run_verb(&mut self, path: &str, verb: Verb) {
        let ticket = self.shell.verb(path, verb);
        self.waiting.insert(ticket, Waiting::Verb);
    }

    /// What a group nook's item menu asked for.
    fn run_item_command(&mut self, id: &str, paths: &[String], command: ItemCommand) {
        let single = match paths {
            [one] => Some(one.as_str()),
            _ => None,
        };
        match (command, single) {
            (ItemCommand::Open, _) => self.open_paths(paths),
            (ItemCommand::RunAs, Some(p)) => self.run_verb(p, Verb::RunAs),
            (ItemCommand::OpenWith, Some(p)) => self.run_verb(p, Verb::OpenWith),
            (ItemCommand::ShowTarget, Some(p)) => self.run_verb(p, Verb::ShowTarget),
            (ItemCommand::Properties, Some(p)) => self.run_verb(p, Verb::Properties),
            (ItemCommand::Remove, _) => {
                // `Release`.
                let released = self.engine.release(paths);
                self.after_engine();
                if !released {
                    self.notify(SHARED_STAY_PUT.0, SHARED_STAY_PUT.1);
                }
            }
            (ItemCommand::Delete, _) => self.recycle_items(id, paths),
            (ItemCommand::Rename, Some(p)) => {
                if let Some(shown) = self.windows.get_mut(id) {
                    shown.window.start_item_rename(p);
                }
            }
            (ItemCommand::Rename, None)
            | (ItemCommand::RunAs, None)
            | (ItemCommand::OpenWith, None)
            | (ItemCommand::ShowTarget, None)
            | (ItemCommand::Properties, None) => {}
        }
    }

    /// Builds `path`'s kind of menu in the shell helper ahead of a right-click, unless this
    /// helper already has: when none runs it starts.
    fn warm_up(&mut self, path: &str) {
        let pid = self.shell.shell_helper_pid();
        if pid != self.warmed.0 {
            self.warmed = (pid, HashSet::new());
        }
        let kind = menu_kind(path);
        if pid.is_some() && self.warmed.1.contains(&kind) {
            return;
        }
        self.warmed.1.insert(kind);
        self.shell.prepare(&[path.to_owned()]);
    }

    /// `CreateNook`: a new nook in free space on the primary monitor, with its title's editor
    /// open.
    fn create_nook(&mut self) {
        let displays = current_displays();
        let Some(primary) = primary(&displays) else {
            log::line("No monitor was reported, so no nook was made.");
            return;
        };
        let m = ItemMetrics::for_size(IconSize::Medium);
        let (w, h) = (
            ItemMetrics::PADDING * 2.0 + 4.0 * m.cell_width,
            ItemMetrics::TITLE_HEIGHT + ItemMetrics::PADDING * 2.0 + 2.0 * m.cell_height,
        );
        let placed: Vec<Rect> = self
            .engine
            .layout()
            .nooks
            .iter()
            .map(|n| placements::restore(&n.placement, std::slice::from_ref(&primary)))
            .collect();
        let rect = placements::find_free(w, h, &placed, primary.work_area, SPACING);
        let nook = Nook {
            id: new_id(),
            title: unique_title(self.engine.layout(), "New nook"),
            kind: NookKind::Group,
            folder_path: None,
            items: Vec::new(),
            placement: Placement {
                display_id: primary.id.clone(),
                display_bounds: primary.bounds,
                rect,
            },
            rolled_up: false,
            tint: Default::default(),
            icon_size: Default::default(),
            sort: Default::default(),
            collects: None,
            sort_rules: Vec::new(),
            look: self.settings.default_look,
            gradient: None,
            transparency: 0,
        };
        let id = nook.id.clone();
        self.change(|l| l.add(nook), false);
        if self.hidden {
            self.toggle_hidden();
        }
        if let Some(shown) = self.windows.get_mut(&id) {
            shown.window.start_title_rename();
        }
    }

    /// `ToggleHidden`. In a sandbox only the nooks hide: Explorer's icon list belongs to the
    /// real desktop.
    fn toggle_hidden(&mut self) {
        self.hidden = !self.hidden;
        let from = self.fade.unwrap_or(if self.hidden { 255 } else { 0 });
        if !self.hidden {
            for shown in self.windows.values_mut() {
                shown.window.set_opacity(from);
                shown.window.show(true);
            }
        }
        if animations_on() {
            self.fade = Some(from);
            unsafe { SetTimer(self.hwnd, FADE_TIMER, FADE_MS, None) };
        } else {
            self.fade = Some(if self.hidden { 0 } else { 255 });
            self.fade_step();
        }
        if self.sandbox {
            log::line(if self.hidden {
                "Nooks hidden (sandbox: the desktop's icons are left alone)."
            } else {
                "Nooks shown (sandbox: the desktop's icons are left alone)."
            });
        } else {
            desktop_layer::set_icons_visible(!self.hidden);
            ICONS_HIDDEN.store(self.hidden, Ordering::SeqCst);
            log::line(if self.hidden {
                "Nooks and desktop icons hidden."
            } else {
                "Nooks and desktop icons shown."
            });
        }
        self.status_changed();
    }

    /// One step of quick-hide's fade, toward clear while hidden and solid while shown. At the
    /// end a hidden nook's window goes, at full opacity again for when it comes back.
    fn fade_step(&mut self) {
        let Some(now) = self.fade else {
            unsafe { KillTimer(self.hwnd, FADE_TIMER) };
            return;
        };
        let next = if self.hidden {
            now.saturating_sub(FADE_STEP)
        } else {
            now.saturating_add(FADE_STEP)
        };
        let done = next == 0 || next == 255;
        for shown in self.windows.values_mut() {
            if done && self.hidden {
                shown.window.show(false);
                shown.window.set_opacity(255);
            } else {
                shown.window.set_opacity(next);
            }
        }
        if done {
            self.fade = None;
            unsafe { KillTimer(self.hwnd, FADE_TIMER) };
        } else {
            self.fade = Some(next);
        }
    }

    /// Ctrl+Alt+F opens "Find in nooks". Another app may hold those keys already: then it's
    /// logged, and the hotkey isn't there.
    fn register_find_hotkey(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey,
        };
        let ok = unsafe {
            RegisterHotKey(
                self.hwnd,
                FIND_HOTKEY,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                u32::from(b'F'),
            )
        };
        if ok == 0 {
            log::report(
                "Couldn't register the Find hotkey (Ctrl+Alt+F); another app may use it.",
                Some(unsafe { windows_sys::Win32::Foundation::GetLastError() }),
            );
        }
    }

    /// "Find in nooks": every nook's items, in layout order as each nook shows them, go to the
    /// UI process's Find window. Their paths stay here for [`Command::OpenFound`].
    fn open_find(&mut self) {
        let mut paths = Vec::new();
        let mut items = Vec::new();
        for nook in &self.engine.layout().nooks {
            let Some(shown) = self.windows.get(&nook.id) else {
                continue;
            };
            for item in &shown.items {
                paths.push(item.info.path.clone());
                items.push(nookery_ipc::FindItem {
                    name: item.info.name.clone(),
                    nook: nook.title.clone(),
                });
            }
        }
        self.found = paths;
        self.open_window(WindowRequest::Find { items });
    }

    /// The monitors changed: the nooks go where they were the last time the monitors were
    /// like this (a setup seen before), and where they were on the old setup is remembered.
    fn displays_changed(&mut self) {
        let from = self.setups.last.clone();
        self.switch_setup(&from);
    }

    fn switch_setup(&mut self, from: &str) {
        let to = setup_key(&current_displays());
        let before = self.setups.clone();
        if let Some(next) = self.setups.switch(from, &to, self.engine.layout()) {
            log::line("Monitors changed to a setup seen before: nooks back where they were.");
            self.change(|_| next, false);
        }
        if self.setups != before
            && let Err(e) = json_file::save(&self.setups_path, &self.setups)
        {
            log::report(
                "Couldn't save setups.json.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
    }

    fn run_nook_command(&mut self, id: &str, command: NookCommand) {
        let Some(nook) = self.engine.layout().find(id).cloned() else {
            return;
        };
        match command {
            NookCommand::Rename => {
                if let Some(shown) = self.windows.get_mut(id) {
                    shown.window.start_title_rename();
                }
            }
            NookCommand::ToggleRolledUp => self.toggle_rolled_up(id),
            NookCommand::IconSize(size) => self.set(id, |n| n.icon_size = size),
            NookCommand::Sort(sort) => self.set(id, |n| n.sort = sort),
            NookCommand::Tint(tint) => self.set(id, |n| {
                n.tint = tint;
                n.gradient = None;
            }),
            NookCommand::Gradient(gradient) => self.set(id, |n| n.gradient = Some(gradient)),
            NookCommand::Look(look) => self.set(id, |n| n.look = look),
            NookCommand::NookSettings => {
                self.open_window(WindowRequest::Settings {
                    nook: Some(id.to_owned()),
                });
            }
            NookCommand::KeepTidy(None) => self.set(id, |n| n.collects = None),
            NookCommand::KeepTidy(Some(c)) => {
                self.change(|l| menus::claim_category(l, id, c), false)
            }
            NookCommand::OpenFolder => {
                if let Some(folder) = nook.folder_path {
                    self.open_paths(&[folder]);
                }
            }
            NookCommand::NewNook => {
                self.run_command(Command::NewNook);
            }
            NookCommand::NewFolderView => {
                self.run_command(Command::NewFolderView);
            }
            NookCommand::Tidy => {
                self.run_command(Command::OpenTidy);
            }
            NookCommand::DeleteNook => {
                self.run_command(Command::DeleteNook { id: id.to_owned() });
            }
        }
    }

    /// A failure told inside nook `id` (the rename errors), with one OK button. Development
    /// builds in a sandbox also keep the last few for tests.
    fn tell(&mut self, id: &str, title: &str, body: &str) {
        #[cfg(debug_assertions)]
        if self.sandbox {
            record_test_line("test-notices.txt", title, body);
        }
        let Some(shown) = self.windows.get_mut(id) else {
            return;
        };
        self.asking.insert(id.to_owned(), Asking::Told);
        shown.window.show_notice(Some(Notice {
            title: title.to_owned(),
            body: body.to_owned(),
            buttons: vec!["OK".to_owned()],
            default: 0,
            accent: Some(0),
            cancel: Some(0),
        }));
    }

    /// `RenameItem`: the label typed in item `path`'s editor, in nook `id`. A name Windows
    /// wouldn't take, or one already taken, is told in the nook and changes nothing. The
    /// rename is a plain one in place (no copy); the engine follows it, journal first, so
    /// the item stays hidden in its place.
    fn rename_item_to(&mut self, id: &str, path: &str, label: &str) {
        if self.closed {
            return;
        }
        let is_dir = Path::new(path).is_dir();
        let Some(target) = items::rename_target(path, label, is_dir, self.hide_extensions) else {
            self.tell(id, BAD_NAME.0, BAD_NAME.1);
            return;
        };
        if target == path {
            return;
        }
        if fold(&target) != fold(path) && hider::exists(&target) {
            let name = Path::new(&target)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.tell(
                id,
                "That name is taken",
                &format!("There's already something called \u{201C}{name}\u{201D} there."),
            );
            return;
        }
        match nookery_win::path::rename(path, &target) {
            Ok(()) => {
                self.engine.on_renamed(path, &target, true);
                // A delete or drop waiting for its answer follows the item too.
                for waiting in self.waiting.values_mut() {
                    let paths = match waiting {
                        Waiting::Recycle { paths, .. } => paths,
                        Waiting::DropOnGroup { claim, .. } => claim,
                        Waiting::DropOnFolder { sources } => sources,
                        _ => continue,
                    };
                    for p in paths.iter_mut().filter(|p| fold(p) == fold(path)) {
                        *p = target.clone();
                    }
                }
                self.after_engine();
                let folder = self
                    .engine
                    .layout()
                    .find(id)
                    .is_some_and(|n| n.kind == NookKind::Folder);
                if folder {
                    self.sync_windows();
                }
            }
            Err(e) => {
                let code = e.raw_os_error().map(|c| c as u32);
                log::report("Couldn't rename an item.", code);
                let body =
                    if code == Some(ERROR_ACCESS_DENIED) && self.engine.folders().is_shared(path) {
                        SHARED_RENAME.to_owned()
                    } else {
                        code.map_or_else(|| e.to_string(), tray::error_text)
                    };
                self.tell(id, "Couldn't rename that", &body);
            }
        }
    }

    /// `RenameNook`: a trimmed, non-empty title (see [`clean_title`]).
    fn rename_nook_to(&mut self, id: &str, title: &str) {
        let title = clean_title(title);
        if title.is_empty() || self.closed {
            return;
        }
        self.set(id, |n| n.title = title);
    }

    /// `DeleteNook`'s question, as a notice inside the nook.
    fn ask_delete_nook(&mut self, id: &str) {
        let Some(nook) = self.engine.layout().find(id) else {
            return;
        };
        let notice = menus::delete_nook_notice(nook);
        if let Some(shown) = self.windows.get_mut(id) {
            self.asking.insert(id.to_owned(), Asking::DeleteNook);
            shown.window.show_notice(Some(notice));
        }
    }

    /// `DeleteNook`, once the user said yes: its items go back on the desktop (shared ones
    /// only if Windows lets them show again, else nothing changes) and the nook goes. False if
    /// it stayed.
    fn delete_nook(&mut self, id: &str) -> bool {
        if self.closed {
            return false;
        }
        let Some(nook) = self.engine.layout().find(id).cloned() else {
            return false;
        };
        if !self.engine.ensure_releasable(&nook.items) {
            self.after_engine();
            self.notify(SHARED_STAY_PUT.0, SHARED_STAY_PUT.1);
            return false;
        }
        self.change(|l| l.delete(id).0, false);
        log::line("A nook was deleted.");
        true
    }

    /// `Recycle`: Nookery's own items are shown first, so they're visible in the bin and come
    /// back visible if restored; then the shell helper sends them to the Recycle Bin, with
    /// Windows' confirmation (see `recycled` for the answer).
    fn recycle_items(&mut self, id: &str, paths: &[String]) {
        if paths.is_empty() || self.closed {
            return;
        }
        self.engine.show_before_leaving(paths);
        let ticket = self.shell.recycle(paths);
        self.waiting.insert(
            ticket,
            Waiting::Recycle {
                id: id.to_owned(),
                paths: paths.to_vec(),
            },
        );
    }

    /// The Recycle Bin's answer (or the helper's death). Until now the items stayed shown,
    /// whatever else refreshed meanwhile, so they reach the bin visible. Whatever the user
    /// kept (they said no, or something failed) is hidden again, and a folder view shows
    /// what's left; the watcher sees what went.
    fn recycled(&mut self, id: &str, paths: &[String], result: Result<bool, u32>) {
        match result {
            Ok(true) => {}
            Ok(false) | Err(CANCELLED) => {
                log::line("Delete canceled: the items stay where they were.")
            }
            // The client has logged the failure's code (with no path).
            Err(code) => self.notify("Couldn't delete that", &tray::error_text(code)),
        }
        self.engine.finish_leaving(paths);
        self.engine.refresh(false);
        self.after_engine();
        let folder = self
            .engine
            .layout()
            .find(id)
            .is_some_and(|n| n.kind == NookKind::Folder);
        if folder {
            self.sync_windows();
        }
    }

    // ---- drag and drop ----------------------------------------------------------------------

    /// The rules a drop follows here: the desktop folders and, in a sandbox, its root. `None`
    /// in a sandbox whose root can't be read, so nothing is dropped at all.
    fn with_drop_context<R>(&self, f: impl FnOnce(&DropContext) -> R) -> Option<R> {
        let root = if self.sandbox {
            Some(places::sandbox_root()?)
        } else {
            None
        };
        let folders = self.engine.folders();
        let on_desktop = |p: &str| folders.is_on_desktop(p);
        let shared = |p: &str| folders.is_shared(p);
        Some(f(&DropContext {
            user_desktop: &folders.user,
            on_desktop: &on_desktop,
            shared: &shared,
            sandbox_root: root.as_deref(),
        }))
    }

    /// `DropEffect`: what a drag over nook `id` would do. None while the nook asks something.
    fn drop_effect_on(&self, id: &str, data: &DropData, ctrl: bool) -> DropEffect {
        if self.closed || self.asking.contains_key(id) {
            return DropEffect::None;
        }
        let Some(nook) = self.engine.layout().find(id) else {
            return DropEffect::None;
        };
        self.with_drop_context(|cx| drops::drop_effect(nook, &data.paths, data.internal, ctrl, cx))
            .unwrap_or(DropEffect::None)
    }

    /// `Drop`, run after OLE's `Drop` returned. A group nook claims what's on the desktop and
    /// has the shell helper bring anything else onto the user Desktop first (claimed when it
    /// arrives); a folder view shows Nookery's own items first, then has them moved or copied
    /// into its folder. In a sandbox, every path and the target are resolved through
    /// junctions and links before anything moves, and refused if they lead out of it.
    fn drop_items(&mut self, id: &str, data: &DropData, index: Option<usize>, ctrl: bool) {
        if self.closed || self.asking.contains_key(id) {
            return;
        }
        let Some(nook) = self.engine.layout().find(id).cloned() else {
            return;
        };
        let plan = self
            .with_drop_context(|cx| drops::plan_drop(&nook, &data.paths, index, ctrl, cx))
            .unwrap_or(DropPlan::Nothing);
        if self.sandbox && plan != DropPlan::Nothing {
            let target = match &plan {
                DropPlan::Folder { folder, .. } => folder.clone(),
                _ => self.engine.folders().user.clone(),
            };
            let inside = places::sandbox_root()
                .is_some_and(|root| nookery_win::path::all_inside(&data.paths, &[&target], &root));
            if !inside {
                log::line("A drop was refused: it reached outside the sandbox.");
                return;
            }
        }
        match plan {
            DropPlan::Nothing => log::line("A drop was refused."),
            DropPlan::Group {
                claim,
                transfer,
                copy,
                index,
            } => {
                if transfer.is_empty() {
                    self.claim_dropped(id, claim, Vec::new(), index);
                    return;
                }
                let user = self.engine.folders().user.clone();
                let ticket = self.shell.transfer(&transfer, &user, copy);
                self.waiting.insert(
                    ticket,
                    Waiting::DropOnGroup {
                        id: id.to_owned(),
                        claim,
                        index,
                    },
                );
            }
            DropPlan::Folder {
                sources,
                folder,
                copy,
            } => {
                if !self.engine.ensure_releasable(&sources) {
                    self.after_engine();
                    self.notify(SHARED_STAY_PUT.0, SHARED_STAY_PUT.1);
                    return;
                }
                // Or they'd arrive in the folder still hidden.
                self.engine.show_before_leaving(&sources);
                let ticket = self.shell.transfer(&sources, &folder, copy);
                self.waiting
                    .insert(ticket, Waiting::DropOnFolder { sources });
            }
        }
    }

    /// What a transfer brought, from its answer; a failure is told (a cancel isn't).
    fn transferred(&mut self, reply: Reply) -> Vec<String> {
        match reply {
            Reply::Transferred(Ok(arrived)) => arrived,
            Reply::Transferred(Err(CANCELLED)) => Vec::new(),
            // The client has logged the failure's code (with no path).
            Reply::Transferred(Err(code)) => {
                self.notify("Couldn't move that", &tray::error_text(code));
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// One change for a drop on a group nook, as 0.1.4 made it: what was on the desktop and
    /// what arrived join nook `id` at `index`, and are hidden (asking for admin if a shared
    /// item needs it).
    fn claim_dropped(
        &mut self,
        id: &str,
        mut claim: Vec<String>,
        arrived: Vec<String>,
        index: Option<usize>,
    ) {
        claim.extend(arrived);
        if claim.is_empty() || self.closed {
            return;
        }
        if self.engine.layout().find(id).is_none() {
            // The nook went while the files were on their way: they stay where they landed.
            log::line("A drop arrived after its nook was deleted; its items stay on the desktop.");
            self.notify(
                "That nook is gone",
                "Its nook was deleted before the drop finished, so the items stay on your desktop.",
            );
            return;
        }
        self.change(|l| l.add_items(id, &claim, index), true);
    }

    /// A drop into a folder view is over: copies leave the originals in their nooks, which
    /// are hidden again, and the folder views show what arrived.
    fn dropped_in_folder(&mut self, sources: &[String]) {
        self.engine.finish_leaving(sources);
        self.engine.refresh(false);
        self.after_engine();
        self.sync_windows();
    }

    fn run_tray_command(&mut self, command: TrayCommand) {
        self.run_command(match command {
            TrayCommand::NewNook => Command::NewNook,
            TrayCommand::NewFolderView => Command::NewFolderView,
            TrayCommand::FolderViewOf(folder) => {
                match folder.path() {
                    Ok(path) => self.create_folder_view(&path),
                    Err(e) => log::report(
                        "Couldn't find a folder of the user's.",
                        e.raw_os_error().map(|c| c as u32),
                    ),
                }
                return;
            }
            TrayCommand::Tidy => Command::OpenTidy,
            TrayCommand::ToggleHidden => Command::ToggleHidden,
            TrayCommand::RollAll => {
                if let Some(all) = self.all_rolled_up() {
                    self.roll_all(!all);
                }
                return;
            }
            TrayCommand::Settings => {
                self.open_window(WindowRequest::Settings { nook: None });
                return;
            }
            TrayCommand::About => {
                // The UI's About page: nook ids are hex, so "about" never names a nook.
                self.open_window(WindowRequest::Settings {
                    nook: Some("about".into()),
                });
                return;
            }
            TrayCommand::StatsNook => {
                self.stats.toggle();
                return;
            }
            TrayCommand::RestartToUpdate => Command::RestartToUpdate,
            TrayCommand::Exit => Command::Exit,
        });
    }

    // ---- the command API: one entry point for the tray, the menus and the UI process -----------

    /// Does what a person asked for. The tray, a nook's menu, the UI process and the test
    /// messages all come here. Commands that show something of their own (the folder picker,
    /// a window of the UI process, a notice) start it and return: its answer arrives later.
    /// Every id, title and number is checked here: the UI process's commands are trusted no
    /// more than that.
    pub fn run_command(&mut self, command: Command) -> Outcome {
        let refused = |why: &str| Outcome::Refused(why.to_owned());
        if self.closed {
            return refused("Nookery is closing");
        }
        let no_such_nook = |a: &App, id: &str| a.engine.layout().find(id).is_none();
        match command {
            Command::NewNook => {
                self.create_nook();
                Outcome::Done
            }
            Command::OpenFound { index } => {
                let Some(path) = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.found.get(i))
                    .cloned()
                else {
                    return refused("there's no such item");
                };
                self.open_paths(&[path]);
                Outcome::Started
            }
            Command::NewFolderView => {
                let ticket = self.shell.pick_folder("Choose a folder to show in a nook");
                self.waiting.insert(ticket, Waiting::PickFolder);
                Outcome::Started
            }
            Command::RenameNook { id, title } => {
                if clean_title(&title).is_empty() {
                    return refused("a nook's title can't be empty");
                }
                if no_such_nook(self, &id) {
                    return refused("there's no such nook");
                }
                self.rename_nook_to(&id, &title);
                Outcome::Done
            }
            Command::DeleteNook { id } => {
                if no_such_nook(self, &id) {
                    return refused("there's no such nook");
                }
                self.ask_delete_nook(&id);
                Outcome::Started
            }
            Command::DeleteNookNow { id } => {
                if no_such_nook(self, &id) {
                    return refused("there's no such nook");
                }
                if self.delete_nook(&id) {
                    Outcome::Done
                } else {
                    Outcome::SharedStayPut
                }
            }
            Command::OpenNookFolder { id } => {
                match self
                    .engine
                    .layout()
                    .find(&id)
                    .map(|n| n.folder_path.clone())
                {
                    None => refused("there's no such nook"),
                    Some(None) => refused("that nook isn't a folder view"),
                    Some(Some(folder)) => {
                        self.open_paths(&[folder]);
                        Outcome::Started
                    }
                }
            }
            Command::OpenTidy => self.open_window(WindowRequest::Tidy),
            Command::Tidy { plan } => self.tidy(plan),
            Command::UndoTidy => self.undo_tidy(),
            Command::ReleaseEverything => self.release_everything(),
            Command::SetSetting(change) => {
                let mut settings = self.settings.clone();
                match change {
                    SettingChange::QuickHide(on) => settings.quick_hide = on,
                    SettingChange::KeepTidy(on) => settings.keep_tidy = on,
                    SettingChange::CheckForUpdates(on) => settings.check_for_updates = on,
                    SettingChange::DefaultLook(look) => settings.default_look = look,
                    SettingChange::Unknown => {
                        return refused("this build doesn't know that setting");
                    }
                }
                self.update_settings(settings);
                if let SettingChange::CheckForUpdates(on) = change {
                    self.updates.set_auto(on);
                }
                Outcome::Done
            }
            Command::ToggleHidden => {
                self.toggle_hidden();
                Outcome::Done
            }
            Command::Exit => {
                // A waiting update installs as Nookery goes, with no restart, unless a drag, a
                // notice or the picker is under way: then it waits for the next restart.
                if self.updates.ready().is_some() {
                    if self.update_must_wait() {
                        log::line(
                            "Exit chosen mid-drag or notice: the update waits for next time.",
                        );
                    } else if self.apply_update(false) == Outcome::Done {
                        return Outcome::Done;
                    }
                }
                self.shut_down("Exit chosen");
                Outcome::Done
            }
            Command::CheckForUpdatesNow => match self.updates.check_now() {
                Ok(()) => {
                    self.status_changed();
                    Outcome::Done
                }
                Err(why) => refused(why),
            },
            Command::RestartToUpdate => self.restart_to_update(),
            Command::SetNook { id, change } => {
                if no_such_nook(self, &id) {
                    return refused("there's no such nook");
                }
                self.set_nook(&id, change)
            }
            Command::ApplyLookToAll(look) => {
                self.change(
                    |l| {
                        let mut next = l.clone();
                        for n in &mut next.nooks {
                            n.look = look;
                        }
                        next
                    },
                    false,
                );
                let mut settings = self.settings.clone();
                settings.default_look = look;
                self.update_settings(settings);
                Outcome::Done
            }
            Command::OpenDataFolder => match places::data_dir() {
                Ok(dir) => self.open_folder(&dir),
                Err(_) => refused("there's no data folder"),
            },
            Command::OpenLogFolder => match places::data_dir() {
                Ok(dir) => self.open_folder(&dir.join("logs")),
                Err(_) => refused("there's no data folder"),
            },
            Command::Welcomed => {
                if !self.settings.has_welcomed {
                    let mut settings = self.settings.clone();
                    settings.has_welcomed = true;
                    self.update_settings(settings);
                }
                Outcome::Done
            }
            Command::SetStartWithWindows(on) => self.set_start_with_windows(on),
            // Bringing 0.1.4's nooks over isn't offered.
            Command::BringNooksOver | Command::ShowLeftovers => refused("not in this build yet"),
            Command::Unknown => refused("this build doesn't know that command"),
        }
    }

    /// One change to one nook that exists, from its Settings page, checked as the nook's menu
    /// checks it.
    fn set_nook(&mut self, id: &str, change: NookChange) -> Outcome {
        match change {
            NookChange::Title(title) => {
                if clean_title(&title).is_empty() {
                    return Outcome::Refused("a nook's title can't be empty".to_owned());
                }
                self.rename_nook_to(id, &title);
            }
            NookChange::Look(look) => self.set_looks(id, |n| n.look = look),
            NookChange::Colour(NookColour::Solid(tint)) => self.set_looks(id, |n| {
                n.tint = tint;
                n.gradient = None;
            }),
            NookChange::Colour(NookColour::Gradient(g)) => {
                self.set_looks(id, |n| n.gradient = Some(g))
            }
            // Clamped and rounded to a step the nook draws.
            NookChange::Transparency(t) => self.set_looks(id, |n| n.set_transparency(f64::from(t))),
            NookChange::IconSize(size) => self.set(id, |n| n.icon_size = size),
            NookChange::Sort(SortOrder::Manual)
                if self
                    .engine
                    .layout()
                    .find(id)
                    .is_some_and(|n| n.kind == NookKind::Folder) =>
            {
                return Outcome::Refused("a folder view is always sorted".to_owned());
            }
            NookChange::Sort(sort) => self.set(id, |n| n.sort = sort),
            NookChange::Collects(collects) => {
                let group = self
                    .engine
                    .layout()
                    .find(id)
                    .is_some_and(|n| n.kind == NookKind::Group);
                match collects {
                    Some(_) if !group => {
                        return Outcome::Refused("a folder view can't keep things tidy".to_owned());
                    }
                    c => self.run_nook_command(id, NookCommand::KeepTidy(c)),
                }
            }
            NookChange::SortRules(rules) => {
                let group = self
                    .engine
                    .layout()
                    .find(id)
                    .is_some_and(|n| n.kind == NookKind::Group);
                let rules = nookery_core::rules::normalize_rules(rules.iter().map(String::as_str));
                if !group && !rules.is_empty() {
                    return Outcome::Refused("a folder view can't keep things tidy".to_owned());
                }
                self.set(id, |n| n.sort_rules = rules);
            }
            NookChange::RolledUp(rolled) => {
                if self
                    .engine
                    .layout()
                    .find(id)
                    .is_some_and(|n| n.rolled_up != rolled)
                {
                    self.toggle_rolled_up(id);
                }
            }
            NookChange::Unknown => {
                return Outcome::Refused("this build doesn't know that change".to_owned());
            }
        }
        Outcome::Done
    }

    /// Opens one of Nookery's own folders in Explorer, through the open lane. Development
    /// builds in a sandbox with `NOOKERY_TEST_OPEN=record` only write it to the sandbox's
    /// `data\test-opens.txt`, so tests check the request without an Explorer window.
    fn open_folder(&mut self, folder: &Path) -> Outcome {
        let folder = folder.to_string_lossy().into_owned();
        #[cfg(debug_assertions)]
        if self.sandbox && std::env::var("NOOKERY_TEST_OPEN").is_ok_and(|v| v == "record") {
            if let Ok(dir) = places::data_dir() {
                let _ = std::fs::write(dir.join("test-opens.txt"), &folder);
            }
            return Outcome::Started;
        }
        self.open_paths(&[folder]);
        Outcome::Started
    }

    /// What Settings shows (0.1.4's `NookManager` properties).
    pub fn status(&self) -> Status {
        let layout = self.engine.layout();
        let loose = self.engine.loose_items();
        let folders = self.engine.folders();
        Status {
            nooks: layout
                .nooks
                .iter()
                .map(|n| (n, self.looks_now(n)))
                .map(|(n, looks)| NookSummary {
                    id: n.id.clone(),
                    title: n.title.clone(),
                    kind: n.kind,
                    items: match n.kind {
                        NookKind::Group => n.items.len(),
                        NookKind::Folder => {
                            folder_items(n.folder_path.as_deref(), self.hide_extensions).len()
                        }
                    },
                    folder: n.folder_path.clone(),
                    collects: n.collects,
                    sort_rules: n.sort_rules.clone(),
                    rolled_up: n.rolled_up,
                    look: looks.look,
                    colour: looks.colour(),
                    transparency: looks.transparency,
                    icon_size: n.icon_size,
                    sort: n.sort,
                })
                .collect(),
            claimed: layout.claimed().len(),
            loose: loose.len(),
            shared_loose: loose.iter().filter(|e| folders.is_shared(&e.path)).count(),
            stuck: self.engine.stuck_count(),
            settings: self.settings.clone(),
            shows_hidden_files: read_shows_hidden_files(),
            nooks_hidden: self.hidden,
            can_undo: self.before_tidy.is_some(),
            tidy: self.tidy_plan(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            start_with_windows: self.start_with_windows.as_ref().map(|s| s.auto().is_on()),
            update: self.updates.status().map(Box::new),
            old_nooks: None,
        }
    }

    /// What "Tidy my desktop" would do, for its preview (`TidyWindow.ShowPlan`).
    pub fn tidy_plan(&self) -> TidyPlan {
        let loose = self.engine.loose_items();
        let folders = self.engine.folders();
        let mut plan = TidyPlan {
            rows: tidy::summary(&loose),
            loose: loose.len(),
            shared: loose.iter().filter(|e| folders.is_shared(&e.path)).count(),
            id: 0,
        };
        plan.id = plan_id(&plan);
        plan
    }

    /// Calls `f` with a fresh [`Status`] after each change: the layout, hiding the nooks, the
    /// settings, or the loose count. The UI process's connection hooks in here. `f` runs while
    /// the app is borrowed: it may only send the status on (to a pipe, a channel, a file),
    /// never call back into the app. Returns the id
    /// [`remove_status_listener`](Self::remove_status_listener) takes.
    pub fn on_status_changed(&mut self, f: StatusListener) -> ListenerId {
        self.next_listener += 1;
        let id = ListenerId(self.next_listener);
        self.status_listeners.push((id, f));
        // A new listener hasn't heard the last status: the next one is made afresh.
        self.last_status = None;
        id
    }

    /// Stops calling the listener `on_status_changed` gave `id`.
    pub fn remove_status_listener(&mut self, id: ListenerId) {
        self.status_listeners.retain(|(i, _)| *i != id);
        if self.status_listeners.is_empty() {
            self.last_status = None;
            self.last_plan = None;
        }
    }

    /// Tells the listeners, if there are any (a status reads the desktop folders).
    /// Something the status shows changed: the listeners hear of it [`STATUS_MS`] later, with
    /// whatever else changed meanwhile.
    fn status_changed(&mut self) {
        self.status_looks_only = false;
        if self.status_listeners.is_empty() || self.closed || self.status_waiting {
            return;
        }
        self.status_waiting = true;
        unsafe { SetTimer(self.hwnd, STATUS_TIMER, self.status_ms(), None) };
    }

    /// [`STATUS_MS`]; a development build's sandbox can wait longer
    /// (`NOOKERY_TEST_STATUS_MS`), so a test can act before a change is told.
    fn status_ms(&self) -> u32 {
        #[cfg(debug_assertions)]
        if self.sandbox
            && let Some(ms) = std::env::var("NOOKERY_TEST_STATUS_MS")
                .ok()
                .and_then(|v| v.parse().ok())
        {
            return ms;
        }
        STATUS_MS
    }

    /// Tells the listeners a fresh status now, if a change waits.
    fn tell_status(&mut self) {
        if !std::mem::take(&mut self.status_waiting) {
            return;
        }
        unsafe { KillTimer(self.hwnd, STATUS_TIMER) };
        if self.status_listeners.is_empty() || self.closed {
            return;
        }
        let looks_only = std::mem::take(&mut self.status_looks_only);
        let status = match self.last_status.take() {
            Some(mut last) if looks_only => {
                for summary in &mut last.nooks {
                    if let Some(looks) = self.looks_ahead.get(&summary.id) {
                        summary.look = looks.look;
                        summary.colour = looks.colour();
                        summary.transparency = looks.transparency;
                    }
                }
                last
            }
            _ => self.status(),
        };
        self.last_plan = Some(status.tidy.clone());
        for (_, f) in &mut self.status_listeners {
            f(&status);
        }
        self.last_status = Some(status);
    }

    /// Only a nook's looks changed: the listeners hear the last status with them put in,
    /// [`STATUS_MS`] later, unless something else changes meanwhile.
    fn looks_status_changed(&mut self) {
        if self.status_listeners.is_empty() || self.closed {
            return;
        }
        if self.last_status.is_none() {
            self.status_changed();
        } else if !self.status_waiting {
            self.status_waiting = true;
            self.status_looks_only = true;
            unsafe { SetTimer(self.hwnd, STATUS_TIMER, self.status_ms(), None) };
        }
    }

    /// `CreateFolderView`, once the picker answered: a folder nook on the primary monitor,
    /// titled after the folder, sorted by name and sized for at least four items. In a
    /// sandbox a folder outside it is refused, with a notification.
    fn create_folder_view(&mut self, folder: &str) {
        if self.closed {
            return;
        }
        if self.sandbox
            && !places::sandbox_root()
                .is_some_and(|root| nookery_win::path::all_inside(&[], &[folder], &root))
        {
            log::line("A folder view was refused: its folder is outside the sandbox.");
            self.notify(
                "Nookery can't show that folder",
                "This is a sandbox run, so it only shows folders inside the sandbox.",
            );
            return;
        }
        let displays = current_displays();
        let Some(primary) = primary(&displays) else {
            log::line("No monitor was reported, so no folder view was made.");
            return;
        };
        let count = folder_items(Some(folder), self.hide_extensions).len();
        let (w, h) = ItemMetrics::for_size(IconSize::Medium).size_for(count.max(4));
        let placed: Vec<Rect> = self
            .engine
            .layout()
            .nooks
            .iter()
            .map(|n| placements::restore(&n.placement, std::slice::from_ref(&primary)))
            .collect();
        let rect = placements::find_free(w, h, &placed, primary.work_area, SPACING);
        let name = Path::new(nookery_win::path::trim_ending_separator(folder))
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty());
        let nook = Nook {
            id: new_id(),
            title: clean_title(&name.unwrap_or_else(|| folder.to_owned())),
            kind: NookKind::Folder,
            folder_path: Some(folder.to_owned()),
            items: Vec::new(),
            placement: Placement {
                display_id: primary.id.clone(),
                display_bounds: primary.bounds,
                rect,
            },
            rolled_up: false,
            tint: Default::default(),
            icon_size: Default::default(),
            sort: SortOrder::Name,
            collects: None,
            sort_rules: Vec::new(),
            look: self.settings.default_look,
            gradient: None,
            transparency: 0,
        };
        self.change(|l| l.add(nook), false);
        log::line("A folder view was made.");
        if self.hidden {
            self.toggle_hidden();
        }
    }

    /// `NookManager.Tidy`: every loose item goes into a nook for its category, asking for
    /// admin once if shared ones need it. The layout before is kept for Undo. Whatever it
    /// comes to, the listeners hear the status after it.
    fn tidy(&mut self, shown: u64) -> Outcome {
        // Its Undo puts back the layout as it stands, looks set ahead included.
        self.commit_looks();
        let outcome = self.tidy_now(shown);
        self.status_changed();
        outcome
    }

    fn tidy_now(&mut self, shown: u64) -> Outcome {
        // Tidy does what its window showed, or nothing: a desktop whose plan differs from the
        // one shown is refused, and the status that follows shows the plan as it is now.
        if shown != self.tidy_plan().id {
            log::line("The desktop changed since Tidy's plan was shown, so nothing was tidied.");
            return Outcome::Refused(DESKTOP_CHANGED.to_owned());
        }
        let loose = self.engine.loose_items();
        if loose.is_empty() {
            return Outcome::NothingToDo;
        }
        let Some(primary) = primary(&current_displays()) else {
            log::line("No monitor was reported, so nothing was tidied.");
            return Outcome::Refused("no monitor was reported".to_owned());
        };
        let before = self.engine.layout().clone();
        // An older Tidy can't be undone after this one.
        self.before_tidy = None;
        // Tidy's new nooks take the default look, as new nooks do.
        let look = self.settings.default_look;
        self.change(
            |l| {
                let mut next = tidy::tidy(l, &loose, &primary, &natural_names, &mut new_id);
                for n in &mut next.nooks {
                    if l.find(&n.id).is_none() {
                        n.look = look;
                    }
                }
                next
            },
            true,
        );
        self.before_tidy = Some((before, self.engine.layout().clone()));
        log::line(&format!("Tidied {} items.", loose.len()));
        if self.hidden {
            self.toggle_hidden();
        }
        Outcome::Done
    }

    /// `NookManager.Undo`: the layout goes back to before the last Tidy, once what it added
    /// can leave its nooks (shared items need Windows' OK to show again). Looks changed since
    /// stay: Undo puts back where things were, not how the nooks look.
    fn undo_tidy(&mut self) -> Outcome {
        self.commit_looks();
        let Some(before) = self.before_tidy.as_ref().map(|(b, _)| b.clone()) else {
            return Outcome::NoUndo;
        };
        let had = before.claimed();
        let added: Vec<String> = self
            .engine
            .layout()
            .claimed()
            .into_keys()
            .filter(|p| !had.contains_key(p))
            .map(|p| p.as_str().to_owned())
            .collect();
        if !self.engine.ensure_releasable(&added) {
            // Nothing changed: Undo can be tried again.
            self.after_engine();
            self.status_changed();
            self.notify(SHARED_STAY_PUT.0, SHARED_STAY_PUT.1);
            return Outcome::SharedStayPut;
        }
        self.before_tidy = None;
        let looks: HashMap<String, Looks> = self
            .engine
            .layout()
            .nooks
            .iter()
            .map(|n| (n.id.clone(), Looks::of(n)))
            .collect();
        self.change(|_| with_looks(&before, &looks), false);
        log::line("Undid the last Tidy.");
        Outcome::Done
    }

    /// `NookManager.ReleaseEverything`: every item shows again and every nook goes, except
    /// shared shortcuts Windows won't let Nookery show yet, which are told about.
    fn release_everything(&mut self) -> Outcome {
        self.commit_looks();
        self.before_tidy = None;
        let all = self.engine.release_everything();
        self.after_engine();
        log::line("Released everything.");
        if all {
            Outcome::Done
        } else if !self.engine.layout().nooks.is_empty() {
            // Shared shortcuts Windows wouldn't let Nookery show stayed in their nook.
            self.notify(
                SHARED_STAY_PUT.0,
                "Everything else is back on your desktop. Windows needs your OK to put shortcuts that are shared with everyone on this PC back, so they're staying in their nook for now.",
            );
            Outcome::SharedStayPut
        } else {
            // Every nook went, but some hidden item couldn't be reached or shown (a drive
            // that isn't there): its record is kept, so it's shown when it can be.
            self.notify(
                "Some items are still hidden",
                "Everything else is back on your desktop. Nookery couldn't reach a few items, perhaps on a drive that isn't connected, so it will show them when it can.",
            );
            Outcome::NotAllBack
        }
    }

    // ---- saving and closing ---------------------------------------------------------------------

    fn save_now(&mut self) {
        self.commit_looks();
        unsafe { KillTimer(self.hwnd, SAVE_TIMER) };
        self.pending_save.borrow_mut().take();
        save_layout_to(&self.layout_path, self.engine.layout());
    }

    /// Exit, signing out, or asked to close: save, show the desktop's icons if they're
    /// hidden, close the windows, then end the message loop (the lock is dropped after it).
    /// Items stay hidden in their nooks until Nookery starts again, as 0.1.4.
    fn shut_down(&mut self, reason: &str) {
        if self.closed {
            return;
        }
        self.closed = true;
        log::line(&format!("Nookery stopped ({reason})."));
        // The UI's windows close first: it holds nothing of its own to save.
        self.forget_ui_listener();
        self.ui.close();
        for timer in [
            SAVE_TIMER,
            TICK_TIMER,
            REFRESH_TIMER,
            RETRY_TIMER,
            STATUS_TIMER,
        ] {
            unsafe { KillTimer(self.hwnd, timer) };
        }
        self.ticking = false;
        self.updates.stop();
        self.save_now();
        // Its hooks come out before anything else is undone.
        self.quick_hide = None;
        self.desktop_watcher = None;
        self.folder_watchers.clear();
        if self.hidden && !self.sandbox {
            desktop_layer::set_icons_visible(true); // never leave the desktop's icons hidden
            ICONS_HIDDEN.store(false, Ordering::SeqCst);
        }
        self.windows.clear();
        self.before_tidy = None;
        self.tray.remove();
        self.stats.stop();
        unsafe { PostQuitMessage(0) };
    }

    fn work_area_for(&self, r: Rect) -> Rect {
        let displays = current_displays();
        displays
            .iter()
            .max_by(|a, b| {
                a.bounds
                    .overlap_area(&r)
                    .total_cmp(&b.bounds.overlap_area(&r))
                    .then(a.is_primary.cmp(&b.is_primary))
            })
            .map_or(r, |d| d.work_area)
    }

    fn toggle_rolled_up(&mut self, id: &str) {
        self.set(id, |n| n.rolled_up = !n.rolled_up);
    }

    /// Whether every nook is rolled up; `None` with no nooks.
    fn all_rolled_up(&self) -> Option<bool> {
        let nooks = &self.engine.layout().nooks;
        (!nooks.is_empty()).then(|| nooks.iter().all(|n| n.rolled_up))
    }

    /// Rolls every nook up, or opens every one (the tray's "Roll up all nooks").
    fn roll_all(&mut self, rolled: bool) {
        self.change(
            |l| {
                let mut next = l.clone();
                for n in &mut next.nooks {
                    n.rolled_up = rolled;
                }
                next
            },
            false,
        );
    }

    /// For tests: some nook counts a menu as open (development builds only; false otherwise).
    #[cfg(any(debug_assertions, feature = "measure"))]
    fn any_menu_open(&self) -> bool {
        #[cfg(debug_assertions)]
        return self.windows.values().any(|s| s.window.probe().menu_open);
        #[cfg(not(debug_assertions))]
        false
    }
}

impl NookHost for App {
    fn others(&self, id: &str) -> Vec<Rect> {
        let scale = displays::system_scale();
        self.windows
            .iter()
            .filter(|(other, shown)| other.as_str() != id && shown.window.is_alive())
            .map(|(_, shown)| shown.window.hwnd())
            .filter(|&hwnd| unsafe { IsWindowVisible(hwnd) } != 0)
            .map(|hwnd| {
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                unsafe { GetWindowRect(hwnd, &mut r) };
                displays::from_px(r, scale)
            })
            .collect()
    }

    fn work_area(&self, r: Rect) -> Rect {
        self.work_area_for(r)
    }

    fn commit(&mut self, id: &str, r: Rect) {
        let placement = placements::capture(r, &current_displays());
        self.set(id, |n| n.placement = placement);
    }

    fn toggle_rolled_up(&mut self, id: &str) {
        App::toggle_rolled_up(self, id);
    }

    fn open(&mut self, paths: &[String]) {
        self.open_paths(paths);
    }

    fn hide_shared_now(&mut self) {
        self.engine.refresh(true);
        self.after_engine();
    }

    /// Owned by the nook, and modal: the window knows the menu is open until this returns.
    fn nook_menu(&mut self, id: &str, at_px: POINT) {
        // Its Colour and Look submenus tick what the nook shows.
        self.commit_looks();
        if !self.windows.contains_key(id) {
            return;
        }
        let Some(nook) = self.engine.layout().find(id) else {
            return;
        };
        let entries = menus::nook_menu(nook);
        #[cfg(debug_assertions)]
        if let Some(ms) = std::env::var("NOOKERY_TEST_MENU_CLOSE_MS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|_| self.sandbox)
        {
            unsafe { SetTimer(self.hwnd, TEST_MENU_CLOSE_TIMER, ms, None) };
        }
        // Owned by the app's plain hidden window, not the layered nook: see `menus::show`.
        if let Some(command) = menus::show(&entries, self.hwnd, at_px)
            && !self.closed
        {
            self.run_nook_command(id, command);
        }
    }

    /// `OnListRightClick`. A group nook's items get Nookery's own menu, shown here (modal, as
    /// the nook's menu is): Explorer's Cut, Copy and Send to would carry the hidden flag into
    /// other folders. A folder view's get Explorer's, from the shell helper; its answer
    /// arrives later (`take_shell_replies`).
    fn item_menu(&mut self, id: &str, paths: &[String], at_px: POINT, extended: bool) {
        let kind = self.engine.layout().find(id).map(|n| n.kind);
        let shown = self.windows.contains_key(id);
        let (Some(kind), true, false) = (kind, shown, paths.is_empty() || self.closed) else {
            self.menu_over(id);
            return;
        };
        match kind {
            NookKind::Group => {
                let is_dir = paths.len() == 1 && Path::new(&paths[0]).is_dir();
                let chosen = menus::show(&menus::item_menu(paths, is_dir), self.hwnd, at_px);
                self.menu_over(id);
                if let Some(command) = chosen
                    && !self.closed
                {
                    self.run_item_command(id, paths, command);
                }
            }
            NookKind::Folder => {
                // Explorer's menu is for items in one folder: else just the one clicked.
                let folder = parent_of(&paths[0]);
                let paths: Vec<String> = if paths.iter().all(|p| parent_of(p) == folder) {
                    paths.to_vec()
                } else {
                    vec![paths[0].clone()]
                };
                // The menu itself warms this kind up.
                if let Some(pid) = self.shell.shell_helper_pid() {
                    if self.warmed.0 != Some(pid) {
                        self.warmed = (Some(pid), HashSet::new());
                    }
                    self.warmed.1.insert(menu_kind(&paths[0]));
                }
                let ticket = self.shell.menu(&paths, at_px, extended, Vec::new());
                self.waiting.insert(
                    ticket,
                    Waiting::Menu {
                        id: id.to_owned(),
                        first: paths[0].clone(),
                    },
                );
            }
        }
    }

    /// Folder views only: their menus are Explorer's, which a cold helper is slow to build.
    /// Group nooks' menus are Nookery's own and need no warm-up.
    fn hover_item(&mut self, id: &str, path: &str) {
        let folder = self
            .engine
            .layout()
            .find(id)
            .is_some_and(|n| n.kind == NookKind::Folder);
        if folder && !self.closed {
            #[cfg(feature = "measure")]
            nookery_win::measure::stamp("hover");
            self.warm_up(path);
        }
    }

    /// The answer to a notice the app asked a nook to show. Deleting the nook waits until
    /// the app is next free, so its window isn't destroyed from inside its own call.
    fn notice_answered(&mut self, id: &str, button: Option<usize>) {
        match self.asking.remove(id) {
            Some(Asking::DeleteNook) if button == Some(menus::DELETE_NOOK_BUTTON) => {
                self.to_delete.push(id.to_owned());
                unsafe { PostMessageW(self.hwnd, WM_WAKE, 0, 0) };
            }
            _ => {}
        }
    }

    /// The Delete key.
    fn recycle(&mut self, id: &str, paths: &[String]) {
        self.recycle_items(id, paths);
    }

    fn rename_item(&mut self, id: &str, path: &str, label: &str) {
        self.rename_item_to(id, path, label);
    }

    fn rename_nook(&mut self, id: &str, title: &str) {
        self.rename_nook_to(id, title);
    }

    fn drop_effect(&self, id: &str, data: &DropData, ctrl: bool) -> DropEffect {
        self.drop_effect_on(id, data, ctrl)
    }

    fn dropped(&mut self, id: &str, data: DropData, index: Option<usize>, ctrl: bool) {
        self.drop_items(id, &data, index, ctrl);
    }

    /// `PrepareDragOut`.
    fn prepare_drag_out(&mut self, paths: &[String]) -> bool {
        if self.closed {
            return false;
        }
        self.dragging = self.engine.prepare_drag_out(paths);
        self.dragging
    }

    /// `FinishDragOut`: dropped on the bare desktop, the items go back on it (never in a
    /// sandbox, whose drags can't land on the real desktop, and never for a cancelled drag).
    /// Dropped on another app, they stay shown while it may still be copying or moving them.
    fn finish_drag_out(&mut self, paths: &[String], outcome: DragOutcome) {
        self.dragging = false;
        if self.closed {
            return;
        }
        let on_desktop = outcome.handed_off()
            && outcome.effect != 0
            && !self.sandbox
            && desktop_layer::pointer_over_desktop();
        self.engine
            .finish_drag_out(paths, on_desktop, outcome.handed_off());
        self.after_engine();
    }

    fn sandboxed(&self) -> bool {
        self.sandbox
    }

    fn icon(&self, path: &str, px: u32) -> Option<Arc<IconPixels>> {
        let mut icons = self.icons.borrow_mut();
        let key = fold(path);
        let stamp = match icons.stamps.get(&key) {
            Some(&s) => s,
            None => {
                let s = IconCache::stamp(path);
                icons.stamps.insert(key.clone(), s);
                s
            }
        };
        if let Some(icon) = icons.cache.get(path, px, stamp) {
            return Some(icon);
        }
        let asking = (key, px);
        let waiting = icons
            .asked
            .get(&asking)
            .is_some_and(|(_, at)| at.elapsed() < ASK_AGAIN);
        if !waiting && !icons.tried.contains(&(asking.0.clone(), asking.1, stamp)) {
            icons.asked.insert(asking, (stamp, Instant::now()));
            self.shell.request_icon(path, px);
        }
        None
    }

    fn report(&self, message: &str) {
        // The window's messages name no paths, only what failed and its error.
        log::line(message);
    }
}

/// Development builds: `WHAT_RUNS`'s answer, from what this process has now: bit 0 guard
/// mode, bit 1 a tray icon, bit 2 an app with its engine, bit 3 a nook window.
#[cfg(debug_assertions)]
pub(crate) fn what_runs() -> isize {
    let mut bits = 0;
    if crate::guard::running() {
        bits |= 1;
    }
    if tray::any_added() {
        bits |= 2;
    }
    if APP.with(|a| a.borrow().is_some()) {
        bits |= 4;
    }
    if has_window_of_class(w!("Nookery.Nook")) {
        bits |= 8;
    }
    bits
}

/// Whether this process has a top-level window of `class`.
#[cfg(debug_assertions)]
fn has_window_of_class(class: *const u16) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
    let me = std::process::id();
    let mut after: HWND = std::ptr::null_mut();
    loop {
        after = unsafe { FindWindowExW(std::ptr::null_mut(), after, class, std::ptr::null()) };
        if after.is_null() {
            return false;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(after, &mut pid) };
        if pid == me {
            return true;
        }
    }
}

// ---- the hidden window's procedure -------------------------------------------------------------

fn app() -> Option<Rc<RefCell<App>>> {
    APP.with(|a| a.borrow().clone())
}

/// Handles what's waiting if the app is free; otherwise tries again shortly.
fn pump(hwnd: HWND) {
    let Some(app) = app() else {
        return;
    };
    match app.try_borrow_mut() {
        Ok(mut a) => a.drain(),
        Err(_) => {
            // Busy, most likely in a menu's loop: close the menu so the close can go ahead.
            if closing_requested() {
                unsafe { EndMenu() };
            }
            unsafe { SetTimer(hwnd, RETRY_TIMER, RETRY_MS, None) };
        }
    }
}

fn show_tray_menu(hwnd: HWND) {
    let Some(app) = app() else {
        return;
    };
    let (hidden, update_ready, rolled, stats_on) = match app.try_borrow_mut() {
        Ok(mut a) if !a.closed => (
            a.hidden,
            a.updates.ready().is_some(),
            a.all_rolled_up(),
            a.stats.is_on(),
        ),
        _ => return,
    };
    let mut at = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut at) };
    let Some(command) = menus::show(
        &menus::tray_menu(hidden, stats_on, update_ready, rolled),
        hwnd,
        at,
    ) else {
        return;
    };
    if let Ok(mut a) = app.try_borrow_mut()
        && !a.closed
    {
        a.run_tray_command(command);
    }
}

fn taskbar_created() -> u32 {
    static MESSAGE: AtomicU32 = AtomicU32::new(0);
    match MESSAGE.load(Ordering::Relaxed) {
        0 => {
            let m = desktop_layer::taskbar_created_message();
            MESSAGE.store(m, Ordering::Relaxed);
            m
        }
        m => m,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let flag = |f: fn(&Inbox) -> &Cell<bool>| INBOX.with(|i| f(i).set(true));
    match msg {
        WM_WAKE => pump(hwnd),
        WM_ICONS => {
            flag(|i| &i.icons);
            pump(hwnd);
        }
        WM_SHELL => {
            flag(|i| &i.shell);
            pump(hwnd);
        }
        WM_QUICK_HIDE => {
            if wparam == 0 {
                flag(|i| &i.double_click);
            }
            pump(hwnd);
        }
        WM_UI => {
            flag(|i| &i.ui);
            pump(hwnd);
        }
        WM_UPDATE => {
            flag(|i| &i.updates);
            pump(hwnd);
        }
        WM_TIMER => {
            #[cfg(feature = "measure")]
            nookery_win::measure::timer_fired();
            #[cfg(debug_assertions)]
            if wparam == TEST_MENU_CLOSE_TIMER {
                unsafe {
                    KillTimer(hwnd, TEST_MENU_CLOSE_TIMER);
                    EndMenu();
                }
                return 0;
            }
            if wparam == RETRY_TIMER {
                unsafe { KillTimer(hwnd, RETRY_TIMER) };
                pump(hwnd);
            } else if let Some(app) = app() {
                // Busy: the timer fires again.
                if let Ok(mut a) = app.try_borrow_mut() {
                    a.on_timer(wparam);
                }
            }
        }
        WM_TRAY => {
            let event = (lparam & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            } else if event == WM_LBUTTONUP {
                // Settings, as 0.1.4's left-click: once the app is free.
                flag(|i| &i.tray_click);
                pump(hwnd);
            } else if event == NIN_BALLOONUSERCLICK {
                flag(|i| &i.balloon_click);
                pump(hwnd);
            }
        }
        WM_HOTKEY if wparam == FIND_HOTKEY as WPARAM => {
            flag(|i| &i.find);
            pump(hwnd);
        }
        WM_DISPLAYCHANGE => {
            flag(|i| &i.displays);
            pump(hwnd);
        }
        WM_SETTINGCHANGE => {
            // `ImmersiveColorSet` (the theme) or an Explorer option such as hiding
            // extensions: both are read again.
            flag(|i| &i.settings);
            pump(hwnd);
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC as WPARAM {
                flag(|i| &i.resumed);
                pump(hwnd);
            }
            return 1;
        }
        WM_QUERYENDSESSION => {
            // Windows may end the process soon after: save now, whatever the app is doing.
            flush_pending_save();
            return 1;
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                // Looks set ahead go in too, if the app is free; if not, only they can be lost.
                if let Some(app) = app()
                    && let Ok(mut a) = app.try_borrow_mut()
                {
                    a.commit_looks();
                }
                flush_pending_save();
                flag(|i| &i.end_session);
                unsafe { EndMenu() };
                pump(hwnd);
            }
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        m if (test_messages::MENU..=test_messages::LAST).contains(&m) => {
            return on_test_message(m, wparam);
        }
        m if m == taskbar_created() => {
            flag(|i| &i.explorer);
            pump(hwnd);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

/// Development (and measurement) builds, sandbox only: what tests ask of the running app.
#[cfg(any(debug_assertions, feature = "measure"))]
fn on_test_message(msg: u32, wparam: WPARAM) -> LRESULT {
    let _ = wparam;
    let Some(app) = app() else {
        return -1;
    };
    let Ok(mut a) = app.try_borrow_mut() else {
        return -1;
    };
    if !a.sandbox || a.closed {
        return -1;
    }
    let first = a.engine.layout().nooks.first().map(|n| n.id.clone());
    match msg {
        test_messages::MENU => {
            if let Some(id) = first {
                let at = a
                    .windows
                    .get(&id)
                    .map(|s| {
                        let mut r = RECT {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        };
                        unsafe { GetWindowRect(s.window.hwnd(), &mut r) };
                        POINT {
                            x: r.left + 20,
                            y: r.top + 10,
                        }
                    })
                    .unwrap_or(POINT { x: 0, y: 0 });
                // The same path a right-click on the title takes, with the app busy.
                a.nook_menu(&id, at);
            }
            0
        }
        #[cfg(debug_assertions)]
        test_messages::TRAY_MENU => {
            let menu = menus::tray_menu(
                a.hidden,
                a.stats.is_on(),
                a.updates.ready().is_some(),
                a.all_rolled_up(),
            );
            let labels: Vec<String> = menu
                .iter()
                .map(|e| match e {
                    menus::Entry::Item { label, .. } | menus::Entry::Sub { label, .. } => {
                        label.clone()
                    }
                    menus::Entry::Separator => "-".to_owned(),
                })
                .collect();
            if let Ok(dir) = places::data_dir() {
                let _ = std::fs::write(dir.join("test-tray-menu.txt"), labels.join("\n"));
            }
            labels.len() as LRESULT
        }
        #[cfg(debug_assertions)]
        test_messages::DRAG => {
            a.dragging = wparam == 1;
            0
        }
        #[cfg(debug_assertions)]
        test_messages::BALLOON_CLICK => {
            INBOX.with(|i| i.balloon_click.set(true));
            drop(a);
            if let Some(hwnd) = app.try_borrow().ok().map(|a| a.hwnd) {
                unsafe { PostMessageW(hwnd, WM_WAKE, 0, 0) };
            }
            0
        }
        test_messages::TOGGLE_HIDDEN => {
            a.run_command(Command::ToggleHidden);
            0
        }
        test_messages::ROLL => {
            if let Some(id) = first {
                a.toggle_rolled_up(&id);
            }
            0
        }
        test_messages::NEW_NOOK => {
            a.run_command(Command::NewNook);
            0
        }
        test_messages::COMMIT => {
            if let Some(id) = first {
                let at = a.windows.get(&id).map(|s| {
                    let mut r = RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    unsafe { GetWindowRect(s.window.hwnd(), &mut r) };
                    displays::from_px(r, displays::system_scale())
                });
                if let Some(r) = at {
                    NookHost::commit(&mut *a, &id, r);
                }
            }
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::SHELL_PID => a.shell.shell_helper_pid().map_or(0, |p| p as LRESULT),
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::HOVER => {
            let target = a
                .engine
                .layout()
                .nooks
                .iter()
                .find(|n| n.kind == NookKind::Folder)
                .and_then(|n| {
                    let items = folder_items(n.folder_path.as_deref(), a.hide_extensions);
                    Some((n.id.clone(), items.into_iter().next()?.path))
                });
            if let Some((id, path)) = target {
                NookHost::hover_item(&mut *a, &id, &path);
            }
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::ITEM_COMMAND => {
            const COMMANDS: [ItemCommand; 8] = [
                ItemCommand::Open,
                ItemCommand::RunAs,
                ItemCommand::OpenWith,
                ItemCommand::ShowTarget,
                ItemCommand::Rename,
                ItemCommand::Remove,
                ItemCommand::Delete,
                ItemCommand::Properties,
            ];
            let target = a
                .engine
                .layout()
                .nooks
                .first()
                .and_then(|n| Some((n.id.clone(), n.items.first()?.clone())));
            match (target, COMMANDS.get(wparam)) {
                (Some((id, path)), Some(&command)) => {
                    a.run_item_command(&id, &[path], command);
                    0
                }
                _ => -2,
            }
        }
        #[cfg(debug_assertions)]
        test_messages::OPEN_MISSING => match places::data_dir() {
            Ok(dir) => {
                let path = dir.join("Nookery test absent file.txt");
                a.open_paths(&[path.to_string_lossy().into_owned()]);
                0
            }
            Err(_) => -2,
        },
        #[cfg(debug_assertions)]
        test_messages::REFRESH => {
            a.engine.refresh(false);
            a.after_engine();
            0
        }
        #[cfg(debug_assertions)]
        test_messages::EDITOR => {
            let open: Vec<String> = a
                .windows
                .iter()
                .filter(|(_, s)| s.window.probe().editor.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            if wparam == 1 {
                for id in &open {
                    if let Some(editor) = a.windows.get(id).and_then(|s| s.window.probe().editor) {
                        // Esc, as the user presses it; the nook closes it from its own loop.
                        unsafe {
                            PostMessageW(
                                editor.edit,
                                windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN,
                                0x1B,
                                0,
                            )
                        };
                    }
                }
            }
            LRESULT::from(!open.is_empty())
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::RENAME_ITEM => {
            let target = a
                .engine
                .layout()
                .nooks
                .first()
                .and_then(|n| Some((n.id.clone(), n.items.first()?.clone())));
            match (target, test_messages::TEST_LABELS.get(wparam)) {
                (Some((id, path)), Some(label)) => {
                    a.rename_item_to(&id, &path, label);
                    0
                }
                _ => -2,
            }
        }
        #[cfg(debug_assertions)]
        test_messages::RENAME_NOOK => match (first, test_messages::TEST_LABELS.get(wparam)) {
            (Some(id), Some(label)) => {
                a.run_command(Command::RenameNook {
                    id,
                    title: (*label).to_owned(),
                });
                0
            }
            _ => -2,
        },
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::DROP => {
            let Some(id) = a
                .engine
                .layout()
                .nooks
                .get(wparam & 0xFF)
                .map(|n| n.id.clone())
            else {
                return -2;
            };
            let Ok(text) =
                places::data_dir().and_then(|d| std::fs::read_to_string(d.join("test-drop.txt")))
            else {
                return -2;
            };
            let data = DropData {
                paths: text
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect(),
                internal: wparam & 0x200 != 0,
            };
            let index = (wparam >> 16).checked_sub(1);
            NookHost::dropped(&mut *a, &id, data, index, wparam & 0x100 != 0);
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::DOUBLE_CLICK => {
            a.on_double_click();
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::SETTING => {
            let on = wparam & 1 == 1;
            let change = match wparam >> 1 {
                0 => SettingChange::QuickHide(on),
                1 => SettingChange::KeepTidy(on),
                _ => return -2,
            };
            a.run_command(Command::SetSetting(change));
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::COMMAND => match test_messages::COMMANDS.get(wparam) {
            // Tidy as if its window showed the plan as it is now.
            Some(_) if wparam == 3 => {
                let plan = a.tidy_plan().id;
                crate::commands::outcome_test_code(&a.run_command(Command::Tidy { plan }))
            }
            Some(command) => crate::commands::outcome_test_code(&a.run_command(command())),
            None => -2,
        },
        #[cfg(debug_assertions)]
        test_messages::STATUS => match places::data_dir() {
            Ok(dir) => {
                let _ = std::fs::write(
                    dir.join("test-status.txt"),
                    crate::commands::status_test_line(&a.status()),
                );
                0
            }
            Err(_) => -2,
        },
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::TRAY_SETTINGS => {
            a.run_tray_command(TrayCommand::Settings);
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::NOOK_SETTINGS => {
            if let Some(id) = first {
                a.run_nook_command(&id, NookCommand::NookSettings);
            }
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::UI_PID => a.ui.pid().map_or(0, |p| p as LRESULT),
        #[cfg(debug_assertions)]
        test_messages::WHAT_RUNS => what_runs(),
        #[cfg(debug_assertions)]
        test_messages::TRAY_ICON => {
            match wparam {
                1 => a.tray.set_taskbar_light(false),
                2 => a.tray.set_taskbar_light(true),
                _ => {}
            }
            a.tray.icon_fingerprint()
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::TRAY_TIDY => {
            a.run_tray_command(TrayCommand::Tidy);
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::DELETE_NOOK => {
            if let Some(id) = first {
                a.run_command(Command::DeleteNook { id });
            }
            0
        }
        #[cfg(any(debug_assertions, feature = "measure"))]
        test_messages::NOTICE_BUTTON => {
            let Some(id) = first.filter(|id| a.asking.contains_key(id)) else {
                return -2;
            };
            // What the window does for a click on the button: the notice goes, then the
            // answer.
            if let Some(shown) = a.windows.get_mut(&id) {
                shown.window.show_notice(None);
            }
            NookHost::notice_answered(&mut *a, &id, Some(wparam));
            0
        }
        #[cfg(feature = "measure")]
        test_messages::TIMERS => nookery_win::measure::timers() as LRESULT,
        #[cfg(feature = "measure")]
        test_messages::FRAMES => {
            let (intervals, paints) = nookery_win::measure::take_frames();
            log::line(&format!(
                "measure: frame interval ms {}; paint ms {}",
                frame_stats(&intervals),
                frame_stats(&paints)
            ));
            intervals.len() as LRESULT
        }
        #[cfg(feature = "measure")]
        test_messages::ICON_SIZE => {
            let size = match wparam {
                0 => IconSize::Small,
                1 => IconSize::Medium,
                _ => IconSize::Large,
            };
            let ids: Vec<String> = a
                .engine
                .layout()
                .nooks
                .iter()
                .map(|n| n.id.clone())
                .collect();
            for id in ids {
                a.set(&id, |n| n.icon_size = size);
            }
            0
        }
        #[cfg(feature = "measure")]
        test_messages::THEME => {
            THEME_OVERRIDE.store(if wparam == 0 { 1 } else { 2 }, Ordering::SeqCst);
            a.on_settings_changed();
            0
        }
        _ => {
            LRESULT::from(a.ticking)
                | (LRESULT::from(a.hidden) << 1)
                | (LRESULT::from(a.any_menu_open()) << 2)
                | (LRESULT::from(!a.asking.is_empty()) << 3)
                | (LRESULT::from(a.quick_hide.is_some()) << 4)
        }
    }
}

// ---- helpers -----------------------------------------------------------------------------------

/// The monitors, in layout units. A development build in a sandbox can be told there are
/// none (`NOOKERY_TEST_NO_DISPLAYS=1`), as Windows reports while a display is changing.
fn current_displays() -> Vec<Display> {
    #[cfg(debug_assertions)]
    if places::is_sandbox() && std::env::var("NOOKERY_TEST_NO_DISPLAYS").is_ok_and(|v| v == "1") {
        return Vec::new();
    }
    displays::current(displays::system_scale())
}

/// Measurement builds: `n`, mean, p50, p95 and max of some times in ms.
#[cfg(feature = "measure")]
fn frame_stats(ms: &[f64]) -> String {
    if ms.is_empty() {
        return "n 0".to_owned();
    }
    let mut v = ms.to_vec();
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    format!(
        "n {} mean {:.2} p50 {:.2} p95 {:.2} max {:.2}",
        v.len(),
        mean,
        at(0.5),
        at(0.95),
        v[v.len() - 1]
    )
}

/// Development builds in a sandbox: keeps the last few notifications in the sandbox's data
/// folder, one `title: body` a line, for tests.
#[cfg(debug_assertions)]
fn record_notification(title: &str, body: &str) {
    record_test_line("test-notifications.txt", title, body);
}

/// Development builds in a sandbox: keeps the last few `title: body` lines in `file` in the
/// sandbox's data folder, for tests.
#[cfg(debug_assertions)]
fn record_test_line(file: &str, title: &str, body: &str) {
    const KEEP: usize = 8;
    let Ok(dir) = places::data_dir() else {
        return;
    };
    let path = dir.join(file);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old.lines().map(str::to_owned).collect();
    lines.push(format!("{title}: {}", body.replace(['\r', '\n'], " ")));
    let from = lines.len().saturating_sub(KEEP);
    let _ = std::fs::write(&path, lines[from..].join("\n") + "\n");
}

/// Development builds in a sandbox, with `NOOKERY_TEST_STATUS=record`: one line in the
/// sandbox's `data\test-status-changes.txt` each time `on_status_changed` fires.
#[cfg(debug_assertions)]
fn record_status_change(status: &Status) {
    use std::io::Write;
    let Ok(dir) = places::data_dir() else {
        return;
    };
    let line = crate::commands::status_test_line(status);
    let first = line.lines().next().unwrap_or_default();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("test-status-changes.txt"))
    {
        let _ = writeln!(f, "{first}");
    }
}

/// The folder `path` is in, folded, to tell whether items share one.
fn parent_of(path: &str) -> String {
    fold(
        Path::new(path)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or(""),
    )
}

/// The kind of item whose menu a warm-up builds: a folder, or a file of one extension.
fn menu_kind(path: &str) -> String {
    let p = Path::new(path);
    if p.is_dir() {
        return "<folder>".to_owned();
    }
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The layout with the looks set ahead put in.
/// Development builds, sandbox only: `NOOKERY_TEST_ADMIN=decline` answers "no" to every
/// admin prompt, so a test sees what a declined prompt does without raising one.
#[cfg(debug_assertions)]
fn declines_admin() -> bool {
    std::env::var_os("NOOKERY_SANDBOX").is_some()
        && std::env::var("NOOKERY_TEST_ADMIN").is_ok_and(|v| v == "decline")
}

/// A plan's fingerprint ([`TidyPlan::id`]): the same plan always gives the same id. The UI
/// only echoes it.
fn plan_id(plan: &TidyPlan) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    for (category, count) in &plan.rows {
        format!("{category:?}").hash(&mut h);
        count.hash(&mut h);
    }
    (plan.loose, plan.shared).hash(&mut h);
    h.finish()
}

/// The tray's notice when the UI process can't start for `window`: which window, and how to
/// try again.
fn couldnt_open(window: &WindowRequest) -> (&'static str, &'static str) {
    match window {
        WindowRequest::Welcome => (
            "Nookery couldn't open its Welcome window",
            "Choose Tidy my desktop… from the tray icon to try again.",
        ),
        WindowRequest::Tidy => (
            "Nookery couldn't open Tidy my desktop",
            "Choose Tidy my desktop… from the tray icon to try again.",
        ),
        WindowRequest::Find { .. } => (
            "Nookery couldn't open Find in nooks",
            "Press Ctrl+Alt+F to try again.",
        ),
        _ => (
            "Nookery couldn't open its settings",
            "Choose Settings from the tray icon to try again.",
        ),
    }
}

/// The layout with every nook's looks left out: looks changed after a Tidy don't stop its
/// Undo, which keeps them.
fn without_looks(layout: &Layout) -> Layout {
    let mut layout = layout.clone();
    let plain = Looks {
        look: Look::default(),
        tint: NookTint::None,
        gradient: None,
        transparency: 0,
    };
    for n in &mut layout.nooks {
        plain.put(n);
    }
    layout
}

fn with_looks(layout: &Layout, looks: &HashMap<String, Looks>) -> Layout {
    let mut layout = layout.clone();
    for n in &mut layout.nooks {
        if let Some(l) = looks.get(&n.id) {
            l.put(n);
        }
    }
    layout
}

fn save_layout_to(path: &Path, layout: &Layout) {
    if let Err(e) = json_file::save(path, layout) {
        log::report(
            "Couldn't save the layout.",
            e.raw_os_error().map(|c| c as u32),
        );
    }
}

/// `Info`: one item as a nook shows it, or None if it's gone.
fn info(path: &str, hide_extensions: bool) -> Option<ItemInfo> {
    let meta = std::fs::metadata(path).ok()?;
    let is_directory = meta.is_dir();
    Some(ItemInfo {
        path: path.to_owned(),
        name: items::display_name(path, is_directory, hide_extensions),
        is_directory,
        modified: meta.modified().unwrap_or(UNIX_EPOCH),
    })
}

/// `FolderItems`: what a folder nook's folder holds, leaving out hidden and system items.
fn folder_items(folder: Option<&str>, hide_extensions: bool) -> Vec<ItemInfo> {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    let Some(folder) = folder else {
        return Vec::new();
    };
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => {
            if Path::new(folder).is_dir() {
                log::report(
                    "Couldn't read a folder nook's folder.",
                    e.raw_os_error().map(|c| c as u32),
                );
            }
            return Vec::new();
        }
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if meta.file_attributes() & HIDDEN_OR_SYSTEM != 0 {
                return None;
            }
            let path = entry.path().into_os_string().into_string().ok()?;
            let is_directory = meta.is_dir();
            Some(ItemInfo {
                name: items::display_name(&path, is_directory, hide_extensions),
                path,
                is_directory,
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
            })
        })
        .collect()
}

fn primary(displays: &[Display]) -> Option<Display> {
    displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())
        .cloned()
}

/// A nook's title as kept: no control characters (each becomes a space), trimmed, and at
/// most [`MAX_TITLE`] characters.
fn clean_title(title: &str) -> String {
    let one_line: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line
        .trim()
        .chars()
        .take(MAX_TITLE)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// `UniqueTitle`: "New nook", then "New nook 2" and so on.
fn unique_title(layout: &Layout, base: &str) -> String {
    let base = clean_title(base);
    let base = base.as_str();
    let mut title = base.to_owned();
    let mut i = 2;
    while layout.nooks.iter().any(|n| n.title == title) {
        title = format!("{base} {i}");
        i += 1;
    }
    title
}

/// `NewId`: ten hex digits.
fn new_id() -> String {
    use std::hash::BuildHasher;
    let v = std::collections::hash_map::RandomState::new().hash_one(Instant::now());
    format!("{:010x}", v & 0xFF_FFFF_FFFF)
}

/// Whether the desktop's icon list shows. True when it can't be found: nothing to show then.
fn icons_visible() -> bool {
    let list = desktop_layer::icon_list();
    list.is_null() || unsafe { IsWindowVisible(list) } != 0
}

/// The wallpaper's small copy, in pixels: enough to pick its colours.
const WALLPAPER_PX: u32 = 97;

/// The desktop's wallpaper file, if it has one (a solid colour has none).
fn wallpaper_path() -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SystemParametersInfoW,
    };
    let mut buf = [0u16; 1024];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            buf.as_mut_ptr().cast(),
            0,
        )
    };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..len]);
    (ok != 0 && !path.is_empty() && Path::new(&path).is_file()).then_some(path)
}

/// Windows' "Animation effects" is on (Settings > Accessibility > Visual effects). Off, the
/// nooks hide and show at once.
fn animations_on() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut on: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut on as *mut i32).cast(),
            0,
        )
    };
    ok == 0 || on != 0
}

/// Apps use the dark theme. Development builds can preview the other with
/// `NOOKERY_THEME=Light` or `Dark` (0.1.4's `NOOKS_THEME`).
fn read_is_dark() -> bool {
    #[cfg(feature = "measure")]
    match THEME_OVERRIDE.load(Ordering::SeqCst) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    if places::dev_rules() {
        match std::env::var("NOOKERY_THEME").as_deref() {
            Ok("Light") => return false,
            Ok("Dark") => return true,
            _ => {}
        }
    }
    desktop_layer::is_dark()
}

/// Explorer's "Show hidden files" (`Hidden` is 1; 2, or none, hides them).
fn read_shows_hidden_files() -> bool {
    let mut value = 2u32;
    let mut size = size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            w!("Hidden"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    err == 0 && value == 1
}

/// Explorer's "Hide extensions for known file types" (`HideFileExt`, on unless it's 0).
fn read_hide_extensions() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            w!("HideFileExt"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    err != 0 || value != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_with_titles(titles: &[&str]) -> Layout {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        Layout {
            nooks: titles
                .iter()
                .map(|t| Nook {
                    id: t.to_string(),
                    title: t.to_string(),
                    kind: NookKind::Group,
                    folder_path: None,
                    items: vec![],
                    placement: Placement {
                        display_id: String::new(),
                        display_bounds: rect,
                        rect,
                    },
                    rolled_up: false,
                    tint: Default::default(),
                    icon_size: Default::default(),
                    sort: Default::default(),
                    collects: None,
                    sort_rules: Vec::new(),
                    look: Default::default(),
                    gradient: None,
                    transparency: 0,
                })
                .collect(),
            ..Layout::default()
        }
    }

    #[test]
    fn titles_lose_control_characters_and_stop_at_256_characters() {
        assert_eq!(clean_title("  Work\tstuff\r\n "), "Work stuff");
        assert_eq!(clean_title("a\u{7}b"), "a b");
        assert_eq!(clean_title("\n\t"), "");
        let long = "é".repeat(400);
        assert_eq!(clean_title(&long).chars().count(), MAX_TITLE);
        assert_eq!(
            clean_title(&format!("{}  x", "a".repeat(255))),
            "a".repeat(255)
        );
    }

    #[test]
    fn unique_title_counts_up_from_2() {
        assert_eq!(
            unique_title(&layout_with_titles(&[]), "New nook"),
            "New nook"
        );
        assert_eq!(
            unique_title(&layout_with_titles(&["New nook", "New nook 2"]), "New nook"),
            "New nook 3"
        );
    }

    #[test]
    fn new_ids_are_ten_hex_digits_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), 10);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn folder_items_leave_out_hidden_ones() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("seen.txt"), "x").unwrap();
        let hidden = dir.path().join("unseen.txt");
        std::fs::write(&hidden, "x").unwrap();
        nookery_win::hider::set_hidden(&[hidden.to_str().unwrap().to_owned()], true);

        let items = folder_items(dir.path().to_str(), false);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "seen.txt");
    }

    #[test]
    fn a_missing_item_has_no_info() {
        assert!(info(r"C:\no\such\file.txt", true).is_none());
    }
}
