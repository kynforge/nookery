//! A `Status` turned into what the Settings window shows.

use nookery_core::appearance::gradient_vivid;
use nookery_core::model::{Gradient, Look, NookTint, Settings};
use nookery_core::view::tints;
use nookery_ipc::{NookColour, NookSummary, Status};
use nookery_ui::present::{self, Swatch};

fn nook(id: &str, colour: NookColour) -> NookSummary {
    NookSummary {
        id: id.into(),
        title: format!("Nook {id}"),
        items: 2,
        colour,
        ..NookSummary::default()
    }
}

#[test]
fn three_nooks_give_three_rows_in_layout_order_with_their_swatches() {
    let s = Status {
        nooks: vec![
            nook("b", NookColour::Solid(NookTint::Blue)),
            nook("a", NookColour::Gradient(Gradient::Cyber)),
            nook("c", NookColour::Solid(NookTint::None)),
        ],
        ..Status::default()
    };
    let rows = present::nook_rows(&s);
    let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["b", "a", "c"]);
    assert_eq!(rows[0].title, "Nook b");
    assert_eq!(rows[0].detail, "2 items");
    assert_eq!(rows[0].swatch, Swatch::Solid(tints::base(NookTint::Blue)));
    let (from, to) = gradient_vivid(Gradient::Cyber);
    assert_eq!(rows[1].swatch, Swatch::Linear(from, to));
    assert_eq!(rows[2].swatch, Swatch::Plain);
    assert_eq!(rows[0].delete_title, "Delete \u{201C}Nook b\u{201D}?");
    assert_eq!(rows[0].delete_body, "Its 2 items go back on your desktop.");
}

#[test]
fn the_switches_and_notes() {
    let mut s = Status {
        settings: Settings {
            keep_tidy: false,
            quick_hide: true,
            default_look: Look::Neon,
            ..Settings::default()
        },
        version: "1.0.0".into(),
        ..Status::default()
    };
    let g = present::general(&s);
    assert!(!g.keep_tidy);
    assert!(g.quick_hide);
    assert_eq!(g.start_with_windows, None, "the switch is hidden");
    assert!(!g.hidden_note);
    assert_eq!(g.stuck_note, "");
    assert_eq!(g.default_look, Look::Neon);
    assert_eq!(
        g.about,
        "Version 1.0.0. Free and open source. Everything stays on this PC."
    );

    s.start_with_windows = Some(true);
    s.shows_hidden_files = true;
    s.stuck = 2;
    let g = present::general(&s);
    assert_eq!(g.start_with_windows, Some(true));
    assert!(g.hidden_note);
    assert!(g.stuck_note.starts_with("2 shared shortcuts are"));
}

#[test]
fn four_look_cards_in_order() {
    for dark in [false, true] {
        let cards = present::look_cards(dark);
        let looks: Vec<Look> = cards.iter().map(|c| c.look).collect();
        assert_eq!(looks, Look::ALL);
        let names: Vec<&str> = cards.iter().map(|c| c.name).collect();
        assert_eq!(names, ["Fluent", "Glass", "Neon", "Minimal"]);
        // Each look draws differently.
        assert!(cards[0].radius != cards[2].radius);
        assert!(cards[2].edge_width > 0.0);
        assert_eq!(cards[3].edge_width, 0.0);
    }
}

#[test]
fn look_indexes_round_trip() {
    for look in Look::ALL {
        assert_eq!(
            present::look_from_index(present::look_index(look)),
            Some(look)
        );
    }
    assert_eq!(present::look_from_index(9), None);
    assert_eq!(present::look_from_index(-1), None);
}
