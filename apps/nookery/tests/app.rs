//! The normal start, run for real in a sandbox: `nookery.exe` with `NOOKERY_SANDBOX` set to a
//! throwaway folder, so it never touches a real desktop or data folder. Its nook windows do
//! appear on the screen, briefly: every test ends the app (with `--release-all`, or by killing
//! it if the test fails first). A release build ignores the sandbox, so these tests exist only
//! in debug builds.

#![cfg(debug_assertions)]

use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{Category, Layout, Nook, NookKind, Placement, Rect, Settings, SortOrder};
use nookery_core::paths::PathKey;
use nookery_win::engine::SORT_DELAY;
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
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SendMessageW, WM_APP, WM_ENDSESSION, WM_KEYDOWN, WM_QUERYENDSESSION,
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
    // Quick-hide off, so no test watches the real desktop unless it tests quick-hide; and
    // welcomed, so no start asks for Welcome (which these tests' missing UI can't show).
    fs::create_dir(sb.path().join("data")).unwrap();
    fs::write(
        sb.path().join("data").join("settings.json"),
        r#"{"QuickHide": false, "HasWelcomed": true}"#,
    )
    .unwrap();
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
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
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

/// Started as Start with Windows will start it: an empty layout doesn't ask for Welcome.
const BACKGROUND: &str = "--background";

fn command(sb: &TempDir, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nookery"));
    c.args(args)
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_OLD_NOOKS_ROOT")
        .env_remove("NOOKERY_TOPMOST")
        // Rename editors stay open while the user works in another app.
        .env("NOOKERY_TEST_FOCUS", "lenient")
        // No UI process (whether or not `nookery-ui.exe` has been built): Settings and "Tidy
        // my desktop…" don't open, and the tray says so. `tests/ui.rs` covers the UI process
        // with a stub.
        .env("NOOKERY_UI_EXE", sb.path().join("no-ui.exe"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// The app, killed when dropped unless it has already exited.
struct App(Child);

impl App {
    fn start(sb: &TempDir) -> App {
        App(command(sb, &[BACKGROUND])
            .spawn()
            .expect("start nookery.exe"))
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
    // A fake 0.1.4 install: its exe, as an empty file.
    let current = old.path().join("Clearpane.Nooks").join("current");
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join("Nooks.exe"), b"").unwrap();

    let mut app = App(command(&sb, &[BACKGROUND])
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
    // The nooks fade out, then their windows go; shown again, they come straight back.
    let visible = |pid| {
        windows_of(pid, NOOK_CLASS)
            .into_iter()
            .filter(|&w| unsafe { IsWindowVisible(w) } != 0)
            .count()
    };
    assert!(
        eventually(Duration::from_secs(2), || visible(app.pid()) == 0),
        "faded out"
    );
    ask(hwnd, TEST_TOGGLE_HIDDEN);
    assert_eq!(visible(app.pid()), 2, "shown at once, fading in");
    ask(hwnd, TEST_TOGGLE_HIDDEN);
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
    let mut app = App(command(&sb, &[BACKGROUND])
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

// ---- item menus, opening and notifications ----------------------------------------------------

const TEST_SHELL_PID: u32 = WM_APP + 30;
const TEST_HOVER: u32 = WM_APP + 31;
const TEST_ITEM_COMMAND: u32 = WM_APP + 32;
const TEST_OPEN_MISSING: u32 = WM_APP + 33;
/// `TEST_ITEM_COMMAND`'s wParam for "Remove from nook" (`ItemCommand::Remove`).
const COMMAND_REMOVE: usize = 5;

/// The app with its notifications recorded rather than shown, and the shell helper's test
/// log in the sandbox.
fn start_recording(sb: &TempDir, extra: &[(&str, &str)]) -> App {
    let mut c = command(sb, &[BACKGROUND]);
    c.env("NOOKERY_TEST_NOTIFY", "record")
        .env("NOOKERY_TEST_LOG", sb.path());
    for (k, v) in extra {
        c.env(k, v);
    }
    App(c.spawn().expect("start nookery.exe"))
}

fn notifications(sb: &TempDir) -> String {
    fs::read_to_string(data(sb, "test-notifications.txt")).unwrap_or_default()
}

/// The shell helpers' test logs, joined.
fn helper_logs(sb: &TempDir) -> String {
    fs::read_dir(sb.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("shell-host-"))
        .map(|e| fs::read_to_string(e.path()).unwrap_or_default())
        .collect()
}

/// The nook window whose title is `title`.
fn nook_window(app: &App, title: &str) -> HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    windows_of(app.pid(), NOOK_CLASS)
        .into_iter()
        .find(|&h| {
            let mut buf = [0u16; 64];
            let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
            String::from_utf16_lossy(&buf[..n.max(0) as usize]) == title
        })
        .expect("the nook's window")
}

#[test]
fn a_folder_view_items_menu_starts_the_shell_helper_and_the_menu_state_then_clears() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_MENU_CLOSE_MS", "300")]);
    let hwnd = app_window(&app);

    // The keyboard's way to the menu: select the first item, then the menu key.
    let folder = nook_window(&app, "folder");
    unsafe {
        PostMessageW(folder, WM_KEYDOWN, 0x24, 0); // Home
        PostMessageW(folder, WM_KEYDOWN, 0x5D, 0); // the menu key
    }

    assert!(
        eventually(Duration::from_secs(10), || ask(hwnd, TEST_SHELL_PID) != 0),
        "the shell helper started"
    );
    assert!(
        eventually(Duration::from_secs(10), || helper_logs(&sb)
            .contains("menu closed")),
        "the menu was shown and closed: {}",
        helper_logs(&sb)
    );
    assert!(helper_logs(&sb).contains("menu shown with 0 extras"));
    assert!(
        eventually(Duration::from_secs(5), || state(hwnd) & 4 == 0),
        "the nook's menu state cleared"
    );
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &files);
}

#[test]
fn resting_on_a_folder_view_item_starts_the_shell_helper_before_any_right_click() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert_eq!(ask(hwnd, TEST_SHELL_PID), 0);

    ask(hwnd, TEST_HOVER);

    assert!(
        eventually(Duration::from_secs(10), || ask(hwnd, TEST_SHELL_PID) != 0),
        "the shell helper started"
    );
    assert!(!helper_logs(&sb).contains("menu shown"));
    release_all(&sb, &mut app, &files);
}

#[test]
fn remove_from_nook_shows_the_file_and_takes_it_out_of_the_nook() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    let mut answer = -1;
    assert!(eventually(Duration::from_secs(5), || {
        answer = unsafe { SendMessageW(hwnd, TEST_ITEM_COMMAND, COMMAND_REMOVE, 0) };
        answer != -1
    }));
    assert_eq!(answer, 0);

    // Shown once it has settled after being hidden.
    assert!(
        eventually(Duration::from_secs(10), || !hider::is_hidden(&files[0])),
        "shown again"
    );
    assert!(hider::is_hidden(&files[1]));
    assert!(
        eventually(Duration::from_secs(5), || {
            json_file::load(&data(&sb, "layout.json"), Layout::default, &|_| {})
                .is_ok_and(|l: Layout| l.nooks[0].items == files[1..])
        }),
        "out of the nook"
    );
    release_all(&sb, &mut app, &files[1..]);
}

#[test]
fn opening_a_missing_file_records_a_couldnt_open_that_notification() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);

    ask(hwnd, TEST_OPEN_MISSING);

    assert!(
        eventually(Duration::from_secs(10), || notifications(&sb)
            .contains("Couldn't open that")),
        "{}",
        notifications(&sb)
    );
    // The log names the failure and its code, never the file.
    let log = log_text(&sb);
    assert!(log.contains("Couldn't open an item"), "{log}");
    assert!(!log.contains("absent"), "{log}");
    release_all(&sb, &mut app, &files);
}

