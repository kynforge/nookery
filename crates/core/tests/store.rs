mod common;

use common::{at, at_on, second};
use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{
    Category, Gradient, IconSize, Layout, Look, Nook, NookKind, NookTint, Rect, Settings, SortOrder,
};
use nookery_core::paths::PathKey;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use tempfile::TempDir;

fn sandbox() -> (TempDir, impl Fn(&str) -> PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("nookery-store-")
        .tempdir()
        .unwrap();
    let root = dir.path().to_path_buf();
    (dir, move |name| root.join(name))
}

fn nook(id: &str, title: &str) -> Nook {
    Nook {
        id: id.into(),
        title: title.into(),
        kind: NookKind::Group,
        folder_path: None,
        items: vec![],
        placement: at(0.0, 0.0),
        rolled_up: false,
        tint: NookTint::None,
        icon_size: IconSize::Medium,
        sort: SortOrder::Manual,
        collects: None,
        sort_rules: Vec::new(),
        look: Look::Fluent,
        gradient: None,
        transparency: 0,
    }
}

fn load_layout(path: &std::path::Path) -> Layout {
    json_file::load(path, Layout::default, &|_| {}).unwrap()
}

fn load_journal(path: &std::path::Path) -> HiddenJournal {
    json_file::load(path, HiddenJournal::empty, &|_| {}).unwrap()
}

#[test]
fn a_layout_round_trips_and_creates_its_folder() {
    let (_dir, path_for) = sandbox();
    let file = path_for("nested").join("layout.json");
    let layout = Layout {
        nooks: vec![
            Nook {
                items: vec![r"C:\D\x.txt".into()],
                placement: at(10.0, 20.0),
                rolled_up: true,
                tint: NookTint::Rose,
                collects: Some(Category::Documents),
                sort_rules: Vec::new(),
                ..nook("a", "Work")
            },
            Nook {
                kind: NookKind::Folder,
                folder_path: Some(r"C:\Users\pat\Downloads".into()),
                placement: at_on(400.0, 20.0, 300.0, 200.0, &second()),
                sort: SortOrder::DateModified,
                ..nook("b", "Downloads")
            },
        ],
        ..Layout::default()
    };

    json_file::save(&file, &layout).unwrap();
    let loaded = load_layout(&file);

    assert_eq!(loaded.nooks.len(), 2);
    let a = &loaded.nooks[0];
    assert_eq!(
        (
            a.title.as_str(),
            a.rolled_up,
            a.tint,
            a.collects,
            a.items.as_slice()
        ),
        (
            "Work",
            true,
            NookTint::Rose,
            Some(Category::Documents),
            [r"C:\D\x.txt".to_string()].as_slice()
        )
    );
    assert_eq!(
        a.placement.rect,
        Rect {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 200.0
        }
    );
    let b = &loaded.nooks[1];
    assert_eq!(
        (b.kind, b.sort, b.placement.display_id.as_str()),
        (NookKind::Folder, SortOrder::DateModified, "DISPLAY2")
    );
}

#[test]
fn the_journal_round_trips_without_case_mattering() {
    let (_dir, path_for) = sandbox();
    json_file::save(
        &path_for("hidden.json"),
        &HiddenJournal::empty().with(r"C:\D\A.txt", "n1", None),
    )
    .unwrap();

    let loaded = load_journal(&path_for("hidden.json"));

    assert_eq!(
        loaded
            .entries
            .get(&PathKey::from(r"c:\d\a.TXT"))
            .map(String::as_str),
        Some("n1")
    );
}

