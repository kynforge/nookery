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
    assert_eq!(g.about, "Version 1.0.0. Free. Everything stays on this PC.");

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

#[test]
fn a_nooks_look_cards_are_the_renderers_style_in_its_colour() {
    use nookery_core::appearance::style_for;
    for dark in [true, false] {
        for (colour, tint, gradient) in [
            (NookColour::Solid(NookTint::Rose), NookTint::Rose, None),
            (
                NookColour::Gradient(Gradient::Aurora),
                NookTint::None,
                Some(Gradient::Aurora),
            ),
        ] {
            let cards = present::looks_in(colour, 35, dark);
            assert_eq!(cards.len(), Look::ALL.len());
            for (card, look) in cards.iter().zip(Look::ALL) {
                let s = style_for(look, tint, gradient, 35, dark);
                assert_eq!(card.look, look);
                assert_eq!(card.body, s.body, "{look:?} {colour:?} dark={dark}");
                assert_eq!(card.title, s.title);
                assert_eq!(card.edge, s.edge);
                assert_eq!(card.edge_width, s.edge_width);
                assert_eq!(card.radius, s.radius);
                assert_eq!(card.text, s.text);
                assert_eq!(card.rule, s.title_rule.map(|r| (r.fill, r.thickness)));
            }
        }
    }
}

#[test]
fn a_nooks_page() {
    use nookery_core::model::{Category, IconSize, NookKind, SortOrder};
    let group = NookSummary {
        collects: Some(Category::Documents),
        icon_size: IconSize::Large,
        sort: SortOrder::Type,
        transparency: 45,
        ..nook("g", NookColour::Gradient(Gradient::Ember))
    };
    let p = present::nook_page(&group);
    assert!(p.group);
    assert_eq!(p.folder, "");
    assert_eq!(present::collects()[p.collects].1, "New documents");
    assert_eq!(present::ICON_SIZES[p.icon_size].1, "Large");
    assert_eq!(present::sorts(true)[p.sort].1, "Type");
    assert_eq!(p.transparency, 45);
    assert_eq!(
        present::colour_from_index(present::colour_index(p.colour)),
        Some(NookColour::Gradient(Gradient::Ember))
    );

    let folder = NookSummary {
        kind: NookKind::Folder,
        folder: Some(r"C:\Sandbox\Projects".into()),
        sort: SortOrder::Manual,
        ..nook("f", NookColour::default())
    };
    let p = present::nook_page(&folder);
    assert!(!p.group);
    assert_eq!(p.folder, r"C:\Sandbox\Projects");
    let labels: Vec<&str> = present::sorts(false).iter().map(|(_, l)| *l).collect();
    assert_eq!(labels, ["Name", "Type", "Date modified"]);
    assert_eq!(
        labels[p.sort], "Name",
        "a folder view's own order is by name"
    );

    let names: Vec<&str> = present::colours()
        .into_iter()
        .map(present::colour_name)
        .collect();
    assert_eq!(
        names,
        [
            "None",
            "Blue",
            "Green",
            "Amber",
            "Rose",
            "Violet",
            "Aurora",
            "Cyber",
            "Ember",
            "Deep space",
            "Matrix"
        ]
    );
    assert_eq!(present::transparency_words(45), "45% see-through");
}

#[test]
fn swatch_names_say_which_are_gradients() {
    assert_eq!(
        present::swatch_name(NookColour::Solid(NookTint::Blue)),
        "Blue"
    );
    assert_eq!(
        present::swatch_name(NookColour::Gradient(Gradient::Aurora)),
        "Aurora gradient"
    );
}

#[test]
fn titles_are_kept_as_the_main_process_keeps_them() {
    assert_eq!(present::clean_title("  Office\tdesk \n"), "Office desk");
    assert_eq!(present::clean_title(&"é".repeat(300)).chars().count(), 256);
    assert_eq!(present::limit_title("short"), None);
    assert_eq!(
        present::limit_title(&"ü".repeat(257)).map(|t| t.chars().count()),
        Some(256)
    );
}

#[test]
fn looks_asked_ahead_are_held_until_a_status_says_the_same() {
    let page = |t: u8| {
        let mut p = present::nook_page(&nook("a", NookColour::Solid(NookTint::None)));
        p.transparency = t;
        p
    };
    let mut ahead = std::collections::HashMap::from([(
        "a".to_owned(),
        present::Ahead {
            transparency: Some(60),
            look: Some(Look::Neon),
            ..present::Ahead::default()
        },
    )]);
    // An earlier step's Status: held.
    let mut pages = vec![page(30)];
    present::hold_ahead(&mut ahead, &mut pages);
    assert_eq!((pages[0].transparency, pages[0].look), (60, Look::Neon));
    // The same transparency: no longer held; the look still is.
    let mut pages = vec![page(60)];
    present::hold_ahead(&mut ahead, &mut pages);
    assert_eq!(ahead["a"].transparency, None);
    let mut pages = vec![page(10)];
    present::hold_ahead(&mut ahead, &mut pages);
    assert_eq!((pages[0].transparency, pages[0].look), (10, Look::Neon));
    // The nook is gone: nothing is held for it.
    present::hold_ahead(&mut ahead, &mut []);
    assert!(ahead.is_empty());
}

