//! The safety engine following the desktop as it changes, on real files in throwaway folders,
//! with a fake clock and the desktop's change events fed in by hand, so every step is
//! deterministic.

mod common;

use common::{HIDDEN, Harness, hidden, items, journal_has, nook};
use nookery_core::journal::HiddenJournal;
use nookery_core::model::{Category, Layout};
use nookery_win::desktop_folders::DesktopFolders;
use nookery_win::engine::EngineEvent;
use nookery_win::watcher::{DesktopChange, DesktopChangeKind};
use std::fs;
use std::path::Path;

fn v(p: &str) -> Vec<String> {
    vec![p.to_owned()]
}

fn join(folder: &str, name: &str) -> String {
    Path::new(folder).join(name).to_str().unwrap().to_owned()
}

fn change(kind: DesktopChangeKind, path: &str, old: Option<&str>) -> DesktopChange {
    DesktopChange {
        kind,
        path: path.to_owned(),
        old_path: old.map(str::to_owned),
    }
}

fn layout_with(nooks: Vec<nookery_core::model::Nook>) -> Layout {
    Layout {
        nooks,
        ..Layout::default()
    }
}

#[test]
fn a_word_style_safe_save_keeps_the_document_in_its_nook() {
    let h = Harness::new();
    let doc = h.new_file("Report.docx", None);
    let mut engine = h.started(vec![nook("n", None, &[&doc])]);
    let backup = join(&h.user(), "~WRL0001.tmp");
    let fresh = join(&h.user(), "~WRD0000.tmp");

    fs::rename(&doc, &backup).unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Renamed, &backup, Some(&doc)));
    fs::write(&fresh, "version 2").unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Created, &fresh, None));
    fs::rename(&fresh, &doc).unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Renamed, &doc, Some(&fresh)));
    fs::remove_file(&backup).unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Deleted, &backup, None));
    h.later(3.0);
    engine.tick();

    assert_eq!(items(&engine, "n"), v(&doc));
    assert!(hidden(&doc));
    let journaled: Vec<&str> = engine
        .journal()
        .entries
        .keys()
        .map(|k| k.as_str())
        .collect();
    assert_eq!(journaled, [doc.as_str()]);
    assert!(!engine.has_pending_work());
}

#[test]
fn an_item_moved_off_the_desktop_is_shown_where_it_went() {
    let h = Harness::new();
    let a = h.new_file("todo.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    let moved = join(&h.elsewhere(), "todo.txt");

    // Cut and Paste, or a drag in Explorer: the Hidden flag travels with it.
    fs::rename(&a, &moved).unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Deleted, &a, None));
    h.later(3.0);
    engine.tick();

    assert!(!hidden(&moved));
    assert!(items(&engine, "n").is_empty());
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn an_item_renamed_while_nookery_was_closed_keeps_its_place() {
    let h = Harness::new();
    let a = h.new_file("Budget.xlsx", None);
    let first = h.started(vec![nook("n", None, &[&a])]);
    let renamed = join(&h.user(), "Budget final.xlsx");
    fs::rename(&a, &renamed).unwrap();

    let mut engine = h.engine(Some(first.layout().clone()), Some(first.journal().clone()));
    engine.start();

    assert_eq!(items(&engine, "n"), v(&renamed));
    assert!(hidden(&renamed));
}

#[test]
fn an_item_moved_away_while_nookery_was_closed_is_shown_where_it_went() {
    let h = Harness::new();
    let a = h.new_file("Tax return.pdf", None);
    let first = h.started(vec![nook("n", None, &[&a])]);
    let moved = join(&h.elsewhere(), "Tax return.pdf");
    fs::rename(&a, &moved).unwrap();

    let mut engine = h.engine(Some(first.layout().clone()), Some(first.journal().clone()));
    engine.start();

    assert!(!hidden(&moved));
    assert!(items(&engine, "n").is_empty());
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn when_the_desktop_folder_moves_its_items_keep_their_nooks() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    let one_drive = h.sb.new_folder("OneDrive", "");
    let one_drive = h.sb.new_folder("Desktop", &one_drive);
    let moved = join(&one_drive, "a.txt");

    fs::rename(&a, &moved).unwrap();
    *h.folders.borrow_mut() = DesktopFolders::new(one_drive.clone(), h.shared());
    engine.on_desktop_change(change(DesktopChangeKind::Deleted, &a, None));
    h.later(3.0);
    engine.tick();

    assert!(h.events.borrow().contains(&EngineEvent::FoldersChanged));
    assert_eq!(items(&engine, "n"), v(&moved));
    assert!(hidden(&moved));
}

