//! `nookery.exe` run for real, always with `NOOKERY_SANDBOX` set to a throwaway folder, so it
//! never touches a real desktop or data folder. A release build ignores the sandbox, so
//! these tests exist only in debug builds.

#![cfg(debug_assertions)]

use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{Layout, Nook, Placement, Rect};
use nookery_win::elevated;
use nookery_win::hider;
use nookery_win::instance::{self, Instance};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::mpsc;
use std::time::Duration;
use tempfile::TempDir;

const HIDDEN: u32 = 0x2;

fn sandbox() -> TempDir {
    let sb = tempfile::Builder::new()
        .prefix("nookery-cli-")
        .tempdir()
        .unwrap();
    for d in ["user", "shared", "elsewhere"] {
        fs::create_dir(sb.path().join(d)).unwrap();
    }
    sb
}

fn nookery(sb: &TempDir, args: &[&str]) -> ExitStatus {
    Command::new(env!("CARGO_BIN_EXE_nookery"))
        .args(args)
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .status()
        .expect("run nookery.exe")
}

fn file(sb: &TempDir, folder: &str, name: &str) -> String {
    let path = sb.path().join(folder).join(name);
    fs::write(&path, "x").unwrap();
    path.to_str().unwrap().to_owned()
}

fn data(sb: &TempDir, name: &str) -> PathBuf {
    sb.path().join("data").join(name)
}

fn load_layout(sb: &TempDir) -> Layout {
    json_file::load(&data(sb, "layout.json"), || panic!("no layout"), &|_| {}).unwrap()
}

fn load_journal(sb: &TempDir) -> HiddenJournal {
    json_file::load(&data(sb, "hidden.json"), || panic!("no journal"), &|_| {}).unwrap()
}

fn nook(id: &str, items: &[&str]) -> Nook {
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 300.0,
        height: 200.0,
    };
    Nook {
        id: id.to_owned(),
        title: id.to_owned(),
        kind: Default::default(),
        folder_path: None,
        items: items.iter().map(|s| s.to_string()).collect(),
        placement: Placement {
            display_id: "D".to_owned(),
            display_bounds: rect,
            rect,
        },
        rolled_up: false,
        tint: Default::default(),
        icon_size: Default::default(),
        sort: Default::default(),
        collects: None,
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

fn set_hidden(path: &str) {
    assert_eq!(hider::set_hidden(&[path.to_owned()], true).done.len(), 1);
    assert_ne!(
        std::os::windows::fs::MetadataExt::file_attributes(&fs::metadata(path).unwrap()) & HIDDEN,
        0
    );
}

#[test]
fn release_all_shows_every_hidden_item_and_empties_the_layout() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    set_hidden(&a);
    let layout = Layout {
        nooks: vec![nook("n", &[&a])],
        ..Layout::default()
    };
    json_file::save(&data(&sb, "layout.json"), &layout).unwrap();
    json_file::save(
        &data(&sb, "hidden.json"),
        &HiddenJournal::empty().with(&a, "n", None),
    )
    .unwrap();

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(0));

    assert!(!hider::is_hidden(&a));
    assert!(load_layout(&sb).nooks.is_empty());
    assert!(load_journal(&sb).entries.is_empty());
}

/// Not in the plan's list: a journal that can't be read stops the release, and is left as it
/// was, rather than being taken as empty and overwritten.
#[test]
fn release_all_leaves_a_journal_it_cant_read_alone() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    set_hidden(&a);
    json_file::save(
        &data(&sb, "hidden.json"),
        &HiddenJournal::empty().with(&a, "n", None),
    )
    .unwrap();
    let before = fs::read(data(&sb, "hidden.json")).unwrap();
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(data(&sb, "hidden.json"))
            .unwrap()
    };

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(1));
    drop(held);

    assert_eq!(fs::read(data(&sb, "hidden.json")).unwrap(), before);
    assert!(hider::is_hidden(&a));
}

#[test]
fn set_hidden_hides_files_on_the_sandbox_desktop() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    let list = sb.path().join("list.txt");
    elevated::write_request(&list, std::slice::from_ref(&a), &[]).unwrap();

    assert_eq!(
        nookery(&sb, &[elevated::VERB, list.to_str().unwrap()]).code(),
        Some(0)
    );
    assert!(hider::is_hidden(&a));
}

#[test]
fn set_hidden_leaves_files_off_the_desktop_alone() {
    let sb = sandbox();
    let b = file(&sb, "elsewhere", "b.txt");
    let list = sb.path().join("list.txt");
    elevated::write_request(&list, std::slice::from_ref(&b), &[]).unwrap();

    assert_eq!(
        nookery(&sb, &[elevated::VERB, list.to_str().unwrap()]).code(),
        Some(3)
    );
    assert!(!hider::is_hidden(&b));
}

/// Not in the plan's list: a journal that can't be parsed is set aside, so release-all can't
/// know what it listed and doesn't report success.
#[test]
fn release_all_reports_failure_when_the_journal_was_unreadable() {
    let sb = sandbox();
    fs::create_dir_all(sb.path().join("data")).unwrap();
    fs::write(data(&sb, "hidden.json"), "{ not json").unwrap();

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(1));
    assert!(data(&sb, "hidden.json.bad").exists());
}

