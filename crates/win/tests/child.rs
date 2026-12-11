//! `child::spawn`: only the two pipe ends are inherited, and the job ends the child with its
//! `Process`. Also that the shell helper's client starts its helpers the same way.
//!
//! The child is this test binary itself (`harness = false`): run with `--stub`, it copies its
//! stdin to its stdout until stdin closes; run as a shell helper (`--shell-host ...`), it
//! reads its stdin until it closes and answers nothing.

use nookery_win::child;
use nookery_win::shell_host::ShellHost;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--stub") => {
            let mut input = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut input);
            let _ = std::io::stdout().write_all(&input);
            return;
        }
        Some(nookery_win::shell_host::VERB) => {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            return;
        }
        _ => {}
    }
    let filter = args.iter().find(|a| !a.starts_with('-')).cloned();
    type Test = (&'static str, fn());
    let tests: &[Test] = &[
        (
            "only_the_pipe_ends_are_inherited",
            only_the_pipe_ends_are_inherited,
        ),
        (
            "the_job_ends_the_child_when_its_process_drops",
            the_job_ends_the_child_when_its_process_drops,
        ),
        (
            "without_the_job_the_child_outlives_its_process",
            without_the_job_the_child_outlives_its_process,
        ),
        (
            "the_shell_helpers_client_starts_through_child_spawn",
            the_shell_helpers_client_starts_through_child_spawn,
        ),
    ];
    let mut failed = 0;
    for (name, test) in tests {
        if filter.as_deref().is_some_and(|f| !name.contains(f)) {
            continue;
        }
        let result = std::panic::catch_unwind(test);
        println!(
            "test {name} ... {}",
            if result.is_ok() { "ok" } else { "FAILED" }
        );
        if result.is_err() {
            failed += 1;
        }
    }
    if failed > 0 {
        println!("{failed} failed");
        std::process::exit(1);
    }
}

fn me() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// An event this process could hand down: made inheritable.
struct Inheritable(HANDLE);

impl Inheritable {
    fn new() -> Self {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let event = unsafe { CreateEventW(&attributes, 1, 0, std::ptr::null()) };
        assert!(!event.is_null());
        Inheritable(event)
    }

    /// Whether process `pid` holds this same event under the same handle value, as an
    /// inherited handle would be.
    fn held_by(&self, pid: u32) -> bool {
        unsafe {
            let process = OpenProcess(PROCESS_DUP_HANDLE, 0, pid);
            assert!(!process.is_null(), "open the child");
            let mut copy: HANDLE = std::ptr::null_mut();
            let ok = DuplicateHandle(
                process,
                self.0,
                GetCurrentProcess(),
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            );
            CloseHandle(process);
            if ok == 0 {
                return false;
            }
            let same = CompareObjectHandles(copy, self.0) != 0;
            CloseHandle(copy);
            same
        }
    }
}

impl Drop for Inheritable {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Waits up to `wait` for process `pid` to end. True if it has (or is already gone).
fn exits_within(pid: u32, wait: Duration) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true;
        }
        let ms = wait.as_millis() as u32;
        let ended = WaitForSingleObject(process, ms) == WAIT_OBJECT_0;
        CloseHandle(process);
        ended
    }
}

fn only_the_pipe_ends_are_inherited() {
    let event = Inheritable::new();
    let child = child::spawn(&me(), &[OsStr::new("--stub")], true).unwrap();

    assert!(
        !event.held_by(child.process.pid),
        "an inheritable handle that isn't a pipe end stayed behind"
    );
    // The pipe ends are its stdin and stdout.
    let (mut stdin, mut stdout) = (child.stdin, child.stdout);
    stdin.write_all(b"hello\n").unwrap();
    drop(stdin);
    let mut echoed = String::new();
    stdout.read_to_string(&mut echoed).unwrap();
    assert_eq!(echoed, "hello\n");
    assert!(child.process.wait(Duration::from_secs(10)));
}

fn the_job_ends_the_child_when_its_process_drops() {
    let child::Child {
        stdin,
        stdout,
        process,
    } = child::spawn(&me(), &[OsStr::new("--stub")], true).unwrap();
    let pid = process.pid;
    assert!(!exits_within(pid, Duration::from_millis(300)), "it waits");

    drop(process);

    assert!(
        exits_within(pid, Duration::from_secs(5)),
        "the job ended it"
    );
    drop((stdin, stdout));
}

fn without_the_job_the_child_outlives_its_process() {
    let child::Child {
        stdin,
        stdout,
        process,
    } = child::spawn(&me(), &[OsStr::new("--stub")], false).unwrap();
    let pid = process.pid;

    drop(process);

    assert!(!exits_within(pid, Duration::from_millis(500)));
    drop(stdin);
    assert!(
        exits_within(pid, Duration::from_secs(5)),
        "its stdin closed"
    );
    drop(stdout);
}

fn the_shell_helpers_client_starts_through_child_spawn() {
    let event = Inheritable::new();
    let host = ShellHost::new(me(), || {}, |_, _| {});
    host.request_icon(r"C:\definitely\not\here.xyz", 32);
    let until = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        if let Some(pid) = host.helper_pid() {
            break pid;
        }
        assert!(Instant::now() < until, "the helper started");
        std::thread::sleep(Duration::from_millis(20));
    };

    assert!(
        !event.held_by(pid),
        "the helper inherited a handle that isn't one of its pipe ends"
    );
    drop(host);
    assert!(
        exits_within(pid, Duration::from_secs(10)),
        "its stdin closed"
    );
}
