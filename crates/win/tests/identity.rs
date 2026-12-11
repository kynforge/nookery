mod common;

use common::Sandbox;
use nookery_core::paths::same;
use nookery_win::identity::{self, Lookup};
use std::fs;

/// Asserts the item was found at `expected`, compared as Windows compares paths.
fn assert_found_at(lookup: Lookup, expected: &str) {
    match lookup {
        Lookup::Found(path) => assert!(
            same(&path, expected),
            "found at {path}, expected {expected}"
        ),
        other => panic!("expected Found({expected}), got {other:?}"),
    }
}

#[test]
fn a_renamed_or_moved_file_is_found_by_its_identity() {
    let sb = Sandbox::new();
    let dir = sb.user();
    let original = sb.new_file("report.docx", &dir);
    let id = identity::of(&original).expect("identity");

    let renamed = format!(r"{dir}\final.docx");
    fs::rename(&original, &renamed).unwrap();
    assert_found_at(identity::locate(&id, &[&original]), &renamed);

    let moved = format!(r"{}\final.docx", sb.new_folder("Documents", &dir));
    fs::rename(&renamed, &moved).unwrap();
    assert_found_at(identity::locate(&id, &[&original]), &moved);
}

#[test]
fn a_folder_link_has_its_own_identity_not_its_targets() {
    let sb = Sandbox::new();
    let dir = sb.user();
    let target = sb.new_folder("Projects", &dir);
    let link = format!(r"{dir}\Projects link");
    sb.junction(&link, &target);
    let renamed = format!(r"{dir}\Work");

    let id = identity::of(&link).expect("identity");

    assert_ne!(identity::of(&target), Some(id.clone()));
    fs::rename(&link, &renamed).unwrap();
    assert_found_at(identity::locate(&id, &[&link]), &renamed);

    fs::remove_dir(&renamed).unwrap(); // the link itself, never its target
}

#[test]
fn folders_have_identities_too() {
    let sb = Sandbox::new();
    let dir = sb.user();
    let folder = sb.new_folder("Projects", &dir);
    let id = identity::of(&folder);

    fs::rename(&folder, format!(r"{dir}\Work")).unwrap();

    assert_found_at(
        identity::locate(&id.expect("identity"), &[&folder]),
        &format!(r"{dir}\Work"),
    );
}

#[test]
fn a_deleted_file_is_gone() {
    let sb = Sandbox::new();
    let path = sb.new_file("gone.txt", &sb.user());
    let id = identity::of(&path);

    fs::remove_file(&path).unwrap();

    assert_eq!(
        identity::locate(&id.expect("identity"), &[&path]),
        Lookup::Gone
    );
}

#[test]
fn nonsense_identities_and_missing_paths_give_nothing() {
    let sb = Sandbox::new();
    let dir = sb.user();

    assert_eq!(identity::of(&format!(r"{dir}\nope.txt")), None);
    assert_eq!(identity::locate("not-an-id", &[&dir]), Lookup::Unknown);
}

#[test]
fn an_identity_from_a_drive_that_cant_be_reached_is_unknown_not_gone() {
    // A network desktop, or a drive that's been removed: Nookery can't look, which is not the
    // same as the item being gone.
    let sb = Sandbox::new();

    assert_eq!(
        identity::locate("00000001:0000000000000001", &[&sb.user()]),
        Lookup::Unknown
    );
}

#[test]
fn a_desktop_reached_through_a_folder_link_finds_its_items_under_the_link() {
    let sb = Sandbox::new();
    let dir = sb.user();
    let real = sb.new_folder("D-drive desktop", &dir);
    let desktop = format!(r"{dir}\Desktop"); // e.g. the Desktop folder linked to another drive to save space
    sb.junction(&desktop, &real);
    let original = sb.new_file("a.txt", &desktop);
    let id = identity::of(&original).expect("identity");
    fs::rename(&original, format!(r"{desktop}\b.txt")).unwrap();

    let found = identity::locate(&id, &[&original]);

    assert!(matches!(found, Lookup::Found(_)));
    assert_found_at(found, &format!(r"{desktop}\b.txt"));

    fs::remove_dir(&desktop).unwrap(); // the link itself, never its target
}
