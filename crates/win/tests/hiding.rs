//! Works only in throwaway folders standing in for the two desktop folders. The exceptions are
//! `the_current_desktop_folders_both_exist` and `the_admin_helpers_folders_keep_the_shared_desktop`,
//! which only read where they are.

// One-item lists are written `&[x.clone()]`, as the plan's Review Focus test writes them.
#![allow(clippy::cloned_ref_to_slice_refs)]

mod common;

use common::{COMPRESSED, HIDDEN, NORMAL, READONLY, REPARSE_POINT, SYSTEM, Sandbox, attributes};
use nookery_win::desktop_folders::DesktopFolders;
use nookery_win::hider;
use nookery_win::identity::{self, Lookup};
use std::fs;
use std::path::Path;

const ERROR_FILE_NOT_FOUND: u32 = 2;

#[test]
fn hiding_flips_only_the_hidden_flag_and_showing_flips_it_back() {
    let sb = Sandbox::new();
    let file = sb.new_file("notes.txt", "user");
    sb.set_attributes(&file, READONLY);
    let folder = sb.new_folder("Projects", "user");

    let hid = hider::set_hidden(&[file.clone(), folder.clone()], true);

    assert_eq!(hid.done, [file.clone(), folder.clone()]);
    assert!(hider::is_hidden(&file) && hider::is_hidden(&folder));
    assert_ne!(attributes(&file) & READONLY, 0); // nothing else changed
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");

    hider::set_hidden(&[file.clone(), folder.clone()], false);
    assert!(!(hider::is_hidden(&file) || hider::is_hidden(&folder)));
    sb.set_attributes(&file, NORMAL);
}

#[test]
fn a_folder_link_is_hidden_itself_and_its_target_is_left_alone() {
    let sb = Sandbox::new();
    let target = sb.elsewhere();
    let link = format!(r"{}\Projects link", sb.user());
    sb.junction(&link, &target);

    let hid = hider::set_hidden(&[link.clone()], true);

    assert_eq!(hid.done, [link.clone()]);
    assert!(hider::is_hidden(&link));
    assert_ne!(attributes(&link) & REPARSE_POINT, 0); // still a link
    assert!(!hider::is_hidden(&target));
    hider::set_hidden(&[link.clone()], false);
    assert!(!hider::is_hidden(&link));

    fs::remove_dir(&link).unwrap(); // the link itself, never its target
}

#[test]
fn a_compressed_file_stays_compressed() {
    let sb = Sandbox::new();
    let file = sb.new_file("big.log", "user");
    sb.compress(&file);

    hider::set_hidden(&[file.clone()], true);

    assert!(hider::is_hidden(&file));
    assert_ne!(attributes(&file) & COMPRESSED, 0);
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");
}

#[test]
fn a_missing_file_fails_without_stopping_the_rest() {
    let sb = Sandbox::new();
    let real = sb.new_file("a.txt", "user");
    let gone = format!(r"{}\gone.txt", sb.user());

    let result = hider::set_hidden(&[gone.clone(), real.clone()], true);

    assert_eq!(result.done, [real.clone()]);
    assert_eq!(result.failed, [(gone.clone(), ERROR_FILE_NOT_FOUND)]);
    assert!(hider::exists(&real));
    assert!(!hider::exists(&gone));
    assert!(!hider::is_hidden(&gone));
}

/// Not in 0.1.4's tests: a file waiting to be deleted can't be asked for its attributes, but
/// 0.1.4 (through .NET's `FindFirstFile` fallback) still saw it, and so does Nookery.
#[test]
fn a_file_waiting_to_be_deleted_still_exists() {
    let sb = Sandbox::new();
    let file = sb.new_file("leaving.txt", "user");
    sb.set_attributes(&file, HIDDEN);

    let handle = sb.delete_pending(&file);

    assert!(hider::exists(&file));
    assert!(hider::is_hidden(&file));
    drop(handle);
    assert!(!hider::exists(&file));
}

/// The sandbox refuses a user folder that would land outside it, before creating anything.
#[test]
fn the_sandbox_refuses_a_user_folder_outside_itself() {
    // Every escape below points into this folder, so a failure only ever writes here.
    let outside = tempfile::Builder::new()
        .prefix("nookery-win-outside-")
        .tempdir()
        .unwrap();
    let target = outside.path().join("x");
    let absolute = target.to_str().unwrap().to_owned();
    let name = outside.path().file_name().unwrap().to_str().unwrap();
    let dotted = format!(r"..\{name}\x");
    let mut escapes = vec![absolute.clone(), dotted];
    // Rooted (`\Users\...`): resolved on the current drive, so only tried when that is the
    // temp folder's drive.
    let rooted = absolute[2..].to_owned();
    if std::path::absolute(&rooted).is_ok_and(|p| p == target) {
        escapes.push(rooted);
    }

    for nesting in &escapes {
        let made = std::panic::catch_unwind(|| Sandbox::with_user_under(nesting));

        assert!(made.is_err(), "accepted {nesting}");
        assert!(!target.exists(), "created a folder for {nesting}");
    }
}

