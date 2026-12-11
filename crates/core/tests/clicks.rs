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
