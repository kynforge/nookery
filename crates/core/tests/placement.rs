mod common;

use common::{at, at_on, primary, second};
use nookery_core::items::ItemMetrics;
use nookery_core::model::{Display, IconSize, Placement, Rect};
use nookery_core::placements::{MIN_HEIGHT, MIN_WIDTH, capture, clamp_into, find_free, restore};
use nookery_core::snapping::{DISTANCE, Edges, GAP, MARGIN, follow, resize, snap_move};

fn r(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

const AREA: Rect = Rect {
    x: 0.0,
    y: 0.0,
    width: 1920.0,
    height: 1040.0,
};

fn moved(b: Rect, others: &[Rect]) -> Rect {
    snap_move(b, others, AREA, DISTANCE)
}

// ---- PlacementTests ----

#[test]
fn a_nook_returns_to_the_same_spot_on_the_same_monitor() {
    let displays = [primary(), second()];
    let saved = capture(r(2000.0, 100.0, 300.0, 200.0), &displays);

    assert_eq!(saved.display_id, "DISPLAY2");
    assert_eq!(restore(&saved, &displays), r(2000.0, 100.0, 300.0, 200.0));
}

#[test]
fn a_resolution_change_scales_the_position_but_keeps_the_size() {
    let saved = at(960.0, 500.0); // centre-ish of a 1920x1080 screen
    let bigger = Display {
        bounds: r(0.0, 0.0, 3840.0, 2160.0),
        work_area: r(0.0, 0.0, 3840.0, 2120.0),
        ..primary()
    };

    assert_eq!(restore(&saved, &[bigger]), r(1920.0, 1000.0, 300.0, 200.0));
}

#[test]
fn a_nook_from_a_missing_monitor_lands_on_the_primary_one_inside_its_work_area() {
    let saved = at_on(1200.0, 900.0, 300.0, 200.0, &second());

    let restored = restore(&saved, &[primary()]);

    assert!(restored.x >= 0.0 && restored.right() <= 1920.0);
    assert!(restored.y >= 0.0 && restored.bottom() <= 1040.0);
}

#[test]
fn clamping_shrinks_a_nook_that_is_too_big_but_not_below_the_minimum() {
    let clamped = clamp_into(r(-50.0, -50.0, 5000.0, 10.0), primary().work_area);

    assert_eq!(clamped, r(0.0, 0.0, 1920.0, MIN_HEIGHT));
}

#[test]
fn a_nook_saved_with_only_its_title_height_opens_tall_enough_to_show_a_row_of_icons() {
    // Earlier builds could save a rolled-up nook's open height as 34 (the title alone), so
    // opening it showed nothing.
    let saved = Placement {
        display_id: "D1".into(),
        display_bounds: primary().bounds,
        rect: r(100.0, 100.0, 180.0, 34.0),
    };

    let restored = restore(&saved, &[primary()]);

    assert_eq!(
        restored.height,
        ItemMetrics::TITLE_HEIGHT
            + ItemMetrics::PADDING * 2.0
            + ItemMetrics::for_size(IconSize::Small).cell_height
    );
}

#[test]
fn capture_picks_the_monitor_holding_most_of_the_nook() {
    let saved = capture(r(1800.0, 10.0, 300.0, 200.0), &[primary(), second()]);

    assert_eq!(saved.display_id, "DISPLAY2"); // 180 px on the second monitor vs 120 on the first
}

// ---- SnappingTests ----

#[test]
fn edges_near_the_screen_snap_to_its_margin() {
    let m = moved(r(13.0, 400.0, 300.0, 200.0), &[]);

    assert_eq!(m.x, MARGIN);
    assert_eq!(m.y, 400.0);
}

#[test]
fn a_nook_dragged_beside_another_snaps_alongside_it_with_a_gap() {
    let other = r(100.0, 100.0, 300.0, 200.0);

    let m = moved(r(415.0, 104.0, 200.0, 150.0), &[other]);

    assert_eq!(m.x, other.right() + GAP);
    assert_eq!(m.y, other.y); // tops line up too
}

#[test]
fn far_away_nothing_snaps() {
    let b = r(600.0, 500.0, 200.0, 150.0);

    assert_eq!(moved(b, &[r(100.0, 100.0, 300.0, 200.0)]), b);
}

#[test]
fn a_snapped_nook_can_be_dragged_away_a_pixel_at_a_time() {
    // The bug report: Apps lined up with Folders' left edge, dragged left with a 1000 Hz
    // mouse (about a pixel per step).
    let folders = r(204.0, 474.0, 300.0, 34.0);
    let apps = r(204.0, 222.0, 300.0, 244.0);
    let mut at = apps;

    for step in 1..=60 {
        at = follow(apps, -(step as f64), 0.0, Edges::NONE, &[folders], AREA);
    }

    assert_eq!(at, Rect { x: 144.0, ..apps }); // followed the pointer all the way, same size
}

#[test]
fn a_drag_still_snaps_while_it_is_within_reach() {
    let folders = r(204.0, 474.0, 300.0, 34.0);
    let apps = r(204.0, 222.0, 300.0, 244.0);

    assert_eq!(
        follow(apps, -6.0, 3.0, Edges::NONE, &[folders], AREA).x,
        204.0
    );
}

#[test]
fn resizing_follows_the_pointer_from_where_the_edge_started() {
    let nook = r(100.0, 100.0, 300.0, 200.0); // its right edge starts at 400, lined up with nothing
    let other = r(700.0, 100.0, 300.0, 200.0);
    let mut at = nook;

    for step in 1..=150 {
        at = follow(nook, step as f64, 1.0, Edges::RIGHT, &[other], AREA);
    }

    assert_eq!(at, r(100.0, 100.0, 450.0, 200.0)); // only the dragged edge moved, and it went all the way
}

#[test]
fn dragging_the_left_edge_past_the_minimum_keeps_the_right_edge_where_it_was() {
    let nook = r(100.0, 100.0, 300.0, 200.0);

    let at = follow(nook, 250.0, 0.0, Edges::LEFT, &[], AREA);

    assert_eq!(at, r(400.0 - MIN_WIDTH, 100.0, MIN_WIDTH, 200.0));
}

#[test]
fn resizing_snaps_only_the_dragged_edge() {
    let other = r(500.0, 100.0, 300.0, 200.0);

    let resized = resize(
        r(100.0, 100.0, 386.0, 207.0),
        Edges::RIGHT | Edges::BOTTOM,
        &[other],
        AREA,
        DISTANCE,
    );

    assert_eq!(resized, r(100.0, 100.0, other.x - GAP - 100.0, 200.0));
}

// ---- FreeSpotTests ----

#[test]
fn a_new_nook_goes_in_the_first_free_spot_from_the_top_left() {
    let busy = r(16.0, 16.0, 400.0, 300.0);

    let spot = find_free(300.0, 200.0, &[busy], AREA, 16.0);

    assert!(!spot.intersects(&busy));
    assert_eq!((spot.width, spot.height), (300.0, 200.0));
    assert!(spot.x < 900.0 && spot.y < 400.0, "{spot:?}"); // near the top-left, not flung far away
}

#[test]
fn a_full_screen_still_gets_a_spot_inside_the_work_area() {
    let spot = find_free(300.0, 200.0, &[AREA], AREA, 16.0);

    assert!(spot.x >= 0.0 && spot.right() <= 1920.0 && spot.y >= 0.0 && spot.bottom() <= 1040.0);
}

// ---- Review focus ----

#[test]
fn with_no_monitors_reported_a_nook_keeps_its_saved_rectangle() {
    let p = at_on(100.0, 100.0, 300.0, 200.0, &primary());
    assert_eq!(restore(&p, &[]), p.rect);
    let c = capture(p.rect, &[]);
    assert_eq!(c.rect, p.rect);
    assert_eq!(c.display_id, "");
    assert_eq!(c.display_bounds, p.rect);
}
