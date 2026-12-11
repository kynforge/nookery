//! Monitors and layout units. Read-only: nothing here changes the display setup.

use nookery_core::model::Rect;
use nookery_win::displays;

#[test]
fn monitors_are_reported_with_one_primary() {
    let displays = displays::current(1.0);

    assert!(!displays.is_empty());
    assert_eq!(displays.iter().filter(|d| d.is_primary).count(), 1);
    assert!(
        displays
            .iter()
            .all(|d| d.work_area.width > 0.0 && d.work_area.width <= d.bounds.width)
    );
}

#[test]
fn monitors_are_scaled_into_layout_units() {
    let at_one = displays::current(1.0);
    let at_two = displays::current(2.0);

    assert_eq!(at_one.len(), at_two.len());
    for (a, b) in at_one.iter().zip(&at_two) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.bounds.width, b.bounds.width * 2.0);
        assert_eq!(a.work_area.y, b.work_area.y * 2.0);
    }
}

#[test]
fn the_system_scale_is_at_least_one() {
    assert!(displays::system_scale() >= 1.0);
}

#[test]
fn every_monitor_has_a_dpi() {
    for d in displays::current(1.0) {
        let dpi = displays::monitor_dpi(displays::to_px(d.bounds, 1.0));
        assert!(dpi >= 96, "{} reports {dpi} dpi", d.id);
    }
    // A rectangle on no monitor still gets the nearest one's DPI.
    let far = Rect {
        x: -1.0e6,
        y: -1.0e6,
        width: 10.0,
        height: 10.0,
    };
    assert!(displays::monitor_dpi(displays::to_px(far, 1.0)) >= 96);
}

const SCALES: [f64; 4] = [1.0, 1.25, 1.5, 1.75];

#[test]
fn layout_rectangles_round_trip_through_pixels_within_one_pixel() {
    let rects = [
        Rect {
            x: 0.0,
            y: 0.0,
            width: 320.0,
            height: 240.0,
        },
        Rect {
            x: 13.3,
            y: 7.7,
            width: 301.9,
            height: 99.1,
        },
        Rect {
            x: -1280.4,
            y: -0.6,
            width: 1.2,
            height: 0.4,
        },
        Rect {
            x: 2559.5,
            y: 1439.5,
            width: 0.0,
            height: 0.0,
        },
    ];
    for scale in SCALES {
        let pixel = 1.0 / scale; // one physical pixel, in layout units
        for r in rects {
            let back = displays::from_px(displays::to_px(r, scale), scale);
            for (was, now) in [
                (r.x, back.x),
                (r.y, back.y),
                (r.right(), back.right()),
                (r.bottom(), back.bottom()),
                (r.width, back.width),
                (r.height, back.height),
            ] {
                assert!(
                    (was - now).abs() <= pixel + 1e-9,
                    "{r:?} at {scale} came back as {back:?}"
                );
            }
        }
    }
}

#[test]
fn pixel_rectangles_round_trip_exactly() {
    use windows_sys::Win32::Foundation::RECT;
    let rects = [
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        RECT {
            left: -1707,
            top: 13,
            right: -3,
            bottom: 977,
        },
        RECT {
            left: 5,
            top: 5,
            right: 5,
            bottom: 5,
        },
    ];
    for scale in SCALES {
        for r in rects {
            let back = displays::to_px(displays::from_px(r, scale), scale);
            assert_eq!(
                (back.left, back.top, back.right, back.bottom),
                (r.left, r.top, r.right, r.bottom),
                "at {scale}"
            );
        }
    }
}