#[test]
fn tidy_shows_its_plan_then_already_tidy_or_all_tidy() {
    use nookery_core::model::Category;
    use nookery_ipc::TidyPlan;
    use present::TidyState;
    let mut s = Status {
        tidy: TidyPlan {
            rows: vec![(Category::Documents, 2), (Category::Pictures, 1)],
            loose: 3,
            shared: 1,
            id: 7,
        },
        ..Status::default()
    };
    let plan = present::tidy_view(Some(&s), false, false);
    assert_eq!(plan.state, TidyState::Plan);
    assert_eq!(
        plan.body,
        "Nookery will sort your 3 desktop items like this:"
    );
    let rows: Vec<(&str, usize)> = plan.rows.iter().map(|r| (r.0.as_str(), r.1)).collect();
    assert_eq!(rows, [("Documents", 2), ("Pictures", 1)]);
    assert_eq!(
        plan.rows[0].2,
        tints::base(nookery_core::tidy::tint(Category::Documents))
    );
    assert!(plan.note.contains("1 of these are shortcuts shared"));
    assert!(
        present::tidy_view(Some(&s), true, false)
            .body
            .starts_with("Nookery keeps your desktop tidy")
    );

    s.claimed = 5;
    s.nooks = vec![
        nook("a", NookColour::default()),
        nook("b", NookColour::default()),
    ];
    s.can_undo = true;
    s.start_with_windows = Some(false);
    let done = present::tidy_view(Some(&s), false, true);
    assert_eq!(done.state, TidyState::Done);
    assert_eq!(done.body, "5 items are now in 2 nooks.");
    assert!(done.can_undo);
    assert!(done.note.ends_with("You can switch it on in Settings."));

    s.tidy = TidyPlan::default();
    let tidy = present::tidy_view(Some(&s), false, false);
    assert_eq!(tidy.state, TidyState::AlreadyTidy);
    assert!(tidy.rows.is_empty() && tidy.note.is_empty());
}

#[test]
fn before_the_first_status_tidy_and_welcome_say_nothing() {
    let wait = present::tidy_view(None, true, false);
    assert_eq!(wait.state, present::TidyState::Waiting);
    assert!(wait.body.is_empty() && wait.rows.is_empty() && wait.note.is_empty());
}

#[test]
fn copying_again_is_offered_only_while_the_import_is_available() {
    use nookery_ipc::OldNooks;
    let view = |import_available, copy_taken| {
        let s = Status {
            old_nooks: Some(OldNooks {
                import_available,
                copy_taken,
                leftovers: 0,
            }),
            ..Status::default()
        };
        present::tidy_view(Some(&s), true, false)
    };
    assert!(view(false, true).copy_taken.is_empty());
    assert!(view(false, true).import.is_empty());
    assert!(!view(true, true).copy_taken.is_empty());
    assert!(view(true, true).import.is_empty());
}

#[test]
fn only_guard_mode_offers_its_own_about() {
    use nookery_ipc::OldNooks;
    let mut s = Status {
        version: "0.2.0".into(),
        ..Status::default()
    };
    assert!(present::tidy_view(Some(&s), true, false).about.is_empty());
    s.old_nooks = Some(OldNooks::default());
    assert_eq!(
        present::tidy_view(Some(&s), true, false).about,
        "Version 0.2.0. Free. Everything stays on this PC."
    );
}

#[test]
fn the_notices_file_reads_back_as_every_package_and_its_text() {
    let rule = "==============================================================================";
    let line = "------------------------------------------------------------------------------";
    let file = [
        "Third-party notices for Nookery",
        "",
        "intro",
        "",
        rule,
        "Licence: MIT",
        "Packages: zeta 1.0.0, alpha 0.2.1",
        line,
        "",
        "MIT text",
        "",
        rule,
        "Licence: LicenseRef-Slint-Royalty-free-2.0",
        "Packages: slint 1.19.1",
        line,
        "",
        "Slint text",
        "line two",
        "",
    ]
    .join("\r\n");
    let (packages, texts) = present::notices(&file);
    let names: Vec<(&str, &str, usize)> = packages
        .iter()
        .map(|p| (p.name.as_str(), p.version.as_str(), p.section))
        .collect();
    assert_eq!(
        names,
        [
            ("alpha", "0.2.1", 0),
            ("slint", "1.19.1", 1),
            ("zeta", "1.0.0", 0)
        ]
    );
    assert_eq!(texts, ["MIT text", "Slint text\nline two"]);
    assert_eq!(packages[1].licence, "LicenseRef-Slint-Royalty-free-2.0");

    // The built-in file: every package, Slint's licence and the Windows crates among them.
    let (packages, texts) = present::notices(present::NOTICES);
    assert!(packages.len() > 100);
    assert!(
        packages
            .iter()
            .all(|p| p.section < texts.len() && !p.version.is_empty())
    );
    assert!(packages.iter().any(|p| p.name == "slint"));
    assert!(packages.iter().any(|p| p.name == "windows-sys"));
    let setup = present::setup_licence_text();
    assert!(setup.contains("MIT licence") && setup.contains("THIRD-PARTY-NOTICES.txt"));
    assert!(setup.contains("slint 1.19.1 (LicenseRef-Slint-Royalty-free-2.0)"));
}
