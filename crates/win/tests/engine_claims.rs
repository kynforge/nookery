//! The safety engine claiming and releasing items, on real files in throwaway folders, with a
//! fake clock. The promise under test: nothing Nookery hid ends up invisible outside a nook.

mod common;

use common::{HIDDEN, Harness, hidden, items, journal_has, nook};
use nookery_core::journal::HiddenJournal;
use nookery_core::model::Layout;
use nookery_core::paths::PathKey;
use nookery_win::desktop_folders::DesktopFolders;
use nookery_win::engine::{DesktopEngine, EngineDeps};
use nookery_win::{hider, identity};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

fn v(p: &str) -> Vec<String> {
    vec![p.to_owned()]
}

#[test]
fn claiming_hides_an_item_and_records_its_identity_and_releasing_shows_it_again() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[])]);

    engine.change(|l| l.add_items("n", &v(&a), None), false);
    assert!(hidden(&a));
    assert!(engine.journal().id_of(&a).is_some());
    assert_eq!(h.saved_layout.borrow().as_ref(), Some(engine.layout()));

    assert!(engine.release(&v(&a)));
    assert!(!hidden(&a));
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn a_shared_item_stays_in_its_nook_when_the_admin_prompt_is_declined() {
    let h = Harness::new();
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    let mut engine = h.started(vec![nook("n", None, &[&shortcut])]);
    assert!(hidden(&shortcut));
    h.deny(&shortcut); // as Windows does for shortcuts shared by all users

    assert!(!engine.release(&v(&shortcut)));

    assert_eq!(items(&engine, "n"), v(&shortcut));
    assert!(hidden(&shortcut));
    assert!(
        h.admin_calls
            .borrow()
            .iter()
            .any(|(_, show)| show.contains(&shortcut))
    );
}

#[test]
fn a_shared_item_windows_wont_let_nookery_hide_is_reported_as_still_showing() {
    let h = Harness::new();
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    h.deny(&shortcut);
    let mut engine = h.started(vec![nook("n", None, &[])]);

    engine.change(|l| l.add_items("n", &v(&shortcut), None), true);

    assert!(!hidden(&shortcut));
    assert!(
        engine
            .still_showing()
            .contains(&PathKey::from(shortcut.as_str()))
    );
    assert!(
        h.admin_calls
            .borrow()
            .iter()
            .any(|(hide, _)| hide.contains(&shortcut))
    );
    // Never recorded as hidden, so never wrongly "released".
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn hidden_items_in_a_nook_missing_from_the_journal_are_adopted_so_releasing_shows_them() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    h.sb.set_attributes(&a, HIDDEN);
    let mut engine = h.started(vec![nook("n", None, &[&a])]);
    assert!(journal_has(&engine, &a));

    engine.release(&v(&a));

    assert!(!hidden(&a));
}

#[test]
fn a_journal_without_identities_gets_them_at_start() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    h.sb.set_attributes(&a, HIDDEN);
    let layout = Layout {
        nooks: vec![nook("n", None, &[&a])],
        ..Layout::default()
    };
    let mut engine = h.engine(
        Some(layout),
        Some(HiddenJournal::empty().with(&a, "n", None)),
    );

    engine.start();

    assert_eq!(engine.journal().id_of(&a), identity::of(&a).as_deref());
}

#[test]
fn releasing_everything_shows_the_users_own_items_even_when_the_admin_prompt_is_declined() {
    let h = Harness::new();
    let mine = h.new_file("notes.txt", None);
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    let mut engine = h.started(vec![nook("n", None, &[&mine, &shortcut])]);
    h.deny(&shortcut);

    assert!(!engine.release_everything());

    assert!(!hidden(&mine));
    assert!(!journal_has(&engine, &mine));
    assert!(hidden(&shortcut));
    // It stays in its nook, so it's never hidden outside one.
    assert_eq!(items(&engine, "n"), v(&shortcut));
}

