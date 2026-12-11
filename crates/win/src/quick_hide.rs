//! Quick-hide's watcher, as 0.1.4's `DesktopDoubleClickWatcher`: spots a double-click on an
//! empty spot of the desktop (not on an icon, not on a window) and says so.
//!
//! A low-level mouse hook sees every mouse movement on the PC, so it is put in only while the
//! desktop has the focus: a cheap foreground-change event (`SetWinEventHook`) says when. The
//! click that gave the desktop the focus counts as the first half of a double-click.
//!
//! Everything runs on a thread of the watcher's own with its own message loop, never the UI
//! thread: an admin prompt blocks that thread, and a low-level hook on a blocked thread makes
//! the mouse lag. The hook procedure only feeds the [`DoubleClickTracker`] and posts a
//! completed double-click's point to that thread. Whether the point is an empty spot is asked
//! of Explorer (a cross-process call) on a short-lived thread of its own, so the hook is never
//! kept waiting; the answer comes back to the watcher's thread, which calls `on_double_click`.

// An `HWND` is a handle that Windows checks, not memory this code reads.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::desktop_layer;
use nookery_core::clicks::DoubleClickTracker;
use std::cell::RefCell;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VARIANT, VT_I4, VariantClear};
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromPoint, IAccessible, ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM,
};
use windows_core::Interface;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetCursorPos, GetMessageW,
    GetSystemMetrics, HC_ACTION, HHOOK, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SM_CXDOUBLECLK, SM_CYDOUBLECLK, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WM_APP, WM_LBUTTONDOWN, WM_QUIT, WM_USER, WindowFromPoint,
};

/// To the watcher's thread: a double-click completed at (`wParam`, `lParam`).
const WM_DOUBLE: u32 = WM_APP + 1;
/// To the watcher's thread: the empty-spot answer. `wParam` 1 empty, 0 not, 2 couldn't tell
/// (`lParam` the error).
const WM_SPOT: u32 = WM_APP + 2;
/// To the watcher's thread: put the mouse hook in now (tests).
const WM_ARM: u32 = WM_APP + 3;

/// How far up the accessibility tree the empty-spot test looks for the icon list.
const MAX_DEPTH: usize = 16;

/// The desktop's own foreground windows: Progman, or a `WorkerW` once a wallpaper slideshow
/// has run.
pub fn should_arm(foreground_class: &str) -> bool {
    matches!(foreground_class, "Progman" | "WorkerW")
}

/// The tracker with Windows' own rules: the double-click time, and half the double-click
/// rectangle's larger side (0.1.4's `DoubleClickTracker.FromSystem`).
fn tracker_from_system() -> DoubleClickTracker {
    let (cx, cy) = unsafe {
        (
            GetSystemMetrics(SM_CXDOUBLECLK),
            GetSystemMetrics(SM_CYDOUBLECLK),
        )
    };
    DoubleClickTracker::new(unsafe { GetDoubleClickTime() }, cx.max(cy) / 2)
}

/// Watches for double-clicks on empty desktop until stopped or dropped.
pub struct QuickHide {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    armed: Arc<AtomicBool>,
}

impl QuickHide {
    /// Starts the watcher's thread. `on_double_click` and `log` are called on that thread
    /// (`log` with a message and an error code; neither ever holds a path or a name).
    pub fn start(
        on_double_click: impl Fn() + Send + 'static,
        log: impl Fn(&str, Option<u32>) + Send + 'static,
    ) -> io::Result<QuickHide> {
        let armed = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("quick-hide".to_owned())
            .spawn({
                let armed = armed.clone();
                move || {
                    let watch = Watch {
                        on_double_click: Box::new(on_double_click),
                        log: Box::new(log),
                        armed,
                        hook: std::ptr::null_mut(),
                    };
                    run(&ready, watch)
                }
            })?;
        match started.recv() {
            Ok(Ok(thread_id)) => Ok(QuickHide {
                thread_id,
                thread: Some(thread),
                armed,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("the quick-hide thread ended at its start"))
            }
        }
    }

    /// True while the mouse hook is in (the desktop has the focus).
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }

    /// Takes the mouse hook out, stops watching for the focus, and ends the thread. Stopping
    /// again does nothing.
    pub fn stop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        // Posting fails only while the thread's queue is full; it drains quickly.
        for _ in 0..50 {
            if unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = thread.join();
    }

    /// Puts the mouse hook in now, as the desktop taking the focus does. For tests.
    #[doc(hidden)]
    pub fn arm_now(&self) {
        if self.thread.is_some() {
            unsafe { PostThreadMessageW(self.thread_id, WM_ARM, 0, 0) };
        }
    }
}

