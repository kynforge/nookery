//! The normal start, run for real in a sandbox: `nookery.exe` with `NOOKERY_SANDBOX` set to a
//! throwaway folder, so it never touches a real desktop or data folder. Its nook windows do
//! appear on the screen, briefly: every test ends the app (with `--release-all`, or by killing
//! it if the test fails first). A release build ignores the sandbox, so these tests exist only
//! in debug builds.

#![cfg(debug_assertions)]

use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{Layout, Nook, NookKind, Placement, Rect, SortOrder};
use nookery_core::paths::PathKey;
use nookery_win::hider;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, SendMessageW, WM_APP,
    WM_ENDSESSION, WM_QUERYENDSESSION,
};
use windows_sys::core::BOOL;

/// One app on the screen at a time.
static SERIAL: Mutex<()> = Mutex::new(());

const NOOK_CLASS: &str = "Nookery.Nook";

fn sandbox() -> TempDir {
    let sb = tempfile::Builder::new()
        .prefix("nookery-app-")
        .tempdir()
        .unwrap();
    for d in ["user", "shared", "folder"] {
        fs::create_dir(sb.path().join(d)).unwrap();
    }
    sb
}

fn file(sb: &TempDir, folder: &str, name: &str) -> String {
    let path = sb.path().join(folder).join(name);
    fs::write(&path, "x").unwrap();
    path.to_str().unwrap().to_owned()
}

fn data(sb: &TempDir, name: &str) -> PathBuf {
    sb.path().join("data").join(name)
}

