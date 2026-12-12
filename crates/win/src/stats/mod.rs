//! The stats nook: an always-on-top nook showing the frame rate and how hard the PC works.
//! It runs in its own process (`nookery.exe --stats`), so its event session and sensor
//! libraries never sit in the main process.
//!
//! The window is a layered, topmost tool window that never takes focus: games keep the
//! keyboard. Unlocked, it moves by dragging and has a right-click menu; locked, clicks pass
//! through it. It hides while an exclusive fullscreen Direct3D app runs (nothing can draw
//! over one) and shows over borderless and windowed games.

pub mod etw;
mod paint;
pub mod permission;
pub mod sensors;

use crate::desktop_layer::{apply_glass, corner_for};
use nookery_core::appearance::AccentMode;
use nookery_core::json_file;
use nookery_core::model::Look;
use nookery_core::stats::{FpsState, Readings, Row, Spot, StatsSettings, rows};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HTCAPTION, HWND_TOPMOST, IDC_ARROW, IsWindowVisible, LoadCursorW,
    MB_ICONINFORMATION, MB_OK, MB_TOPMOST, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
    MessageBoxW, PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, ULW_ALPHA, UpdateLayeredWindow, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_NCHITTEST, WM_NCRBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows_sys::core::w;

pub use etw::StartError;

/// The command-line verb for the stats process.
pub const VERB: &str = "--stats";
/// Prints which processes present how often (development and support).
pub const PROBE_VERB: &str = "--stats-probe";

const CLASS: *const u16 = w!("NookeryStats");
/// Readings and the frame rate refresh this often.
const TICK_MS: u32 = 500;
/// The GPU and CPU are read every other tick.
const SENSOR_EVERY: u32 = 2;
/// Distance from the work area's corner for the first spot, DIPs.
const MARGIN: i32 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Lock,
    Look(Look),
    Row(u8),
    Transparency(u8),
    TurnOnFps,
    Hide,
}

struct State {
    hwnd: HWND,
    path: PathBuf,
    settings: StatsSettings,
    painter: paint::Painter,
    sensors: sensors::Sensors,
    presents: Result<etw::Presents, StartError>,
    last: Readings,
    ticks: u32,
    hidden_for_fullscreen: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Loads the stats nook's settings (defaults if there are none).
pub fn load(path: &Path, log: &dyn Fn(&str)) -> StatsSettings {
    json_file::load(path, StatsSettings::default, log).unwrap_or_default()
}

/// Saves them; failures are only logged by the caller.
pub fn save(path: &Path, settings: &StatsSettings) -> std::io::Result<()> {
    json_file::save(path, settings)
}

/// Runs the stats nook until it is hidden from its menu (which turns it off in its file) or
/// the process is ended. Returns the exit code.
pub fn run(path: &Path, log: &dyn Fn(&str)) -> i32 {
    let settings = load(path, log);
    let presents = etw::Presents::start(false);
    if let Err(e) = &presents {
        log(&format!("Stats nook: frame rates are off ({e:?})."));
    }
    let painter = match paint::Painter::new() {
        Ok(p) => p,
        Err(e) => {
            log(&format!("Stats nook: can't draw ({e})."));
            return 1;
        }
    };
    // SAFETY: Win32 window creation on this thread; the state lives in a thread local the
    // window procedure reads.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        if settings.locked {
            ex |= WS_EX_TRANSPARENT;
        }
        let hwnd = CreateWindowExW(
            ex,
            CLASS,
            w!("Nookery stats"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            log("Stats nook: can't make its window.");
            return 1;
        }
        let mut sensors = sensors::Sensors::new();
        let last = read(&mut sensors, &presents, true, None);
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                hwnd,
                path: path.to_owned(),
                settings,
                painter,
                sensors,
                presents,
                last,
                ticks: 0,
                hidden_for_fullscreen: false,
            })
        });
        with_state(|st| {
            dress(hwnd, st.settings.look);
            place(st, true);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        });
        SetTimer(hwnd, 1, TICK_MS, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        STATE.with(|s| s.borrow_mut().take());
    }
    0
}

/// The process whose window is in front.
fn foreground_pid() -> Option<u32> {
    // SAFETY: plain calls.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(fg, &mut pid);
        (pid != 0 && pid != std::process::id()).then_some(pid)
    }
}

fn read(
    sensors: &mut sensors::Sensors,
    presents: &Result<etw::Presents, StartError>,
    with_sensors: bool,
    previous: Option<&Readings>,
) -> Readings {
    let fps = match presents {
        Err(StartError::NeedsPermission) => FpsState::NeedsPermission,
        Err(StartError::Failed(_)) => FpsState::Unavailable,
        Ok(p) => {
            let now = etw::now_secs();
            match foreground_pid().and_then(|pid| p.rate(pid, now)) {
                Some((fps, low_1pct)) => FpsState::Frames { fps, low_1pct },
                None => FpsState::Idle,
            }
        }
    };
    if !with_sensors && let Some(prev) = previous {
        return Readings {
            fps,
            ..prev.clone()
        };
    }
    let gpu = sensors.gpu();
    Readings {
        fps,
        cpu: sensors.cpu(),
        gpu: gpu.load,
        gpu_temp: gpu.temp,
        vram: gpu.vram,
        ram: sensors.ram(),
    }
}

