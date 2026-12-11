#![allow(dead_code)]

use nookery_core::model::{Display, Placement, Rect};

pub fn primary() -> Display {
    Display {
        id: "DISPLAY1".into(),
        bounds: Rect { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0 },
        work_area: Rect { x: 0.0, y: 0.0, width: 1920.0, height: 1040.0 },
        is_primary: true,
    }
}

pub fn second() -> Display {
    Display {
        id: "DISPLAY2".into(),
        bounds: Rect { x: 1920.0, y: 0.0, width: 1280.0, height: 1024.0 },
        work_area: Rect { x: 1920.0, y: 0.0, width: 1280.0, height: 1024.0 },
        is_primary: false,
    }
}

/// A 300 x 200 placement on the primary display.
pub fn at(x: f64, y: f64) -> Placement {
    at_on(x, y, 300.0, 200.0, &primary())
}

pub fn at_on(x: f64, y: f64, width: f64, height: f64, display: &Display) -> Placement {
    Placement {
        display_id: display.id.clone(),
        display_bounds: display.bounds,
        rect: Rect { x, y, width, height },
    }
}