fn r(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn nook(id: &str, rect: Rect) -> Nook {
    Nook {
        id: id.to_owned(),
        title: id.to_owned(),
        kind: NookKind::Group,
        folder_path: None,
        items: Vec::new(),
        placement: Placement {
            // No such monitor: the nook goes on the primary one, inside its work area.
            display_id: "TEST".to_owned(),
            display_bounds: r(0.0, 0.0, 1920.0, 1080.0),
            rect,
        },
        rolled_up: false,
        tint: Default::default(),
        icon_size: Default::default(),
        sort: Default::default(),
        collects: None,
    }
}

/// Two nooks: a group of three sandbox files, and a folder nook on a sandbox folder.
fn two_nooks(sb: &TempDir) -> Vec<String> {
    let files: Vec<String> = ["a.txt", "b.txt", "c.txt"]
        .iter()
        .map(|n| file(sb, "user", n))
        .collect();
    file(sb, "folder", "inside.txt");
    let group = Nook {
        items: files.clone(),
        ..nook("group", r(40.0, 40.0, 300.0, 200.0))
    };
    let folder = Nook {
        kind: NookKind::Folder,
        folder_path: Some(sb.path().join("folder").to_str().unwrap().to_owned()),
        sort: SortOrder::Name,
        ..nook("folder", r(360.0, 40.0, 300.0, 200.0))
    };
    json_file::save(
        &data(sb, "layout.json"),
        &Layout {
            nooks: vec![group, folder],
            ..Layout::default()
        },
    )
    .unwrap();
    files
}

fn command(sb: &TempDir, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nookery"));
    c.args(args)
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .env_remove("NOOKERY_TOPMOST")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// The app, killed when dropped unless it has already exited.
struct App(Child);

impl App {
    fn start(sb: &TempDir) -> App {
        App(command(sb, &[]).spawn().expect("start nookery.exe"))
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn exited_within(&mut self, wait: Duration) -> Option<ExitStatus> {
        let until = Instant::now() + wait;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() > until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn run(sb: &TempDir, args: &[&str]) -> ExitStatus {
    let mut child = App(command(sb, args).spawn().expect("run nookery.exe"));
    child
        .exited_within(Duration::from_secs(30))
        .expect("nookery.exe exits")
}

/// Waits up to `wait` for `done`.
fn eventually(wait: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + wait;
    loop {
        if done() {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn journal(sb: &TempDir) -> Option<HiddenJournal> {
    json_file::load(&data(sb, "hidden.json"), HiddenJournal::empty, &|_| {}).ok()
}

fn journaled(sb: &TempDir, paths: &[String]) -> bool {
    journal(sb).is_some_and(|j| {
        paths
            .iter()
            .all(|p| j.entries.contains_key(&PathKey::from(p.as_str())))
    })
}

/// The top-level windows of `class` that process `pid` owns.
fn windows_of(pid: u32, class: &str) -> Vec<HWND> {
    struct Search<'a> {
        pid: u32,
        class: &'a str,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Search` passed below, alive for the enumeration.
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid {
            let mut buf = [0u16; 64];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == search.class {
                search.found.push(hwnd);
            }
        }
        1
    }
    let mut search = Search {
        pid,
        class,
        found: Vec::new(),
    };
    unsafe { EnumWindows(Some(each), &mut search as *mut Search as LPARAM) };
    search.found
}

fn nook_windows(pid: u32) -> usize {
    windows_of(pid, NOOK_CLASS).len()
}

/// The app's hidden window, once it has one.
fn app_window(app: &App) -> HWND {
    let mut found = std::ptr::null_mut();
    assert!(
        eventually(Duration::from_secs(5), || {
            found = windows_of(app.pid(), "Nookery.App")
                .first()
                .copied()
                .unwrap_or(std::ptr::null_mut());
            !found.is_null() && nook_windows(app.pid()) == 2
        }),
        "the app's window"
    );
    found
}

// The app's test messages (see `test_messages` in app.rs).
const TEST_MENU: u32 = WM_APP + 20;
const TEST_TOGGLE_HIDDEN: u32 = WM_APP + 21;
const TEST_ROLL: u32 = WM_APP + 22;
const TEST_STATE: u32 = WM_APP + 23;

/// Sends a test message, again until the app isn't busy (it answers -1 then).
fn ask(hwnd: HWND, msg: u32) -> isize {
    let mut answer = -1;
    eventually(Duration::from_secs(5), || {
        answer = unsafe { SendMessageW(hwnd, msg, 0, 0) };
        answer != -1
    });
    assert_ne!(answer, -1, "the app stayed busy");
    answer
}

fn state(hwnd: HWND) -> isize {
    ask(hwnd, TEST_STATE)
}

fn log_text(sb: &TempDir) -> String {
    fs::read_to_string(sb.path().join("data").join("logs").join("nookery.log")).unwrap_or_default()
}

/// Ends the app the way an uninstall would, and checks it put everything back.
fn release_all(sb: &TempDir, app: &mut App, files: &[String]) {
    assert_eq!(run(sb, &["--release-all"]).code(), Some(0));
    assert!(
        app.exited_within(Duration::from_secs(10)).is_some(),
        "the running copy closed"
    );
    for f in files {
        assert!(!hider::is_hidden(f), "shown again");
    }
    let layout: Layout =
        json_file::load(&data(sb, "layout.json"), || panic!("no layout"), &|_| {}).unwrap();
    assert!(layout.nooks.is_empty());
}

#[test]
fn a_start_hides_the_nooks_items_and_journals_them_within_2_s() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);

    assert!(
        eventually(Duration::from_secs(2), || files
            .iter()
            .all(|f| hider::is_hidden(f))
            && journaled(&sb, &files)),
        "the group's files are hidden and journaled"
    );
    // A folder nook's files are shown in it, never hidden.
    assert!(!hider::is_hidden(
        sb.path()
            .join("folder")
            .join("inside.txt")
            .to_str()
            .unwrap()
    ));

    release_all(&sb, &mut app, &files);
}

#[test]
fn a_start_makes_a_window_for_each_nook() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);

    assert!(
        eventually(Duration::from_secs(5), || nook_windows(app.pid()) == 2),
        "two nook windows"
    );

    release_all(&sb, &mut app, &files);
}

#[test]
fn a_second_start_exits_0_and_the_first_stays() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 2));

    assert_eq!(run(&sb, &[]).code(), Some(0));

    assert!(app.exited_within(Duration::from_millis(500)).is_none());
    assert_eq!(nook_windows(app.pid()), 2);
    release_all(&sb, &mut app, &files);
}

#[test]
fn release_all_closes_the_app_shows_its_files_and_empties_the_layout() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    release_all(&sb, &mut app, &files);

    assert!(journal(&sb).unwrap().entries.is_empty());
}

#[test]
fn a_start_while_old_nooks_is_installed_hides_nothing_and_exits_2() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let layout_before = fs::read(data(&sb, "layout.json")).unwrap();
    let old = tempfile::Builder::new()
        .prefix("nookery-old-")
        .tempdir()
        .unwrap();
    fs::create_dir(old.path().join("Clearpane.Nooks")).unwrap();

    let mut app = App(command(&sb, &[])
        .env("NOOKERY_OLD_NOOKS_ROOT", old.path())
        .spawn()
        .unwrap());
    let status = app.exited_within(Duration::from_secs(10));

    assert_eq!(status.and_then(|s| s.code()), Some(2));
    assert!(files.iter().all(|f| !hider::is_hidden(f)));
    assert!(!data(&sb, "hidden.json").exists());
    assert_eq!(fs::read(data(&sb, "layout.json")).unwrap(), layout_before);
}