// ---- deleting items and nooks -----------------------------------------------------------------
//
// User-Desktop items only: the shared case stays with the engine's tests, because a sandbox
// run must not raise a real admin prompt. The one test that really deletes sends a single
// one-byte sandbox file to the Recycle Bin (`NOOKERY_TEST_NO_UI`, sandbox paths only), then
// deletes that one item from the bin for good.

const TEST_DELETE_NOOK: u32 = WM_APP + 34;
const TEST_NOTICE_BUTTON: u32 = WM_APP + 35;
/// `TEST_STATE`'s bit for "a nook shows a notice".
const NOTICE_SHOWS: isize = 8;

/// Sends a test message with `wparam`, again until the app isn't busy.
fn ask_with(hwnd: HWND, msg: u32, wparam: usize) -> isize {
    let mut answer = -1;
    eventually(Duration::from_secs(5), || {
        answer = unsafe { SendMessageW(hwnd, msg, wparam, 0) };
        answer != -1
    });
    assert_ne!(answer, -1, "the app stayed busy");
    answer
}

fn layout(sb: &TempDir) -> Option<Layout> {
    json_file::load(&data(sb, "layout.json"), Layout::default, &|_| {}).ok()
}

/// The Delete key on the group nook's first item.
fn press_delete_on_first_item(app: &App) {
    let group = nook_window(app, "group");
    unsafe {
        PostMessageW(group, WM_KEYDOWN, 0x24, 0); // Home
        PostMessageW(group, WM_KEYDOWN, 0x2E, 0); // Delete
    }
}

/// Where the Recycle Bin keeps the item deleted from `original`: its `$I` (record) and `$R`
/// (content) entries, in this user's own folder of the bin on `original`'s drive, matched by
/// the exact original path.
fn in_recycle_bin(original: &str) -> Option<(PathBuf, PathBuf)> {
    let drive = original.get(..2)?;
    let mine = PathBuf::from(format!(r"{drive}\$Recycle.Bin\{}", user_sid()?));
    for entry in fs::read_dir(&mine).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix("$I") else {
            continue;
        };
        let Ok(record) = fs::read(entry.path()) else {
            continue;
        };
        // Version 2: 8-byte version, 8-byte size, 8-byte time, a u32 length in UTF-16 units
        // (with its NUL), then the path. Version 1: the path in 520 bytes.
        let start = match record.first() {
            Some(2) if record.len() >= 28 => 28,
            Some(1) if record.len() >= 24 => 24,
            _ => continue,
        };
        let units: Vec<u16> = record[start..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        if String::from_utf16_lossy(&units[..len]).eq_ignore_ascii_case(original) {
            return Some((entry.path(), mine.join(format!("$R{rest}"))));
        }
    }
    None
}

/// This user's SID (`S-1-5-…`), from `whoami /user`.
fn user_sid() -> Option<String> {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let out = Command::new(format!(r"{windir}\System32\whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let sid = text.trim().rsplit(',').next()?.trim_matches('"').to_owned();
    sid.starts_with("S-1-").then_some(sid)
}

/// Takes the one sandbox file `original` (one byte, "x") back out of the Recycle Bin for
/// good when dropped, if it went there, so the test leaves the bin as it was.
struct FromTheBin(String);

impl Drop for FromTheBin {
    fn drop(&mut self) {
        match in_recycle_bin(&self.0) {
            // Only ever the one-byte test file.
            Some((record, content))
                if fs::metadata(&content).is_ok_and(|m| m.is_file() && m.len() == 1)
                    && fs::read(&content).is_ok_and(|b| b == b"x") =>
            {
                let _ = fs::remove_file(&content);
                let _ = fs::remove_file(&record);
            }
            Some(_) => eprintln!("The bin's copy of the test file wasn't the test file; left it."),
            None if !std::path::Path::new(&self.0).exists() => eprintln!(
                "Couldn't find the test file in the Recycle Bin; left the bin alone. Empty it \
                 by hand if it's there."
            ),
            None => {}
        }
    }
}

#[test]
fn the_delete_key_recycles_a_group_nook_item_which_leaves_the_nook_and_the_journal() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let _bin = FromTheBin(files[0].clone());
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))
        && journaled(&sb, &files)));

    press_delete_on_first_item(&app);

    assert!(
        eventually(Duration::from_secs(15), || !std::path::Path::new(&files[0])
            .exists()),
        "sent to the Recycle Bin: {}",
        log_text(&sb)
    );
    assert!(
        eventually(Duration::from_secs(15), || {
            layout(&sb).is_some_and(|l| l.nooks[0].items == files[1..])
                && journal(&sb)
                    .is_some_and(|j| !j.entries.contains_key(&PathKey::from(files[0].as_str())))
        }),
        "out of the nook and the journal"
    );
    assert!(journaled(&sb, &files[1..]));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    // It went to the bin visible, so it comes back visible if restored.
    let (_, content) = in_recycle_bin(&files[0]).expect("in this user's Recycle Bin");
    assert!(!hider::is_hidden(content.to_str().unwrap()));
    release_all(&sb, &mut app, &files[1..]);
}

const TEST_REFRESH: u32 = WM_APP + 36;

#[test]
fn an_item_on_its_way_to_the_bin_isnt_hidden_again_by_a_refresh_meanwhile() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let _bin = FromTheBin(files[0].clone());
    let mut app = start_recording(
        &sb,
        &[
            ("NOOKERY_TEST_NO_UI", "1"),
            ("NOOKERY_TEST_RECYCLE", "hold"),
        ],
    );
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    press_delete_on_first_item(&app);
    assert!(
        eventually(Duration::from_secs(15), || helper_logs(&sb)
            .contains("recycle held")),
        "the helper holds the request: {}",
        helper_logs(&sb)
    );
    // Mid-request, something brings every flag in step.
    ask(hwnd, TEST_REFRESH);
    assert!(std::path::Path::new(&files[0]).exists(), "still held");
    assert!(
        !hider::is_hidden(&files[0]),
        "still shown, on its way to the bin"
    );

    assert!(
        eventually(Duration::from_secs(15), || !std::path::Path::new(&files[0])
            .exists()),
        "sent to the Recycle Bin"
    );
    let (_, content) = in_recycle_bin(&files[0]).expect("in this user's Recycle Bin");
    assert!(
        !hider::is_hidden(content.to_str().unwrap()),
        "it went to the bin visible"
    );
    assert!(eventually(Duration::from_secs(15), || {
        layout(&sb).is_some_and(|l| l.nooks[0].items == files[1..])
    }));
    release_all(&sb, &mut app, &files[1..]);
}

#[test]
fn a_cancelled_delete_leaves_the_item_in_its_nook_hidden_again() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(
        &sb,
        &[
            ("NOOKERY_TEST_NO_UI", "1"),
            ("NOOKERY_TEST_RECYCLE", "cancel"),
        ],
    );
    app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    press_delete_on_first_item(&app);

    assert!(
        eventually(Duration::from_secs(15), || log_text(&sb)
            .contains("Delete canceled")),
        "{}",
        log_text(&sb)
    );
    assert!(
        eventually(Duration::from_secs(5), || hider::is_hidden(&files[0])),
        "hidden again"
    );
    assert!(std::path::Path::new(&files[0]).exists());
    assert!(layout(&sb).is_some_and(|l| l.nooks[0].items == files));
    assert!(journaled(&sb, &files));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &files);
}