#[test]
fn the_desktop_shows_everything_that_isnt_hidden_or_a_system_file() {
    let sb = Sandbox::new();
    let folders = sb.folders();
    let a = sb.new_file("a.txt", "user");
    let shared = sb.new_file("Steam.lnk", "shared");
    let hidden = sb.new_file("secret.txt", "user");
    sb.set_attributes(&hidden, HIDDEN);
    let ini = sb.new_file("desktop.ini", "shared");
    sb.set_attributes(&ini, HIDDEN | SYSTEM);
    let dir = sb.new_folder("Work", "user");

    let loose = folders.loose_entries();

    let mut paths: Vec<&str> = loose.iter().map(|e| e.path.as_str()).collect();
    paths.sort();
    let mut expected = [a.as_str(), dir.as_str(), shared.as_str()];
    expected.sort();
    assert_eq!(paths, expected);
    let dirs: Vec<_> = loose.iter().filter(|e| e.path == dir).collect();
    assert!(dirs.len() == 1 && dirs[0].is_directory);
    assert!(folders.is_shared(&shared));
    assert!(
        folders.is_on_desktop(&a)
            && !folders.is_on_desktop(&format!(r"{}\elsewhere.txt", sb.root()))
    );
}

/// Review Focus 5: a deep OneDrive Desktop plus a long name. Win32 calls fail on paths over
/// 260 characters without the `\\?\` prefix.
#[test]
fn items_with_paths_over_260_characters_hide_show_and_keep_their_identity() {
    let nesting = ["a", "b", "c", "d"].map(|c| c.repeat(50)).join(r"\");
    let sb = Sandbox::with_user_under(&nesting);
    let long = sb.new_file(&format!("{}.txt", "n".repeat(120)), &sb.user());
    assert!(long.chars().count() > 300);

    let r = hider::set_hidden(&[long.clone()], true);
    assert_eq!(r.done, vec![long.clone()]);
    assert!(hider::is_hidden(&long));
    let id = identity::of(&long).expect("identity");
    assert_eq!(
        identity::locate(&id, &[&sb.user()]),
        Lookup::Found(long.clone())
    );
    hider::set_hidden(&[long.clone()], false);
    assert!(!hider::is_hidden(&long));
}

/// Not in 0.1.4's tests: an item this account may not change (as Windows sets up shortcuts
/// shared by all users) is left for the admin helper, not reported as a failure.
#[test]
fn an_item_this_account_may_not_change_needs_admin() {
    let sb = Sandbox::new();
    let shortcut = sb.new_file("Game.lnk", "shared");
    sb.deny_write_attributes(&shortcut);

    let hid = hider::set_hidden(&[shortcut.clone()], true);

    assert_eq!(hid.need_admin, [shortcut.clone()]);
    assert!(hid.done.is_empty() && hid.failed.is_empty());
    assert!(!hider::is_hidden(&shortcut));

    sb.allow_write_attributes(&shortcut);
    assert_eq!(
        hider::set_hidden(&[shortcut.clone()], true).done,
        [shortcut.clone()]
    );
    assert!(hider::is_hidden(&shortcut));
}

/// Not in 0.1.4's tests: an item whose only attribute is Hidden comes back, though clearing it
/// leaves no attributes at all.
#[test]
fn showing_an_item_whose_only_attribute_is_hidden_brings_it_back() {
    let sb = Sandbox::new();
    let file = sb.new_file("notes.txt", "user");
    sb.set_attributes(&file, HIDDEN);

    let shown = hider::set_hidden(&[file.clone()], false);

    assert_eq!(shown.done, [file.clone()]);
    assert!(!hider::is_hidden(&file));
}

/// The only test that touches the real Desktop folders, and it only asks where they are.
#[test]
fn the_current_desktop_folders_both_exist() {
    let folders = DesktopFolders::current().expect("desktop folders");

    assert!(Path::new(&folders.user).is_dir());
    assert!(Path::new(&folders.shared).is_dir());
}

/// Reads only. The admin helper's folders keep the shared Desktop, and keep the user Desktop
/// only when it sits inside the user's profile.
#[test]
fn the_admin_helpers_folders_keep_the_shared_desktop() {
    let plain = DesktopFolders::current().unwrap();
    let admin = DesktopFolders::current_for_admin().unwrap();

    assert_eq!(admin.shared, plain.shared);
    assert!(admin.user == plain.user || admin.user.is_empty());
}