#[test]
fn release_all_closes_the_app_while_a_nook_menu_is_open() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);
    state(hwnd); // started and free
    unsafe { PostMessageW(hwnd, TEST_MENU, 0, 0) };
    // The menu is open (its loop has the app busy).
    assert!(
        eventually(Duration::from_secs(5), || unsafe {
            SendMessageW(hwnd, TEST_STATE, 0, 0)
        } == -1),
        "the menu opened"
    );

    let began = Instant::now();
    release_all(&sb, &mut app, &files);
    assert!(began.elapsed() < Duration::from_secs(10), "closed promptly");
}

#[test]
fn signing_out_saves_a_waiting_layout_at_once_and_closes() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);
    let rolled = |sb: &TempDir| {
        let layout: Layout =
            json_file::load(&data(sb, "layout.json"), || panic!("no layout"), &|_| {}).unwrap();
        layout.nooks[0].rolled_up
    };
    assert!(!rolled(&sb));

    // A change whose save waits 400 ms, then Windows asks to end the session.
    ask(hwnd, TEST_ROLL);
    assert_eq!(unsafe { SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0) }, 1);
    assert!(rolled(&sb), "saved when Windows asked");

    unsafe { SendMessageW(hwnd, WM_ENDSESSION, 1, 0) };
    assert!(
        app.exited_within(Duration::from_secs(10)).is_some(),
        "closed"
    );
    assert!(log_text(&sb).contains("Windows is signing out"));
    // Items stay hidden in their nooks, as 0.1.4.
    assert!(files.iter().all(|f| hider::is_hidden(f)));
    assert_eq!(run(&sb, &["--release-all"]).code(), Some(0));
}

#[test]
fn a_close_asked_for_at_launch_hides_nothing() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    // The exit request is waiting before the app starts, as from a release-all that began
    // first. The event is held open so its signal isn't lost.
    let name = format!(
        r"Local\{}.Exit",
        nookery_win::instance::sandbox_name(sb.path())
    );
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr()) };
    assert!(!event.is_null());
    unsafe { SetEvent(event) };

    let mut app = App::start(&sb);
    let status = app.exited_within(Duration::from_secs(10));
    unsafe { windows_sys::Win32::Foundation::CloseHandle(event) };

    assert_eq!(status.and_then(|s| s.code()), Some(0));
    assert!(files.iter().all(|f| !hider::is_hidden(f)));
    assert!(!data(&sb, "hidden.json").exists());
}

#[test]
fn hide_nooks_in_a_sandbox_leaves_the_desktops_icons_alone() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);

    ask(hwnd, TEST_TOGGLE_HIDDEN);

    assert_eq!(state(hwnd) & 2, 2, "nooks hidden");
    let log = log_text(&sb);
    assert!(
        log.contains("Nooks hidden (sandbox: the desktop's icons are left alone)."),
        "{log}"
    );
    assert!(!log.contains("desktop icons hidden"));
    release_all(&sb, &mut app, &files);
}

#[test]
fn the_tick_timer_runs_only_while_the_engine_has_work() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));
    assert_eq!(state(hwnd) & 1, 0, "idle: no tick");

    // A hidden item vanishing is looked for a moment later.
    fs::remove_file(&files[0]).unwrap();

    assert!(
        eventually(Duration::from_secs(5), || state(hwnd) & 1 == 1),
        "ticking while it waits"
    );
    assert!(
        eventually(Duration::from_secs(10), || state(hwnd) & 1 == 0),
        "stopped once done"
    );
    release_all(&sb, &mut app, &files[1..]);
}

const TEST_NEW_NOOK: u32 = WM_APP + 28;
const TEST_COMMIT: u32 = WM_APP + 29;

#[test]
fn with_no_monitors_the_app_shows_commits_and_skips_a_new_nook_without_failing() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App(command(&sb, &[])
        .env("NOOKERY_TEST_NO_DISPLAYS", "1")
        .spawn()
        .expect("start nookery.exe"));
    // sync_windows: a window for each nook, with no monitor to place them on.
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    // A move's commit, with nothing to capture the placement against.
    ask(hwnd, TEST_COMMIT);
    // New nook: nowhere to put it, so none is made.
    ask(hwnd, TEST_NEW_NOOK);
    assert!(
        log_text(&sb).contains("No monitor was reported, so no nook was made."),
        "{}",
        log_text(&sb)
    );
    ask(hwnd, TEST_ROLL);
    assert_eq!(nook_windows(app.pid()), 2);
    assert!(
        app.exited_within(Duration::from_millis(500)).is_none(),
        "still running"
    );
    // The commit is saved (debounced): the layout still has both nooks.
    assert!(eventually(Duration::from_secs(5), || {
        json_file::load(&data(&sb, "layout.json"), Layout::default, &|_| {})
            .is_ok_and(|l: Layout| l.nooks.len() == 2 && l.nooks[0].rolled_up)
    }));
    release_all(&sb, &mut app, &files);
}
