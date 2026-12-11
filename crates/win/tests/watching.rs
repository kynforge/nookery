//! Works only in throwaway folders.

use nookery_win::watcher::{DesktopChange, DesktopChangeKind, DesktopWatcher};
use std::fs;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

fn folder() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("nookery-watch-")
        .tempdir()
        .unwrap()
}

fn watch(dir: &str) -> (DesktopWatcher, Receiver<DesktopChange>) {
    let (send, receive) = mpsc::channel();
    let watcher = DesktopWatcher::start(
        &[dir.to_owned()],
        Box::new(move |c| {
            let _ = send.send(c);
        }),
    )
    .unwrap();
    (watcher, receive)
}

fn next(changes: &Receiver<DesktopChange>) -> DesktopChange {
    changes
        .recv_timeout(Duration::from_secs(5))
        .expect("No change reported.")
}

fn change(kind: DesktopChangeKind, path: &str, old: Option<&str>) -> DesktopChange {
    DesktopChange {
        kind,
        path: path.to_owned(),
        old_path: old.map(str::to_owned),
    }
}

#[test]
fn creations_renames_and_deletions_are_reported_with_their_paths() {
    let dir = folder();
    let root = dir.path().to_str().unwrap();
    let (_watcher, changes) = watch(root);
    let a = format!(r"{root}\a.txt");
    let b = format!(r"{root}\b.txt");

    fs::write(&a, "x").unwrap();
    assert_eq!(next(&changes), change(DesktopChangeKind::Created, &a, None));

    fs::rename(&a, &b).unwrap();
    assert_eq!(
        next(&changes),
        change(DesktopChangeKind::Renamed, &b, Some(&a))
    );

    fs::remove_file(&b).unwrap();
    assert_eq!(next(&changes), change(DesktopChangeKind::Deleted, &b, None));
}

#[test]
fn hiding_an_item_is_not_reported_as_a_change() {
    let dir = folder();
    let root = dir.path().to_str().unwrap();
    let a = format!(r"{root}\a.txt");
    fs::write(&a, "x").unwrap();
    let (_watcher, changes) = watch(root);

    nookery_win::hider::set_hidden(&[a], true);

    assert!(changes.recv_timeout(Duration::from_millis(500)).is_err());
}

/// Not in 0.1.4: the same folder spelled twice is watched once, and dropping the watcher
/// stops it.
#[test]
fn a_folder_named_twice_is_reported_once_and_dropping_stops_the_watcher() {
    let dir = folder();
    let root = dir.path().to_str().unwrap();
    let (send, changes) = mpsc::channel();
    let watcher = DesktopWatcher::start(
        &[
            root.to_owned(),
            root.to_uppercase(),
            format!(r"{root}\missing"),
        ],
        Box::new(move |c| {
            let _ = send.send(c);
        }),
    )
    .unwrap();

    fs::write(format!(r"{root}\a.txt"), "x").unwrap();
    assert_eq!(next(&changes).kind, DesktopChangeKind::Created);
    assert!(changes.recv_timeout(Duration::from_millis(300)).is_err());

    drop(watcher);
    fs::write(format!(r"{root}\b.txt"), "x").unwrap();
    assert!(changes.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn more_folders_than_one_wait_can_cover_are_refused() {
    let dirs: Vec<_> = (0..=nookery_win::watcher::MAX_FOLDERS)
        .map(|_| folder())
        .collect();
    let paths: Vec<String> = dirs
        .iter()
        .map(|d| d.path().to_str().unwrap().to_owned())
        .collect();

    assert!(DesktopWatcher::start(&paths, Box::new(|_| {})).is_err());
    assert!(DesktopWatcher::start(&paths[1..], Box::new(|_| {})).is_ok());
}
