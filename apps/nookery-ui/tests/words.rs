//! Every sentence the windows build from what the main process sends (0.1.4's `Refresh`).

use nookery_core::model::{Category, NookKind};
use nookery_ipc::{NookSummary, Status};
use nookery_ui::words;

fn nook(title: &str, items: usize) -> NookSummary {
    NookSummary {
        id: format!("id-{title}"),
        title: title.into(),
        items,
        ..NookSummary::default()
    }
}

fn status(nooks: Vec<NookSummary>, claimed: usize, loose: usize) -> Status {
    Status {
        nooks,
        claimed,
        loose,
        ..Status::default()
    }
}

#[test]
fn no_nooks() {
    assert_eq!(
        words::nooks_summary(&status(vec![], 0, 7)),
        "No nooks yet. Make one, or let Nookery tidy your desktop for you."
    );
}

#[test]
fn one_nook_and_one_item() {
    assert_eq!(
        words::nooks_summary(&status(vec![nook("A", 1)], 1, 1)),
        "1 nook holding 1 item. 1 still loose on the desktop."
    );
}

#[test]
fn several_of_each_and_the_loose_count() {
    let s = status(vec![nook("A", 2), nook("B", 3), nook("C", 0)], 5, 12);
    assert_eq!(
        words::nooks_summary(&s),
        "3 nooks holding 5 items. 12 still loose on the desktop."
    );
    let s = status(vec![nook("A", 0)], 0, 0);
    assert_eq!(
        words::nooks_summary(&s),
        "1 nook holding 0 items. 0 still loose on the desktop."
    );
}

#[test]
fn a_group_nooks_detail() {
    assert_eq!(words::nook_detail(&nook("A", 1)), "1 item");
    assert_eq!(words::nook_detail(&nook("A", 12)), "12 items");
    let collects = NookSummary {
        collects: Some(Category::Documents),
        sort_rules: Vec::new(),
        ..nook("A", 12)
    };
    assert_eq!(
        words::nook_detail(&collects),
        "12 items · collects documents"
    );
    let apps = NookSummary {
        collects: Some(Category::Apps),
        sort_rules: Vec::new(),
        ..nook("A", 0)
    };
    assert_eq!(
        words::nook_detail(&apps),
        "0 items · collects apps & shortcuts"
    );
}

#[test]
fn a_folder_views_detail() {
    let folder = NookSummary {
        kind: NookKind::Folder,
        folder: Some(r"C:\Users\me\Projects".into()),
        ..nook("Projects", 4)
    };
    assert_eq!(
        words::nook_detail(&folder),
        r"folder view of C:\Users\me\Projects"
    );
    let unknown = NookSummary {
        kind: NookKind::Folder,
        folder: None,
        ..nook("Gone", 0)
    };
    assert_eq!(words::nook_detail(&unknown), "folder view");
}

#[test]
fn the_stuck_note() {
    assert_eq!(words::stuck_note(0), None);
    assert_eq!(
        words::stuck_note(1).as_deref(),
        Some(
            "1 shared shortcut is still hidden from an earlier session. Use the button below to put it back."
        )
    );
    assert_eq!(
        words::stuck_note(3).as_deref(),
        Some(
            "3 shared shortcuts are still hidden from an earlier session. Use the button below to put them back."
        )
    );
}

#[test]
fn the_use_this_look_everywhere_question() {
    assert_eq!(
        words::apply_look_title("Glass", 4),
        "Use Glass on all 4 nooks?"
    );
    assert_eq!(words::apply_look_title("Neon", 1), "Use Neon on your nook?");
}

#[test]
fn the_about_line() {
    assert_eq!(
        words::about("0.2.0"),
        "Version 0.2.0. Free. Everything stays on this PC."
    );
}

#[test]
fn the_tidy_plan_counts_the_items_and_welcome_says_what_nookery_is() {
    assert_eq!(
        words::tidy_plan_body(3, false),
        "Nookery will sort your 3 desktop items like this:"
    );
    assert_eq!(
        words::tidy_plan_body(1, false),
        "Nookery will sort your 1 desktop item like this:"
    );
    assert_eq!(
        words::tidy_plan_body(2, true),
        "Nookery keeps your desktop tidy in labeled glass panels that sit on the desktop, under your windows. Nookery will sort your 2 desktop items like this:"
    );
}

#[test]
fn the_note_mentions_shared_shortcuts_only_when_there_are_some() {
    let plain = words::tidy_note(0);
    assert!(plain.starts_with("Your files never move."));
    assert!(!plain.contains("shared"));
    assert!(words::tidy_note(1).contains(
        "1 of these are shortcuts shared with everyone on this PC, so tidying them also tidies them away"
    ));
}

