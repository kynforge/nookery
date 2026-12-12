//! Repaints popup menus that a fade-in left blank.
//!
//! On some Windows 11 builds a menu that fades or slides in (the system's menu animation
//! setting) can stay plain white: its items are drawn only once each is hovered. This is the
//! case for any app's classic menus, not only Nookery's. `TPM_NOANIMATION` covers the first
//! level of a menu but not its submenus. So while a menu is open, every popup level of this
//! thread's menu is invalidated as it appears and a few times during the next half second,
//! after the animation would have ended. A menu that drew properly just draws again, unseen.

use std::cell::RefCell;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_MENUPOPUPSTART, IsWindowVisible, KillTimer, SetTimer, WINEVENT_OUTOFCONTEXT,
};

/// How often, and how many times, an opened popup is repainted after it appears.
const EVERY_MS: u32 = 60;
const TIMES: u32 = 9;

#[derive(Default)]
struct Pending {
    timer: usize,
    ticks: u32,
    popups: Vec<HWND>,
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::new(Pending::default());
}

/// While held, each popup menu this thread opens (submenus included) is repainted as it
/// appears and again over the next half second. Make it on the thread that shows the menu,
/// before `TrackPopupMenu(Ex)`, and keep it until that returns.
pub struct MenuRepaint(HWINEVENTHOOK);

impl MenuRepaint {
    pub fn new() -> MenuRepaint {
        // SAFETY: an out-of-context hook on this thread only, removed on drop; its events
        // arrive through the menu's own message loop.
        MenuRepaint(unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_MENUPOPUPSTART,
                EVENT_SYSTEM_MENUPOPUPSTART,
                std::ptr::null_mut(),
                Some(popup_started),
                GetCurrentProcessId(),
                GetCurrentThreadId(),
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
}

impl Default for MenuRepaint {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MenuRepaint {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the hook this guard made.
            unsafe { UnhookWinEvent(self.0) };
        }
        stop();
    }
}

unsafe extern "system" fn popup_started(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: this thread's own menu window; invalidating a window that has gone is no matter.
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if !p.popups.contains(&hwnd) {
            p.popups.push(hwnd);
        }
        p.ticks = 0;
        if p.timer == 0 {
            // SAFETY: a thread timer with a callback; no window involved.
            p.timer = unsafe { SetTimer(std::ptr::null_mut(), 0, EVERY_MS, Some(tick)) };
        }
    });
}

unsafe extern "system" fn tick(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    let done = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        // SAFETY: as above.
        p.popups.retain(|&h| unsafe { IsWindowVisible(h) } != 0);
        for &h in &p.popups {
            unsafe { InvalidateRect(h, std::ptr::null(), 1) };
        }
        p.ticks += 1;
        p.ticks >= TIMES || p.popups.is_empty()
    });
    if done {
        stop();
    }
}

fn stop() {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if p.timer != 0 {
            // SAFETY: the thread timer `popup_started` set.
            unsafe { KillTimer(std::ptr::null_mut(), p.timer) };
        }
        *p = Pending::default();
    });
}
