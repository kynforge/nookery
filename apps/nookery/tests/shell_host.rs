//! The shell helper's client against a real helper: `nookery.exe --shell-host`, started by
//! `ShellHost` with pipes. Nothing here opens anything visible: the only open is of a path that
//! doesn't exist, and notepad.exe is only read for its icon.

use nookery_win::shell_host::{IconReply, ShellHost};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

const MISSING: &str = r"C:\definitely\not\here.xyz";
const WAIT: Duration = Duration::from_secs(30);

fn notepad() -> String {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{windir}\System32\notepad.exe")
}

type Logged = Arc<Mutex<Vec<(String, Option<u32>)>>>;

/// A host whose wake-ups arrive on a channel, and whose log lines are kept.
fn host() -> (ShellHost, Receiver<()>, Logged) {
    let (wake, woken) = mpsc::channel();
    let logged: Logged = Arc::default();
    let lines = logged.clone();
    let host = ShellHost::new(
        PathBuf::from(env!("CARGO_BIN_EXE_nookery")),
        move || {
            let _ = wake.send(());
        },
        move |message, code| lines.lock().unwrap().push((message.to_owned(), code)),
    );
    (host, woken, logged)
}

/// Waits until exactly `n` replies have arrived in all.
fn replies(host: &ShellHost, woken: &Receiver<()>, n: usize) -> Vec<IconReply> {
    let got = at_least(host, woken, n);
    assert_eq!(got.len(), n, "more replies than requests");
    got
}

/// Waits until at least `n` replies have arrived, and returns all that have.
fn at_least(host: &ShellHost, woken: &Receiver<()>, n: usize) -> Vec<IconReply> {
    let deadline = Instant::now() + WAIT;
    let mut got = Vec::new();
    while got.len() < n {
        got.extend(host.take_replies());
        if got.len() >= n {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "only {} of {n} replies came", got.len());
        let _ = woken.recv_timeout(left);
    }
    got
}

fn kill(pid: u32) {
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        assert!(!process.is_null(), "open the helper");
        assert_ne!(TerminateProcess(process, 9), 0);
        WaitForSingleObject(process, 10_000);
        CloseHandle(process);
    }
}

fn exits_within(pid: u32, wait: Duration) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true; // already gone
        }
        let done = WaitForSingleObject(process, wait.as_millis() as u32) == WAIT_OBJECT_0;
        CloseHandle(process);
        done
    }
}

#[test]
fn an_icon_request_is_answered_by_a_real_helper() {
    let (host, woken, _) = host();
    host.request_icon(&notepad(), 48);
    host.request_icon(MISSING, 48);

    let got = replies(&host, &woken, 2);
    assert_eq!(got[0].path, notepad());
    assert_eq!(got[0].px, 48);
    let icon = got[0].icon.as_ref().expect("notepad's icon");
    assert_eq!((icon.width, icon.height), (48, 48));
    assert_eq!(got[1].path, MISSING);
    assert!(got[1].icon.is_none());
    assert!(host.helper_pid().is_some());
}

#[test]
fn opening_a_missing_file_logs_an_error_code_and_no_path() {
    let (host, _woken, logged) = host();
    host.open(MISSING);
    let deadline = Instant::now() + WAIT;
    while logged.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the open was never answered");
        std::thread::sleep(Duration::from_millis(20));
    }

    let lines = logged.lock().unwrap().clone();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let (message, code) = &lines[0];
    assert!(code.is_some_and(|c| c != 0), "{lines:?}");
    assert!(!message.contains("definitely") && !message.contains("here.xyz"));
}

#[test]
fn killing_the_helper_mid_request_gives_blank_icons_and_the_next_request_starts_a_new_one() {
    let (host, woken, _) = host();
    // Killed on purpose, young: no backoff before the next one.
    #[cfg(debug_assertions)]
    host.set_restart_backoff(Duration::ZERO);
    host.request_icon(&notepad(), 32);
    assert!(replies(&host, &woken, 1)[0].icon.is_some());
    let first = host.helper_pid().expect("a helper is running");

    // Many requests in flight, then the helper dies part way through them.
    const N: usize = 300;
    for i in 0..N {
        host.request_icon(&notepad(), 16 + i as u32);
    }
    let mut got = at_least(&host, &woken, 1);
    kill(first);
    let rest = N - got.len();
    got.extend(replies(&host, &woken, rest));

    assert_eq!(got.len(), N, "every request is answered once");
    assert!(got.iter().any(|r| r.icon.is_none()), "some were cut off");
    for (i, r) in got.iter().enumerate() {
        assert_eq!(r.px, 16 + i as u32, "answers stay in order");
    }

    host.request_icon(&notepad(), 48);
    let after = replies(&host, &woken, 1);
    assert!(after[0].icon.is_some(), "a new helper answers");
    let second = host.helper_pid().expect("a new helper is running");
    assert_ne!(first, second);
}