#[test]
fn delete_nook_asks_in_the_nook_cancel_changes_nothing_and_delete_nook_shows_its_items() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));
    assert_eq!(ask_with(hwnd, TEST_NOTICE_BUTTON, 0), -2, "no notice yet");

    // "Delete nook…", then Cancel.
    ask(hwnd, TEST_DELETE_NOOK);
    assert_ne!(state(hwnd) & NOTICE_SHOWS, 0, "the nook asks");
    assert_eq!(ask_with(hwnd, TEST_NOTICE_BUTTON, 1), 0);
    assert_eq!(state(hwnd) & NOTICE_SHOWS, 0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(nook_windows(app.pid()), 2);
    assert!(files.iter().all(|f| hider::is_hidden(f)));
    assert!(layout(&sb).is_some_and(|l| l.nooks.len() == 2 && l.nooks[0].items == files));

    // "Delete nook…", then Enter: Enter cancels, as in 0.1.4.
    ask(hwnd, TEST_DELETE_NOOK);
    assert_ne!(state(hwnd) & NOTICE_SHOWS, 0);
    unsafe { PostMessageW(nook_window(&app, "group"), WM_KEYDOWN, 0x0D, 0) };
    assert!(
        eventually(Duration::from_secs(5), || state(hwnd) & NOTICE_SHOWS == 0),
        "Enter answered it"
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(nook_windows(app.pid()), 2, "and deleted nothing");
    assert!(files.iter().all(|f| hider::is_hidden(f)));

    // "Delete nook…", then "Delete nook".
    ask(hwnd, TEST_DELETE_NOOK);
    assert_eq!(ask_with(hwnd, TEST_NOTICE_BUTTON, 0), 0);
    assert!(
        eventually(Duration::from_secs(5), || nook_windows(app.pid()) == 1),
        "the nook's window went"
    );
    assert!(
        eventually(Duration::from_secs(10), || files
            .iter()
            .all(|f| !hider::is_hidden(f))),
        "its items are back on the desktop"
    );
    assert!(eventually(Duration::from_secs(5), || {
        layout(&sb).is_some_and(|l| l.nooks.len() == 1 && l.nooks[0].id == "folder")
            && journal(&sb).is_some_and(|j| j.entries.is_empty())
    }));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &files);
}

// ---- renaming ----------------------------------------------------------------------------------

const TEST_EDITOR: u32 = WM_APP + 37;
const TEST_RENAME_ITEM: u32 = WM_APP + 38;
const TEST_RENAME_NOOK: u32 = WM_APP + 39;
/// Indexes into the app's `TEST_LABELS`.
const LABEL_GOOD: usize = 0;
const LABEL_BAD: usize = 1;
const LABEL_TAKEN: usize = 2;
const LABEL_NOOK: usize = 3;
const COMMAND_RENAME: usize = 4;

/// The notices the nooks showed, one `title: body` a line.
fn notices(sb: &TempDir) -> String {
    fs::read_to_string(data(sb, "test-notices.txt")).unwrap_or_default()
}

/// Whether a nook shows a rename editor; with `close`, Esc closes it.
fn editor_open(hwnd: HWND, close: bool) -> bool {
    ask_with(hwnd, TEST_EDITOR, usize::from(close)) == 1
}

#[test]
fn renaming_an_item_renames_the_file_which_stays_hidden_in_its_nook_and_the_journal_follows() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let taken = file(&sb, "user", "Taken by test.txt");
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || {
        files.iter().all(|f| hider::is_hidden(f)) && journaled(&sb, &files)
    }));

    // A name Windows wouldn't take: told in the nook, nothing changes.
    assert_eq!(ask_with(hwnd, TEST_RENAME_ITEM, LABEL_BAD), 0);
    assert_ne!(state(hwnd) & NOTICE_SHOWS, 0, "the nook tells");
    assert!(
        notices(&sb).contains(
            "That name won't work: File names can't be empty, end with a dot, or contain any of these: \\ / : * ? \" < > |"
        ),
        "{}",
        notices(&sb)
    );
    assert_eq!(ask_with(hwnd, TEST_NOTICE_BUTTON, 0), 0);
    assert_eq!(state(hwnd) & NOTICE_SHOWS, 0);
    assert!(PathBuf::from(&files[0]).exists());

    // A name already taken.
    assert_eq!(ask_with(hwnd, TEST_RENAME_ITEM, LABEL_TAKEN), 0);
    assert_ne!(state(hwnd) & NOTICE_SHOWS, 0);
    assert!(
        notices(&sb).contains(
            "That name is taken: There's already something called \u{201C}Taken by test.txt\u{201D} there."
        ),
        "{}",
        notices(&sb)
    );
    assert_eq!(ask_with(hwnd, TEST_NOTICE_BUTTON, 0), 0);
    assert!(PathBuf::from(&files[0]).exists() && PathBuf::from(&taken).exists());
    assert_eq!(fs::read_dir(sb.path().join("user")).unwrap().count(), 4);

    // A good one: the file is renamed, stays hidden and in its place, and the journal follows.
    assert_eq!(ask_with(hwnd, TEST_RENAME_ITEM, LABEL_GOOD), 0);
    let renamed = sb
        .path()
        .join("user")
        .join("Renamed by test.txt")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(PathBuf::from(&renamed).exists() && !PathBuf::from(&files[0]).exists());
    let now = vec![renamed.clone(), files[1].clone(), files[2].clone()];
    let in_step = || {
        layout(&sb).is_some_and(|l| l.nooks[0].items == now)
            && journal(&sb).is_some_and(|j| {
                j.entries.len() == 3
                    && now
                        .iter()
                        .all(|p| j.entries.contains_key(&PathKey::from(p.as_str())))
            })
    };
    assert!(
        eventually(Duration::from_secs(5), in_step),
        "the layout and the journal follow"
    );
    assert!(hider::is_hidden(&renamed));
    // The watcher's report of the rename and a refresh change nothing.
    std::thread::sleep(Duration::from_millis(500));
    ask(hwnd, TEST_REFRESH);
    std::thread::sleep(Duration::from_millis(500));
    assert!(in_step() && hider::is_hidden(&renamed));
    assert_eq!(state(hwnd) & NOTICE_SHOWS, 0);
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &now);
}

#[test]
fn renaming_a_nook_saves_the_layout_and_new_nook_and_rename_open_editors() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    // The title, trimmed.
    assert_eq!(ask_with(hwnd, TEST_RENAME_NOOK, LABEL_NOOK), 0);
    assert!(
        eventually(Duration::from_secs(5), || layout(&sb)
            .is_some_and(|l| l.nooks[0].title == "Renamed nook")),
        "the layout is saved"
    );

    // "New nook" opens its title's editor; Esc closes it, keeping the title.
    assert!(!editor_open(hwnd, false));
    ask(hwnd, TEST_NEW_NOOK);
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 3));
    assert!(editor_open(hwnd, false), "the new nook's title editor");
    assert!(editor_open(hwnd, true));
    assert!(
        eventually(Duration::from_secs(5), || !editor_open(hwnd, false)),
        "closed"
    );

    // The item menu's Rename opens the item's editor. It finds nothing to edit until the
    // nook's view holds its items, which can lag on a busy machine: asked again until it opens.
    assert!(
        eventually(Duration::from_secs(5), || {
            ask_with(hwnd, TEST_ITEM_COMMAND, COMMAND_RENAME) == 0 && editor_open(hwnd, false)
        }),
        "the item's editor"
    );
    assert!(editor_open(hwnd, true));
    assert!(eventually(Duration::from_secs(5), || !editor_open(
        hwnd, false
    )));

    std::thread::sleep(Duration::from_millis(600));
    let saved = layout(&sb).expect("the layout");
    assert_eq!(saved.nooks.len(), 3);
    assert_eq!(saved.nooks[2].title, "New nook");
    assert_eq!(saved.nooks[0].items, files, "nothing was renamed");
    release_all(&sb, &mut app, &files);
}