#[test]
fn the_journal_keeps_file_identities_and_still_reads_the_first_format() {
    let (_dir, path_for) = sandbox();
    json_file::save(
        &path_for("hidden.json"),
        &HiddenJournal::empty().with(r"C:\D\A.txt", "n1", Some("vol:42")),
    )
    .unwrap();
    assert_eq!(
        load_journal(&path_for("hidden.json")).id_of(r"c:\d\a.txt"),
        Some("vol:42")
    );

    fs::write(path_for("old.json"), r#"{ "C:\\D\\B.txt": "n2" }"#).unwrap();
    let old = load_journal(&path_for("old.json"));
    assert_eq!(
        old.entries
            .get(&PathKey::from(r"C:\D\B.txt"))
            .map(String::as_str),
        Some("n2")
    );
    assert!(old.ids.is_empty());
}

#[test]
fn a_missing_file_gives_the_fallback() {
    let (_dir, path_for) = sandbox();
    assert!(load_layout(&path_for("nope.json")).nooks.is_empty());
}

#[test]
fn a_corrupt_file_is_set_aside_rather_than_lost() {
    let (_dir, path_for) = sandbox();
    fs::write(path_for("layout.json"), "{ not json").unwrap();
    let log = std::cell::RefCell::new(Vec::<String>::new());

    let loaded = json_file::load(&path_for("layout.json"), Layout::default, &|m| {
        log.borrow_mut().push(m.to_string())
    })
    .unwrap();

    assert!(loaded.nooks.is_empty());
    assert!(path_for("layout.json.bad").exists());
    assert!(!path_for("layout.json").exists());
    let log = log.borrow();
    assert_eq!(log.len(), 1);
    assert!(
        log[0].starts_with("layout.json was unreadable and has been reset (syntax)."),
        "{}",
        log[0]
    );
    assert!(log[0].ends_with("The old file is layout.json.bad."));
}

#[test]
fn settings_default_to_the_friendly_choices() {
    let (_dir, path_for) = sandbox();
    let s = json_file::load(&path_for("settings.json"), Settings::default, &|_| {}).unwrap();

    assert!(s.quick_hide);
    assert!(s.keep_tidy);
    assert!(!s.has_welcomed);
    assert!(!s.auto_start_decided);
    assert!(s.check_for_updates);
}

#[test]
fn a_0_1_4_layout_round_trips_to_the_same_json() {
    let (_dir, path_for) = sandbox();
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/layout-0.1.4.json"
    );
    let layout = load_layout(std::path::Path::new(fixture));
    assert_eq!(layout.nooks.len(), 2);
    assert_eq!(layout.nooks[0].collects, Some(Category::Documents));
    assert_eq!(layout.nooks[0].tint, NookTint::Blue);
    assert_eq!(layout.nooks[0].items.len(), 2);
    assert_eq!(layout.nooks[1].kind, NookKind::Folder);

    json_file::save(&path_for("layout.json"), &layout).unwrap();

    let before: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(fixture).unwrap()).unwrap();
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path_for("layout.json")).unwrap()).unwrap();
    assert_eq!(before, after);
}

#[test]
fn paths_match_without_case_the_way_ntfs_does() {
    assert_eq!(
        PathKey::from(r"C:\D\Ärger.TXT"),
        PathKey::from(r"c:\d\ärger.txt")
    );
    assert_ne!(
        PathKey::from(r"C:\D\straße.txt"),
        PathKey::from(r"C:\D\STRASSE.txt")
    );
}

#[test]
fn a_path_key_keeps_its_spelling() {
    assert_eq!(PathKey::from(r"C:\D\A.txt").as_str(), r"C:\D\A.txt");
}