#[test]
fn when_the_desktop_folder_moves_to_another_drive_its_items_are_matched_by_name() {
    // Copied to another drive, the files have new identities: the old path is all Nookery
    // knows.
    let h = Harness::new();
    let old_drive = h.sb.new_folder("old drive", "");
    let old_desktop = h.sb.new_folder("user", &old_drive); // a Desktop folder keeps its name
    let gone = join(&old_desktop, "a.txt");
    let copied = h.new_file("a.txt", None);
    h.sb.set_attributes(&copied, HIDDEN);

    let mut engine = h.engine(
        Some(layout_with(vec![nook("n", None, &[&gone])])),
        Some(HiddenJournal::empty().with(&gone, "n", None)),
    );
    engine.start();

    assert_eq!(items(&engine, "n"), v(&copied));
    assert!(hidden(&copied));
}

#[test]
fn an_item_that_left_the_desktop_never_claims_a_same_named_file_on_it() {
    // A record pointing off the desktop (say, a hidden shared shortcut that went to the
    // Recycle Bin), now gone for good. The user's own hidden file of the same name on the
    // desktop isn't it.
    let h = Harness::new();
    let binned = join(&h.elsewhere(), "notes.txt");
    let mine = h.new_file("notes.txt", None);
    h.sb.set_attributes(&mine, HIDDEN);

    let mut engine = h.engine(
        Some(layout_with(vec![nook("n", None, &[])])),
        Some(HiddenJournal::empty().with(&binned, "n", None)),
    );
    engine.start();

    assert!(items(&engine, "n").is_empty());
    assert!(!journal_has(&engine, &mine));
    assert!(hidden(&mine)); // left exactly as the user had it
}

#[test]
fn keep_tidy_waits_until_a_new_folder_has_a_name() {
    let h = Harness::new();
    let mut engine = h.started(vec![nook("dirs", Some(Category::Folders), &[])]);
    let new_folder = h.sb.new_folder("New folder", "user");
    engine.on_desktop_change(change(DesktopChangeKind::Created, &new_folder, None));

    h.later(10.0);
    engine.tick();
    assert!(items(&engine, "dirs").is_empty());

    let taxes = join(&h.user(), "Taxes");
    fs::rename(&new_folder, &taxes).unwrap();
    engine.on_desktop_change(change(
        DesktopChangeKind::Renamed,
        &taxes,
        Some(&new_folder),
    ));
    h.later(5.0);
    engine.tick();
    assert!(items(&engine, "dirs").is_empty());
    h.later(4.0);
    engine.tick();

    assert_eq!(items(&engine, "dirs"), v(&taxes));
    assert!(hidden(&taxes));
}

#[test]
fn keep_tidy_sorts_a_finished_download_but_never_its_temporary_file() {
    let h = Harness::new();
    let mut engine = h.started(vec![nook("pics", Some(Category::Pictures), &[])]);
    let partial = h.new_file("photo.png.crdownload", None);
    engine.on_desktop_change(change(DesktopChangeKind::Created, &partial, None));
    let photo = join(&h.user(), "photo.png");
    fs::rename(&partial, &photo).unwrap();
    engine.on_desktop_change(change(DesktopChangeKind::Renamed, &photo, Some(&partial)));

    h.later(9.0);
    engine.tick();

    assert_eq!(items(&engine, "pics"), v(&photo));
}

