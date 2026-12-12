use nookery_core::clicks::DoubleClickTracker;

// DoubleClickTests

fn tracker() -> DoubleClickTracker {
    DoubleClickTracker::new(500, 4)
}

#[test]
fn two_quick_clicks_in_one_spot_are_a_double_click_and_a_third_starts_again() {
    let mut t = tracker();
    assert!(!t.click(1000, 100, 100));
    assert!(t.click(1300, 102, 101));
    assert!(!t.click(1500, 102, 101));
}

#[test]
fn slow_or_distant_clicks_are_not() {
    let mut t = tracker();
    t.click(1000, 100, 100);
    assert!(!t.click(1600, 100, 100)); // too slow
    assert!(!t.click(1700, 140, 100)); // too far
}

#[test]
fn a_double_click_across_the_tick_count_wrapping_still_counts() {
    let mut t = tracker();
    assert!(!t.click(u32::MAX - 100, 100, 100));
    assert!(t.click(199, 100, 100)); // 300 ms later, past the wrap
    assert!(!t.click(u32::MAX - 10, 0, 0));
    assert!(!t.click(600, 0, 0)); // 611 ms later: too slow
}

// TitlePressTests

use nookery_core::clicks::TitlePress;

const DRAG: (i32, i32) = (4, 4);

#[test]
fn a_press_and_release_in_place_on_the_title_toggles() {
    let p = TitlePress::new(100, 10, DRAG, false);
    assert!(p.released(100, 10));
}

#[test]
fn small_moves_inside_the_drag_distance_are_still_a_click() {
    let mut p = TitlePress::new(100, 10, DRAG, false);
    assert!(!p.moved(103, 7));
    assert!(!p.moved(97, 13));
    assert!(p.released(102, 12));
}

#[test]
fn moving_past_the_drag_distance_starts_one_move_and_the_release_does_not_toggle() {
    let mut p = TitlePress::new(100, 10, DRAG, false);
    assert!(p.moved(104, 10), "a move starts at the drag distance");
    assert!(!p.moved(120, 10), "only once");
    // Even back where it started, a drag is not a click.
    assert!(!p.moved(100, 10));
    assert!(!p.released(100, 10));
}

#[test]
fn the_drag_distance_is_per_axis() {
    let mut p = TitlePress::new(100, 10, (4, 8), false);
    assert!(!p.moved(100, 17));
    assert!(p.moved(100, 18));
    let mut p = TitlePress::new(100, 10, (4, 8), false);
    assert!(p.moved(96, 10));
}

#[test]
fn a_release_past_the_drag_distance_without_a_move_is_not_a_click() {
    let p = TitlePress::new(100, 10, DRAG, false);
    assert!(!p.released(140, 10));
}

#[test]
fn the_second_press_of_a_double_click_never_toggles_but_can_still_drag() {
    // The first click toggled already: a double-click rolls the nook once, as it always did.
    let p = TitlePress::new(100, 10, DRAG, true);
    assert!(!p.released(100, 10));
    let mut p = TitlePress::new(100, 10, DRAG, true);
    assert!(p.moved(110, 10));
}

#[test]
fn a_zero_or_negative_drag_distance_still_lets_a_still_press_click() {
    let mut p = TitlePress::new(100, 10, (0, -3), false);
    assert!(!p.moved(100, 10));
    assert!(p.released(100, 10));
}
