//! Quick-hide's watcher (0.1.4's `DesktopDoubleClickWatcher`). The low-level mouse hook these
//! tests put in is in for a moment only, and always comes out: the watcher is stopped (and
//! its thread ended) before each test returns.

use nookery_win::quick_hide::{QuickHide, is_empty_spot, should_arm};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;

#[test]
fn should_arm_for_the_desktops_own_windows_only() {
    assert!(should_arm("Progman"));
    assert!(should_arm("WorkerW"));
    assert!(!should_arm("Notepad"));
    assert!(!should_arm("Shell_TrayWnd"));
    assert!(!should_arm("Nookery.Nook"));
    assert!(!should_arm(""));
}

#[test]
fn stopping_the_watcher_removes_its_hook_and_ends_its_thread() {
    // Held by both callbacks, which only the watcher's thread owns: once that thread has
    // ended, they are dropped.
    let alive = Arc::new(());
    let (a, b) = (alive.clone(), alive.clone());
    let mut watcher = QuickHide::start(
        move || {
            let _ = &a;
        },
        move |_, _| {
            let _ = &b;
        },
    )
    .expect("start the watcher");

    // As the desktop taking the focus does; for a moment only.
    watcher.arm_now();
    let until = Instant::now() + Duration::from_secs(2);
    while !watcher.armed() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let was_armed = watcher.armed();
    watcher.stop();

    assert!(was_armed, "the mouse hook went in");
    assert!(!watcher.armed(), "the mouse hook came out");
    assert_eq!(Arc::strong_count(&alive), 1, "the thread has ended");
    drop(watcher); // stopping twice is harmless
}

#[test]
fn dropping_the_watcher_ends_its_thread() {
    let alive = Arc::new(());
    let (a, b) = (alive.clone(), alive.clone());
    let watcher = QuickHide::start(
        move || {
            let _ = &a;
        },
        move |_, _| {
            let _ = &b;
        },
    )
    .expect("start the watcher");

    drop(watcher);

    assert_eq!(Arc::strong_count(&alive), 1, "the thread has ended");
}

#[test]
fn is_empty_spot_off_every_monitor_is_false() {
    assert!(!is_empty_spot(POINT {
        x: -1_000_000,
        y: -1_000_000
    }));
}