#[test]
fn with_nothing_loose_the_desktop_is_already_tidy() {
    assert!(words::already_tidy_body(false).starts_with("Your desktop is already tidy"));
    assert!(
        words::already_tidy_body(true)
            .starts_with("Nookery keeps your desktop tidy in labeled glass panels. Your desktop")
    );
}

#[test]
fn all_tidy_counts_items_and_nooks() {
    assert_eq!(words::tidy_done_body(5, 3), "5 items are now in 3 nooks.");
    assert_eq!(words::tidy_done_body(1, 1), "1 item is now in 1 nook.");
}

#[test]
fn the_start_with_windows_sentence_shows_only_when_the_switch_is_known() {
    assert_eq!(words::start_with_windows_sentence(None), None);
    assert!(
        words::start_with_windows_sentence(Some(true))
            .unwrap()
            .starts_with("Nookery starts with Windows")
    );
    assert!(
        words::start_with_windows_sentence(Some(false))
            .unwrap()
            .starts_with("Nookery isn't set to start with Windows")
    );
    let tips = words::tidy_tips(None);
    assert!(tips.starts_with("Drag a nook by its title"));
    assert!(!tips.contains("Start with Windows") && !tips.contains("start with Windows"));
    assert!(words::tidy_tips(Some(true)).ends_with("(you can change this in Settings)."));
}

#[test]
fn guard_mode_says_0_1_4_is_installed_and_counts_its_leftovers() {
    assert_eq!(
        words::GUARD_BODY,
        "Clearpane Nooks 0.1.4 is still installed, and it looks after your desktop until it's uninstalled. Nookery hasn't changed anything. Uninstall Clearpane Nooks from Installed apps, then start Nookery again."
    );
    assert!(words::IMPORT_EXPLANATION.starts_with("Nookery copies your nooks' layout now."));
    assert_eq!(
        words::COPY_TAKEN,
        "Your nooks are copied. Now uninstall Clearpane Nooks from Installed apps."
    );
    assert_eq!(words::leftovers(1), "Clearpane Nooks left 1 item hidden.");
    assert_eq!(words::leftovers(3), "Clearpane Nooks left 3 items hidden.");
}

// ---- updates ------------------------------------------------------------------------------

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> words::LocalTime {
    words::LocalTime {
        year,
        month,
        day,
        hour,
        minute,
    }
}

#[test]
fn a_check_is_said_as_today_yesterday_or_a_date() {
    let now = at(2026, 12, 11, 15, 0);
    assert_eq!(
        words::checked_when(at(2026, 12, 11, 9, 14), now),
        "today at 09:14"
    );
    assert_eq!(
        words::checked_when(at(2026, 12, 10, 23, 59), now),
        "yesterday"
    );
    assert_eq!(
        words::checked_when(at(2026, 12, 3, 8, 0), now),
        "on 3 December 2026"
    );
    // Across a month and a year.
    assert_eq!(
        words::checked_when(at(2026, 12, 31, 8, 0), at(2027, 1, 1, 1, 0)),
        "yesterday"
    );
    assert_eq!(
        words::checked_when(at(2026, 2, 28, 8, 0), at(2026, 3, 1, 1, 0)),
        "yesterday"
    );
}

#[test]
fn each_update_state_has_its_line() {
    use nookery_ipc::UpdateState as S;
    let checked = Some("today at 09:14".to_owned());
    let line = |s: &S, c: &Option<String>| words::update_line(s, c.as_deref(), "1.0.0");
    assert_eq!(
        line(&S::Idle, &checked),
        "Up to date. Checked today at 09:14."
    );
    assert_eq!(line(&S::Idle, &None), "Not checked yet.");
    assert_eq!(line(&S::Checking, &checked), "Checking…");
    assert_eq!(
        line(
            &S::Ready {
                version: "1.1.0".into(),
                notes: vec![]
            },
            &checked
        ),
        "Nookery 1.1.0 is ready. It installs the next time Nookery restarts."
    );
    assert_eq!(
        line(&S::Failed { code: 12007 }, &checked),
        "Couldn't check for updates (error 12007)."
    );
    assert_eq!(
        line(&S::ApplyFailed { code: 5 }, &checked),
        "The update couldn't be installed (error 5). Nookery 1.0.0 is still installed."
    );
    assert_eq!(
        line(&S::NotInstalled, &checked),
        "This copy of Nookery isn't the installed one, so it doesn't update itself."
    );
    assert_eq!(
        words::UPDATES_OFF,
        "This build of Nookery doesn't check for updates."
    );
}
