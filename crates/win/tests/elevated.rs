//! The admin helper's side of a `--set-hidden` run, called directly. `run` raises a UAC
//! prompt, so it has no test here. Works only in throwaway folders.

// One-item lists are written `&[x.clone()]`, as in hiding.rs.
#![allow(clippy::cloned_ref_to_slice_refs)]

mod common;

use common::{HIDDEN, Sandbox};
use nookery_win::elevated::{self, VERB};
use nookery_win::hider;
use std::fs;
use std::path::Path;

fn list_in(sb: &Sandbox) -> String {
    Path::new(&sb.root())
        .join("list.txt")
        .to_str()
        .unwrap()
        .to_owned()
}

fn handle(sb: &Sandbox, list: &str) -> i32 {
    elevated::handle(&[VERB.to_owned(), list.to_owned()], &sb.folders())
}

#[test]
fn the_admin_helper_changes_only_files_directly_on_a_desktop() {
    let sb = Sandbox::new();
    let on_desktop = sb.new_file("Game.lnk", "shared");
    let sub = sb.new_folder("sub", "shared");
    let nested = sb.new_file("deep.lnk", &sub);
    let outside = sb.new_file("outside.txt", "");
    let list = list_in(&sb);
    elevated::write_request(
        Path::new(&list),
        &[on_desktop.clone(), nested.clone(), outside.clone()],
        &[],
    )
    .unwrap();

    let code = handle(&sb, &list);

    assert_eq!(code, 3); // it did what it was allowed to, and says it refused the rest
    assert!(hider::is_hidden(&on_desktop));
    assert!(!hider::is_hidden(&nested));
    assert!(!hider::is_hidden(&outside));
}

#[test]
fn the_admin_helper_reports_success_when_everything_asked_for_was_on_a_desktop() {
    let sb = Sandbox::new();
    let list = list_in(&sb);
    let shared = sb.new_file("Game.lnk", "shared");
    let user = sb.new_file("notes.txt", "user");
    elevated::write_request(Path::new(&list), &[shared, user], &[]).unwrap();

    assert_eq!(handle(&sb, &list), 0);
}

#[test]
fn the_admin_helper_refuses_malformed_requests() {
    let sb = Sandbox::new();
    let folders = sb.folders();
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let missing = Path::new(&sb.root()).join("missing.txt");

    assert_eq!(elevated::handle(&args(&[VERB, "on", "x"]), &folders), 2); // the old form
    assert_eq!(elevated::handle(&args(&[VERB]), &folders), 2);
    assert_eq!(
        elevated::handle(&args(&[VERB, missing.to_str().unwrap()]), &folders),
        2
    );
}

#[test]
fn the_admin_helper_hides_and_shows_in_one_run() {
    let sb = Sandbox::new();
    let to_hide = sb.new_file("New game.lnk", "shared");
    let to_show = sb.new_file("Old game.lnk", "shared");
    sb.set_attributes(&to_show, HIDDEN);
    let list = list_in(&sb);
    elevated::write_request(Path::new(&list), &[to_hide.clone()], &[to_show.clone()]).unwrap();

    assert_eq!(handle(&sb, &list), 0);
    assert!(hider::is_hidden(&to_hide));
    assert!(!hider::is_hidden(&to_show));
}

#[test]
fn the_admin_helper_refuses_lines_it_does_not_understand() {
    let sb = Sandbox::new();
    let shortcut = sb.new_file("Game.lnk", "shared");
    let list = list_in(&sb);
    fs::write(&list, format!("delete\t{shortcut}\r\nhide\t{shortcut}\r\n")).unwrap();

    assert_eq!(handle(&sb, &list), 3);
    assert!(Path::new(&shortcut).exists());
    assert!(hider::is_hidden(&shortcut));
}

/// Not in 0.1.4: the helper runs as administrator, so a folder link on a desktop is left
/// alone, and so is everything it points to.
#[test]
fn the_admin_helper_leaves_a_folder_link_on_a_desktop_alone() {
    let sb = Sandbox::new();
    let target = sb.new_folder("Target", "elsewhere");
    let link = format!(r"{}\Projects link", sb.shared());
    sb.junction(&link, &target);
    let list = list_in(&sb);
    elevated::write_request(Path::new(&list), &[link.clone()], &[]).unwrap();

    assert_eq!(handle(&sb, &list), 3);
    assert!(!hider::is_hidden(&link));
    assert!(!hider::is_hidden(&target));
    fs::remove_dir(&link).unwrap(); // the link itself, never its target
}