// ---- drag and drop ------------------------------------------------------------------------------
//
// Drops reach the app through a test message that reads its paths from the sandbox's
// `data\test-drop.txt` and does what a nook's drop target does once OLE's `Drop` has returned.
// Every file is a sandbox file, except the one the refusal test makes in a temporary folder of
// its own outside the sandbox, which must stay where it is. `NOOKERY_TEST_NO_UI` keeps
// Explorer's progress dialogs away, and lets the helper move only sandbox paths.

const TEST_DROP: u32 = WM_APP + 40;

/// Drops `paths` on the `nook`th nook of the layout.
fn drop_paths(
    sb: &TempDir,
    hwnd: HWND,
    nook: usize,
    paths: &[String],
    ctrl: bool,
    internal: bool,
    index: Option<usize>,
) {
    fs::write(data(sb, "test-drop.txt"), paths.join("\n")).unwrap();
    let wparam = nook
        | usize::from(ctrl) << 8
        | usize::from(internal) << 9
        | index.map_or(0, |i| i + 1) << 16;
    assert_eq!(ask_with(hwnd, TEST_DROP, wparam), 0);
}

/// Two group nooks: "group" holding a, b and c, and "b", in the user's own order, holding d
/// and e. Returns (the first's files, the second's).
fn two_groups(sb: &TempDir) -> (Vec<String>, Vec<String>) {
    let first: Vec<String> = ["a.txt", "b.txt", "c.txt"]
        .iter()
        .map(|n| file(sb, "user", n))
        .collect();
    let second: Vec<String> = ["d.txt", "e.txt"]
        .iter()
        .map(|n| file(sb, "user", n))
        .collect();
    let group = Nook {
        items: first.clone(),
        ..nook("group", r(40.0, 40.0, 300.0, 200.0))
    };
    let b = Nook {
        items: second.clone(),
        sort: SortOrder::Manual,
        ..nook("b", r(360.0, 40.0, 300.0, 200.0))
    };
    json_file::save(
        &data(sb, "layout.json"),
        &Layout {
            nooks: vec![group, b],
            ..Layout::default()
        },
    )
    .unwrap();
    (first, second)
}

fn items_of(sb: &TempDir, nook: usize) -> Vec<String> {
    layout(sb).map_or_else(Vec::new, |l| {
        l.nooks.get(nook).map_or_else(Vec::new, |n| n.items.clone())
    })
}

fn same_items(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| PathKey::from(x.as_str()) == PathKey::from(y.as_str()))
}

fn exists(p: &str) -> bool {
    std::path::Path::new(p).exists()
}

#[test]
fn a_desktop_file_dropped_on_another_nook_is_claimed_hidden_and_leaves_the_first() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let (first, second) = two_groups(&sb);
    let loose = file(&sb, "user", "loose.txt");
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || first
        .iter()
        .chain(&second)
        .all(|f| hider::is_hidden(f))));
    assert!(!hider::is_hidden(&loose));

    // From nook "group" (Nookery's own format), and one loose on the desktop (Explorer's).
    drop_paths(&sb, hwnd, 1, &[first[0].clone()], false, true, None);
    drop_paths(
        &sb,
        hwnd,
        1,
        std::slice::from_ref(&loose),
        false,
        false,
        None,
    );

    assert!(
        eventually(Duration::from_secs(5), || {
            same_items(&items_of(&sb, 0), &first[1..])
                && same_items(
                    &items_of(&sb, 1),
                    &[
                        second[0].clone(),
                        second[1].clone(),
                        first[0].clone(),
                        loose.clone(),
                    ],
                )
        }),
        "claimed by nook b and gone from the first: {:?}",
        layout(&sb)
    );
    assert!(
        eventually(Duration::from_secs(5), || hider::is_hidden(&loose)
            && hider::is_hidden(&first[0])
            && journaled(&sb, &[loose.clone(), first[0].clone()])),
        "hidden and journaled"
    );
    // Nothing moved on disk.
    assert!(exists(&loose) && exists(&first[0]));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    let mut all = first.clone();
    all.extend(second);
    all.push(loose);
    release_all(&sb, &mut app, &all);
}

#[test]
fn a_drop_on_a_manual_order_nook_lands_at_the_drop_index() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let (first, second) = two_groups(&sb);
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || first
        .iter()
        .chain(&second)
        .all(|f| hider::is_hidden(f))));

    // Between d and e.
    drop_paths(&sb, hwnd, 1, &[first[2].clone()], false, true, Some(1));

    assert!(
        eventually(Duration::from_secs(5), || same_items(
            &items_of(&sb, 1),
            &[second[0].clone(), first[2].clone(), second[1].clone()]
        )),
        "at the drop index: {:?}",
        layout(&sb)
    );
    assert!(same_items(&items_of(&sb, 0), &first[..2]));
    let mut all = first.clone();
    all.extend(second);
    release_all(&sb, &mut app, &all);
}

#[test]
fn a_file_from_elsewhere_is_moved_onto_the_desktop_claimed_and_hidden_and_with_ctrl_copied() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let (first, second) = two_groups(&sb);
    fs::create_dir(sb.path().join("elsewhere")).unwrap();
    let moved = file(&sb, "elsewhere", "moved.txt");
    let copied = file(&sb, "elsewhere", "copied.txt");
    let user = |name: &str| {
        sb.path()
            .join("user")
            .join(name)
            .to_str()
            .unwrap()
            .to_owned()
    };
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || first
        .iter()
        .all(|f| hider::is_hidden(f))));

    drop_paths(
        &sb,
        hwnd,
        0,
        std::slice::from_ref(&moved),
        false,
        false,
        Some(0),
    );
    assert!(
        eventually(Duration::from_secs(15), || !exists(&moved)
            && exists(&user("moved.txt"))
            && hider::is_hidden(&user("moved.txt"))
            && same_items(&items_of(&sb, 0)[..1], &[user("moved.txt")])),
        "moved onto the desktop, claimed at the drop index and hidden: {:?} {}",
        layout(&sb),
        log_text(&sb)
    );

    // With Ctrl: a copy, and the original stays where it was, as it was.
    drop_paths(
        &sb,
        hwnd,
        0,
        std::slice::from_ref(&copied),
        true,
        false,
        None,
    );
    assert!(
        eventually(Duration::from_secs(15), || exists(&user("copied.txt"))
            && hider::is_hidden(&user("copied.txt"))
            && items_of(&sb, 0).iter().any(
                |p| PathKey::from(p.as_str()) == PathKey::from(user("copied.txt").as_str())
            )),
        "copied onto the desktop, claimed and hidden: {:?}",
        layout(&sb)
    );
    assert!(exists(&copied) && !hider::is_hidden(&copied));
    assert!(journaled(&sb, &[user("moved.txt"), user("copied.txt")]));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    let mut all = first.clone();
    all.extend(second);
    all.push(user("moved.txt"));
    all.push(user("copied.txt"));
    release_all(&sb, &mut app, &all);
}

