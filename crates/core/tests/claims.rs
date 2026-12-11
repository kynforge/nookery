mod common;

use common::map;
use nookery_core::claims::diff;
use nookery_core::journal::HiddenJournal;
use nookery_core::paths::{PathKey, PathMap};

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

#[test]
fn items_in_nooks_that_are_still_visible_get_hidden() {
    let d = diff(
        &map(&[("a", "n1"), ("b", "n1")]),
        &HiddenJournal::empty(),
        &|_| true,
        &|p| p == "b",
    );

    assert_eq!(d.to_hide, s(&["a"]));
    assert!(d.to_unhide.is_empty());
}

#[test]
fn only_what_nooks_hid_is_ever_unhidden() {
    let journal = HiddenJournal::empty().with("mine", "n1", None);

    let d = diff(&map(&[]), &journal, &|_| true, &|_| true);

    assert_eq!(d.to_unhide, s(&["mine"])); // a hidden file the user hid themselves isn't in the journal, so it's never touched
}

#[test]
fn missing_files_are_left_alone() {
    let journal = HiddenJournal::empty().with("gone", "n1", None);

    let d = diff(&map(&[("gone-too", "n1")]), &journal, &|_| false, &|_| {
        false
    });

    assert!(d.to_hide.is_empty());
    assert!(d.to_unhide.is_empty());
}

#[test]
fn paths_compare_without_case() {
    let journal = HiddenJournal::empty().with(r"C:\Desk\A.txt", "n1", None);

    let d = diff(
        &map(&[(r"c:\desk\a.TXT", "n2")]),
        &journal,
        &|_| true,
        &|_| true,
    );

    assert!(d.to_unhide.is_empty());
}

#[test]
fn the_journal_records_hides_forgets_unhides_and_follows_items_between_nooks() {
    let journal = HiddenJournal::empty()
        .with("moved", "old", None)
        .with("released", "n1", None);

    let next = journal.apply(
        &map(&[("moved", "new"), ("fresh", "n1")]),
        &s(&["fresh"]),
        &s(&["released"]),
        &|_| None,
    );

    assert_eq!(next.entries[&PathKey::from("moved")], "new");
    assert_eq!(next.entries[&PathKey::from("fresh")], "n1");
    assert!(!next.entries.contains_key(&PathKey::from("released")));
}

#[test]
fn a_deleted_items_journal_entry_survives_so_a_restore_can_find_its_nook() {
    let journal = HiddenJournal::empty().with("binned", "n1", None);

    let next = journal.apply(&map(&[]), &[], &[], &|_| None);

    assert_eq!(next.entries[&PathKey::from("binned")], "n1");
}

#[test]
fn journal_entries_for_items_already_showing_again_are_forgotten() {
    let journal = HiddenJournal::empty()
        .with("shown-by-admin-helper", "n1", None)
        .with("still-hidden", "n1", None);

    let d = diff(&PathMap::new(), &journal, &|_| true, &|p| {
        p == "still-hidden"
    });

    assert_eq!(d.forget, s(&["shown-by-admin-helper"]));
    assert_eq!(d.to_unhide, s(&["still-hidden"]));
}