/// Not in 0.1.4: a desktop folder reached through a link could be pointed anywhere by an
/// app without admin rights, so the helper changes nothing reached that way.
#[test]
fn the_admin_helper_changes_nothing_reached_through_a_link() {
    let sb = Sandbox::new();
    let real = sb.new_folder("Real desktop", "elsewhere");
    let file = sb.new_file("Game.lnk", &real);
    let linked = format!(r"{}\Linked desktop", sb.root());
    sb.junction(&linked, &real);
    let through_link = format!(r"{linked}\Game.lnk");
    let folders = nookery_win::desktop_folders::DesktopFolders::new(sb.user(), linked.clone());
    let list = list_in(&sb);
    elevated::write_request(Path::new(&list), &[through_link.clone()], &[]).unwrap();

    let code = elevated::handle(&[VERB.to_owned(), list.clone()], &folders);

    assert_eq!(code, 3);
    assert!(!hider::is_hidden(&file));
    fs::remove_dir(&linked).unwrap();
}

#[test]
fn a_request_is_written_as_tab_separated_lines_without_a_bom() {
    let sb = Sandbox::new();
    let list = list_in(&sb);
    let a = format!(r"{}\a.txt", sb.user());
    let b = format!(r"{}\b.txt", sb.shared());

    elevated::write_request(Path::new(&list), &[a.clone()], &[b.clone()]).unwrap();

    assert_eq!(
        fs::read_to_string(&list).unwrap(),
        format!("hide\t{a}\r\nshow\t{b}\r\n")
    );
}

#[test]
fn a_path_holding_a_line_break_is_never_written_into_a_request() {
    let sb = Sandbox::new();
    let list = list_in(&sb);
    let sneaky = format!("{}\\a.txt\r\nshow\tC:\\Windows\\x", sb.user());

    assert!(elevated::write_request(Path::new(&list), &[sneaky], &[]).is_err());
    assert!(!Path::new(&list).exists());
}

#[test]
fn the_admin_helper_hides_a_folder_and_reads_a_list_written_with_a_bom() {
    let sb = Sandbox::new();
    let folder = sb.new_folder("Games", "shared");
    let list = list_in(&sb);
    fs::write(&list, format!("\u{feff}hide\t{folder}\n")).unwrap();

    assert_eq!(handle(&sb, &list), 0);
    assert!(hider::is_hidden(&folder));
    assert!(Path::new(&folder).is_dir());
}

/// Not in 0.1.4: a hard link is another name for a file that could be anywhere on the drive.
#[test]
fn the_admin_helper_leaves_a_hard_link_alone() {
    let sb = Sandbox::new();
    let original = sb.new_file("original.txt", "elsewhere");
    let link = format!(r"{}\linked.txt", sb.shared());
    fs::hard_link(&original, &link).unwrap();
    let list = list_in(&sb);
    elevated::write_request(Path::new(&list), &[link.clone()], &[]).unwrap();

    assert_eq!(handle(&sb, &list), 3);
    assert!(!hider::is_hidden(&original));
}

// ---- the admin list: read without following links ---------------------------------------------

/// The foundation plan's "read the admin list without following links": a list that is a link
/// could be pointed at another account's file, and the helper runs as administrator.
#[test]
fn an_admin_list_that_is_a_junction_is_refused() {
    let sb = Sandbox::new();
    let target = sb.new_folder("Target", "elsewhere");
    let list = list_in(&sb);
    sb.junction(&list, &target);

    assert_eq!(handle(&sb, &list), 2);
    fs::remove_dir(&list).unwrap(); // the link itself
}

#[test]
fn an_admin_list_that_is_a_symbolic_link_is_refused() {
    let sb = Sandbox::new();
    let shortcut = sb.new_file("Game.lnk", "shared");
    let real = format!(r"{}\real list.txt", sb.elsewhere());
    elevated::write_request(Path::new(&real), &[shortcut.clone()], &[]).unwrap();
    let list = list_in(&sb);
    if let Err(e) = std::os::windows::fs::symlink_file(&real, &list) {
        // Making a symbolic link needs Developer Mode or the privilege.
        eprintln!("skipped: can't make a symbolic link here ({e})");
        return;
    }

    assert_eq!(handle(&sb, &list), 2);
    assert!(!hider::is_hidden(&shortcut));
    // The real list, read directly, is fine.
    assert_eq!(handle(&sb, &real), 0);
}

