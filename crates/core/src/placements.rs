//! Where a nook sits: recording it against a monitor, restoring it after monitors change,
//! finding a free spot for a new one, and keeping it inside the work area (0.1.4's
//! `Placements.cs`).

use crate::items::ItemMetrics;
use crate::model::{Display, Placement, Rect};

pub const MIN_WIDTH: f64 = 180.0;
/// An open nook always shows its title and at least one row of the smallest icons
/// (34 + 2 x 8 + 74; see `ItemMetrics`). A rolled-up nook is just its title bar and keeps
/// this open height for when it opens again.
pub const MIN_HEIGHT: f64 = ItemMetrics::TITLE_HEIGHT + ItemMetrics::PADDING * 2.0 + 74.0;

/// Records where a nook is, against the monitor that holds most of it. With no monitors
/// reported, the rectangle stands in for its own display.
pub fn capture(rect: Rect, displays: &[Display]) -> Placement {
    let mut best: Option<(&Display, f64)> = None;
    for d in displays {
        let area = d.bounds.overlap_area(&rect);
        let better = match best {
            None => true,
            Some((b, a)) => area > a || (area == a && d.is_primary && !b.is_primary),
        };
        if better {
            best = Some((d, area));
        }
    }
    match best {
        Some((d, _)) => Placement {
            display_id: d.id.clone(),
            display_bounds: d.bounds,
            rect,
        },
        None => Placement {
            display_id: String::new(),
            display_bounds: rect,
            rect,
        },
    }
}

/// Where a saved nook goes now: on the same monitor at the same relative position (scaled
/// if its resolution changed), or on the primary monitor if its own has gone. Always inside
/// the work area. With no monitors reported, the saved rectangle is kept.
pub fn restore(p: &Placement, displays: &[Display]) -> Rect {
    let Some(display) = displays
        .iter()
        .find(|d| d.id == p.display_id)
        .or_else(|| displays.iter().find(|d| d.is_primary))
        .or_else(|| displays.first())
    else {
        return p.rect;
    };
    let old = p.display_bounds;
    let sx = if old.width > 0.0 {
        display.bounds.width / old.width
    } else {
        1.0
    };
    let sy = if old.height > 0.0 {
        display.bounds.height / old.height
    } else {
        1.0
    };
    let moved = Rect {
        x: display.bounds.x + (p.rect.x - old.x) * sx,
        y: display.bounds.y + (p.rect.y - old.y) * sy,
        ..p.rect
    };
    clamp_into(moved, display.work_area)
}

/// The first spot (scanning from the top-left, column by column) where a box this size
/// touches nothing.
pub fn find_free(width: f64, height: f64, placed: &[Rect], area: Rect, spacing: f64) -> Rect {
    let mut x = area.x + spacing;
    while x + width <= area.right() - spacing {
        let mut y = area.y + spacing;
        while y + height <= area.bottom() - spacing {
            let b = Rect {
                x,
                y,
                width,
                height,
            };
            let padded = Rect {
                x: x - spacing / 2.0,
                y: y - spacing / 2.0,
                width: width + spacing,
                height: height + spacing,
            };
            if !placed.iter().any(|o| o.intersects(&padded)) {
                return b;
            }
            y += 24.0;
        }
        x += 24.0;
    }
    clamp_into(
        Rect {
            x: area.x + (area.width - width) / 2.0,
            y: area.y + (area.height - height) / 2.0,
            width,
            height,
        },
        area,
    )
}

/// Shrinks a box to fit the area (never below the minimum size), then slides it inside.
pub fn clamp_into(b: Rect, area: Rect) -> Rect {
    let w = b.width.clamp(MIN_WIDTH, MIN_WIDTH.max(area.width));
    let h = b.height.clamp(MIN_HEIGHT, MIN_HEIGHT.max(area.height));
    let x = b.x.clamp(area.x, area.x.max(area.right() - w));
    let y = b.y.clamp(area.y, area.y.max(area.bottom() - h));
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}