#[test]
fn the_helper_exits_when_its_client_goes() {
    let (host, woken, _) = host();
    host.request_icon(MISSING, 16);
    replies(&host, &woken, 1);
    let pid = host.helper_pid().unwrap();
    assert!(
        !exits_within(pid, Duration::from_millis(200)),
        "it stays while wanted"
    );
    drop(host);
    assert!(
        exits_within(pid, Duration::from_secs(10)),
        "its stdin closed"
    );
}

#[test]
fn a_helper_that_cannot_start_gives_blank_icons() {
    let (wake, woken) = mpsc::channel();
    let logged: Logged = Arc::default();
    let lines = logged.clone();
    let host = ShellHost::new(
        PathBuf::from(r"C:\definitely\not\nookery.exe"),
        move || {
            let _ = wake.send(());
        },
        move |message, code| lines.lock().unwrap().push((message.to_owned(), code)),
    );
    host.request_icon(&notepad(), 32);
    let got = replies(&host, &woken, 1);
    assert!(got[0].icon.is_none());
    let lines = logged.lock().unwrap().clone();
    assert!(lines.iter().any(|(_, code)| code.is_some()), "{lines:?}");
    assert!(lines.iter().all(|(m, _)| !m.contains("definitely")));
}

#[cfg(debug_assertions)]
#[test]
fn a_helper_that_stops_answering_is_ended_and_opens_dont_wait_for_it() {
    use nookery_win::shell_host::TEST_HANG_PATH;

    let (host, woken, logged) = host();
    host.set_hang_limit(Duration::from_secs(2));
    host.request_icon(&notepad(), 32);
    assert!(replies(&host, &woken, 1)[0].icon.is_some());
    let first = host.helper_pid().unwrap();

    let asked = Instant::now();
    host.request_icon(TEST_HANG_PATH, 32);
    host.request_icon(&notepad(), 48);

    // An open goes to its own helper, so it's answered while the icon helper hangs.
    host.open(MISSING);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !logged
        .lock()
        .unwrap()
        .iter()
        .any(|(m, _)| m == "Couldn't open an item.")
    {
        assert!(
            Instant::now() < deadline,
            "the open waited behind the hung icon"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the open came back first"
    );
    assert_ne!(host.open_helper_pid(), Some(first));

    // The watchdog ends the stuck helper: both icons in flight come back blank.
    let got = replies(&host, &woken, 2);
    assert!(got.iter().all(|r| r.icon.is_none()));
    assert!(asked.elapsed() >= Duration::from_secs(2));
    assert!(
        exits_within(first, Duration::from_secs(5)),
        "the stuck helper was ended"
    );
    assert!(
        logged
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "The shell helper stopped answering.")
    );

    host.request_icon(&notepad(), 48);
    assert!(
        replies(&host, &woken, 1)[0].icon.is_some(),
        "a new helper answers"
    );
    assert_ne!(host.helper_pid(), Some(first));
}

// ---- the shell lane: menus and verbs ---------------------------------------------------------
//
// Sandbox files only (a temporary folder). A menu shows on screen only briefly: the helper's
// test switch ends it, or the test kills the helper, within a second or so.

use nookery_win::shell_host::{Reply, Ticket, Verb};

/// A host that keeps the open and shell lanes' answers, and whose shell wake-ups arrive on a
/// channel.
fn shell_host() -> (ShellHost, Receiver<()>, Logged) {
    let (wake, woken) = mpsc::channel();
    let logged: Logged = Arc::default();
    let lines = logged.clone();
    let host = ShellHost::with_shell(
        PathBuf::from(env!("CARGO_BIN_EXE_nookery")),
        || {},
        move || {
            let _ = wake.send(());
        },
        move |message, code| lines.lock().unwrap().push((message.to_owned(), code)),
    );
    (host, woken, logged)
}