#[test]
fn an_admin_list_with_a_second_name_is_refused() {
    let sb = Sandbox::new();
    let shortcut = sb.new_file("Game.lnk", "shared");
    let real = format!(r"{}\real list.txt", sb.elsewhere());
    elevated::write_request(Path::new(&real), &[shortcut.clone()], &[]).unwrap();
    let list = list_in(&sb);
    fs::hard_link(&real, &list).unwrap();

    assert_eq!(handle(&sb, &list), 2);
    assert!(!hider::is_hidden(&shortcut));
}

// ---- the admin list is always removed ----------------------------------------------------------
//
// `run` raises a UAC prompt, so these go through `run_with` and `run_with_deadline`, which
// write the list into a stand-in for `%TEMP%` and hand it to a fake prompt.

fn temp_in(sb: &Sandbox) -> std::path::PathBuf {
    let temp = Path::new(&sb.root()).join("temp");
    fs::create_dir_all(&temp).unwrap();
    temp
}

fn is_empty(folder: &Path) -> bool {
    fs::read_dir(folder).unwrap().next().is_none()
}

fn no_log(_: &str, _: Option<u32>) {}

#[test]
fn the_admin_list_is_removed_when_the_elevated_run_ends() {
    let sb = Sandbox::new();
    let temp = temp_in(&sb);
    let a = format!(r"{}\a.lnk", sb.shared());
    let b = format!(r"{}\b.lnk", sb.shared());

    let outcome = elevated::run_with(&temp, &[a.clone()], &[b.clone()], &no_log, |list| {
        assert!(list.starts_with(&temp));
        assert_eq!(
            fs::read_to_string(list).unwrap(),
            format!("hide\t{a}\r\nshow\t{b}\r\n")
        );
        elevated::Outcome::Done
    });

    assert_eq!(outcome, elevated::Outcome::Done);
    assert!(is_empty(&temp));
}

#[test]
fn the_admin_list_is_removed_when_the_prompt_is_declined_or_the_run_fails() {
    let sb = Sandbox::new();
    let temp = temp_in(&sb);
    let a = format!(r"{}\a.lnk", sb.shared());

    for told in [elevated::Outcome::Declined, elevated::Outcome::Failed] {
        let outcome = elevated::run_with(&temp, &[a.clone()], &[], &no_log, |list| {
            assert!(list.is_file());
            told
        });
        assert_eq!(outcome, told);
        assert!(is_empty(&temp));
    }
}

#[test]
fn the_admin_list_is_removed_when_the_prompt_times_out_while_its_thread_still_waits() {
    let sb = Sandbox::new();
    let temp = temp_in(&sb);
    let a = format!(r"{}\a.lnk", sb.shared());
    let (started, is_started) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);

    let outcome = elevated::run_with_deadline(&temp, &[a], &[], deadline, no_log, move |list| {
        let _ = started.send(list.is_file());
        // An unanswered prompt: the thread is left behind.
        let _ = released.recv_timeout(std::time::Duration::from_secs(30));
        elevated::Outcome::Done
    });

    assert_eq!(outcome, elevated::Outcome::Unanswered);
    assert!(is_started.recv().unwrap(), "the list was there");
    assert!(
        is_empty(&temp),
        "removed while the waiting thread is still blocked"
    );
    let _ = release.send(());
}

#[test]
fn an_answer_before_the_deadline_is_its_outcome_and_the_list_goes() {
    let sb = Sandbox::new();
    let temp = temp_in(&sb);
    let a = format!(r"{}\a.lnk", sb.shared());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);

    let outcome = elevated::run_with_deadline(&temp, &[a], &[], deadline, no_log, |list| {
        assert!(list.is_file());
        elevated::Outcome::Declined
    });

    assert_eq!(outcome, elevated::Outcome::Declined);
    assert!(is_empty(&temp));
}

#[test]
fn nothing_to_change_writes_no_list() {
    let sb = Sandbox::new();
    let temp = temp_in(&sb);
    let outcome = elevated::run_with(&temp, &[], &[], &no_log, |_| panic!("no prompt"));
    assert_eq!(outcome, elevated::Outcome::Done);
    assert!(is_empty(&temp));
}
