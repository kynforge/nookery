#![allow(dead_code)]

use nookery_core::model::{Display, Placement, Rect};

pub fn primary() -> Display {
    Display {
        id: "DISPLAY1".into(),
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        },
        work_area: Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1040.0,
        },
        is_primary: true,
    }
}

pub fn second() -> Display {
    Display {
        id: "DISPLAY2".into(),
        bounds: Rect {
            x: 1920.0,
            y: 0.0,
            width: 1280.0,
            height: 1024.0,
        },
        work_area: Rect {
            x: 1920.0,
            y: 0.0,
            width: 1280.0,
            height: 1024.0,
        },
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
        rect: Rect {
            x,
            y,
            width,
            height,
        },
    }
}

/// A group nook titled by its id, holding `items`, at (0, 0).
pub fn group(id: &str, items: &[&str]) -> nookery_core::model::Nook {
    use nookery_core::model::*;
    Nook {
        id: id.into(),
        title: id.into(),
        kind: NookKind::Group,
        folder_path: None,
        items: items.iter().map(|s| s.to_string()).collect(),
        placement: at(0.0, 0.0),
        rolled_up: false,
        tint: NookTint::None,
        icon_size: IconSize::Medium,
        sort: SortOrder::Manual,
        collects: None,
    }
}

/// A path map from (path, nook) pairs.
pub fn map(pairs: &[(&str, &str)]) -> nookery_core::paths::PathMap<String> {
    pairs
        .iter()
        .map(|(p, n)| ((*p).into(), n.to_string()))
        .collect()
}