#[test]
fn a_hidden_item_dropped_on_a_folder_view_is_shown_first_and_arrives_visible() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let in_folder = |name: &str| {
        sb.path()
            .join("folder")
            .join(name)
            .to_str()
            .unwrap()
            .to_owned()
    };
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))
        && journaled(&sb, &files)));

    // Moved: it arrives visible, and leaves the group nook.
    drop_paths(&sb, hwnd, 1, &[files[0].clone()], false, true, None);
    assert!(
        eventually(Duration::from_secs(15), || !exists(&files[0])
            && exists(&in_folder("a.txt"))),
        "moved into the folder: {}",
        log_text(&sb)
    );
    assert!(!hider::is_hidden(&in_folder("a.txt")), "arrived visible");
    assert!(
        eventually(Duration::from_secs(15), || same_items(
            &items_of(&sb, 0),
            &files[1..]
        )),
        "gone from the group nook: {:?}",
        layout(&sb)
    );

    // Copied (Ctrl): the copy arrives visible, the original stays hidden in its nook.
    drop_paths(&sb, hwnd, 1, &[files[1].clone()], true, true, None);
    assert!(
        eventually(Duration::from_secs(15), || exists(&in_folder("b.txt"))),
        "copied into the folder"
    );
    assert!(
        !hider::is_hidden(&in_folder("b.txt")),
        "the copy is visible"
    );
    assert!(
        eventually(Duration::from_secs(5), || hider::is_hidden(&files[1])),
        "the original is hidden again"
    );
    assert!(same_items(&items_of(&sb, 0), &files[1..]));
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &files[1..]);
}

#[test]
fn a_drop_holding_a_path_outside_the_sandbox_is_refused_and_nothing_moves() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let loose = file(&sb, "user", "loose.txt");
    // A temporary folder of the test's own, outside the sandbox.
    let outside = tempfile::Builder::new()
        .prefix("nookery-outside-")
        .tempdir()
        .unwrap();
    let away = outside.path().join("away.txt");
    fs::write(&away, "x").unwrap();
    let away = away.to_str().unwrap().to_owned();
    // A junction inside the sandbox that leads outside it: plainly inside on paper.
    fs::create_dir(sb.path().join("elsewhere")).unwrap();
    let link = sb.path().join("elsewhere").join("link");
    let junction = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let through_link = link.join("away.txt").to_str().unwrap().to_owned();

    let mut app = start_recording(&sb, &[("NOOKERY_TEST_NO_UI", "1")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));
    let before = layout(&sb).unwrap();

    // On the group nook, alone and with a sandbox file; on the folder view; with Ctrl.
    drop_paths(
        &sb,
        hwnd,
        0,
        std::slice::from_ref(&away),
        false,
        false,
        None,
    );
    drop_paths(
        &sb,
        hwnd,
        0,
        &[loose.clone(), away.clone()],
        false,
        false,
        None,
    );
    drop_paths(&sb, hwnd, 1, std::slice::from_ref(&away), true, false, None);
    if junction {
        drop_paths(
            &sb,
            hwnd,
            0,
            std::slice::from_ref(&through_link),
            false,
            false,
            None,
        );
        drop_paths(
            &sb,
            hwnd,
            1,
            std::slice::from_ref(&through_link),
            false,
            false,
            None,
        );
    }

    std::thread::sleep(Duration::from_millis(1500));
    assert!(exists(&away), "the outside file stayed");
    for folder in ["user", "folder"] {
        assert!(!sb.path().join(folder).join("away.txt").exists());
    }
    assert!(!hider::is_hidden(&away) && !hider::is_hidden(&loose));
    let after = layout(&sb).unwrap();
    assert_eq!(after.nooks[0].items, before.nooks[0].items);
    if junction {
        assert!(
            log_text(&sb).contains("reached outside the sandbox"),
            "the junction was caught by the app itself: {}",
            log_text(&sb)
        );
        let _ = fs::remove_dir(&link); // the junction only, never what it leads to
    }
    assert!(!helper_logs(&sb).contains("transfer started"));
    let mut all = files.clone();
    all.push(loose);
    release_all(&sb, &mut app, &all);
}

// ---- quick-hide and settings (Task 8) ----------------------------------------------------------

const TEST_DOUBLE_CLICK: u32 = WM_APP + 41;
const TEST_SETTING: u32 = WM_APP + 42;

/// `state` bit 4: quick-hide's watcher runs.
const WATCHING: isize = 16;
const SETTING_QUICK_HIDE: usize = 0;
const SETTING_KEEP_TIDY: usize = 1;

/// Turns a setting on or off, as Settings will.
fn set(hwnd: HWND, setting: usize, on: bool) {
    assert_eq!(
        ask_with(hwnd, TEST_SETTING, setting << 1 | usize::from(on)),
        0
    );
}

/// A sandbox with quick-hide on, as a new install has it.
fn sandbox_with_quick_hide() -> TempDir {
    let sb = sandbox();
    fs::write(
        data(&sb, "settings.json"),
        r#"{"QuickHide": true, "HasWelcomed": true}"#,
    )
    .unwrap();
    sb
}

fn saved_settings(sb: &TempDir) -> Option<Settings> {
    json_file::load(
        &data(sb, "settings.json"),
        || panic!("no settings"),
        &|_| {},
    )
    .ok()
}

#[test]
fn turning_quick_hide_off_stops_its_watcher_and_saves_and_on_starts_it_again() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox_with_quick_hide();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);
    assert_eq!(state(hwnd) & WATCHING, WATCHING, "on");

    set(hwnd, SETTING_QUICK_HIDE, false);

    assert_eq!(state(hwnd) & WATCHING, 0, "stopped");
    assert!(saved_settings(&sb).is_some_and(|s| !s.quick_hide && s.keep_tidy));

    set(hwnd, SETTING_QUICK_HIDE, true);

    assert_eq!(state(hwnd) & WATCHING, WATCHING, "started again");
    assert!(saved_settings(&sb).is_some_and(|s| s.quick_hide));
    release_all(&sb, &mut app, &files);
}

#[test]
fn a_double_click_toggles_the_nooks_only_while_quick_hide_is_on() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox_with_quick_hide();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);

    ask(hwnd, TEST_DOUBLE_CLICK);

    assert_eq!(state(hwnd) & 2, 2, "nooks hidden");
    let log = log_text(&sb);
    assert!(
        log.contains("Nooks hidden (sandbox: the desktop's icons are left alone)."),
        "{log}"
    );
    assert!(!log.contains("desktop icons hidden"));

    ask(hwnd, TEST_DOUBLE_CLICK);
    assert_eq!(state(hwnd) & 2, 0, "shown again");

    set(hwnd, SETTING_QUICK_HIDE, false);
    ask(hwnd, TEST_DOUBLE_CLICK);
    assert_eq!(state(hwnd) & 2, 0, "quick-hide off: nothing happens");
    release_all(&sb, &mut app, &files);
}

