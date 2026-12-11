//! Snaps nooks to the screen's margin and alongside each other while they are moved or
//! resized (0.1.4's `Snapping`, from `Placements.cs`).

use crate::model::Rect;
use crate::placements::{MIN_HEIGHT, MIN_WIDTH};
use std::ops::BitOr;

/// Which edges of a nook are being dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Edges(u8);

impl Edges {
    pub const NONE: Edges = Edges(0);
    pub const LEFT: Edges = Edges(1);
    pub const TOP: Edges = Edges(2);
    pub const RIGHT: Edges = Edges(4);
    pub const BOTTOM: Edges = Edges(8);

    /// True when every edge in `other` is in this set.
    pub fn contains(self, other: Edges) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Edges {
    type Output = Edges;

    fn bitor(self, rhs: Edges) -> Edges {
        Edges(self.0 | rhs.0)
    }
}

pub const DISTANCE: f64 = 10.0;
pub const MARGIN: f64 = 8.0;
pub const GAP: f64 = 8.0;

/// Where a nook being moved (`sizing` = none) or resized by those edges belongs: where it
/// started plus how far the pointer has gone, then snapped. Windows applies each mouse step
/// to wherever the window was left by the last one, so snapping that would pull a snapped
/// nook straight back every step, and with a fast mouse (a pixel per step) it could never
/// leave. Working from the start of the drag lets it go as soon as it is out of reach.
pub fn follow(start: Rect, dx: f64, dy: f64, sizing: Edges, others: &[Rect], area: Rect) -> Rect {
    if sizing == Edges::NONE {
        return snap_move(
            Rect {
                x: start.x + dx,
                y: start.y + dy,
                ..start
            },
            others,
            area,
            DISTANCE,
        );
    }

    let (mut left, mut top, mut right, mut bottom) =
        (start.x, start.y, start.right(), start.bottom());
    // A dragged edge stops at the minimum size; the opposite edge stays where it was.
    if sizing.contains(Edges::LEFT) {
        left = (left + dx).min(right - MIN_WIDTH);
    }
    if sizing.contains(Edges::RIGHT) {
        right = (right + dx).max(left + MIN_WIDTH);
    }
    if sizing.contains(Edges::TOP) {
        top = (top + dy).min(bottom - MIN_HEIGHT);
    }
    if sizing.contains(Edges::BOTTOM) {
        bottom = (bottom + dy).max(top + MIN_HEIGHT);
    }
    resize(
        Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        },
        sizing,
        others,
        area,
        DISTANCE,
    )
}

pub fn snap_move(moving: Rect, others: &[Rect], area: Rect, distance: f64) -> Rect {
    let dx = best(
        &[
            deltas(left_targets(others, area), moving.x),
            deltas(right_targets(others, area), moving.right()),
        ],
        distance,
    );
    let dy = best(
        &[
            deltas(top_targets(others, area), moving.y),
            deltas(bottom_targets(others, area), moving.bottom()),
        ],
        distance,
    );
    Rect {
        x: moving.x + dx,
        y: moving.y + dy,
        ..moving
    }
}

pub fn resize(b: Rect, edges: Edges, others: &[Rect], area: Rect, distance: f64) -> Rect {
    let (mut left, mut top, mut right, mut bottom) = (b.x, b.y, b.right(), b.bottom());
    if edges.contains(Edges::LEFT) {
        left += best(&[deltas(left_targets(others, area), left)], distance);
    }
    if edges.contains(Edges::RIGHT) {
        right += best(&[deltas(right_targets(others, area), right)], distance);
    }
    if edges.contains(Edges::TOP) {
        top += best(&[deltas(top_targets(others, area), top)], distance);
    }
    if edges.contains(Edges::BOTTOM) {
        bottom += best(&[deltas(bottom_targets(others, area), bottom)], distance);
    }
    Rect {
        x: left,
        y: top,
        width: MIN_WIDTH.max(right - left),
        height: MIN_HEIGHT.max(bottom - top),
    }
}

// Where each edge may land: the screen margin, flush with another nook's same edge, or
// beside it with a gap.
fn left_targets(o: &[Rect], a: Rect) -> Vec<f64> {
    [a.x + MARGIN]
        .into_iter()
        .chain(o.iter().map(|b| b.x))
        .chain(o.iter().map(|b| b.right() + GAP))
        .collect()
}

fn right_targets(o: &[Rect], a: Rect) -> Vec<f64> {
    [a.right() - MARGIN]
        .into_iter()
        .chain(o.iter().map(|b| b.right()))
        .chain(o.iter().map(|b| b.x - GAP))
        .collect()
}

fn top_targets(o: &[Rect], a: Rect) -> Vec<f64> {
    [a.y + MARGIN]
        .into_iter()
        .chain(o.iter().map(|b| b.y))
        .chain(o.iter().map(|b| b.bottom() + GAP))
        .collect()
}

fn bottom_targets(o: &[Rect], a: Rect) -> Vec<f64> {
    [a.bottom() - MARGIN]
        .into_iter()
        .chain(o.iter().map(|b| b.bottom()))
        .chain(o.iter().map(|b| b.y - GAP))
        .collect()
}

fn deltas(targets: Vec<f64>, edge: f64) -> Vec<f64> {
    targets.into_iter().map(|t| t - edge).collect()
}

/// The smallest shift within reach (the first, on a tie), or none.
fn best(deltas: &[Vec<f64>], distance: f64) -> f64 {
    let mut best = 0.0;
    let mut best_abs = f64::MAX;
    for d in deltas.iter().flatten() {
        let abs = d.abs();
        if abs <= distance && abs < best_abs {
            best = *d;
            best_abs = abs;
        }
    }
    best
}