#[test]
fn a_save_that_cannot_finish_leaves_the_old_file_whole_and_no_temp_files() {
    let (dir, path_for) = sandbox();
    let path = path_for("layout.json");
    let old = Layout {
        nooks: vec![nook("old", "Old")],
        ..Layout::default()
    };
    let new = Layout {
        nooks: vec![nook("new", "New")],
        ..Layout::default()
    };
    json_file::save(&path, &old).unwrap();

    // Share for reading only: nothing can replace the file while the handle is open.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    assert!(json_file::save(&path, &new).is_err());
    drop(held);

    assert_eq!(load_layout(&path), old);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn files_from_other_versions_load_with_unknown_fields_ignored_and_missing_ones_defaulted() {
    let (_dir, path_for) = sandbox();
    let p = r#"{ "DisplayId": "D", "DisplayBounds": { "X": 0, "Y": 0, "Width": 10, "Height": 10 },
                 "Rect": { "X": 1, "Y": 2, "Width": 3, "Height": 4 } }"#;
    fs::write(
        path_for("layout.json"),
        format!(r#"{{ "Pages": 2, "Nooks": [ {{ "Id": "x", "Title": "T", "Placement": {p}, "Tabs": [] }} ] }}"#),
    )
    .unwrap();

    let layout = load_layout(&path_for("layout.json"));

    assert_eq!(layout.version, 1);
    let n = &layout.nooks[0];
    assert_eq!(
        (n.kind, n.icon_size, n.sort, n.tint),
        (
            NookKind::Group,
            IconSize::Medium,
            SortOrder::Manual,
            NookTint::None
        )
    );
    assert!(n.items.is_empty() && n.collects.is_none() && n.folder_path.is_none() && !n.rolled_up);
    assert!(!path_for("layout.json.bad").exists());
}

#[test]
fn the_journal_follows_renames_and_applies_hides_and_unhides() {
    let j = HiddenJournal::empty()
        .with(r"C:\D\A.txt", "n1", Some("id1"))
        .with(r"C:\D\B.txt", "n1", None);

    let renamed = j.moved(r"c:\d\a.txt", r"C:\D\C.txt");
    assert_eq!(renamed.id_of(r"C:\D\C.txt"), Some("id1"));
    assert!(!renamed.entries.contains_key(&PathKey::from(r"C:\D\A.txt")));
    assert_eq!(j.moved(r"C:\D\Nope.txt", r"C:\D\X.txt"), j);

    let mut desired = nookery_core::paths::PathMap::new();
    desired.insert(PathKey::from(r"C:\D\B.txt"), "n2".to_string());
    desired.insert(PathKey::from(r"C:\D\E.txt"), "n2".to_string());
    let applied = j.apply(
        &desired,
        &[r"C:\D\E.txt".to_string()],
        &[r"c:\d\a.txt".to_string()],
        &|p| Some(format!("id:{p}")),
    );
    assert_eq!(
        applied
            .entries
            .get(&PathKey::from(r"C:\D\B.txt"))
            .map(String::as_str),
        Some("n2")
    );
    assert_eq!(
        applied
            .entries
            .get(&PathKey::from(r"C:\D\E.txt"))
            .map(String::as_str),
        Some("n2")
    );
    assert_eq!(applied.id_of(r"C:\D\E.txt"), Some(r"id:C:\D\E.txt"));
    assert_eq!(applied.entries.len(), 2);
    assert_eq!(applied.id_of(r"C:\D\A.txt"), None);
    assert_eq!(j.without(r"C:\D\B.TXT").entries.len(), 1);
}

#[test]
fn a_file_that_cannot_be_read_is_an_error_and_is_left_alone() {
    let (_dir, path_for) = sandbox();
    let path = path_for("layout.json");
    let old = Layout {
        nooks: vec![nook("old", "Old")],
        ..Layout::default()
    };
    json_file::save(&path, &old).unwrap();
    let bytes = fs::read(&path).unwrap();

    // Share nothing: no one else can open the file while the handle is held.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(json_file::load(&path, Layout::default, &|_| {}).is_err());
    drop(held);

    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(!path_for("layout.json.bad").exists());
}

#[test]
fn a_null_document_loads_the_fallback() {
    let (_dir, path_for) = sandbox();
    fs::write(path_for("layout.json"), "null").unwrap();
    let logged = std::cell::Cell::new(false);

    let loaded = json_file::load(&path_for("layout.json"), Layout::default, &|_| {
        logged.set(true)
    })
    .unwrap();

    assert!(loaded.nooks.is_empty());
    assert!(path_for("layout.json").exists());
    assert!(!path_for("layout.json.bad").exists());
    assert!(!logged.get());
}

#[test]
fn an_unreadable_file_that_cannot_be_set_aside_is_an_error_and_stays() {
    let (_dir, path_for) = sandbox();
    let path = path_for("layout.json");
    fs::write(&path, "{ not json").unwrap();
    let log = std::cell::RefCell::new(Vec::<String>::new());

    // Readable, but not renamable: load reaches the parse step, then cannot set the file aside.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let result = json_file::load(&path, Layout::default, &|m| {
        log.borrow_mut().push(m.to_string())
    });
    drop(held);

    assert!(result.is_err());
    assert!(log.borrow().is_empty());
    assert!(!path_for("layout.json.bad").exists());
    assert_eq!(fs::read(&path).unwrap(), b"{ not json");
}

// ---- appearance: it can never lose the layout ---------------------------------------------------

fn fixture() -> &'static str {
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/layout-0.1.4.json"
    )
}

/// Line endings aside (git may check the fixture out with CRLF), the bytes are the same.
fn normalized(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("\r\n", "\n")
        .trim_end()
        .to_owned()
}

#[test]
fn a_0_1_4_layout_saves_byte_for_byte_with_no_appearance_fields() {
    let (_dir, path_for) = sandbox();
    let layout = load_layout(std::path::Path::new(fixture()));
    for n in &layout.nooks {
        assert_eq!(
            (n.look, n.gradient, n.transparency),
            (Look::Fluent, None, 0)
        );
    }

    json_file::save(&path_for("layout.json"), &layout).unwrap();

    let saved = fs::read(path_for("layout.json")).unwrap();
    assert_eq!(
        normalized(&saved),
        normalized(&fs::read(fixture()).unwrap())
    );
    let text = String::from_utf8(saved).unwrap();
    for key in ["\"Look\"", "\"Gradient\"", "\"Transparency\""] {
        assert!(!text.contains(key), "{key} was written for a default nook");
    }
}