/// Waits until `n` shell answers have arrived, and returns them in arrival order.
fn shell_replies(host: &ShellHost, woken: &Receiver<()>, n: usize) -> Vec<(Ticket, Reply)> {
    let deadline = Instant::now() + WAIT;
    let mut got = Vec::new();
    loop {
        got.extend(host.take_shell_replies());
        if got.len() >= n {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "only {} of {n} shell replies came",
            got.len()
        );
        let _ = woken.recv_timeout(left.min(Duration::from_millis(200)));
    }
    assert_eq!(got.len(), n, "more shell replies than asked for: {got:?}");
    got
}

/// A sandbox folder holding `a.txt` and `b.txt`.
#[test]
fn an_open_is_answered_so_a_failure_can_be_reported() {
    let (host, woken, _) = shell_host();
    let ticket = host.open(MISSING);
    let got = shell_replies(&host, &woken, 1);
    assert_eq!(got[0].0, ticket);
    assert!(
        matches!(got[0].1, Reply::Opened(Err(code)) if code != 0),
        "{got:?}"
    );
}

#[test]
fn a_verb_on_a_missing_item_is_an_error() {
    let (host, woken, logged) = shell_host();
    let ticket = host.verb(MISSING, Verb::Properties);
    let got = shell_replies(&host, &woken, 1);
    assert_eq!(got, [(ticket, Reply::Verb(Err(2)))]); // ERROR_FILE_NOT_FOUND
    assert!(
        logged
            .lock()
            .unwrap()
            .iter()
            .all(|(m, _)| !m.contains("definitely"))
    );
}

/// The tests that use the helper's development-build switches.
#[cfg(debug_assertions)]
mod switches {
    use super::*;
    use nookery_win::shell_host::{Extra, HELPER_GONE, MenuOutcome};
    use windows_sys::Win32::Foundation::POINT;