/// Whether an exclusive fullscreen Direct3D app runs: nothing draws over one, so the nook
/// steps aside.
fn exclusive_fullscreen() -> bool {
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    // SAFETY: plain out-parameter.
    unsafe {
        SHQueryUserNotificationState(&mut state) >= 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN
    }
}

/// The look's blur, corner and DWM edge.
fn dress(hwnd: HWND, look: Look) {
    apply_glass(
        hwnd,
        true,
        crate::desktop_layer::GLASS_TINT,
        AccentMode::Blur,
        corner_for(paint::radius(look)),
        false,
    );
    let border = paint::dwm_border(look);
    // SAFETY: a DWM attribute on our window.
    unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows_sys::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR as u32,
            (&raw const border).cast(),
            4,
        );
    }
}

fn current_rows(st: &State) -> Vec<Row> {
    rows(&st.last, &st.settings.rows)
}

/// Redraws, and with `first` puts the window at its saved spot (or the top right of the
/// primary monitor's work area).
fn place(st: &mut State, first: bool) {
    // SAFETY: window calls on our window.
    unsafe {
        let dpi = GetDpiForWindow(st.hwnd).max(96);
        let rows = current_rows(st);
        let opacity = 1.0 - f32::from(st.settings.transparency) / 100.0;
        let Ok((dc, w, h)) =
            st.painter
                .draw(&rows, st.settings.look, opacity, st.settings.locked, dpi)
        else {
            return;
        };
        let size = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let origin = POINT { x: 0, y: 0 };
        let blend = windows_sys::Win32::Graphics::Gdi::BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1, // AC_SRC_ALPHA
        };
        let at = first.then(|| spot_on_screen(st.settings.spot, w as i32));
        UpdateLayeredWindow(
            st.hwnd,
            std::ptr::null_mut(),
            at.as_ref().map_or(std::ptr::null(), |p| p as *const POINT),
            &size,
            dc,
            &origin,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
}

/// The saved spot if it is still on a monitor, else the top right of the primary one.
fn spot_on_screen(spot: Option<Spot>, width: i32) -> POINT {
    // SAFETY: monitor queries.
    unsafe {
        if let Some(s) = spot {
            let p = POINT {
                x: s.x + 8,
                y: s.y + 8,
            };
            if !MonitorFromPoint(p, MONITOR_DEFAULTTONULL).is_null() {
                return POINT { x: s.x, y: s.y };
            }
        }
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..std::mem::zeroed()
        };
        GetMonitorInfoW(primary, &mut mi);
        POINT {
            x: mi.rcWork.right - width - MARGIN,
            y: mi.rcWork.top + MARGIN,
        }
    }
}

fn save_logged(st: &State) {
    let _ = save(&st.path, &st.settings);
}