#[test]
fn keep_tidy_sorts_a_new_desktop_file_only_while_it_is_on() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    // The group nook collects documents.
    let mut l = layout(&sb).unwrap();
    l.nooks[0].collects = Some(Category::Documents);
    json_file::save(&data(&sb, "layout.json"), &l).unwrap();
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    set(hwnd, SETTING_KEEP_TIDY, false);
    let untidy = file(&sb, "user", "left alone.txt");
    std::thread::sleep(SORT_DELAY + Duration::from_secs(3));

    assert!(
        !items_of(&sb, 0)
            .iter()
            .any(|p| same_items(std::slice::from_ref(p), std::slice::from_ref(&untidy)))
    );
    assert!(!hider::is_hidden(&untidy));
    assert!(saved_settings(&sb).is_some_and(|s| !s.keep_tidy));

    set(hwnd, SETTING_KEEP_TIDY, true);
    let tidy = file(&sb, "user", "sorted.txt");

    assert!(
        eventually(SORT_DELAY + Duration::from_secs(5), || items_of(&sb, 0)
            .iter()
            .any(|p| same_items(
                std::slice::from_ref(p),
                std::slice::from_ref(&tidy)
            ))),
        "sorted into the nook"
    );
    assert!(eventually(Duration::from_secs(2), || hider::is_hidden(
        &tidy
    )));
    let mut all = files.clone();
    all.extend([untidy, tidy]);
    release_all(&sb, &mut app, &all);
}

// ---- folder views, Tidy, release, status: the command API ---------------------------------------
//
// Through `run_command`, as the tray, the nook menu and (later) the UI process call it. The folder
// picker answers with `NOOKERY_TEST_PICK` instead of showing. "Tidy my desktop…" is the UI
// process's window: without one, nothing of the main process stands in for it.

const TEST_COMMAND: u32 = WM_APP + 43;
const TEST_STATUS: u32 = WM_APP + 44;
// `TEST_COMMAND`'s wParam (see `test_messages::COMMANDS` in app.rs).
const COMMAND_NEW_NOOK: usize = 0;
const COMMAND_NEW_FOLDER_VIEW: usize = 1;
const COMMAND_OPEN_TIDY: usize = 2;
const COMMAND_TIDY: usize = 3;
const COMMAND_UNDO_TIDY: usize = 4;
const COMMAND_RELEASE_EVERYTHING: usize = 5;
const COMMAND_TOGGLE_HIDDEN: usize = 6;

/// A sandbox whose layout has no nooks.
fn no_nooks(sb: &TempDir) {
    json_file::save(&data(sb, "layout.json"), &Layout::default()).unwrap();
}

/// The app's hidden window once it shows `nooks` nook windows.
fn app_window_with(app: &App, nooks: usize) -> HWND {
    let mut found = std::ptr::null_mut();
    assert!(
        eventually(Duration::from_secs(5), || {
            found = windows_of(app.pid(), "Nookery.App")
                .first()
                .copied()
                .unwrap_or(std::ptr::null_mut());
            !found.is_null() && nook_windows(app.pid()) == nooks
        }),
        "the app's window"
    );
    found
}

/// Runs a command; its `Outcome` (`Outcome::test_code`).
fn run_command(hwnd: HWND, command: usize) -> isize {
    let answer = ask_with(hwnd, TEST_COMMAND, command);
    assert_ne!(answer, -2, "no such command");
    answer
}

// `Outcome::test_code`.
const DONE: isize = 0;
const REFUSED: isize = 6;
const NOTHING_TO_DO: isize = 2;
const NO_UNDO: isize = 3;

/// `status()`, as `Status::test_line` writes it.
fn status(sb: &TempDir, hwnd: HWND) -> String {
    assert_eq!(ask(hwnd, TEST_STATUS), 0);
    fs::read_to_string(data(sb, "test-status.txt")).unwrap()
}

/// How many times `on_status_changed` has fired.
fn status_changes(sb: &TempDir) -> usize {
    fs::read_to_string(data(sb, "test-status-changes.txt"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// Five loose sandbox files of three kinds: two documents, two pictures and a song.
fn five_loose(sb: &TempDir) -> Vec<String> {
    ["a.txt", "b.pdf", "c.png", "d.jpg", "e.mp3"]
        .iter()
        .map(|n| file(sb, "user", n))
        .collect()
}

#[test]
fn tidy_makes_a_nook_per_category_and_hides_the_files_and_undo_puts_them_back() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    let files = five_loose(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window_with(&app, 0);

    run_command(hwnd, COMMAND_TIDY);

    assert!(
        eventually(Duration::from_secs(5), || layout(&sb).is_some_and(|l| {
            let mut titles: Vec<String> = l.nooks.iter().map(|n| n.title.clone()).collect();
            titles.sort();
            titles == ["Documents", "Media", "Pictures"]
        })),
        "three nooks, by category"
    );
    let l = layout(&sb).unwrap();
    let docs = l.nooks.iter().find(|n| n.title == "Documents").unwrap();
    assert!(same_items(&docs.items, &files[..2]));
    assert_eq!(docs.collects, Some(Category::Documents));
    assert!(
        eventually(Duration::from_secs(5), || files
            .iter()
            .all(|f| hider::is_hidden(f))),
        "the files are hidden"
    );
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 3));

    run_command(hwnd, COMMAND_UNDO_TIDY);

    assert!(
        eventually(Duration::from_secs(5), || layout(&sb)
            .is_some_and(|l| l.nooks.is_empty())),
        "the nooks went"
    );
    assert!(
        eventually(Duration::from_secs(10), || files
            .iter()
            .all(|f| !hider::is_hidden(f))),
        "every file shown again"
    );
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 0));
    release_all(&sb, &mut app, &files);
}

/// Dialogs (`#32770`) that process `pid` shows.
fn dialogs(pid: u32) -> Vec<HWND> {
    windows_of(pid, "#32770")
}

#[test]
fn without_the_ui_tidy_my_desktop_shows_no_dialog_and_the_tray_says_so() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    let files = five_loose(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window_with(&app, 0);

    assert_eq!(run_command(hwnd, COMMAND_OPEN_TIDY), REFUSED);

    assert!(
        notifications(&sb).contains(
            "Nookery couldn't open Tidy my desktop: Choose Tidy my desktop… from the tray icon to try again."
        ),
        "{}",
        notifications(&sb)
    );
    assert!(log_text(&sb).contains("Couldn't start the UI process."));
    std::thread::sleep(Duration::from_millis(500));
    assert!(dialogs(app.pid()).is_empty(), "no dialog");
    // Nothing was tidied, and the app still answers.
    assert_eq!(state(hwnd) & 2, 0);
    assert!(layout(&sb).is_none_or(|l| l.nooks.is_empty()));
    release_all(&sb, &mut app, &files);
}

#[test]
fn a_new_folder_view_shows_the_picked_folder_by_name_sized_for_at_least_four_items() {
    use nookery_core::items::ItemMetrics;
    use nookery_core::model::IconSize;
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    file(&sb, "folder", "inside.txt");
    let folder = sb.path().join("folder").to_str().unwrap().to_owned();
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_PICK", &folder)]);
    let hwnd = app_window_with(&app, 0);
    // Hidden nooks come back for the new one.
    run_command(hwnd, COMMAND_TOGGLE_HIDDEN);

    run_command(hwnd, COMMAND_NEW_FOLDER_VIEW);

    assert!(
        eventually(Duration::from_secs(10), || layout(&sb)
            .is_some_and(|l| l.nooks.len() == 1)),
        "a folder view: {}",
        notifications(&sb)
    );
    let nook = layout(&sb).unwrap().nooks.remove(0);
    assert_eq!(nook.title, "folder");
    assert_eq!(nook.kind, NookKind::Folder);
    assert_eq!(nook.sort, SortOrder::Name);
    assert!(
        nook.folder_path
            .as_deref()
            .is_some_and(|p| same_items(&[p.to_owned()], std::slice::from_ref(&folder)))
    );
    let (w, h) = ItemMetrics::for_size(IconSize::Medium).size_for(4);
    assert!(nook.placement.rect.width >= w && nook.placement.rect.height >= h);
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 1));
    assert_eq!(state(hwnd) & 2, 0, "the nooks show again");
    release_all(&sb, &mut app, &[]);
}

