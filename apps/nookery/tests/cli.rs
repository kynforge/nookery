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
        sort_rules: Vec::new(),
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

// ---- the exe's details, and the log --------------------------------------------------------

/// `exe`'s version resource: its fixed file version, and the named strings of its one
/// language block.
fn version_info(exe: &std::path::Path, names: &[&str]) -> ([u16; 4], Vec<String>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let path = wide(exe.as_os_str());
    // SAFETY: a NUL-terminated path; the buffer is the size Windows asked for.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut()) };
    assert_ne!(size, 0, "the exe has a version resource");
    let mut block = vec![0u8; size as usize];
    assert_ne!(
        unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, block.as_mut_ptr().cast()) },
        0
    );
    let query = |sub: &str| -> (*const u8, u32) {
        let sub = wide(std::ffi::OsStr::new(sub));
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
        // SAFETY: `block` holds the version resource; the result points into it.
        let ok = unsafe { VerQueryValueW(block.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) };
        assert_ne!(ok, 0, "the version resource has {sub:?}");
        (ptr.cast(), len)
    };
    let (fixed, _) = query("\\");
    // SAFETY: "\" is the VS_FIXEDFILEINFO.
    let fixed = unsafe { &*(fixed as *const VS_FIXEDFILEINFO) };
    let numbers = [
        (fixed.dwFileVersionMS >> 16) as u16,
        fixed.dwFileVersionMS as u16,
        (fixed.dwFileVersionLS >> 16) as u16,
        fixed.dwFileVersionLS as u16,
    ];
    let strings = names
        .iter()
        .map(|name| {
            let (ptr, len) = query(&format!("\\StringFileInfo\\080904B0\\{name}"));
            // SAFETY: `len` UTF-16 units, the last a NUL.
            let units = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
            String::from_utf16_lossy(units)
                .trim_end_matches('\0')
                .to_owned()
        })
        .collect();
    (numbers, strings)
}

/// The numbers a version's `major.minor.patch` make in a FILEVERSION, with 0 last.
fn version_numbers() -> [u16; 4] {
    let n = |v: &str| v.parse::<u16>().unwrap();
    [
        n(env!("CARGO_PKG_VERSION_MAJOR")),
        n(env!("CARGO_PKG_VERSION_MINOR")),
        n(env!("CARGO_PKG_VERSION_PATCH")),
        0,
    ]
}

fn icon_count(exe: &std::path::Path) -> u32 {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: index -1 with no out arrays asks only for the count.
    unsafe {
        windows_sys::Win32::UI::Shell::ExtractIconExW(
            path.as_ptr(),
            -1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    }
}

#[test]
fn the_built_exe_says_it_is_nookery_and_its_version() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_nookery"));
    let (numbers, strings) = version_info(
        exe,
        &[
            "ProductName",
            "FileDescription",
            "ProductVersion",
            "OriginalFilename",
            "CompanyName",
            "LegalCopyright",
        ],
    );
    assert_eq!(numbers, version_numbers());
    assert_eq!(
        strings,
        [
            "Nookery",
            "Nookery",
            env!("CARGO_PKG_VERSION"),
            "nookery.exe",
            // The installer's Installed apps entry names the same publisher.
            nookery_win::install::PUBLISHER,
            "© 2026 Matt Kynaston. MIT license.",
        ]
    );
    // The app icon, then the tray's two glyphs.
    assert_eq!(icon_count(exe), 3);
}

const MARKER: &str = "Zqxv7";

/// A sandbox whose path, nook titles and file names all hold [`MARKER`]: a group of two files,
/// a folder view, and an item that isn't there. Quick-hide off and welcomed, so the start asks
/// for no UI.
fn marked_sandbox() -> (TempDir, Vec<String>) {
    let sb = tempfile::Builder::new()
        .prefix(&format!("nookery-cli-{MARKER}-"))
        .tempdir()
        .unwrap();
    let folder = format!("folder {MARKER}");
    for d in ["user", "shared", folder.as_str(), "data"] {
        fs::create_dir(sb.path().join(d)).unwrap();
    }
    fs::write(
        data(&sb, "settings.json"),
        r#"{"QuickHide": false, "HasWelcomed": true}"#,
    )
    .unwrap();
    let files = vec![
        file(&sb, "user", &format!("{MARKER} a.txt")),
        file(&sb, "user", &format!("{MARKER} b.txt")),
    ];
    file(&sb, &folder, &format!("{MARKER} inside.txt"));
    let missing = sb.path().join("user").join(format!("{MARKER} gone.txt"));
    let mut items = files.clone();
    items.push(missing.to_str().unwrap().to_owned());
    let group = Nook {
        title: format!("Group {MARKER}"),
        items,
        ..nook("group", &[])
    };
    let view = Nook {
        title: format!("Folder {MARKER}"),
        kind: nookery_core::model::NookKind::Folder,
        folder_path: Some(sb.path().join(&folder).to_str().unwrap().to_owned()),
        ..nook("folder", &[])
    };
    json_file::save(
        &data(&sb, "layout.json"),
        &Layout {
            nooks: vec![group, view],
            ..Layout::default()
        },
    )
    .unwrap();
    (sb, files)
}

