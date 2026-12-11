//! Frame pacing for the roll and peek animations, and the message loop that runs them.
//!
//! While a window animates, the loop handles every waiting message, then waits for the
//! compositor's clock (`DCompositionWaitForCompositorClock`, Windows 11) and plays one frame
//! of each animation, so frames land on the display's refresh at any rate. Idle, it blocks in
//! `GetMessageW`: no timer and no polling.
//!
//! `dcomp.dll` is loaded from System32 the first time a frame is waited for, and only its
//! clock function is used: no DirectComposition device (and so no GPU device) is ever made.
//! Windows 10 has no compositor clock; there `DwmFlush` waits for the next composition.

use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
};
use windows_sys::core::{s, w};

/// What paces animation frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameClock {
    /// `DCompositionWaitForCompositorClock` (Windows 11).
    Compositor,
    /// `DwmFlush`, where there is no compositor clock.
    DwmFlush,
    /// A 16 ms sleep, if both of those fail (or return at once).
    Sleep,
}

type WaitForClock = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;

/// The longest a frame waits for the clock (a display that's off may not tick).
const CLOCK_TIMEOUT_MS: u32 = 100;

fn compositor_clock() -> Option<WaitForClock> {
    static CLOCK: OnceLock<Option<usize>> = OnceLock::new();
    let f = *CLOCK.get_or_init(|| unsafe {
        let dcomp = LoadLibraryExW(
            w!("dcomp.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if dcomp.is_null() {
            return None;
        }
        // The module stays loaded for the life of the process.
        GetProcAddress(dcomp, s!("DCompositionWaitForCompositorClock")).map(|f| f as usize)
    });
    // SAFETY: the address is `DCompositionWaitForCompositorClock`, whose signature this is.
    f.map(|f| unsafe { std::mem::transmute::<usize, WaitForClock>(f) })
}

/// What [`wait_for_frame`] uses on this machine.
pub fn frame_clock() -> FrameClock {
    if compositor_clock().is_some() {
        FrameClock::Compositor
    } else {
        FrameClock::DwmFlush
    }
}

/// Waits for the display's next frame. A clock that answers at once (a display that's off,
/// a locked session) doesn't pace anything, so then it sleeps 16 ms instead, and an
/// animation still takes its time rather than spinning.
pub fn wait_for_frame() {
    let start = Instant::now();
    let waited = || start.elapsed() >= MIN_REAL_WAIT;
    if let Some(wait) = compositor_clock()
        && unsafe { wait(0, std::ptr::null(), CLOCK_TIMEOUT_MS) } != WAIT_FAILED
        && waited()
    {
        return;
    }
    if unsafe { DwmFlush() } >= 0 && waited() {
        return;
    }
    std::thread::sleep(FALLBACK_FRAME);
}

/// A frame wait shorter than this didn't wait for the display.
const MIN_REAL_WAIT: Duration = Duration::from_millis(1);
/// The frame when nothing paces them.
const FALLBACK_FRAME: Duration = Duration::from_millis(16);

/// The UI thread's message loop: runs until `WM_QUIT` and returns its exit code. While a
/// nook animates, frames are paced by [`wait_for_frame`]; otherwise it waits for messages
/// alone. (A modal loop, such as a move, a resize or a menu, pauses animations.)
pub fn run_message_loop() -> i32 {
    let mut msg = MSG::default();
    loop {
        if super::animating() {
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    return msg.wParam as i32;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if super::animating() {
                wait_for_frame();
                super::tick_animations();
            }
        } else {
            match unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } {
                0 => return msg.wParam as i32,
                -1 => return -1,
                _ => unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                },
            }
        }
    }
}