#[test]
fn releasing_everything_shows_the_users_own_items_before_asking_for_admin_rights() {
    let h = Harness::new();
    let mine = h.new_file("notes.txt", None);
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    let mut engine = h.started(vec![nook("n", None, &[&mine, &shortcut])]);
    h.deny(&shortcut);
    let mine_already_back = Rc::new(RefCell::new(false));
    {
        let (back, mine, saved) = (
            mine_already_back.clone(),
            mine.clone(),
            h.saved_journal.clone(),
        );
        *h.on_admin.borrow_mut() = Some(Box::new(move |_, _| {
            let recorded = saved
                .borrow()
                .as_ref()
                .is_some_and(|j| j.entries.contains_key(&PathKey::from(mine.as_str())));
            *back.borrow_mut() = !hidden(&mine) && !recorded;
            false
        }));
    }

    engine.release_everything();

    // A prompt nobody answers (and an uninstaller giving up on it) can't hold them back.
    assert!(*mine_already_back.borrow());
}

#[test]
fn an_item_is_recorded_in_the_journal_before_it_is_hidden() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[])]);
    let recorded_while_visible = Rc::new(RefCell::new(false));
    {
        let (seen, a) = (recorded_while_visible.clone(), a.clone());
        *h.on_save_journal.borrow_mut() = Some(Box::new(move |j| {
            if j.entries.contains_key(&PathKey::from(a.as_str())) && !hidden(&a) {
                *seen.borrow_mut() = true;
            }
            Ok(())
        }));
    }

    engine.change(|l| l.add_items("n", &v(&a), None), false);

    // So a crash at any moment can't leave it hidden without a record.
    assert!(*recorded_while_visible.borrow());
    assert!(hidden(&a));
}

#[test]
fn nothing_is_hidden_while_the_journal_cant_be_saved() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.started(vec![nook("n", None, &[])]);
    *h.on_save_journal.borrow_mut() = Some(Box::new(|_| {
        Err(std::io::Error::from_raw_os_error(112)) // ERROR_DISK_FULL
    }));

    engine.change(|l| l.add_items("n", &v(&a), None), false);

    assert!(!hidden(&a));
}

#[test]
fn shared_items_are_recorded_before_the_admin_prompt() {
    let h = Harness::new();
    let shortcut = h.new_file("Game.lnk", Some(&h.shared()));
    h.deny(&shortcut);
    let mut engine = h.started(vec![nook("n", None, &[])]);
    let recorded_before_prompt = Rc::new(RefCell::new(false));
    {
        let (seen, s, saved) = (
            recorded_before_prompt.clone(),
            shortcut.clone(),
            h.saved_journal.clone(),
        );
        *h.on_admin.borrow_mut() = Some(Box::new(move |hide, _| {
            let recorded = saved
                .borrow()
                .as_ref()
                .is_some_and(|j| j.entries.contains_key(&PathKey::from(s.as_str())));
            *seen.borrow_mut() = hide.contains(&s) && recorded;
            false
        }));
    }

    engine.change(|l| l.add_items("n", &v(&shortcut), None), true);

    assert!(*recorded_before_prompt.borrow());
    // Declined, so in the end it isn't recorded as hidden.
    assert!(engine.journal().entries.is_empty());
}

#[test]
fn hiding_and_showing_shared_items_in_one_change_asks_for_admin_rights_once() {
    let h = Harness::new();
    let leaving = h.new_file("Old game.lnk", Some(&h.shared()));
    let arriving = h.new_file("New game.lnk", Some(&h.shared()));
    let mut engine = h.started(vec![nook("n", None, &[&leaving])]);
    // Both need admin rights from here on, as shortcuts shared by all users do.
    h.deny(&leaving);
    h.deny(&arriving);

    engine.change(
        |l| {
            l.remove_items(&v(&leaving))
                .add_items("n", &v(&arriving), None)
        },
        true,
    );

    let calls = h.admin_calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], (v(&arriving), v(&leaving)));
}

#[test]
fn items_off_the_desktop_never_raise_an_admin_prompt() {
    let h = Harness::new();
    // Say, a hidden shared shortcut that went to the Recycle Bin.
    let stray = h.new_file("Game.lnk", Some(&h.elsewhere()));
    h.sb.set_attributes(&stray, HIDDEN);
    h.deny(&stray);
    let mut engine = h.engine(None, Some(HiddenJournal::empty().with(&stray, "n", None)));
    engine.start();

    engine.refresh(true);

    assert!(
        !h.admin_calls
            .borrow()
            .iter()
            .any(|(hide, show)| hide.contains(&stray) || show.contains(&stray))
    );
    assert_eq!(engine.stuck_count(), 1);
}

