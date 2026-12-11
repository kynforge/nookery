//! Telling a double-click on the desktop from two clicks (0.1.4's `DoubleClickTracker`).

/// Decides whether a click completes a double-click, using Windows' own timing and distance
/// rules. The win crate builds one from `GetDoubleClickTime` and half of
/// `SM_CXDOUBLECLK`/`SM_CYDOUBLECLK`.
#[derive(Debug, Clone)]
pub struct DoubleClickTracker {
    max_gap_ms: u32,
    max_distance: i32,
    time: u32,
    x: i32,
    y: i32,
    armed: bool,
}

impl DoubleClickTracker {
    pub fn new(max_gap_ms: u32, max_distance: i32) -> Self {
        DoubleClickTracker {
            max_gap_ms,
            max_distance,
            time: 0,
            x: 0,
            y: 0,
            armed: false,
        }
    }

    /// A click at `time_ms` (a tick count, as a mouse hook reports it) and (`x`, `y`). True
    /// when it completes a double-click; the next click then starts again. The tick count
    /// wraps every 49.7 days, so the gap is taken with wrapping arithmetic.
    pub fn click(&mut self, time_ms: u32, x: i32, y: i32) -> bool {
        if self.armed
            && time_ms.wrapping_sub(self.time) <= self.max_gap_ms
            && x.abs_diff(self.x) <= self.max_distance.max(0).unsigned_abs()
            && y.abs_diff(self.y) <= self.max_distance.max(0).unsigned_abs()
        {
            self.armed = false;
            return true;
        }
        (self.armed, self.time, self.x, self.y) = (true, time_ms, x, y);
        false
    }
}