#[test]
fn a_folder_picked_outside_the_sandbox_is_refused_with_a_notification() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    let outside = tempfile::Builder::new()
        .prefix("nookery-outside-")
        .tempdir()
        .unwrap();
    let picked = outside.path().to_str().unwrap().to_owned();
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_PICK", &picked)]);
    let hwnd = app_window_with(&app, 0);

    run_command(hwnd, COMMAND_NEW_FOLDER_VIEW);

    assert!(
        eventually(Duration::from_secs(10), || notifications(&sb)
            .contains("Nookery can't show that folder")),
        "{}",
        notifications(&sb)
    );
    assert!(layout(&sb).is_some_and(|l| l.nooks.is_empty()));
    let log = log_text(&sb);
    assert!(log.contains("refused"), "{log}");
    assert!(
        !log.contains("nookery-outside-"),
        "no path in the log: {log}"
    );
    release_all(&sb, &mut app, &[]);
}

#[test]
fn release_everything_shows_everything_and_empties_the_layout_and_the_app_runs_on() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    run_command(hwnd, COMMAND_RELEASE_EVERYTHING);

    assert!(files.iter().all(|f| !hider::is_hidden(f)), "shown at once");
    assert!(eventually(Duration::from_secs(5), || layout(&sb)
        .is_some_and(|l| l.nooks.is_empty())));
    assert!(journal(&sb).is_some_and(|j| j.entries.is_empty()));
    assert!(eventually(Duration::from_secs(5), || nook_windows(
        app.pid()
    ) == 0));
    assert!(app.exited_within(Duration::from_millis(300)).is_none());
    assert!(notifications(&sb).is_empty(), "{}", notifications(&sb));
    release_all(&sb, &mut app, &files);
}

#[test]
fn status_counts_match_the_layout_and_desktop_and_each_change_reports_one() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let loose = [
        file(&sb, "user", "loose 1.txt"),
        file(&sb, "user", "loose 2.png"),
    ];
    file(&sb, "shared", "shared.txt");
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_STATUS", "record")]);
    let hwnd = app_window(&app);
    assert!(eventually(Duration::from_secs(5), || files
        .iter()
        .all(|f| hider::is_hidden(f))));

    let now = status(&sb, hwnd);
    assert!(
        now.starts_with(
            "nooks=2 claimed=3 loose=3 shared_loose=1 stuck=0 hidden=false quick_hide=false keep_tidy=true"
        ),
        "{now}"
    );
    assert!(now.contains("\ngroup|Group|3"), "{now}");
    assert!(now.contains("\nfolder|Folder|1"), "{now}");

    let before = status_changes(&sb);
    run_command(hwnd, COMMAND_TOGGLE_HIDDEN);
    assert!(
        eventually(Duration::from_secs(5), || status_changes(&sb) > before),
        "hiding the nooks"
    );
    assert!(status(&sb, hwnd).contains("hidden=true"));
    run_command(hwnd, COMMAND_TOGGLE_HIDDEN);

    let before = status_changes(&sb);
    set(hwnd, SETTING_KEEP_TIDY, false);
    assert!(
        eventually(Duration::from_secs(5), || status_changes(&sb) > before),
        "a setting"
    );
    assert!(status(&sb, hwnd).contains("keep_tidy=false"));

    let before = status_changes(&sb);
    run_command(hwnd, COMMAND_NEW_NOOK);
    assert!(
        eventually(Duration::from_secs(5), || status_changes(&sb) > before),
        "a new nook"
    );
    assert!(
        status(&sb, hwnd).starts_with("nooks=3 claimed=3 loose=3 shared_loose=1"),
        "{}",
        status(&sb, hwnd)
    );
    // Its title's editor is open: closed, as Esc does.
    // Close the new nook's title editor, if Windows let it open.
    editor_open(hwnd, true);
    let mut all = files.clone();
    all.extend(loose);
    release_all(&sb, &mut app, &all);
}

#[test]
fn a_tidy_that_tidied_nothing_keeps_undo_and_any_change_since_forgets_it() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    let mut files = five_loose(&sb);
    let mut app = start_recording(&sb, &[("NOOKERY_TEST_STATUS", "record")]);
    let hwnd = app_window_with(&app, 0);

    assert_eq!(run_command(hwnd, COMMAND_TIDY), DONE);
    assert!(status(&sb, hwnd).contains("can_undo=true"));
    // A Tidy that tidies nothing changes nothing: the one before can still be undone.
    assert_eq!(run_command(hwnd, COMMAND_TIDY), NOTHING_TO_DO);
    assert!(status(&sb, hwnd).contains("can_undo=true"));
    assert!(eventually(Duration::from_secs(5), || layout(&sb)
        .is_some_and(|l| l.nooks.len() == 3)));

    // A new loose file (no nook collects its kind) is told, though the layout didn't change.
    let before = status_changes(&sb);
    files.push(file(&sb, "user", "f.xyz"));
    assert!(
        eventually(Duration::from_secs(5), || status_changes(&sb) > before),
        "the loose count changed"
    );
    assert!(status(&sb, hwnd).contains(" loose=1 "));

    // Any change after a Tidy forgets it too.
    assert_eq!(run_command(hwnd, COMMAND_TIDY), DONE);
    assert_eq!(run_command(hwnd, COMMAND_NEW_NOOK), DONE);
    // Close the new nook's title editor, if Windows let it open.
    editor_open(hwnd, true);
    assert!(status(&sb, hwnd).contains("can_undo=false"));
    assert_eq!(run_command(hwnd, COMMAND_UNDO_TIDY), NO_UNDO);
    assert!(eventually(Duration::from_secs(5), || layout(&sb)
        .is_some_and(|l| l.nooks.len() == 5)));
    release_all(&sb, &mut app, &files);
}

#[test]
fn undo_after_release_everything_is_refused() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    no_nooks(&sb);
    let files = five_loose(&sb);
    let mut app = start_recording(&sb, &[]);
    let hwnd = app_window_with(&app, 0);

    assert_eq!(run_command(hwnd, COMMAND_TIDY), DONE);
    assert_eq!(run_command(hwnd, COMMAND_RELEASE_EVERYTHING), DONE);
    assert_eq!(run_command(hwnd, COMMAND_UNDO_TIDY), NO_UNDO);

    assert!(layout(&sb).is_some_and(|l| l.nooks.is_empty()));
    assert!(files.iter().all(|f| !hider::is_hidden(f)));
    release_all(&sb, &mut app, &files);
}

// ---- the tray icon -----------------------------------------------------------------------------

/// `TEST_TRAY_ICON` (see `test_messages::TRAY_ICON`): a fingerprint of the tray's glyph after
/// showing the dark taskbar's (1) or the light one's (2); 0 changes nothing.
const TEST_TRAY_ICON: u32 = WM_APP + 60;