#[test]
fn an_auto_sort_rule_comes_before_keep_tidys_kind() {
    let h = Harness::new();
    let mut shots = nook("shots", None, &[]);
    shots.sort_rules = vec!["Screenshot*".to_owned()];
    let mut engine = h.started(vec![nook("pics", Some(Category::Pictures), &[]), shots]);
    let shot = h.new_file("Screenshot 2026-12-18.png", None);
    let photo = h.new_file("beach.png", None);
    engine.on_desktop_change(change(DesktopChangeKind::Created, &shot, None));
    engine.on_desktop_change(change(DesktopChangeKind::Created, &photo, None));

    h.later(9.0);
    engine.tick();

    assert_eq!(items(&engine, "shots"), v(&shot));
    assert_eq!(items(&engine, "pics"), v(&photo));
}

#[test]
fn a_dragged_item_stays_visible_until_the_drag_ends() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let b = h.new_file("b.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);

    assert!(engine.prepare_drag_out(&v(&a)));
    assert!(!hidden(&a));
    engine.change(|l| l.add_items("n", &v(&b), None), false); // something else changes mid-drag
    assert!(!hidden(&a));
    assert!(hidden(&b));

    engine.finish_drag_out(&v(&a), false, false);
    assert!(hidden(&a));
}

#[test]
fn dropping_a_dragged_item_on_the_desktop_puts_it_back_there() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);

    engine.prepare_drag_out(&v(&a));
    engine.finish_drag_out(&v(&a), true, true);

    assert!(!hidden(&a));
    assert!(items(&engine, "n").is_empty());
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn shared_items_can_only_be_dragged_between_nooks() {
    let h = Harness::new();
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    let mut engine = h.started(vec![nook("n", None, &[&shortcut])]);

    assert!(!engine.prepare_drag_out(&v(&shortcut)));
    assert!(hidden(&shortcut));
}

#[test]
fn an_item_that_cant_be_looked_up_is_never_forgotten() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let first = h.started(vec![nook("n", None, &[&a])]);
    fs::rename(&a, join(&h.user(), "renamed.txt")).unwrap();
    // An identity on a drive Nookery can't look into from here (a network desktop, a drive
    // that's been unplugged).
    let journal = first
        .journal()
        .with(&a, "n", Some("00000001:0000000000000001"));

    let mut engine = h.engine(Some(first.layout().clone()), Some(journal));
    engine.start();

    assert!(journal_has(&engine, &a));
}

#[test]
fn after_the_watcher_overflows_a_renamed_item_keeps_its_place() {
    let h = Harness::new();
    let a = h.new_file("Budget.xlsx", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    let renamed = join(&h.user(), "Budget final.xlsx");
    fs::rename(&a, &renamed).unwrap(); // its rename event was lost when the buffer overflowed

    engine.on_desktop_change(change(DesktopChangeKind::Rescan, &h.user(), None));

    assert_eq!(items(&engine, "n"), v(&renamed));
    assert!(hidden(&renamed));
}

#[test]
fn an_item_on_its_way_to_the_bin_stays_shown_until_it_has_left() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let b = h.new_file("b.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    assert!(hidden(&a));

    engine.show_before_leaving(&v(&a));
    assert!(!hidden(&a));
    // Anything else that brings the flags in step meanwhile leaves it shown.
    engine.refresh(false);
    engine.change(|l| l.add_items("n", &v(&b), None), false);
    assert!(!hidden(&a));
    assert!(hidden(&b));

    // The user kept it: hidden again by the next refresh.
    engine.finish_leaving(&v(&a));
    engine.refresh(false);
    assert!(hidden(&a));
}

#[test]
fn an_item_renamed_on_its_way_out_stays_shown_under_its_new_name() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    engine.show_before_leaving(&v(&a));
    let renamed = a.replace("a.txt", "renamed.txt");
    std::fs::rename(&a, &renamed).unwrap();
    engine.on_renamed(&a, &renamed, true);
    assert_eq!(engine.layout().nooks[0].items, v(&renamed));
    assert!(journal_has(&engine, &renamed));

    engine.refresh(false);
    assert!(!hidden(&renamed), "still on its way out");
    engine.finish_leaving(&v(&renamed));
    engine.refresh(false);
    assert!(hidden(&renamed));
}