fn tick(st: &mut State) {
    st.ticks = st.ticks.wrapping_add(1);
    // SAFETY: window calls on our window.
    unsafe {
        let full = exclusive_fullscreen();
        if full != st.hidden_for_fullscreen {
            st.hidden_for_fullscreen = full;
            ShowWindow(st.hwnd, if full { SW_HIDE } else { SW_SHOWNOACTIVATE });
        }
        if full || IsWindowVisible(st.hwnd) == 0 {
            return;
        }
        // Another topmost window (a game's overlay, say) may have gone above it.
        SetWindowPos(
            st.hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    let with_sensors = st.ticks.is_multiple_of(SENSOR_EVERY);
    st.last = read(&mut st.sensors, &st.presents, with_sensors, Some(&st.last));
    place(st, false);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

const ROW_NAMES: [&str; 6] = ["FPS", "CPU", "GPU", "GPU temp", "VRAM", "RAM"];

fn row_flag(s: &mut StatsSettings, i: u8) -> &mut bool {
    let r = &mut s.rows;
    match i {
        0 => &mut r.fps,
        1 => &mut r.cpu,
        2 => &mut r.gpu,
        3 => &mut r.gpu_temp,
        4 => &mut r.vram,
        _ => &mut r.ram,
    }
}

/// Shows the menu and gives the command picked. Runs with no state borrowed: the menu's loop
/// sends the window timer messages.
fn menu(hwnd: HWND, settings: &StatsSettings, needs_permission: bool) -> Option<Command> {
    let mut commands = Vec::new();
    // SAFETY: menu calls; the menus are destroyed before returning.
    unsafe {
        let root = CreatePopupMenu();
        let add = |m, label: &str, c: Command, checked: bool, commands: &mut Vec<Command>| {
            commands.push(c);
            let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
            AppendMenuW(m, flags, commands.len(), wide(label).as_ptr());
        };
        if needs_permission {
            add(
                root,
                "Turn on FPS…",
                Command::TurnOnFps,
                false,
                &mut commands,
            );
            AppendMenuW(root, MF_SEPARATOR, 0, std::ptr::null());
        }
        add(
            root,
            "Lock in place (clicks pass through)",
            Command::Lock,
            settings.locked,
            &mut commands,
        );
        let looks = CreatePopupMenu();
        for (l, name) in [
            (Look::Neon, "Neon"),
            (Look::Fluent, "Fluent"),
            (Look::Glass, "Glass"),
            (Look::Minimal, "Minimal"),
        ] {
            add(
                looks,
                name,
                Command::Look(l),
                settings.look == l,
                &mut commands,
            );
        }
        AppendMenuW(root, MF_POPUP, looks as usize, w!("Look"));
        let shown = CreatePopupMenu();
        let mut s = settings.clone();
        for (i, name) in ROW_NAMES.iter().enumerate() {
            let on = *row_flag(&mut s, i as u8);
            add(shown, name, Command::Row(i as u8), on, &mut commands);
        }
        AppendMenuW(root, MF_POPUP, shown as usize, w!("Show"));
        let see = CreatePopupMenu();
        for t in [0u8, 20, 40, 60] {
            let label = format!("{t}%");
            add(
                see,
                &label,
                Command::Transparency(t),
                settings.transparency == t,
                &mut commands,
            );
        }
        AppendMenuW(root, MF_POPUP, see as usize, w!("Transparency"));
        AppendMenuW(root, MF_SEPARATOR, 0, std::ptr::null());
        add(root, "Hide stats nook", Command::Hide, false, &mut commands);
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        let picked = TrackPopupMenuEx(
            root,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(root); // and its submenus
        (picked > 0).then(|| commands[picked as usize - 1])
    }
}

fn set_locked(hwnd: HWND, locked: bool) {
    // SAFETY: style change on our window.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let ex = if locked {
            ex | WS_EX_TRANSPARENT
        } else {
            ex & !WS_EX_TRANSPARENT
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
    }
}

fn run_command(hwnd: HWND, c: Command) {
    if c == Command::TurnOnFps {
        let added = permission::add_me();
        let text = match added {
            Ok(true) => {
                "Done. FPS turns on after you sign out of Windows and back in (or restart)."
            }
            Ok(false) => "FPS stays off: Windows' admin prompt was turned down.",
            Err(_) => "Nookery couldn't turn on FPS.",
        };
        // SAFETY: a message box owned by our window.
        unsafe {
            MessageBoxW(
                hwnd,
                wide(text).as_ptr(),
                w!("Nookery stats"),
                MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
            );
        }
        return;
    }
    let hide = with_state(|st| {
        match c {
            Command::Lock => {
                st.settings.locked = !st.settings.locked;
                set_locked(hwnd, st.settings.locked);
            }
            Command::Look(l) => {
                st.settings.look = l;
                dress(hwnd, l);
            }
            Command::Row(i) => {
                let f = row_flag(&mut st.settings, i);
                *f = !*f;
            }
            Command::Transparency(t) => st.settings.transparency = t,
            Command::Hide => st.settings.on = false,
            Command::TurnOnFps => {}
        }
        save_logged(st);
        place(st, false);
        c == Command::Hide
    });
    if hide == Some(true) {
        // SAFETY: ends this thread's message loop.
        unsafe { PostQuitMessage(0) };
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: the standard window procedure contract.
    unsafe {
        match msg {
            // The whole nook is its caption: dragging anywhere moves it (while unlocked; a
            // locked one never sees the mouse).
            WM_NCHITTEST => HTCAPTION as LRESULT,
            WM_TIMER => {
                with_state(tick);
                0
            }
            WM_EXITSIZEMOVE => {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut r);
                with_state(|st| {
                    st.settings.spot = Some(Spot {
                        x: r.left,
                        y: r.top,
                    });
                    save_logged(st);
                });
                0
            }
            WM_NCRBUTTONUP => {
                let snapshot = with_state(|st| {
                    (
                        st.settings.clone(),
                        matches!(st.presents, Err(StartError::NeedsPermission)),
                    )
                });
                if let Some((settings, needs)) = snapshot
                    && let Some(c) = menu(hwnd, &settings, needs)
                {
                    run_command(hwnd, c);
                }
                0
            }
            WM_DPICHANGED => {
                let r = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
                with_state(|st| place(st, false));
                0
            }
            WM_CLOSE => {
                PostQuitMessage(0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// `--stats-probe`: prints, every second for `seconds`, which processes logged present events
/// and how many, so a game's frame rate can be checked against the counter.
pub fn probe(seconds: u32) -> i32 {
    // nookery.exe is a windowed program: print to the terminal it was started from.
    // SAFETY: plain call; fails harmlessly when there is no such console.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        )
    };
    let p = match etw::Presents::start(true) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("can't start the event session: {e:?}");
            return 1;
        }
    };
    for _ in 0..seconds {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let now = etw::now_secs();
        let fg = foreground_pid();
        println!(
            "-- foreground {:?}: {:?}",
            fg,
            fg.and_then(|pid| p.rate(pid, now))
        );
        for ((pid, provider, id), n) in p.take_tally().into_iter().take(12) {
            println!("{pid:>7} {provider} {id:>4} {n:>5}/s");
        }
    }
    0
}
