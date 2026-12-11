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