impl Drop for QuickHide {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---- the watcher's thread ----------------------------------------------------------------------

/// A log line: a message and maybe an error code.
type Log = dyn Fn(&str, Option<u32>);

/// The watcher's state, owned by its thread.
struct Watch {
    on_double_click: Box<dyn Fn()>,
    log: Box<Log>,
    armed: Arc<AtomicBool>,
    hook: HHOOK,
}

impl Watch {
    /// Puts the mouse hook in. With `seed`, the pointer is where the click that focused the
    /// desktop was: it counts as the first half of a double-click.
    fn arm(&mut self, seed: bool) {
        if !self.hook.is_null() {
            return;
        }
        self.hook = unsafe {
            SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(on_mouse),
                GetModuleHandleW(std::ptr::null()),
                0,
            )
        };
        if self.hook.is_null() {
            (self.log)(
                "Couldn't watch for desktop double-clicks.",
                io::Error::last_os_error().raw_os_error().map(|c| c as u32),
            );
            return;
        }
        self.armed.store(true, Ordering::SeqCst);
        if seed {
            let mut p = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut p) } != 0 {
                let now = unsafe { GetTickCount() };
                TRACKER.with(|t| {
                    if let Ok(mut t) = t.try_borrow_mut()
                        && let Some(t) = t.as_mut()
                    {
                        t.click(now, p.x, p.y);
                    }
                });
            }
        }
    }

    fn disarm(&mut self) {
        if self.hook.is_null() {
            return;
        }
        unsafe { UnhookWindowsHookEx(self.hook) };
        self.hook = std::ptr::null_mut();
        self.armed.store(false, Ordering::SeqCst);
    }
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    /// Apart from `WATCH`, so the hook procedure borrows nothing else.
    static TRACKER: RefCell<Option<DoubleClickTracker>> = const { RefCell::new(None) };
}

fn with_watch(f: impl FnOnce(&mut Watch)) {
    WATCH.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut()
            && let Some(w) = w.as_mut()
        {
            f(w);
        }
    });
}

fn run(ready: &mpsc::Sender<io::Result<u32>>, watch: Watch) {
    let me = unsafe { GetCurrentThreadId() };
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // Makes the thread's message queue, so `stop` can always post to it.
    unsafe {
        PeekMessageW(
            &mut msg,
            std::ptr::null_mut(),
            WM_USER,
            WM_USER,
            PM_NOREMOVE,
        )
    };
    let foreground: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if foreground.is_null() {
        let _ = ready.send(Err(io::Error::last_os_error()));
        return;
    }
    TRACKER.with(|t| *t.borrow_mut() = Some(tracker_from_system()));
    WATCH.with(|w| *w.borrow_mut() = Some(watch));
    let _ = ready.send(Ok(me));
    if desktop_layer::desktop_has_focus() {
        with_watch(|w| w.arm(false));
    }

    // Spot checks still running when the watcher stops answer no one.
    let alive = Arc::new(AtomicBool::new(true));
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        match msg.message {
            WM_DOUBLE => {
                let pt = POINT {
                    x: msg.wParam as u32 as i32,
                    y: msg.lParam as i32,
                };
                if let Err(e) = check_spot(me, alive.clone(), pt) {
                    with_watch(|w| {
                        (w.log)(
                            "Couldn't check a double-click on the desktop.",
                            e.raw_os_error().map(|c| c as u32),
                        )
                    });
                }
            }
            WM_SPOT => with_watch(|w| match msg.wParam {
                1 => (w.on_double_click)(),
                2 => (w.log)(
                    "Couldn't tell what was under the pointer.",
                    Some(msg.lParam as u32),
                ),
                _ => {}
            }),
            WM_ARM => with_watch(|w| w.arm(false)),
            _ => unsafe {
                DispatchMessageW(&msg);
            },
        }
    }

    alive.store(false, Ordering::SeqCst);
    with_watch(Watch::disarm);
    unsafe { UnhookWinEvent(foreground) };
    // The callbacks go with the thread.
    drop(WATCH.with(|w| w.borrow_mut().take()));
    TRACKER.with(|t| t.borrow_mut().take());
}