    fn sandbox() -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let s = |p: std::path::PathBuf| p.to_str().unwrap().to_owned();
        (dir, s(a), s(b))
    }

    fn extras() -> Vec<Extra> {
        vec![
            Extra {
                id: 1,
                text: "Open".into(),
                default: true,
            },
            Extra {
                id: 2,
                text: "Remove from nook".into(),
                default: false,
            },
        ]
    }

    const AT: POINT = POINT { x: 200, y: 200 };

    /// The lines the helper with `pid` wrote to its test log in `folder`.
    fn test_log(folder: &std::path::Path, pid: u32) -> Vec<String> {
        std::fs::read_to_string(folder.join(format!("shell-host-{pid}.log")))
            .map(|s| s.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn wait_for_line(folder: &std::path::Path, pid: u32, line: &str) {
        let deadline = Instant::now() + WAIT;
        while !test_log(folder, pid).iter().any(|l| l == line) {
            assert!(
                Instant::now() < deadline,
                "the helper never logged {line:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn explorers_menu_offers_open_and_properties_for_a_sandbox_text_file() {
        let (_dir, a, b) = sandbox();
        let (host, woken, _) = shell_host();
        let one = host.verbs(std::slice::from_ref(&a));
        let two = host.verbs(&[a.clone(), b.clone()]);
        let missing = host.verbs(&[MISSING.to_owned()]);
        let got = shell_replies(&host, &woken, 3);

        for (i, ticket) in [one, two].into_iter().enumerate() {
            assert_eq!(got[i].0, ticket);
            let Reply::Verbs(Ok(verbs)) = &got[i].1 else {
                panic!("{:?}", got[i]);
            };
            for wanted in ["open", "properties"] {
                assert!(
                    verbs.iter().any(|v| v.eq_ignore_ascii_case(wanted)),
                    "{wanted} in {verbs:?}"
                );
            }
        }
        assert_eq!(got[2].0, missing);
        assert!(matches!(got[2].1, Reply::Verbs(Err(_))), "{:?}", got[2]);
    }

    #[test]
    fn a_menu_the_test_switch_closes_is_dismissed_and_had_the_extras_on_it() {
        let (dir, a, _) = sandbox();
        let log = tempfile::tempdir().unwrap();
        let (host, woken, _) = shell_host();
        host.set_helper_env(&[
            ("NOOKERY_TEST_MENU_CLOSE_MS", "300"),
            ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
        ]);
        let ticket = host.menu(&[a], AT, false, extras());
        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(ticket, Reply::Menu(Ok(MenuOutcome::Dismissed)))]);

        let pid = host
            .shell_helper_pid()
            .expect("the shell helper is running");
        let lines = test_log(log.path(), pid);
        assert!(
            lines.iter().any(|l| l == "menu shown with 2 extras"),
            "{lines:?}"
        );
        drop(dir);
    }

    #[test]
    fn a_second_menu_while_one_is_open_is_dismissed_at_once() {
        let (_dir, a, b) = sandbox();
        let log = tempfile::tempdir().unwrap();
        let (host, woken, _) = shell_host();
        host.set_helper_env(&[
            ("NOOKERY_TEST_MENU_CLOSE_MS", "1500"),
            ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
        ]);
        let first = host.menu(std::slice::from_ref(&a), AT, false, extras());
        let asked = Instant::now();
        let second = host.menu(&[b], AT, false, vec![]);

        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(second, Reply::Menu(Ok(MenuOutcome::Dismissed)))]);
        assert!(asked.elapsed() < Duration::from_millis(1000), "at once");

        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(first, Reply::Menu(Ok(MenuOutcome::Dismissed)))]);
        let pid = host.shell_helper_pid().unwrap();
        let shown = test_log(log.path(), pid)
            .iter()
            .filter(|l| l.starts_with("menu shown"))
            .count();
        assert_eq!(shown, 1, "the second never reached the helper");

        // Once the first has closed, a menu may open again.
        let third = host.menu(&[a], AT, false, vec![]);
        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(third, Reply::Menu(Ok(MenuOutcome::Dismissed)))]);
    }

    #[test]
    fn prepare_then_menu_use_the_same_helper() {
        let (_dir, a, _) = sandbox();
        let (host, woken, _) = shell_host();
        host.set_helper_env(&[("NOOKERY_TEST_MENU_CLOSE_MS", "300")]);
        host.prepare(std::slice::from_ref(&a));
        // Prepare gives no answer; a request behind it shows when it's done.
        let behind = host.verbs(std::slice::from_ref(&a));
        assert_eq!(shell_replies(&host, &woken, 1)[0].0, behind);
        let warm = host.shell_helper_pid().expect("prepare started a helper");

        let ticket = host.menu(&[a], AT, false, extras());
        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(ticket, Reply::Menu(Ok(MenuOutcome::Dismissed)))]);
        assert_eq!(host.shell_helper_pid(), Some(warm));
    }

    #[test]
    fn a_helper_that_ends_at_once_is_not_started_again_for_a_while() {
        let (_dir, a, _) = sandbox();
        let (host, woken, logged) = shell_host();
        host.set_helper_env(&[("NOOKERY_TEST_EXIT_AT_ONCE", "1")]);

        // A hover's warm-up starts a helper, which ends at once.
        host.prepare(std::slice::from_ref(&a));
        let deadline = Instant::now() + WAIT;
        while host.shell_helper_starts() == 0 {
            assert!(Instant::now() < deadline, "no helper was started");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(500));

        // A right-click now is answered at once with an error, and starts nothing.
        let ticket = host.menu(std::slice::from_ref(&a), AT, false, Vec::new());
        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, vec![(ticket, Reply::Menu(Err(HELPER_GONE)))]);
        // Nor do more warm-ups.
        for _ in 0..5 {
            host.prepare(std::slice::from_ref(&a));
        }
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(host.shell_helper_starts(), 1, "not started again");
        assert!(host.shell_helper_pid().is_none());
        assert!(
            logged
                .lock()
                .unwrap()
                .iter()
                .any(|(m, _)| m.contains("soon after starting")),
            "{:?}",
            logged.lock().unwrap()
        );
    }

    #[test]
    fn killing_the_shell_helper_mid_menu_answers_it_with_an_error_and_leaves_the_other_lanes_alone()
    {
        let (_dir, a, _) = sandbox();
        let log = tempfile::tempdir().unwrap();
        let (host, woken, _) = shell_host();
        // Killed on purpose, young: no backoff before the next one.
        host.set_restart_backoff(Duration::ZERO);
        host.set_helper_env(&[
            // A safety net only: the test kills the helper long before.
            ("NOOKERY_TEST_MENU_CLOSE_MS", "10000"),
            ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
        ]);
        // The icon and open lanes are running first.
        host.request_icon(&notepad(), 32);
        host.open(MISSING);
        shell_replies(&host, &woken, 1);
        let deadline = Instant::now() + WAIT;
        while host.take_replies().is_empty() {
            assert!(Instant::now() < deadline, "no icon");
            std::thread::sleep(Duration::from_millis(20));
        }
        let (icons, opens) = (host.helper_pid().unwrap(), host.open_helper_pid().unwrap());

        let ticket = host.menu(std::slice::from_ref(&a), AT, false, extras());
        let deadline = Instant::now() + WAIT;
        let shell = loop {
            if let Some(pid) = host.shell_helper_pid() {
                break pid;
            }
            assert!(Instant::now() < deadline, "no shell helper");
            std::thread::sleep(Duration::from_millis(10));
        };
        wait_for_line(log.path(), shell, "menu shown with 2 extras");
        kill(shell);

        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(ticket, Reply::Menu(Err(HELPER_GONE)))]);

        // The other lanes didn't notice.
        host.request_icon(&notepad(), 48);
        let deadline = Instant::now() + WAIT;
        let icon = loop {
            if let Some(r) = host.take_replies().pop() {
                break r;
            }
            assert!(Instant::now() < deadline, "no icon");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(icon.icon.is_some());
        host.open(MISSING);
        assert!(matches!(
            shell_replies(&host, &woken, 1)[0].1,
            Reply::Opened(Err(_))
        ));
        assert_eq!(host.helper_pid(), Some(icons));
        assert_eq!(host.open_helper_pid(), Some(opens));

        // The next shell request starts a new helper, and a menu may open again.
        let again = host.menu(&[a], AT, false, vec![]);
        let deadline = Instant::now() + WAIT;
        let next = loop {
            if let Some(pid) = host.shell_helper_pid().filter(|&p| p != shell) {
                break pid;
            }
            assert!(Instant::now() < deadline, "no new shell helper");
            std::thread::sleep(Duration::from_millis(10));
        };
        wait_for_line(log.path(), next, "menu shown with 0 extras");
        kill(next);
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(again, Reply::Menu(Err(HELPER_GONE)))]
        );
    }

    #[test]
    fn the_helper_waits_for_its_own_window_before_exiting_at_idle() {
        let (_dir, a, _) = sandbox();
        let (host, woken, _) = shell_host();
        host.set_helper_env(&[("NOOKERY_TEST_IDLE_MS", "1000")]);

        // With no window, it goes at idle.
        host.verbs(std::slice::from_ref(&a));
        shell_replies(&host, &woken, 1);
        let first = host.shell_helper_pid().unwrap();
        assert!(exits_within(first, Duration::from_secs(10)), "idle exit");

        // With a window of its own showing, it stays past idle, and goes once the window closes.
        let ticket = host.test_window(3000);
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::TestWindow)]
        );
        let second = host.shell_helper_pid().unwrap();
        assert_ne!(first, second);
        assert!(
            !exits_within(second, Duration::from_millis(2000)),
            "it stays while its window shows"
        );
        assert!(
            exits_within(second, Duration::from_secs(10)),
            "it goes once the window has closed"
        );
    }

    #[test]
    fn a_helper_with_a_window_open_outlives_a_graceful_shutdown_and_goes_when_it_closes() {
        let (host, woken, _) = shell_host();
        let ticket = host.test_window(3000);
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::TestWindow)]
        );
        let pid = host.shell_helper_pid().unwrap();

        drop(host);
        assert!(
            !exits_within(pid, Duration::from_millis(1500)),
            "the job didn't end it, and its closed stdin didn't either"
        );
        assert!(
            exits_within(pid, Duration::from_secs(10)),
            "it goes once its window has closed"
        );
    }

    /// The top-level window of class `class` that belongs to process `pid`.
    fn window_of(pid: u32, class: &str) -> Option<windows_sys::Win32::Foundation::HWND> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId,
        };
        let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
        let mut after = std::ptr::null_mut();
        loop {
            let hwnd = unsafe {
                FindWindowExW(
                    std::ptr::null_mut(),
                    after,
                    class.as_ptr(),
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                return None;
            }
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
            if owner == pid {
                return Some(hwnd);
            }
            after = hwnd;
        }
    }

    #[test]
    fn a_helper_with_a_window_open_goes_when_windows_closes_the_app() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageW, WM_ENDSESSION, WM_QUERYENDSESSION,
        };
        /// `ENDSESSION_CLOSEAPP`: Restart Manager closing the app, for an update or a restart.
        const CLOSE_APP: isize = 1;
        let (host, woken, _) = shell_host();
        let ticket = host.test_window(60_000);
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::TestWindow)]
        );
        let pid = host.shell_helper_pid().unwrap();

        // As Windows does to each of the app's top-level windows: asks, then tells.
        let owner = window_of(pid, "NookeryShellHostOwner").expect("the helper's owner window");
        unsafe {
            assert_eq!(SendMessageW(owner, WM_QUERYENDSESSION, 0, CLOSE_APP), 1);
            SendMessageW(owner, WM_ENDSESSION, 1, CLOSE_APP);
        }
        assert!(
            exits_within(pid, Duration::from_secs(5)),
            "it goes, though its own window still shows"
        );
    }

    // ---- file operations and the folder picker ------------------------------------------------
    //
    // Sandbox files only, in temporary folders. `NOOKERY_TEST_NO_UI` keeps Explorer's progress,
    // conflict and confirmation dialogs off screen. The one Recycle Bin test sends a single
    // uniquely named, tiny sandbox file to the real Recycle Bin, then deletes that one item from
    // the bin for good.

    /// A shell host whose helpers run with `NOOKERY_TEST_NO_UI` and `sandbox` as
    /// `NOOKERY_SANDBOX`, plus `more`.
    fn file_ops_host(
        sandbox: &std::path::Path,
        more: &[(&str, &str)],
    ) -> (ShellHost, Receiver<()>, Logged) {
        let (host, woken, logged) = shell_host();
        let mut vars = vec![
            ("NOOKERY_TEST_NO_UI", "1"),
            ("NOOKERY_SANDBOX", sandbox.to_str().unwrap()),
        ];
        vars.extend_from_slice(more);
        host.set_helper_env(&vars);
        (host, woken, logged)
    }

    fn s(p: &std::path::Path) -> String {
        p.to_str().unwrap().to_owned()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort_by_key(|p| p.to_lowercase());
        v
    }

    fn transferred(got: &[(Ticket, Reply)], ticket: Ticket) -> Vec<String> {
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, ticket);
        match &got[0].1 {
            Reply::Transferred(Ok(arrived)) => arrived.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn copying_two_files_and_a_folder_lists_all_three_as_arrived_and_the_originals_stay() {
        let sandbox = tempfile::tempdir().unwrap();
        let from = sandbox.path().join("from");
        let to = sandbox.path().join("to");
        std::fs::create_dir_all(from.join("Folder")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();
        std::fs::write(from.join("b.txt"), "b").unwrap();
        std::fs::write(from.join("Folder").join("inner.txt"), "inner").unwrap();
        let sources = vec![
            s(&from.join("a.txt")),
            s(&from.join("b.txt")),
            s(&from.join("Folder")),
        ];

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let ticket = host.transfer(&sources, &s(&to), true);
        let arrived = transferred(&shell_replies(&host, &woken, 1), ticket);

        assert_eq!(
            sorted(arrived),
            sorted(vec![
                s(&to.join("a.txt")),
                s(&to.join("b.txt")),
                s(&to.join("Folder")),
            ])
        );
        assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "a");
        assert_eq!(
            std::fs::read_to_string(to.join("Folder").join("inner.txt")).unwrap(),
            "inner"
        );
        for source in &sources {
            assert!(std::path::Path::new(source).exists(), "the original stays");
        }
    }

    #[test]
    fn copying_onto_a_file_of_the_same_name_reports_the_renamed_copy_as_arrived() {
        let sandbox = tempfile::tempdir().unwrap();
        let from = sandbox.path().join("from");
        let to = sandbox.path().join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.txt"), "new").unwrap();
        std::fs::write(to.join("a.txt"), "old").unwrap();

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let ticket = host.transfer(&[s(&from.join("a.txt"))], &s(&to), true);
        let arrived = transferred(&shell_replies(&host, &woken, 1), ticket);

        assert_eq!(arrived.len(), 1, "{arrived:?}");
        let copy = std::path::Path::new(&arrived[0]);
        assert_eq!(copy.parent(), Some(to.as_path()));
        assert_ne!(copy, to.join("a.txt"), "kept both, under a new name");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "old");
    }

    #[test]
    fn moving_on_one_drive_removes_the_sources() {
        let sandbox = tempfile::tempdir().unwrap();
        let from = sandbox.path().join("from");
        let to = sandbox.path().join("to");
        std::fs::create_dir_all(from.join("Folder")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();
        let sources = vec![s(&from.join("a.txt")), s(&from.join("Folder"))];

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let ticket = host.transfer(&sources, &s(&to), false);
        let arrived = transferred(&shell_replies(&host, &woken, 1), ticket);

        assert_eq!(
            sorted(arrived),
            sorted(vec![s(&to.join("a.txt")), s(&to.join("Folder"))])
        );
        for source in &sources {
            assert!(!std::path::Path::new(source).exists(), "the source moved");
        }
        assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "a");
    }

    #[test]
    fn a_source_already_in_the_target_folder_is_skipped() {
        let sandbox = tempfile::tempdir().unwrap();
        let from = sandbox.path().join("from");
        let to = sandbox.path().join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("here.txt"), "here").unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let ticket = host.transfer(
            &[s(&to.join("here.txt")), s(&from.join("a.txt"))],
            &s(&to),
            true,
        );
        let arrived = transferred(&shell_replies(&host, &woken, 1), ticket);

        assert_eq!(arrived, [s(&to.join("a.txt"))]);
        let names: Vec<_> = std::fs::read_dir(&to)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "no copy of here.txt: {names:?}");
    }

    /// Where the Recycle Bin keeps the item deleted from `original`: its `$I` (record) and `$R`
    /// (content) entries, in this user's folder of the bin on `original`'s drive.
    fn in_recycle_bin(original: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
        let wanted: Vec<u16> = original.to_str()?.encode_utf16().collect();
        let drive = original.to_str()?.get(..2)?;
        // Only this user's own folder of the bin, named by their SID.
        let mine = PathBuf::from(format!(r"{drive}\$Recycle.Bin\{}", user_sid()?));
        {
            for entry in std::fs::read_dir(&mine).ok()?.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(rest) = name.strip_prefix("$I") else {
                    continue;
                };
                let Ok(record) = std::fs::read(entry.path()) else {
                    continue;
                };
                // Version 2: 8-byte version, 8-byte size, 8-byte time, a u32 length in UTF-16
                // units (with its NUL), then the path. Version 1: the path in 520 bytes.
                let units: Vec<u16> = match record.get(..8).map(|v| v[0]) {
                    Some(2) if record.len() >= 28 => record[28..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect(),
                    Some(1) if record.len() >= 24 => record[24..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect(),
                    _ => continue,
                };
                let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                let path = String::from_utf16_lossy(&units[..len]);
                if path.eq_ignore_ascii_case(&String::from_utf16_lossy(&wanted)) {
                    return Some((entry.path(), mine.join(format!("$R{rest}"))));
                }
            }
        }
        None
    }

    /// This user's SID (`S-1-5-…`), from `whoami /user`.
    fn user_sid() -> Option<String> {
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let out = std::process::Command::new(format!(r"{windir}\System32\whoami.exe"))
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let sid = text.trim().rsplit(',').next()?.trim_matches('"').to_owned();
        sid.starts_with("S-1-").then_some(sid)
    }

    #[test]
    fn recycling_a_sandbox_file_sends_it_to_the_recycle_bin() {
        let sandbox = tempfile::tempdir().unwrap();
        let unique = format!(
            "nookery-test-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let file = sandbox.path().join(&unique);
        std::fs::write(&file, "x").unwrap();

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let ticket = host.recycle(&[s(&file)]);
        let got = shell_replies(&host, &woken, 1);
        assert_eq!(got, [(ticket, Reply::Recycled(Ok(true)))]);
        assert!(!file.exists(), "it left the sandbox");

        // Leave the bin as it was: delete that one item from it for good.
        match in_recycle_bin(&file) {
            Some((record, content)) => {
                // Only ever the one-byte test file.
                assert_eq!(std::fs::metadata(&content).unwrap().len(), 1);
                assert_eq!(std::fs::read_to_string(&content).unwrap(), "x");
                std::fs::remove_file(&content).unwrap();
                std::fs::remove_file(&record).unwrap();
            }
            None => eprintln!(
                "Couldn't find {unique} in the Recycle Bin; left the bin alone. Empty it by hand \
                 if it's there."
            ),
        }
    }

    #[test]
    fn with_the_test_switch_recycling_refuses_a_path_outside_the_sandbox() {
        let sandbox = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inside = sandbox.path().join("inside.txt");
        let elsewhere = outside.path().join("outside.txt");
        std::fs::write(&inside, "in").unwrap();
        std::fs::write(&elsewhere, "out").unwrap();
        // A path that only looks inside, by way of `..`.
        let sneaky = sandbox.path().join("..").join(
            outside
                .path()
                .strip_prefix(sandbox.path().parent().unwrap())
                .unwrap_or(outside.path())
                .join("outside.txt"),
        );

        let (host, woken, _) = file_ops_host(sandbox.path(), &[]);
        let a = host.recycle(&[s(&inside), s(&elsewhere)]);
        let b = host.recycle(&[s(&sneaky)]);
        let got = shell_replies(&host, &woken, 2);
        assert_eq!(got[0].0, a);
        assert_eq!(got[1].0, b);
        for (_, reply) in &got {
            assert!(matches!(reply, Reply::Recycled(Err(_))), "{reply:?}");
        }
        assert!(inside.exists() && elsewhere.exists(), "nothing was deleted");
    }

    #[test]
    fn the_cancel_switch_answers_no_and_deletes_nothing() {
        let sandbox = tempfile::tempdir().unwrap();
        let file = sandbox.path().join("keep.txt");
        std::fs::write(&file, "keep").unwrap();

        let (host, woken, _) = file_ops_host(sandbox.path(), &[("NOOKERY_TEST_RECYCLE", "cancel")]);
        let ticket = host.recycle(&[s(&file)]);
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::Recycled(Ok(false)))]
        );
        assert!(file.exists());
    }

    #[test]
    fn pick_folder_with_the_test_switch_returns_that_folder_without_ui() {
        let sandbox = tempfile::tempdir().unwrap();
        let folder = sandbox.path().join("Picked ✓");
        std::fs::create_dir_all(&folder).unwrap();
        let log = tempfile::tempdir().unwrap();

        let (host, woken, _) = file_ops_host(
            sandbox.path(),
            &[
                ("NOOKERY_TEST_PICK", folder.to_str().unwrap()),
                ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
            ],
        );
        let ticket = host.pick_folder("Choose a folder to show in a nook");
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::Picked(Some(s(&folder))))]
        );
        let pid = host.shell_helper_pid().unwrap();
        assert!(
            !test_log(log.path(), pid)
                .iter()
                .any(|l| l.starts_with("picker shown")),
            "no dialog"
        );
    }

    #[test]
    fn the_real_folder_picker_closed_as_soon_as_it_shows_gives_nothing() {
        let log = tempfile::tempdir().unwrap();
        let (host, woken, _) = shell_host();
        host.set_helper_env(&[
            // Closed (as Cancel) as soon as it is seen on screen.
            ("NOOKERY_TEST_PICK_CLOSE", "1"),
            ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
        ]);
        let ticket = host.pick_folder("Choose a folder to show in a nook");
        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::Picked(None))]
        );
        let pid = host.shell_helper_pid().unwrap();
        let lines = test_log(log.path(), pid);
        assert!(lines.iter().any(|l| l == "picker shown"), "{lines:?}");
    }

    #[test]
    fn killing_the_helper_mid_transfer_gives_an_error_and_claims_nothing() {
        let sandbox = tempfile::tempdir().unwrap();
        let log = tempfile::tempdir().unwrap();
        let from = sandbox.path().join("from");
        let to = sandbox.path().join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();

        let (host, woken, _) = file_ops_host(
            sandbox.path(),
            &[
                // A safety net only: the test kills the helper long before.
                ("NOOKERY_TEST_TRANSFER_PAUSE_MS", "20000"),
                ("NOOKERY_TEST_LOG", log.path().to_str().unwrap()),
            ],
        );
        // Killed on purpose, young: no backoff before the next one.
        host.set_restart_backoff(Duration::ZERO);
        let ticket = host.transfer(&[s(&from.join("a.txt"))], &s(&to), false);
        let deadline = Instant::now() + WAIT;
        let pid = loop {
            if let Some(pid) = host.shell_helper_pid() {
                break pid;
            }
            assert!(Instant::now() < deadline, "no shell helper");
            std::thread::sleep(Duration::from_millis(10));
        };
        wait_for_line(log.path(), pid, "transfer started");
        kill(pid);

        assert_eq!(
            shell_replies(&host, &woken, 1),
            [(ticket, Reply::Transferred(Err(HELPER_GONE)))]
        );
        assert!(from.join("a.txt").exists());
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);
    }
}
