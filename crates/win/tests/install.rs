//! The per-user install, headless, in a sandbox `Places` under a temp folder: its programs
//! folder, its Start menu folder and its file-backed stand-in for `HKCU`.
//!
//! No test opens the real `HKCU` keys or `%LOCALAPPDATA%\Programs`: every test ends by checking
//! that the real registry was opened 0 times in this process.

use nookery_core::release::Version;
use nookery_win::install::registry::{self, Value};
use nookery_win::install::{
    self, Payload, Places, RUN_KEY, STARTUP_APPROVED_KEY, Step, UNINSTALL_KEY, motw, shortcut,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Sandbox {
    dir: TempDir,
    places: Places,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::Builder::new()
            .prefix("nookery-install-")
            .tempdir()
            .unwrap();
        let places = install::places(true, Some(dir.path())).unwrap();
        Sandbox { dir, places }
    }

    fn install_dir(&self) -> PathBuf {
        self.places.programs.join("Nookery")
    }

    fn link(&self) -> PathBuf {
        self.places.start_menu.join("Nookery.lnk")
    }

    fn value(&self, key: &str, name: &str) -> Option<Value> {
        self.places.registry.get(key, name).unwrap()
    }

    fn install(&self, payload: &Payload, version: &str) -> std::io::Result<PathBuf> {
        install::install(&self.places, payload, &v(version), &mut |_| {})
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(registry::real_opens(), 0, "the real HKCU was opened");
            assert_eq!(
                install::real_folder_lookups(),
                0,
                "a real known folder was looked up"
            );
        }
    }
}

fn v(s: &str) -> Version {
    s.parse().unwrap()
}

