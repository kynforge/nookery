//! Sandbox measurement builds only (`--features measure`, never shipped): counts `WM_TIMER`
//! messages and records animation frame times, for the windows plan's Task 8 checks.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TIMERS: AtomicU64 = AtomicU64::new(0);

struct Frames {
    last: Option<Instant>,
    /// Time between frames of one animation, in ms.
    intervals: Vec<f64>,
    /// Time to draw and push one frame of one window, in ms.
    paints: Vec<f64>,
}

static FRAMES: Mutex<Frames> = Mutex::new(Frames {
    last: None,
    intervals: Vec::new(),
    paints: Vec::new(),
});

/// A `WM_TIMER` arrived (any window of the app's).
pub fn timer_fired() {
    TIMERS.fetch_add(1, Ordering::Relaxed);
}

/// `WM_TIMER` messages since the start.
pub fn timers() -> u64 {
    TIMERS.load(Ordering::Relaxed)
}

/// An animation frame starts at `now`.
pub fn frame_ticked(now: Instant) {
    let mut f = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last) = f.last {
        let ms = now.saturating_duration_since(last).as_secs_f64() * 1000.0;
        f.intervals.push(ms);
    }
    f.last = Some(now);
}

/// The frame that started at `now` is done; `over` when no animation remains.
pub fn frame_done(_now: Instant, over: bool) {
    if over {
        FRAMES.lock().unwrap_or_else(|e| e.into_inner()).last = None;
    }
}

/// One window's frame took `took` to draw and push.
pub fn painted(took: Duration) {
    let mut f = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    f.paints.push(took.as_secs_f64() * 1000.0);
}

/// The frame intervals and paint times recorded so far (ms), and forgets them.
pub fn take_frames() -> (Vec<f64>, Vec<f64>) {
    let mut f = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    f.last = None;
    (
        std::mem::take(&mut f.intervals),
        std::mem::take(&mut f.paints),
    )
}

/// Appends `<microseconds since 1970> <event>` to `measure-<pid>.log` in the folder named by
/// `NOOKERY_MEASURE_LOG`, if set. The main process and the shell helper share the clock, so
/// times compare across them. Events name no path or file.
pub fn stamp(event: &str) {
    use std::io::Write;
    let Some(folder) = std::env::var_os("NOOKERY_MEASURE_LOG") else {
        return;
    };
    let us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    let path = std::path::Path::new(&folder).join(format!("measure-{}.log", std::process::id()));
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{us} {event}");
    }
}

/// The shell helper's menu timer: with `NOOKERY_MEASURE_MENU_CLOSE_MS`, a menu shown is
/// closed that long after it showed, so a measuring run needs no input.
pub const MENU_CLOSE_TIMER: usize = 0x4E11;

/// `NOOKERY_MEASURE_MENU_CLOSE_MS`, when set.
pub fn menu_close_ms() -> Option<u32> {
    std::env::var("NOOKERY_MEASURE_MENU_CLOSE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
}

/// While held, a popup menu this process shows stamps `<event>` when it appears and, with
/// `NOOKERY_MEASURE_MENU_CLOSE_MS`, is closed that long after. For menus shown with
/// `TPM_NONOTIFY`, which send no `WM_INITMENUPOPUP`.
pub struct MenuWatch(windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK);

impl MenuWatch {
    pub fn new() -> MenuWatch {
        use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EVENT_SYSTEM_MENUPOPUPSTART, WINEVENT_OUTOFCONTEXT,
        };
        unsafe extern "system" fn on_event(
            _hook: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
            _event: u32,
            _hwnd: windows_sys::Win32::Foundation::HWND,
            _object: i32,
            _child: i32,
            _thread: u32,
            _time: u32,
        ) {
            stamp("own menu shown");
            if let Some(ms) = menu_close_ms() {
                unsafe extern "system" fn end(
                    _hwnd: windows_sys::Win32::Foundation::HWND,
                    _msg: u32,
                    id: usize,
                    _time: u32,
                ) {
                    // SAFETY: this thread's own timer; ending a menu that has gone is no matter.
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(
                            std::ptr::null_mut(),
                            id,
                        );
                        windows_sys::Win32::UI::WindowsAndMessaging::EndMenu();
                    }
                }
                // SAFETY: a thread timer with a callback; no window involved.
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(
                        std::ptr::null_mut(),
                        0,
                        ms,
                        Some(end),
                    )
                };
            }
        }
        // SAFETY: an out-of-context hook on this process, removed on drop.
        MenuWatch(unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_MENUPOPUPSTART,
                EVENT_SYSTEM_MENUPOPUPSTART,
                std::ptr::null_mut(),
                Some(on_event),
                std::process::id(),
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
}

impl Default for MenuWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MenuWatch {
    fn drop(&mut self) {
        // SAFETY: the hook this guard made.
        unsafe { windows_sys::Win32::UI::Accessibility::UnhookWinEvent(self.0) };
    }
}