#[test]
fn unknown_or_out_of_range_appearance_reads_as_the_default_and_keeps_the_layout() {
    let (_dir, path_for) = sandbox();
    let mut doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(fixture()).unwrap()).unwrap();
    let first = &mut doc["Nooks"][0];
    first["Look"] = "Holo".into();
    first["Gradient"] = "Rainbow".into();
    first["Transparency"] = 250.into();
    let second = &mut doc["Nooks"][1];
    second["Look"] = 7.into();
    second["Gradient"] = serde_json::json!({ "Stops": [] });
    second["Transparency"] = "lots".into();
    fs::write(path_for("layout.json"), doc.to_string()).unwrap();

    let layout = load_layout(&path_for("layout.json"));

    assert_eq!(layout.nooks.len(), 2);
    let a = &layout.nooks[0];
    assert_eq!(
        (a.look, a.gradient, a.transparency),
        (Look::Fluent, None, 90)
    );
    assert_eq!((a.tint, a.items.len()), (NookTint::Blue, 2));
    assert_eq!(a.collects, Some(Category::Documents));
    let b = &layout.nooks[1];
    assert_eq!(
        (b.look, b.gradient, b.transparency),
        (Look::Fluent, None, 0)
    );
    assert_eq!(b.kind, NookKind::Folder);
    assert!(!path_for("layout.json.bad").exists());
}

#[test]
fn non_default_appearance_round_trips() {
    let (_dir, path_for) = sandbox();
    let mut nooks = vec![];
    for (i, look) in Look::ALL.into_iter().enumerate() {
        for (j, gradient) in Gradient::ALL
            .into_iter()
            .map(Some)
            .chain([None])
            .enumerate()
        {
            nooks.push(Nook {
                look,
                gradient,
                transparency: (5 * (i + j) as u8).min(90),
                tint: NookTint::Violet,
                ..nook(&format!("{i}-{j}"), "T")
            });
        }
    }
    let layout = Layout {
        nooks,
        ..Layout::default()
    };

    json_file::save(&path_for("layout.json"), &layout).unwrap();

    assert_eq!(load_layout(&path_for("layout.json")), layout);
}

#[test]
fn appearance_writes_its_own_fields_and_tint_keeps_only_0_1_4_names() {
    let n = Nook {
        look: Look::Neon,
        gradient: Some(Gradient::DeepSpace),
        transparency: 40,
        tint: NookTint::Amber,
        ..nook("a", "T")
    };

    let v = serde_json::to_value(&n).unwrap();

    assert_eq!(v["Look"], "Neon");
    assert_eq!(v["Gradient"], "DeepSpace");
    assert_eq!(v["Transparency"], 40);
    assert_eq!(v["Tint"], "Amber");
    for tint in NookTint::ALL {
        let name = serde_json::to_value(tint).unwrap();
        assert!(
            ["None", "Blue", "Green", "Amber", "Rose", "Violet"].contains(&name.as_str().unwrap()),
            "{name}"
        );
    }
}

#[test]
fn settings_without_a_default_look_read_as_fluent_and_a_default_writes_none() {
    let (_dir, path_for) = sandbox();
    fs::write(path_for("settings.json"), r#"{ "QuickHide": false }"#).unwrap();
    let s = json_file::load(&path_for("settings.json"), Settings::default, &|_| {}).unwrap();
    assert_eq!(s.default_look, Look::Fluent);
    assert!(!s.quick_hide);

    let written = serde_json::to_string(&Settings::default()).unwrap();
    assert!(!written.contains("DefaultLook"), "{written}");

    let glass = Settings {
        default_look: Look::Glass,
        ..Settings::default()
    };
    json_file::save(&path_for("settings.json"), &glass).unwrap();
    let back = json_file::load(&path_for("settings.json"), Settings::default, &|_| {}).unwrap();
    assert_eq!(back, glass);

    fs::write(path_for("settings.json"), r#"{ "DefaultLook": "Holo" }"#).unwrap();
    let s = json_file::load(&path_for("settings.json"), Settings::default, &|_| {}).unwrap();
    assert_eq!(s, Settings::default());
}

#[test]
fn update_bookkeeping_is_read_leniently_and_left_out_while_default() {
    let (_dir, path_for) = sandbox();
    let path = path_for("settings.json");
    json_file::save(&path, &Settings::default()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("AnnouncedUpdate"), "{text}");
    assert!(!text.contains("UpdateFailures"), "{text}");

    let s = Settings {
        announced_update: Some("1.1.0".into()),
        update_failures: 2,
        ..Settings::default()
    };
    json_file::save(&path, &s).unwrap();
    let back = json_file::load(&path, Settings::default, &|_| {}).unwrap();
    assert_eq!(back, s);

    std::fs::write(
        &path,
        r#"{"AnnouncedUpdate": 7, "UpdateFailures": "lots", "QuickHide": false}"#,
    )
    .unwrap();
    let odd = json_file::load(&path, Settings::default, &|_| panic!("set aside")).unwrap();
    assert_eq!(odd.announced_update, None);
    assert_eq!(odd.update_failures, 0);
    assert!(!odd.quick_hide);
}
