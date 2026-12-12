//! Telling clicks apart: a double-click on the desktop from two clicks (0.1.4's
//! `DoubleClickTracker`), and a click on a nook's title from a drag of it ([`TitlePress`]).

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

/// A press of the left button on a nook's title: a click rolls the nook up or opens it, as
/// the chevron does, and a drag moves it. It is a drag once the pointer gets as far as the
/// system's drag distance (`SM_CXDRAG`/`SM_CYDRAG`, the same test as dragging items out) from
/// where it went down; the window then starts the system's move. Only a release that never
/// got that far toggles, on the button-up.
///
/// The second press of a double-click never toggles: its first click already did, so a
/// double-click still rolls the nook once, as it did before a single click could. It can
/// still drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitlePress {
    x: i32,
    y: i32,
    drag: (i32, i32),
    second: bool,
    dragging: bool,
}

impl TitlePress {
    /// A press at (`x`, `y`) in pixels, with the system's drag distance `drag` (at least 1 is
    /// used, so a still press is always a click). `second` is the second press of a
    /// double-click.
    pub fn new(x: i32, y: i32, drag: (i32, i32), second: bool) -> Self {
        TitlePress {
            x,
            y,
            drag: (drag.0.max(1), drag.1.max(1)),
            second,
            dragging: false,
        }
    }

    fn far(&self, x: i32, y: i32) -> bool {
        x.abs_diff(self.x) >= self.drag.0.unsigned_abs()
            || y.abs_diff(self.y) >= self.drag.1.unsigned_abs()
    }

    /// The pointer moved to (`x`, `y`) with the button down. True once, when it first gets
    /// as far as the drag distance: start moving the nook.
    pub fn moved(&mut self, x: i32, y: i32) -> bool {
        if self.dragging || !self.far(x, y) {
            return false;
        }
        self.dragging = true;
        true
    }

    /// The button came up at (`x`, `y`): true when that's a click that toggles the roll.
    pub fn released(self, x: i32, y: i32) -> bool {
        !self.second && !self.dragging && !self.far(x, y)
    }
}