/// Starts the app in `sb` (as Start with Windows will, with no UI process), waits for it to
/// hide `files`, then ends it as an uninstall would, with `--release-all`. The log's text.
fn start_hide_and_release(sb: &TempDir, files: &[String]) -> String {
    let mut app = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .arg("--background")
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .env_remove("NOOKERY_TOPMOST")
        .env("NOOKERY_TEST_FOCUS", "lenient")
        .env("NOOKERY_UI_EXE", sb.path().join("no-ui.exe"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start nookery.exe");
    let until = std::time::Instant::now() + WAIT;
    while !files.iter().all(|f| hider::is_hidden(f)) {
        if std::time::Instant::now() > until {
            let _ = app.kill();
            panic!("the app didn't hide its nook's files");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let released = nookery(sb, &["--release-all"]).code();
    let until = std::time::Instant::now() + WAIT;
    while app.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > until {
            let _ = app.kill();
            panic!("the app didn't close for --release-all");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(released, Some(0));
    assert!(files.iter().all(|f| !hider::is_hidden(f)));
    fs::read_to_string(sb.path().join("data").join("logs").join("nookery.log")).unwrap()
}

#[test]
fn a_start_and_a_stop_each_write_one_line() {
    let (sb, files) = marked_sandbox();
    let log = start_hide_and_release(&sb, &files);

    let started = format!("Nookery {} started (Windows ", env!("CARGO_PKG_VERSION"));
    let starts: Vec<&str> = log.lines().filter(|l| l.contains(&started)).collect();
    assert_eq!(starts.len(), 1, "{log}");
    let build = starts[0]
        .split(&started)
        .nth(1)
        .and_then(|rest| rest.strip_suffix(")."))
        .expect("the line ends with the build");
    assert!(
        !build.is_empty() && build.chars().all(|c| c.is_ascii_digit() || c == '.'),
        "{build:?}"
    );
    let stops = log
        .lines()
        .filter(|l| l.contains("Nookery stopped ("))
        .count();
    assert_eq!(stops, 1, "{log}");
}

/// The log holds messages and codes, never paths, names or nook titles.
#[test]
fn the_log_holds_no_title_name_or_path() {
    let (sb, files) = marked_sandbox();
    let log = start_hide_and_release(&sb, &files);

    assert!(!log.is_empty());
    let lower = log.to_lowercase();
    assert!(!lower.contains(&MARKER.to_lowercase()), "{log}");
    let root = sb.path().to_str().unwrap().to_lowercase();
    assert!(!lower.contains(&root), "{log}");
    // Nor the user's own folder, in either form.
    let home = std::env::var("USERPROFILE").unwrap().to_lowercase();
    assert!(!lower.contains(&home), "{log}");
}

// ---- Start with Windows after a release (the sandbox's registry file, never the real one) ----

/// The sandbox's Run value: Start with Windows pointing at a stand-in exe.
fn start_with_windows_on(sb: &TempDir) {
    let exe = sb.path().join("elsewhere").join("nookery.exe");
    fs::write(&exe, "").unwrap();
    let places = nookery_win::install::places(true, Some(sb.path())).unwrap();
    nookery_win::autostart::AutoStart::new(places.registry.as_ref())
        .enable(&exe)
        .unwrap();
}

fn run_value(sb: &TempDir) -> Option<nookery_win::install::registry::Value> {
    let places = nookery_win::install::places(true, Some(sb.path())).unwrap();
    places
        .registry
        .get(
            nookery_win::install::RUN_KEY,
            nookery_win::install::RUN_VALUE,
        )
        .unwrap()
}

/// Hidden `paths` in one nook, journaled.
fn hidden_in_a_nook(sb: &TempDir, paths: &[&str]) {
    let mut journal = HiddenJournal::empty();
    for p in paths {
        set_hidden(p);
        journal = journal.with(p, "n", None);
    }
    let layout = Layout {
        nooks: vec![nook("n", paths)],
        ..Layout::default()
    };
    json_file::save(&data(sb, "layout.json"), &layout).unwrap();
    json_file::save(&data(sb, "hidden.json"), &journal).unwrap();
}

#[test]
fn a_complete_release_switches_start_with_windows_off() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    hidden_in_a_nook(&sb, &[&a]);
    start_with_windows_on(&sb);
    assert!(run_value(&sb).is_some());

    assert_eq!(nookery(&sb, &["--release-all"]).code(), Some(0));

    assert_eq!(run_value(&sb), None);
    assert_eq!(nookery_win::install::registry::real_opens(), 0);
}

#[test]
fn a_release_that_leaves_shared_items_keeps_start_with_windows() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    let s = file(&sb, "shared", "s.lnk");
    hidden_in_a_nook(&sb, &[&a, &s]);
    start_with_windows_on(&sb);

    // Windows won't let it show without admin rights, and the prompt is declined.
    let icacls = |args: &[&str]| {
        assert!(
            Command::new("icacls")
                .arg(&s)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        )
    };
    icacls(&["/deny", "*S-1-1-0:(WA)"]);
    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .arg("--release-all")
        .env("NOOKERY_SANDBOX", sb.path())
        .env("NOOKERY_TEST_ADMIN", "decline")
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .status()
        .unwrap();
    icacls(&["/remove:d", "*S-1-1-0"]);

    assert_eq!(status.code(), Some(1));
    assert!(!hider::is_hidden(&a));
    assert!(hider::is_hidden(&s), "the shared item stays in its nook");
    assert!(run_value(&sb).is_some());
}

#[test]
fn nookery_no_longer_links_velopack() {
    let tree = Command::new(env!("CARGO"))
        .args(["tree", "-p", "nookery", "-e", "normal", "--prefix", "none"])
        .args(["--locked", "--offline"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo tree");
    assert!(tree.status.success(), "cargo tree failed");
    let tree = String::from_utf8_lossy(&tree.stdout);
    assert!(tree.lines().any(|l| l.starts_with("nookery-win ")));
    assert!(!tree.to_ascii_lowercase().contains("velopack"));
}

#[test]
fn velopacks_uninstall_argument_is_just_an_unknown_argument() {
    // The normal start's rules: a development build needs a sandbox, and exits before
    // touching anything without one, whatever else it was given.
    let local = tempfile::Builder::new()
        .prefix("nookery-local-")
        .tempdir()
        .unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .arg("--veloapp-uninstall")
        .env_remove("NOOKERY_SANDBOX")
        .env("LOCALAPPDATA", local.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert_eq!(fs::read_dir(local.path()).unwrap().count(), 0);

    // In a sandbox it is an ordinary start: with Nooks 0.1.4 installed and no UI it exits 2,
    // as a start with no arguments does, rather than running an uninstall hook.
    let sb = sandbox();
    let old = sb.path().join("old");
    fs::create_dir_all(old.join("Clearpane.Nooks").join("current")).unwrap();
    fs::write(
        old.join("Clearpane.Nooks")
            .join("current")
            .join("Nooks.exe"),
        b"",
    )
    .unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .args(["--veloapp-uninstall", "--background"])
        .env("NOOKERY_SANDBOX", sb.path())
        .env("NOOKERY_OLD_NOOKS_ROOT", &old)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
    assert!(!sb.path().join("data").exists());
}

// ---- --release-all --report (the uninstaller's) ----

/// `--release-all --report` run in `sb`, with `admin` as `NOOKERY_TEST_ADMIN` when given: its
/// exit code and stdout's lines.
fn report(sb: &TempDir, admin: Option<&str>) -> (Option<i32>, Vec<serde_json::Value>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nookery"));
    command
        .args(["--release-all", "--report"])
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .env_remove("NOOKERY_TEST_ADMIN");
    if let Some(admin) = admin {
        command.env("NOOKERY_TEST_ADMIN", admin);
    }
    let out = command.output().expect("run nookery.exe");
    let text = String::from_utf8(out.stdout).expect("stdout is UTF-8");
    let lines = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("not JSON: {l:?}")))
        .collect();
    (out.status.code(), lines)
}

/// Denies everyone write access to `path`'s attributes (`deny`), or takes that back.
fn deny_attributes(path: &str, deny: bool) {
    let args: &[&str] = if deny {
        &["/deny", "*S-1-1-0:(WA)"]
    } else {
        &["/remove:d", "*S-1-1-0"]
    };
    assert!(
        Command::new("icacls")
            .arg(path)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn release_all_report_prints_the_plan_then_the_result_and_nothing_else() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    let b = file(&sb, "user", "b.txt");
    let s = file(&sb, "shared", "s.lnk");
    hidden_in_a_nook(&sb, &[&a, &b, &s]);

    // The shared item needs the admin prompt, which is declined.
    deny_attributes(&s, true);
    let (code, lines) = report(&sb, Some("decline"));
    deny_attributes(&s, false);

    assert_eq!(code, Some(2));
    assert_eq!(
        lines,
        [
            serde_json::json!({"Type": "Plan", "Hidden": 3, "Shared": 1}),
            serde_json::json!({
                "Type": "Result", "Shown": 2, "SharedLeft": 1, "JournalReset": false,
                "JournalEmpty": false, "Outcome": "NotShared", "Code": 0
            }),
        ]
    );
    assert!(!hider::is_hidden(&a) && !hider::is_hidden(&b));
    assert!(hider::is_hidden(&s));

    // Again, allowed this time: everything, and the journal is empty.
    let (code, lines) = report(&sb, None);
    assert_eq!(code, Some(0));
    assert_eq!(
        lines,
        [
            serde_json::json!({"Type": "Plan", "Hidden": 1, "Shared": 1}),
            serde_json::json!({
                "Type": "Result", "Shown": 1, "SharedLeft": 0, "JournalReset": false,
                "JournalEmpty": true, "Outcome": "Everything", "Code": 0
            }),
        ]
    );
    assert!(!hider::is_hidden(&s));
    assert!(load_journal(&sb).entries.is_empty());
}

#[test]
fn release_all_report_says_failed_when_the_journal_cant_be_read() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    hidden_in_a_nook(&sb, &[&a]);
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(data(&sb, "hidden.json"))
            .unwrap()
    };
    let (code, lines) = report(&sb, None);
    drop(held);

    assert_eq!(code, Some(1));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["Type"], "Result");
    assert_eq!(lines[0]["Outcome"], "Failed");
    assert_eq!(lines[0]["Code"], 32, "a sharing violation");
    assert!(hider::is_hidden(&a));
}

#[test]
fn release_all_report_says_still_running_when_nookery_wont_close() {
    let sb = sandbox();
    // A copy that never answers the close request.
    let name = instance::sandbox_name(sb.path());
    let held = Instance::acquire(&name, || {}, || {}).unwrap().unwrap();
    let started = std::time::Instant::now();
    let (code, lines) = report(&sb, None);
    drop(held);
    assert!(started.elapsed() >= Duration::from_secs(10), "it waited");
    assert_eq!(code, Some(4));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["Outcome"], "StillRunning");
}

#[test]
fn release_all_without_a_sandbox_changes_nothing() {
    let status = Command::new(env!("CARGO_BIN_EXE_nookery"))
        .args(["--release-all", "--report"])
        .env_remove("NOOKERY_SANDBOX")
        .output()
        .unwrap();
    assert_eq!(status.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&status.stdout).contains(r#""Outcome":"Failed""#));
}

#[test]
fn a_journal_set_aside_as_unreadable_means_the_journal_isnt_empty() {
    let sb = sandbox();
    let a = file(&sb, "user", "a.txt");
    hidden_in_a_nook(&sb, &[&a]);
    // An earlier journal, unreadable and set aside: it may still list hidden items.
    fs::write(data(&sb, "hidden.json.bad"), "{ not json").unwrap();

    let (code, lines) = report(&sb, None);
    assert_eq!(code, Some(0));
    assert_eq!(lines[1]["Outcome"], "Everything");
    assert_eq!(lines[1]["JournalEmpty"], false);
    assert!(!hider::is_hidden(&a));
}