/// The foreground changed: the desktop arms the mouse hook, anything else disarms it.
unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let desktop = !hwnd.is_null() && should_arm(&desktop_layer::class_of(hwnd));
    with_watch(|w| {
        if desktop {
            w.arm(true);
        } else {
            w.disarm();
        }
    });
}

/// The low-level mouse hook: feeds the tracker and posts a completed double-click. Nothing
/// else, so the mouse never waits on it.
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam == WM_LBUTTONDOWN as WPARAM {
        // SAFETY: for HC_ACTION, `lparam` points at the event's MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let double = TRACKER.with(|t| {
            t.try_borrow_mut().is_ok_and(|mut t| {
                t.as_mut()
                    .is_some_and(|t| t.click(info.time, info.pt.x, info.pt.y))
            })
        });
        if double {
            unsafe {
                PostThreadMessageW(
                    GetCurrentThreadId(),
                    WM_DOUBLE,
                    info.pt.x as u32 as WPARAM,
                    info.pt.y as LPARAM,
                )
            };
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Asks whether `pt` is an empty spot on a thread of its own, which posts the answer to the
/// watcher's thread (`watcher`) unless it has stopped meanwhile.
fn check_spot(watcher: u32, alive: Arc<AtomicBool>, pt: POINT) -> io::Result<()> {
    std::thread::Builder::new()
        .name("quick-hide spot".to_owned())
        .spawn(move || {
            let (answer, error) = match empty_spot(pt) {
                Ok(true) => (1, 0),
                Ok(false) => (0, 0),
                Err(code) => (2, code),
            };
            if alive.load(Ordering::SeqCst) {
                unsafe { PostThreadMessageW(watcher, WM_SPOT, answer, error as LPARAM) };
            }
        })
        .map(drop)
}

// ---- the empty-spot test -----------------------------------------------------------------------

/// True when `pt` is on the desktop's background rather than an icon, a window or a nook.
/// False when it can't tell, as 0.1.4.
pub fn is_empty_spot(pt: POINT) -> bool {
    empty_spot(pt).unwrap_or(false)
}

/// The desktop (its icon list, or, while quick-hide has hidden that, the windows behind it)
/// must be under the point; then accessibility (MSAA) says what is: an item of the icon list
/// means not empty, the list itself or anything behind it means empty. Errors are HRESULTs.
fn empty_spot(pt: POINT) -> Result<bool, u32> {
    if !desktop_layer::is_desktop_surface(unsafe { WindowFromPoint(pt) }) {
        return Ok(false);
    }
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let result = accessible_empty_spot(windows::Win32::Foundation::POINT { x: pt.x, y: pt.y });
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    result
}

fn accessible_empty_spot(pt: windows::Win32::Foundation::POINT) -> Result<bool, u32> {
    let code = |e: windows_core::Error| e.code().0 as u32;
    let mut acc: Option<IAccessible> = None;
    let mut child = Var::default();
    unsafe { AccessibleObjectFromPoint(pt, &mut acc, &mut child.0) }.map_err(code)?;
    let Some(mut acc) = acc else {
        return Err(0x8000_4005); // E_FAIL
    };
    let mut id = child.as_i4().unwrap_or(0);
    for _ in 0..MAX_DEPTH {
        let role = Var(unsafe { acc.get_accRole(&Var::i4(id).0) }.map_err(code)?);
        match role.as_i4().map(|r| r as u32) {
            Some(ROLE_SYSTEM_LISTITEM) => return Ok(false),
            Some(ROLE_SYSTEM_LIST) => return Ok(true),
            _ => {}
        }
        if id != 0 {
            // A simple element: next, the object that holds it.
            id = 0;
            continue;
        }
        match unsafe { acc.accParent() }.and_then(|p| p.cast::<IAccessible>()) {
            Ok(parent) => acc = parent,
            Err(_) => break, // the top: no icon list above the point
        }
    }
    Ok(true)
}

/// A `VARIANT` that is cleared when dropped.
#[derive(Default)]
struct Var(VARIANT);

impl Var {
    fn i4(value: i32) -> Var {
        let mut v = Var::default();
        // SAFETY: a zeroed VARIANT made into a VT_I4 one.
        unsafe {
            let inner = &mut *v.0.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = value;
        }
        v
    }

    fn as_i4(&self) -> Option<i32> {
        // SAFETY: `vt` says which member is set.
        unsafe {
            let inner = &self.0.Anonymous.Anonymous;
            (inner.vt == VT_I4).then_some(inner.Anonymous.lVal)
        }
    }
}

impl Drop for Var {
    fn drop(&mut self) {
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}
