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
        ..nook("A", 12)
    };
    assert_eq!(
        words::nook_detail(&collects),
        "12 items · collects documents"
    );
    let apps = NookSummary {
        collects: Some(Category::Apps),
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
