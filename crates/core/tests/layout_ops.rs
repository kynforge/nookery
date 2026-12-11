mod common;

use common::group;
use nookery_core::model::{Layout, NookKind};
use nookery_core::paths::PathKey;

fn layout(nooks: Vec<nookery_core::model::Nook>) -> Layout {
    Layout {
        nooks,
        ..Layout::default()
    }
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

#[test]
fn adding_items_moves_them_out_of_any_other_nook() {
    let layout = layout(vec![
        group("a", &[r"C:\D\x.txt", r"C:\D\y.txt"]),
        group("b", &[]),
    ]);

    let next = layout.add_items("b", &s(&[r"c:\d\X.TXT"]), None);

    assert_eq!(next.find("a").unwrap().items, s(&[r"C:\D\y.txt"]));
    assert_eq!(next.find("b").unwrap().items, s(&[r"c:\d\X.TXT"]));
}

#[test]
fn adding_inserts_at_the_drop_position_and_ignores_duplicates() {
    let layout = layout(vec![group("a", &["1", "2", "3"])]);

    let next = layout.add_items("a", &s(&["9", "2"]), Some(1));

    assert_eq!(next.find("a").unwrap().items, s(&["1", "9", "2", "3"]));
}

#[test]
fn folder_nooks_never_collect_items() {
    let mut folder = group("a", &[]);
    folder.kind = NookKind::Folder;
    folder.folder_path = Some(r"C:\Downloads".into());
    let layout = layout(vec![folder]);

    assert!(
        layout
            .add_items("a", &s(&[r"C:\D\x.txt"]), None)
            .find("a")
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn deleting_a_nook_releases_its_items() {
    let layout = layout(vec![group("a", &["1", "2"]), group("b", &["3"])]);

    let (next, released) = layout.delete("a");

    assert_eq!(
        next.nooks.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(released, s(&["1", "2"]));
}

#[test]
fn renamed_files_keep_their_place() {
    let layout = layout(vec![group("a", &[r"C:\D\1.txt", r"C:\D\2.txt"])]);

    let next = layout.rename_item(r"c:\d\1.TXT", r"C:\D\one.txt");

    assert_eq!(
        next.find("a").unwrap().items,
        s(&[r"C:\D\one.txt", r"C:\D\2.txt"])
    );
}

#[test]
fn claimed_paths_map_every_group_item_to_its_nook() {
    let mut folder = group("f", &[]);
    folder.kind = NookKind::Folder;
    folder.folder_path = Some("x".into());
    let layout = layout(vec![group("a", &["1"]), group("b", &["2", "3"]), folder]);

    let claimed = layout.claimed();

    assert_eq!(claimed.len(), 3);
    assert_eq!(claimed[&PathKey::from("3")], "b");
    assert!(claimed.contains_key(&PathKey::from("1")));
}
