mod common;

use common::map;
use nookery_core::claims::{PendingClaims, SortQueue, diff, is_temporary};
use nookery_core::journal::HiddenJournal;
use nookery_core::paths::{PathKey, PathMap};
use std::time::{Duration, Instant};

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

// JournalIdentityTests

#[test]
fn hiding_records_each_files_identity_so_it_can_be_found_after_a_move() {
    let journal = HiddenJournal::empty().apply(&map(&[("a", "n1")]), &s(&["a"]), &[], &|p| {
        Some(format!("id-{p}"))
    });

    assert_eq!(journal.id_of("A"), Some("id-a"));
}

#[test]
fn a_rename_carries_the_nook_and_identity_across() {
    let journal = HiddenJournal::empty().with(r"C:\D\old.txt", "n1", Some("id1"));

    let moved = journal.moved(r"c:\d\OLD.txt", r"C:\D\new.txt");

    assert_eq!(moved.entries[&PathKey::from(r"C:\D\new.txt")], "n1");
    assert_eq!(moved.id_of(r"C:\D\new.txt"), Some("id1"));
    assert!(!moved.entries.contains_key(&PathKey::from(r"C:\D\old.txt")));
}

#[test]
fn renaming_something_nooks_never_hid_doesnt_put_it_in_the_journal() {
    assert!(
        HiddenJournal::empty()
            .moved("shown-shared.lnk", "renamed.lnk")
            .entries
            .is_empty()
    );
}

#[test]
fn forgetting_drops_the_entry_and_its_identity() {
    let journal = HiddenJournal::empty()
        .with("a", "n1", Some("id1"))
        .without("A");

    assert!(journal.entries.is_empty());
    assert_eq!(journal.id_of("a"), None);
}

#[test]
fn un_hiding_drops_the_identity_too() {
    let journal = HiddenJournal::empty().with("a", "n1", Some("id1")).apply(
        &PathMap::new(),
        &[],
        &s(&["a"]),
        &|_| None,
    );

    assert_eq!(journal.id_of("a"), None);
}

// AdoptTests

#[test]
fn hidden_items_in_a_nook_that_the_journal_doesnt_know_are_adopted() {
    let desired = map(&[("half-done-by-admin-helper", "n1"), ("known", "n1")]);
    let journal = HiddenJournal::empty().with("known", "n1", None);

    let d = diff(&desired, &journal, &|_| true, &|_| true);

    assert_eq!(d.adopt, s(&["half-done-by-admin-helper"]));
    assert!(d.to_hide.is_empty());
}

// TempNameTests: one test looping over the seven rows.

#[test]
fn temporary_files_from_saves_and_downloads_are_recognised() {
    let rows = [
        (r"C:\D\~WRL0001.tmp", true),  // Word's backup during a save
        (r"C:\D\~$Report.docx", true), // Office owner file
        (r"C:\D\6A2B3C4D", true),      // Excel's extension-less temp file
        (r"C:\D\video.mp4.crdownload", true),
        (r"C:\D\Report.docx", false),
        (r"C:\D\Projects", false),
        (r"C:\D\README", false),
    ];
    for (path, expected) in rows {
        assert_eq!(is_temporary(path), expected, "{path}");
    }
}

// PendingClaimsTests

#[test]
fn an_item_that_comes_back_quickly_returns_to_its_nook_and_place() {
    let t = Instant::now();
    let mut pending = PendingClaims::new(secs(15));
    pending.hold(r"C:\D\Report.docx", "docs", 2, t);

    assert_eq!(
        pending.take(r"c:\d\report.DOCX", t + secs(3)),
        Some(("docs".to_string(), 2))
    );
    assert_eq!(pending.take(r"C:\D\Report.docx", t + secs(4)), None); // taken once
}

#[test]
fn an_item_that_stays_away_is_forgotten() {
    let t = Instant::now();
    let mut pending = PendingClaims::new(secs(15));
    pending.hold("a", "n1", 0, t);

    assert_eq!(pending.take("a", t + secs(16)), None);
}

// SortQueueTests

#[test]
fn new_items_wait_a_moment_before_being_sorted() {
    let t = Instant::now();
    let mut queue = SortQueue::new(secs(8));
    queue.add(r"C:\D\photo.png", t);

    assert!(queue.due(t + secs(5)).is_empty());
    assert_eq!(queue.due(t + secs(9)), s(&[r"C:\D\photo.png"]));
    assert!(queue.due(t + secs(20)).is_empty()); // handed out once
}

#[test]
fn items_still_called_new_wait_until_they_are_named() {
    let t = Instant::now();
    let mut queue = SortQueue::new(secs(8));
    queue.add(r"C:\D\New folder", t);

    assert!(queue.due(t + secs(30)).is_empty());

    queue.renamed(r"C:\D\New folder", r"C:\D\Taxes", t + secs(31));
    assert!(queue.due(t + secs(35)).is_empty());
    assert_eq!(queue.due(t + secs(40)), s(&[r"C:\D\Taxes"]));
}

#[test]
fn a_queued_item_that_disappears_is_dropped() {
    let t = Instant::now();
    let mut queue = SortQueue::new(secs(8));
    queue.add("a", t);
    queue.remove("A");

    assert!(queue.due(t + secs(9)).is_empty());
}