#[test]
fn showing_items_before_they_leave_never_touches_ones_the_user_hid_themselves() {
    let h = Harness::new();
    let mine = h.new_file("mine.txt", None);
    let theirs = h.new_file("theirs.txt", None);
    h.sb.set_attributes(&theirs, HIDDEN);
    let mut engine = h.started(vec![nook("n", None, &[&mine])]);

    engine.show_before_leaving(&[mine.clone(), theirs.clone()]);

    assert!(!hidden(&mine));
    assert!(hidden(&theirs));
}

/// `ReleaseEverythingTests` in 0.1.4.
#[test]
fn releasing_everything_shows_every_item_nookery_hid_and_empties_the_layout() {
    let sb = common::Sandbox::new();
    let in_nook = sb.new_file("a.txt", "user");
    let stray_hidden = sb.new_file("b.txt", "user"); // hidden by Nookery earlier, no longer in a nook
    let users_own = sb.new_file("secret.txt", "user");
    sb.set_attributes(&stray_hidden, HIDDEN);
    sb.set_attributes(&users_own, HIDDEN);
    let n = nook("n", None, &[&in_nook]);
    let saved: Rc<RefCell<Option<Layout>>> = Rc::default();
    let saved_by_engine = saved.clone();
    let (user, shared) = (sb.user(), sb.shared());
    let mut engine = DesktopEngine::new(
        Layout {
            nooks: vec![n],
            ..Layout::default()
        },
        HiddenJournal::empty().with(&stray_hidden, "gone", None),
        EngineDeps {
            folders: Box::new(move || DesktopFolders::new(user.clone(), shared.clone())),
            save_layout: Box::new(move |l| {
                *saved_by_engine.borrow_mut() = Some(l.clone());
                Ok(())
            }),
            save_journal: Box::new(|_| Ok(())),
            run_admin: Box::new(|_, _| false),
            keep_tidy: Box::new(|| false),
            clock: Box::new(Instant::now),
            log: Box::new(|_, _| {}),
            on_event: Box::new(|_| {}),
        },
    );
    engine.start();
    assert!(hider::is_hidden(&in_nook));

    assert!(engine.release_everything());

    assert!(!hider::is_hidden(&in_nook));
    assert!(!hider::is_hidden(&stray_hidden));
    assert!(hider::is_hidden(&users_own)); // never Nookery's to show
    assert!(saved.borrow().as_ref().unwrap().nooks.is_empty());
    assert!(engine.journal().entries.is_empty());
}

/// Not in 0.1.4's tests: releasing an item Nookery hid that no nook holds any more (say, one
/// an earlier show failed on) still shows it.
#[test]
fn releasing_an_item_no_nook_holds_still_shows_it() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    h.sb.set_attributes(&a, HIDDEN);
    let mut engine = h.engine(
        Some(Layout {
            nooks: vec![nook("n", None, &[])],
            ..Layout::default()
        }),
        Some(HiddenJournal::empty().with(&a, "n", None)),
    );

    assert!(engine.release(&v(&a)));

    assert!(!hidden(&a));
    assert!(!journal_has(&engine, &a));
}

/// Not in 0.1.4's tests: releasing everything starts by catching up, which never hides
/// anything, so an uninstaller stopped part-way can't leave an item hidden that wasn't.
#[test]
fn catching_up_before_a_release_hides_nothing() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    let mut engine = h.engine(
        Some(Layout {
            nooks: vec![nook("n", None, &[&a])],
            ..Layout::default()
        }),
        None,
    );

    engine.catch_up();

    assert!(!hidden(&a));
    assert!(!journal_has(&engine, &a));
    assert!(engine.release_everything());
    assert!(!hidden(&a));
}

/// Not in 0.1.4's tests: a record Nookery has to keep means that item may still be hidden,
/// so the release isn't reported as complete.
#[test]
fn a_kept_record_means_not_everything_is_back() {
    let h = Harness::new();
    let a = h.new_file("a.txt", None);
    h.sb.set_attributes(&a, HIDDEN);
    h.deny(&a);
    let mut engine = h.engine(None, Some(HiddenJournal::empty().with(&a, "n", None)));

    assert!(!engine.release_everything());

    assert!(hidden(&a));
    assert!(journal_has(&engine, &a));
    h.sb.allow_write_attributes(&a);
}
