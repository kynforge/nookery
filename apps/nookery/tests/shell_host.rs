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