/// The running copy, played by the test: it holds the sandbox's lock until `on_exit` (when
/// `closes`) or until the test ends.
struct Running {
    slot: std::sync::Arc<std::sync::Mutex<Option<Instance>>>,
    shown: mpsc::Receiver<()>,
    exited: mpsc::Receiver<()>,
    /// Whether `watched` was still hidden when the copy was asked to exit.
    hidden_at_exit: mpsc::Receiver<bool>,
}

fn running_copy(sb: &TempDir, closes: bool, watched: Option<String>) -> Running {
    let slot: std::sync::Arc<std::sync::Mutex<Option<Instance>>> = Default::default();
    let in_exit = slot.clone();
    let (shown_tx, shown) = mpsc::channel();
    let (exited_tx, exited) = mpsc::channel();
    let (hidden_tx, hidden_at_exit) = mpsc::channel();
    let held = Instance::acquire(
        &instance::sandbox_name(sb.path()),
        move || {
            let _ = shown_tx.send(());
        },
        move || {
            if let Some(path) = &watched {
                let _ = hidden_tx.send(hider::is_hidden(path));
            }
            let _ = exited_tx.send(());
            if closes {
                in_exit.lock().unwrap().take();
            }
        },
    )
    .unwrap()
    .expect("the test's copy gets the lock");
    *slot.lock().unwrap() = Some(held);
    Running {
        slot,
        shown,
        exited,
        hidden_at_exit,
    }
}

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn release_all_closes_a_running_copy_first() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    set_hidden(&a);
    json_file::save(
        &data(&sb, "layout.json"),
        &Layout {
            nooks: vec![nook("n", &[&a])],
            ..Layout::default()
        },
    )
    .unwrap();
    json_file::save(
        &data(&sb, "hidden.json"),
        &HiddenJournal::empty().with(&a, "n", None),
    )
    .unwrap();
    let running = running_copy(&sb, true, Some(a.clone()));

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(0));

    running.exited.recv_timeout(WAIT).expect("asked to exit");
    // The copy was closed before anything was shown.
    assert!(running.hidden_at_exit.recv_timeout(WAIT).unwrap());
    assert!(running.slot.lock().unwrap().is_none());
    assert!(!hider::is_hidden(&a));
    assert!(load_layout(&sb).nooks.is_empty());
}

#[test]
fn release_all_changes_nothing_when_a_running_copy_wont_close() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    set_hidden(&a);
    json_file::save(
        &data(&sb, "layout.json"),
        &Layout {
            nooks: vec![nook("n", &[&a])],
            ..Layout::default()
        },
    )
    .unwrap();
    json_file::save(
        &data(&sb, "hidden.json"),
        &HiddenJournal::empty().with(&a, "n", None),
    )
    .unwrap();
    let running = running_copy(&sb, false, None);

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(1));

    running.exited.recv_timeout(WAIT).expect("asked to exit");
    assert!(hider::is_hidden(&a));
    assert_eq!(load_layout(&sb).nooks.len(), 1);
    assert_eq!(load_journal(&sb).entries.len(), 1);
}

#[test]
fn a_second_start_asks_the_running_copy_to_show_itself_and_exits() {
    let sb = sandbox();
    let running = running_copy(&sb, true, None);

    assert_eq!(nookery(&sb, &[]).code(), Some(0));

    running.shown.recv_timeout(WAIT).expect("asked to show");
    assert!(running.slot.lock().unwrap().is_some());
}

#[test]
fn a_debug_start_without_a_sandbox_exits_before_touching_the_data_folder() {
    let local = tempfile::Builder::new()
        .prefix("nookery-local-")
        .tempdir()
        .unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .env_remove("NOOKERY_SANDBOX")
        .env("LOCALAPPDATA", local.path())
        .env("NOOKERY_OLD_NOOKS_ROOT", local.path())
        .status()
        .unwrap();

    assert_ne!(status.code(), Some(0));
    assert_eq!(fs::read_dir(local.path()).unwrap().count(), 0);
}

#[test]
fn a_start_while_old_nooks_is_installed_without_a_ui_writes_no_data_and_exits_2() {
    let sb = sandbox();
    let old = tempfile::Builder::new()
        .prefix("nookery-old-")
        .tempdir()
        .unwrap();
    // A fake 0.1.4 install: its exe, as an empty file.
    let current = old.path().join("Clearpane.Nooks").join("current");
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join("Nooks.exe"), b"").unwrap();

    // Guard mode shows Welcome in the UI process: with none to start here, it exits 2 at
    // once (`tests/ui.rs` covers guard mode with a stub UI).
    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .env("NOOKERY_SANDBOX", sb.path())
        .env("NOOKERY_OLD_NOOKS_ROOT", old.path())
        .env("NOOKERY_UI_EXE", sb.path().join("no-ui.exe"))
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(2));
    // Only the log of why: no data file.
    let data: Vec<_> = fs::read_dir(sb.path().join("data"))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(data.iter().all(|n| n == "logs"), "{data:?}");
}

#[test]
fn the_built_exe_runs_per_monitor_v2() {
    let out = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .arg("--dpi-awareness")
        .output()
        .expect("run nookery.exe");

    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "per-monitor-v2"
    );
}