fn payload(tag: &'static str) -> Payload<'static> {
    let bytes = |s: String| -> &'static [u8] { Box::leak(s.into_bytes().into_boxed_slice()) };
    Payload {
        nookery: bytes(format!("nookery.exe {tag}")),
        nookery_ui: bytes(format!("nookery-ui.exe {tag}")),
        licence: Box::leak(format!("MIT {tag}").into_boxed_str()),
        notices: "",
    }
}

const FILES: [&str; 4] = [
    "nookery.exe",
    "nookery-ui.exe",
    "LICENSE.txt",
    "THIRD-PARTY-NOTICES.txt",
];

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn string(value: Option<Value>) -> String {
    match value {
        Some(Value::String(s)) => s,
        other => panic!("not a string: {other:?}"),
    }
}

// ---- a fresh install ---------------------------------------------------------------------------

#[test]
fn a_fresh_install_writes_the_four_files_the_shortcut_and_the_uninstall_values() {
    let sb = Sandbox::new();
    let mut steps = Vec::new();

    let dir = install::install(&sb.places, &payload("a"), &v("1.0.0"), &mut |s| {
        steps.push(s)
    })
    .unwrap();

    assert_eq!(dir, sb.install_dir());
    assert_eq!(
        steps,
        [
            Step::Copying,
            Step::AddingToStart,
            Step::Registering,
            Step::Done
        ]
    );
    let mut expected: Vec<String> = FILES.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(names_in(&dir), expected, "the four files and nothing else");
    assert_eq!(fs::read(dir.join("nookery.exe")).unwrap(), b"nookery.exe a");
    assert_eq!(
        fs::read(dir.join("nookery-ui.exe")).unwrap(),
        b"nookery-ui.exe a"
    );
    assert_eq!(
        fs::read_to_string(dir.join("LICENSE.txt")).unwrap(),
        "MIT a"
    );
    assert_eq!(
        fs::read_to_string(dir.join("THIRD-PARTY-NOTICES.txt")).unwrap(),
        ""
    );

    // The shortcut, read back through IShellLinkW.
    assert_eq!(names_in(&sb.places.start_menu), ["Nookery.lnk"]);
    let link = shortcut::read(&sb.link()).unwrap();
    assert!(
        link.target
            .eq_ignore_ascii_case(dir.join("nookery.exe").to_str().unwrap()),
        "{}",
        link.target
    );
    assert_eq!(link.arguments, "");
    assert!(
        link.icon
            .eq_ignore_ascii_case(dir.join("nookery.exe").to_str().unwrap())
    );
    assert_eq!(link.icon_index, 0);
    assert_eq!(link.app_id, "Nookery");
    assert_eq!(link.description, "Glass nooks that keep your desktop tidy");

    // The Installed apps entry.
    let d = dir.to_str().unwrap();
    let s = |name| string(sb.value(UNINSTALL_KEY, name));
    assert_eq!(s("DisplayName"), "Nookery");
    assert_eq!(s("DisplayVersion"), "1.0.0");
    assert_eq!(s("Publisher"), install::PUBLISHER);
    assert_eq!(s("DisplayIcon"), format!(r#""{d}\nookery.exe",0"#));
    assert_eq!(s("InstallLocation"), d);
    assert_eq!(
        s("UninstallString"),
        format!(r#""{d}\nookery-ui.exe" --uninstall"#)
    );
    assert_eq!(
        s("QuietUninstallString"),
        format!(r#""{d}\nookery-ui.exe" --uninstall --silent"#)
    );
    assert_eq!(sb.value(UNINSTALL_KEY, "NoModify"), Some(Value::Dword(1)));
    assert_eq!(sb.value(UNINSTALL_KEY, "NoRepair"), Some(Value::Dword(1)));
    assert_eq!(
        sb.value(UNINSTALL_KEY, "EstimatedSize"),
        Some(Value::Dword(1))
    );
    let date = s("InstallDate");
    assert_eq!(date.len(), 8);
    assert!(date.starts_with("20") && date.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(sb.value(UNINSTALL_KEY, "URLInfoAbout"), None);
    // Start with Windows isn't the installer's to set.
    assert_eq!(sb.value(RUN_KEY, "Nookery"), None);

    // The registry stand-in lives in the sandbox.
    assert!(sb.dir.path().join(r"install\registry.json").is_file());
}

#[test]
fn installed_reads_the_version_back() {
    let sb = Sandbox::new();
    assert!(install::installed(&sb.places).is_none());

    sb.install(&payload("a"), "1.0.0-rc.1").unwrap();

    let found = install::installed(&sb.places).unwrap();
    assert_eq!(found.version, v("1.0.0-rc.1"));
    assert_eq!(found.dir, sb.install_dir());
}

#[test]
fn reinstalling_replaces_the_files_and_leaves_pending_and_start_with_windows_alone() {
    let sb = Sandbox::new();
    let dir = sb.install(&payload("a"), "1.0.0").unwrap();
    let pending = dir.join("pending");
    fs::create_dir(&pending).unwrap();
    fs::write(pending.join("Nookery-Setup-1.1.0.exe"), b"update").unwrap();
    let run = Value::String(format!(r#""{}\nookery.exe" --background"#, dir.display()));
    sb.places.registry.set(RUN_KEY, "Nookery", &run).unwrap();
    let approved = Value::String("approved".into());
    sb.places
        .registry
        .set(STARTUP_APPROVED_KEY, "Nookery", &approved)
        .unwrap();

    sb.install(&payload("b"), "1.0.1").unwrap();

    assert_eq!(fs::read(dir.join("nookery.exe")).unwrap(), b"nookery.exe b");
    assert_eq!(
        fs::read(dir.join("nookery-ui.exe")).unwrap(),
        b"nookery-ui.exe b"
    );
    assert_eq!(
        fs::read(pending.join("Nookery-Setup-1.1.0.exe")).unwrap(),
        b"update"
    );
    assert_eq!(sb.value(RUN_KEY, "Nookery"), Some(run));
    assert_eq!(sb.value(STARTUP_APPROVED_KEY, "Nookery"), Some(approved));
    assert_eq!(install::installed(&sb.places).unwrap().version, v("1.0.1"));
    let mut expected: Vec<String> = FILES.iter().map(|s| s.to_string()).collect();
    expected.push("pending".into());
    expected.sort();
    assert_eq!(names_in(&dir), expected, "no .new or .old left");
    assert_eq!(names_in(&sb.places.start_menu), ["Nookery.lnk"]);
}

// ---- failures change nothing -------------------------------------------------------------------

/// Everything an install leaves: the files' bytes, the shortcut's bytes, the Uninstall values.
/// (the files' names and bytes, the shortcut's bytes, the Uninstall values)
type Snapshot = (Vec<(String, Vec<u8>)>, Vec<u8>, Vec<Option<Value>>);

fn snapshot(sb: &Sandbox) -> Snapshot {
    let dir = sb.install_dir();
    let files = names_in(&dir)
        .into_iter()
        .map(|n| {
            let bytes = fs::read(dir.join(&n)).unwrap();
            (n, bytes)
        })
        .collect();
    let values = [
        "DisplayName",
        "DisplayVersion",
        "Publisher",
        "DisplayIcon",
        "InstallLocation",
        "UninstallString",
        "QuietUninstallString",
        "NoModify",
        "NoRepair",
        "EstimatedSize",
        "InstallDate",
    ]
    .iter()
    .map(|n| sb.value(UNINSTALL_KEY, n))
    .collect();
    (files, fs::read(sb.link()).unwrap(), values)
}

/// The rename hook is in development builds only.
#[cfg(debug_assertions)]
#[test]
fn an_install_whose_second_rename_fails_leaves_everything_as_it_was() {
    let sb = Sandbox::new();
    sb.install(&payload("a"), "1.0.0").unwrap();
    let before = snapshot(&sb);

    install::files::fail_rename_for_tests(Some(2));
    let result = sb.install(&payload("bigger b"), "1.0.1");
    install::files::fail_rename_for_tests(None);

    assert!(result.is_err());
    assert_eq!(snapshot(&sb), before);
    assert!(!sb.install_dir().join(".new").exists());
    assert_eq!(names_in(&sb.places.start_menu), ["Nookery.lnk"]);
    assert_eq!(install::installed(&sb.places).unwrap().version, v("1.0.0"));
}

/// The rename hook is in development builds only.
#[cfg(debug_assertions)]
#[test]
fn a_failed_first_install_leaves_nothing_behind() {
    let sb = Sandbox::new();

    install::files::fail_rename_for_tests(Some(3));
    let result = sb.install(&payload("a"), "1.0.0");
    install::files::fail_rename_for_tests(None);

    assert!(result.is_err());
    assert!(install::installed(&sb.places).is_none());
    assert!(!sb.link().exists());
    let dir = sb.install_dir();
    assert!(!dir.exists() || names_in(&dir).is_empty(), "{:?}", dir);
}

#[test]
fn a_target_held_open_without_delete_sharing_fails_the_install_and_it_rolls_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new();
    sb.install(&payload("a"), "1.0.0").unwrap();
    let before = snapshot(&sb);
    // FILE_SHARE_READ only: no rename while this is open.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(sb.install_dir().join("LICENSE.txt"))
        .unwrap();

    let result = sb.install(&payload("b"), "1.0.1");

    drop(held);
    assert!(result.is_err());
    assert_eq!(snapshot(&sb), before);
    assert!(!sb.install_dir().join(".new").exists());
}

// ---- no Mark of the Web ------------------------------------------------------------------------

#[test]
fn files_written_from_bytes_carry_no_zone_identifier_even_when_the_source_had_one() {
    let sb = Sandbox::new();
    let source = sb.dir.path().join("downloaded.exe");
    fs::write(&source, b"nookery-ui.exe from a download").unwrap();
    fs::write(
        format!("{}:Zone.Identifier", source.display()),
        "[ZoneTransfer]\r\nZoneId=3\r\n",
    )
    .unwrap();
    assert!(motw::has_mark(&source));
    let bytes = fs::read(&source).unwrap();
    let p = Payload {
        nookery_ui: &bytes,
        ..payload("a")
    };

    let dir = sb.install(&p, "1.0.0").unwrap();

    for name in FILES {
        assert!(!motw::has_mark(&dir.join(name)), "{name}");
    }
    assert_eq!(
        fs::read(dir.join("nookery-ui.exe")).unwrap(),
        b"nookery-ui.exe from a download"
    );
}

#[test]
fn a_mark_is_removed_if_one_is_somehow_there() {
    let sb = Sandbox::new();
    let file = sb.dir.path().join("x.exe");
    fs::write(&file, b"x").unwrap();
    fs::write(format!("{}:Zone.Identifier", file.display()), "ZoneId=3").unwrap();

    motw::remove_mark(&file).unwrap();

    assert!(!motw::has_mark(&file));
    assert_eq!(fs::read(&file).unwrap(), b"x");
    motw::remove_mark(&file).unwrap(); // none: fine
}

// ---- removing it -------------------------------------------------------------------------------

#[test]
fn remove_leaves_none_of_the_four_places_and_touches_nothing_beside_them() {
    let sb = Sandbox::new();
    let dir = sb.install(&payload("a"), "1.0.0").unwrap();
    fs::create_dir(dir.join("pending")).unwrap();
    fs::write(dir.join(r"pending\x.exe"), b"x").unwrap();
    let r = &sb.places.registry;
    r.set(RUN_KEY, "Nookery", &Value::String("run".into()))
        .unwrap();
    r.set(STARTUP_APPROVED_KEY, "Nookery", &Value::String("ok".into()))
        .unwrap();
    // Beside it: another app's folder, shortcut, Uninstall key and Run value.
    let other = sb.places.programs.join("Other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("other.exe"), b"o").unwrap();
    fs::write(sb.places.start_menu.join("Other.lnk"), b"o").unwrap();
    let other_key = format!(r"{}\Other", UNINSTALL_KEY.rsplit_once('\\').unwrap().0);
    let other_value = Value::String("Other".into());
    r.set(&other_key, "DisplayName", &other_value).unwrap();
    r.set(RUN_KEY, "Other", &other_value).unwrap();

    install::remove(&sb.places, &mut |_| {}).unwrap();

    assert!(!dir.exists());
    assert!(!sb.link().exists());
    assert_eq!(sb.value(UNINSTALL_KEY, "DisplayName"), None);
    assert!(install::installed(&sb.places).is_none());
    assert_eq!(sb.value(RUN_KEY, "Nookery"), None);
    assert_eq!(sb.value(STARTUP_APPROVED_KEY, "Nookery"), None);

    assert_eq!(fs::read(other.join("other.exe")).unwrap(), b"o");
    assert!(sb.places.start_menu.join("Other.lnk").exists());
    assert_eq!(
        sb.value(&other_key, "DisplayName"),
        Some(other_value.clone())
    );
    assert_eq!(sb.value(RUN_KEY, "Other"), Some(other_value));
}

#[test]
fn removing_what_isnt_installed_is_fine() {
    let sb = Sandbox::new();
    install::remove(&sb.places, &mut |_| {}).unwrap();
    assert!(install::installed(&sb.places).is_none());
}

// ---- places ------------------------------------------------------------------------------------

#[test]
fn the_development_rules_need_a_sandbox() {
    assert!(install::places(true, None).is_err());
    let sb = Sandbox::new();
    assert_eq!(sb.places.programs, sb.dir.path().join(r"install\programs"));
    assert_eq!(
        sb.places.start_menu,
        sb.dir.path().join(r"install\start-menu")
    );
}

#[test]
fn the_registry_stand_in_reads_back_strings_dwords_and_deletes() {
    let sb = Sandbox::new();
    let r = &sb.places.registry;
    let key = r"Software\Nookery\Test";
    assert_eq!(r.get(key, "a").unwrap(), None);
    r.set(key, "a", &Value::String("x".into())).unwrap();
    r.set(key, "b", &Value::Dword(7)).unwrap();
    // Names and keys ignore case, as the registry's do.
    assert_eq!(
        r.get(&key.to_uppercase(), "A").unwrap(),
        Some(Value::String("x".into()))
    );
    assert_eq!(r.get(key, "b").unwrap(), Some(Value::Dword(7)));
    r.delete_value(key, "a").unwrap();
    r.delete_value(key, "a").unwrap(); // already gone: fine
    assert_eq!(r.get(key, "a").unwrap(), None);
    r.delete_key(key).unwrap();
    assert_eq!(r.get(key, "b").unwrap(), None);
    r.delete_key(key).unwrap();
}

// ---- review fixes ------------------------------------------------------------------------------

#[test]
fn remove_with_a_file_held_open_changes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new();
    let dir = sb.install(&payload("a"), "1.0.0").unwrap();
    let before = snapshot(&sb);
    let r = &sb.places.registry;
    let run = Value::String("run".into());
    r.set(RUN_KEY, "Nookery", &run).unwrap();
    // FILE_SHARE_READ only: the folder can't be moved or emptied while this is open.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(dir.join("nookery.exe"))
        .unwrap();

    let result = install::remove(&sb.places, &mut |_| {});

    drop(held);
    assert!(result.is_err());
    assert_eq!(
        snapshot(&sb),
        before,
        "folder, shortcut and entry as they were"
    );
    assert_eq!(install::installed(&sb.places).unwrap().version, v("1.0.0"));
    assert_eq!(sb.value(RUN_KEY, "Nookery"), Some(run));
    assert_eq!(
        names_in(&sb.places.programs),
        ["Nookery"],
        "nothing moved aside"
    );

    // Once it's closed, removing works.
    install::remove(&sb.places, &mut |_| {}).unwrap();
    assert!(names_in(&sb.places.programs).is_empty());
    assert!(install::installed(&sb.places).is_none());
}

#[test]
fn an_install_clears_old_shortcuts_an_earlier_setup_left() {
    let sb = Sandbox::new();
    let menu = &sb.places.start_menu;
    fs::create_dir_all(menu).unwrap();
    for name in ["Nookery.lnk.old", "Nookery.lnk.3.old", "Other.lnk.old"] {
        fs::write(menu.join(name), b"x").unwrap();
    }

    sb.install(&payload("a"), "1.0.0").unwrap();

    assert_eq!(names_in(menu), ["Nookery.lnk", "Other.lnk.old"]);
}

#[test]
fn an_entry_that_points_elsewhere_isnt_ours() {
    let sb = Sandbox::new();
    sb.install(&payload("a"), "1.0.0").unwrap();
    let elsewhere = sb.dir.path().join("elsewhere");
    sb.places
        .registry
        .set(
            UNINSTALL_KEY,
            "InstallLocation",
            &Value::String(elsewhere.display().to_string()),
        )
        .unwrap();

    assert!(install::installed(&sb.places).is_none());

    // The same folder written in another case is still ours.
    let upper = sb.install_dir().display().to_string().to_uppercase();
    sb.places
        .registry
        .set(UNINSTALL_KEY, "InstallLocation", &Value::String(upper))
        .unwrap();
    assert_eq!(
        install::installed(&sb.places).unwrap().dir,
        sb.install_dir()
    );
}

#[test]
fn a_panic_mid_install_rolls_back_as_it_unwinds() {
    let sb = Sandbox::new();
    sb.install(&payload("a"), "1.0.0").unwrap();
    let before = snapshot(&sb);

    // Once the files are in place, before the shortcut and the entry.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = install::install(&sb.places, &payload("bigger b"), &v("1.0.1"), &mut |step| {
            if step == Step::AddingToStart {
                panic!("a panic mid-install (test)");
            }
        });
    }));

    assert!(unwound.is_err());
    assert_eq!(snapshot(&sb), before);
    assert!(!sb.install_dir().join(".new").exists());
    assert_eq!(install::installed(&sb.places).unwrap().version, v("1.0.0"));
}