fn tray_glyph(hwnd: HWND, which: usize) -> isize {
    let mut print = -1;
    // Again until the app isn't busy (it answers -1 then).
    eventually(Duration::from_secs(5), || {
        // SAFETY: the app's window.
        print = unsafe { SendMessageW(hwnd, TEST_TRAY_ICON, which, 0) };
        print != -1
    });
    assert!(print > 1, "the tray has an icon it can read ({print})");
    print
}

/// Windows' default application icon, small (the tray's size) or large (`LoadIconW`'s, the
/// tray's fallback), fingerprinted as `tray.rs`'s `icon_fingerprint` does: FNV-1a over the
/// colour bitmap's width, height and bits.
fn default_icon_print(small: bool) -> isize {
    use windows_sys::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetBitmapBits, GetObjectW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetIconInfo, GetSystemMetrics, ICONINFO, IDI_APPLICATION, IMAGE_ICON, LR_SHARED,
        LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
    };
    let (cx, cy) = if small {
        (SM_CXSMICON, SM_CYSMICON)
    } else {
        (SM_CXICON, SM_CYICON)
    };
    // At the small icon size, as `LoadIconMetric(LIM_SMALL)` (which needs Common Controls 6,
    // so not here, in a test binary without the app's manifest).
    // SAFETY: a system icon id, shared (not to be destroyed).
    let icon = unsafe {
        LoadImageW(
            std::ptr::null_mut(),
            IDI_APPLICATION,
            IMAGE_ICON,
            GetSystemMetrics(cx),
            GetSystemMetrics(cy),
            LR_SHARED,
        )
    };
    assert!(!icon.is_null());
    let mut info: ICONINFO = unsafe { std::mem::zeroed() };
    assert_ne!(unsafe { GetIconInfo(icon, &mut info) }, 0);
    let mut bitmap: BITMAP = unsafe { std::mem::zeroed() };
    let mut bits;
    // SAFETY: the icon's own bitmaps, read into a buffer of their size.
    unsafe {
        GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as i32,
            (&mut bitmap as *mut BITMAP).cast(),
        );
        bits = vec![0u8; (bitmap.bmWidthBytes * bitmap.bmHeight) as usize];
        GetBitmapBits(info.hbmColor, bits.len() as i32, bits.as_mut_ptr().cast());
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let size = [bitmap.bmWidth.to_le_bytes(), bitmap.bmHeight.to_le_bytes()].concat();
    for b in size.iter().chain(&bits) {
        hash = (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    ((hash >> 2) as isize).max(2)
}

#[test]
fn the_tray_shows_nookerys_glyph_for_the_taskbars_theme() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    let hwnd = app_window(&app);

    let dark = tray_glyph(hwnd, 1);
    let light = tray_glyph(hwnd, 2);
    // Not Windows' default application icon (what it showed before), in either theme.
    for system in [default_icon_print(true), default_icon_print(false)] {
        assert_ne!(dark, system);
        assert_ne!(light, system);
    }
    // The light taskbar's glyph isn't the dark one's, and swaps back.
    assert_ne!(dark, light);
    assert_eq!(tray_glyph(hwnd, 0), light);
    assert_eq!(tray_glyph(hwnd, 1), dark);

    release_all(&sb, &mut app, &files);
}

// ---- Start with Windows (the sandbox's registry file, never the real one) ----------------------

/// Installs this build into the sandbox (`install\programs`), so the copy started from there
/// is the installed copy. Returns its `nookery.exe`.
fn install_into(sb: &TempDir) -> PathBuf {
    let places = nookery_win::install::places(true, Some(sb.path())).unwrap();
    let exe = fs::read(env!("CARGO_BIN_EXE_nookery")).unwrap();
    let payload = nookery_win::install::Payload {
        nookery: &exe,
        nookery_ui: b"",
        licence: "MIT",
        notices: "",
    };
    let version = env!("CARGO_PKG_VERSION").parse().unwrap();
    let dir = nookery_win::install::install(&places, &payload, &version, &mut |_| {}).unwrap();
    dir.join("nookery.exe")
}

/// `command`, but starting `exe`.
fn command_of(exe: &std::path::Path, sb: &TempDir, args: &[&str]) -> Command {
    let base = command(sb, args);
    let mut c = Command::new(exe);
    c.args(base.get_args());
    for (k, v) in base.get_envs() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c.stdout(Stdio::null()).stderr(Stdio::null());
    c
}

/// The sandbox's Run value, as text.
fn run_value(sb: &TempDir) -> Option<String> {
    let places = nookery_win::install::places(true, Some(sb.path())).unwrap();
    match places
        .registry
        .get(nookery_win::install::RUN_KEY, "Nookery")
        .unwrap()
    {
        Some(nookery_win::install::registry::Value::String(s)) => Some(s),
        None => None,
        other => panic!("{other:?}"),
    }
}

fn settings(sb: &TempDir) -> Settings {
    json_file::load(&data(sb, "settings.json"), Settings::default, &|_| {}).unwrap()
}

#[test]
fn the_installed_copy_turns_start_with_windows_on_once_with_the_first_nook() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let installed = install_into(&sb);
    let files = two_nooks(&sb);
    let wanted = format!(r#""{}" --background"#, installed.display());

    let mut app = App(command_of(&installed, &sb, &[BACKGROUND]).spawn().unwrap());
    assert!(
        eventually(Duration::from_secs(5), || run_value(&sb).as_deref()
            == Some(wanted.as_str())
            && settings(&sb).auto_start_decided),
        "on, and decided: {:?}",
        run_value(&sb)
    );
    assert!(log_text(&sb).contains("Start with Windows switched on with the first nook."));
    release_all(&sb, &mut app, &files);
    assert_eq!(run_value(&sb), None, "a complete release switches it off");

    // Decided: a later start with nooks leaves it off.
    let files = two_nooks(&sb);
    let mut app = App(command_of(&installed, &sb, &[BACKGROUND]).spawn().unwrap());
    assert!(eventually(Duration::from_secs(2), || files
        .iter()
        .all(|f| hider::is_hidden(f))));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(run_value(&sb), None);
    release_all(&sb, &mut app, &files);
    assert_eq!(nookery_win::install::registry::real_opens(), 0);
}

#[test]
fn a_development_copy_never_turns_start_with_windows_on_by_itself() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let files = two_nooks(&sb);
    let mut app = App::start(&sb);
    assert!(eventually(Duration::from_secs(2), || files
        .iter()
        .all(|f| hider::is_hidden(f))));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(run_value(&sb), None);
    assert!(!settings(&sb).auto_start_decided);
    release_all(&sb, &mut app, &files);
}

#[test]
fn the_installed_copy_takes_start_with_windows_over_at_the_start() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sb = sandbox();
    let installed = install_into(&sb);
    // Decided already, and on for a development build that still exists.
    fs::write(
        data(&sb, "settings.json"),
        r#"{"QuickHide": false, "HasWelcomed": true, "AutoStartDecided": true}"#,
    )
    .unwrap();
    let places = nookery_win::install::places(true, Some(sb.path())).unwrap();
    nookery_win::autostart::AutoStart::new(places.registry.as_ref())
        .enable(std::path::Path::new(env!("CARGO_BIN_EXE_nookery")))
        .unwrap();
    let files = two_nooks(&sb);

    let mut app = App(command_of(&installed, &sb, &[BACKGROUND]).spawn().unwrap());
    let wanted = format!(r#""{}" --background"#, installed.display());
    assert!(
        eventually(Duration::from_secs(5), || run_value(&sb).as_deref()
            == Some(wanted.as_str())),
        "{:?}",
        run_value(&sb)
    );
    release_all(&sb, &mut app, &files);
}