#[test]
fn nookerys_own_rename_to_a_temporary_looking_name_keeps_its_place() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let b = h.new_file("b.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a, &b])]);
    let renamed = a.replace("a.txt", "~draft.txt");
    std::fs::rename(&a, &renamed).unwrap();
    engine.on_renamed(&a, &renamed, true);
    assert_eq!(
        engine.layout().nooks[0].items,
        vec![renamed.clone(), b.clone()]
    );
    assert!(journal_has(&engine, &renamed) && hidden(&renamed));
    // The watcher's report of the same rename changes nothing.
    engine.on_renamed(&a, &renamed, false);
    engine.tick();
    assert_eq!(engine.layout().nooks[0].items, vec![renamed.clone(), b]);
}

/// Another app's drop target that does its work on a thread of its own after the drag has
/// ended (as Explorer can): it reads the files off the data object, as any target would, and
/// copies or moves them into `folder` a moment later.
fn drop_later(paths: &[String], folder: &str, copy: bool) -> std::thread::JoinHandle<Vec<String>> {
    let data = nookery_win::dragdrop::data_object(paths, true);
    let files = nookery_win::dragdrop::files(&data);
    assert_eq!(files, paths);
    let folder = folder.to_owned();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        files
            .iter()
            .map(|f| {
                let to = join(&folder, Path::new(f).file_name().unwrap().to_str().unwrap());
                if copy {
                    fs::copy(f, &to).unwrap(); // copies the attributes too, hidden included
                } else {
                    fs::rename(f, &to).unwrap();
                }
                to
            })
            .collect()
    })
}

#[test]
fn a_copy_dragged_to_another_app_arrives_visible_and_the_item_stays_in_its_nook() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);

    assert!(engine.prepare_drag_out(&v(&a)));
    let work = drop_later(&v(&a), &h.elsewhere(), true);
    // The drag has ended; the other app is still working.
    engine.finish_drag_out(&v(&a), false, true);
    assert!(
        !hidden(&a),
        "still shown while the other app may be copying it"
    );
    assert!(engine.has_pending_work());

    let copies = work.join().unwrap();
    assert!(!hidden(&copies[0]), "the copy arrived visible");

    h.later(5.0);
    engine.tick();
    assert!(!hidden(&a));
    h.later(6.0);
    engine.tick();
    assert!(hidden(&a), "hidden again once things settled");
    assert_eq!(items(&engine, "n"), v(&a));
    assert!(journal_has(&engine, &a));
    assert!(!hidden(&copies[0]));
    assert!(!engine.has_pending_work());
}

#[test]
fn a_change_to_a_handed_off_item_waits_longer_before_it_is_hidden_again() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    engine.prepare_drag_out(&v(&a));
    engine.finish_drag_out(&v(&a), false, true);

    h.later(8.0);
    engine.on_desktop_change(change(DesktopChangeKind::Created, &a, None));
    h.later(8.0);
    engine.tick();
    assert!(!hidden(&a), "the settle time counts from the last change");
    h.later(3.0);
    engine.tick();
    assert!(hidden(&a));
    assert_eq!(items(&engine, "n"), v(&a));
}

#[test]
fn a_move_dragged_to_another_app_leaves_visible_and_leaves_its_nook() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let b = h.new_file("b.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a, &b])]);

    engine.prepare_drag_out(&v(&a));
    let work = drop_later(&v(&a), &h.elsewhere(), false);
    engine.finish_drag_out(&v(&a), false, true);
    assert!(!hidden(&a));
    assert!(hidden(&b), "only the dragged item stays shown");

    let moved = work.join().unwrap();
    assert!(!hidden(&moved[0]), "it arrived visible");
    engine.on_desktop_change(change(DesktopChangeKind::Deleted, &a, None));
    h.later(3.0);
    engine.tick();
    h.later(20.0);
    engine.tick();

    assert_eq!(items(&engine, "n"), v(&b));
    assert!(!journal_has(&engine, &a));
    assert!(!hidden(&moved[0]));
    assert!(hidden(&b));
    assert!(!engine.has_pending_work());
}

#[test]
fn a_cancelled_drag_hides_its_items_again_at_once() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    engine.prepare_drag_out(&v(&a));
    engine.finish_drag_out(&v(&a), false, false);
    assert!(hidden(&a));
    assert_eq!(items(&engine, "n"), v(&a));
    assert!(!engine.has_pending_work());
}
