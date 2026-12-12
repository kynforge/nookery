//! Waiting for a closed copy to be gone: a fake slow-exiting process (this test exe, copied
//! into a temp folder and run as its `slow_exit_helper`, which sleeps and exits).

use nookery_win::install::running::{retry_in_use, wait_for_exit};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Run in a child: sleeps `NOOKERY_TEST_SLEEP_MS`, then exits.
#[test]
#[ignore = "a helper the other tests run"]
fn slow_exit_helper() {
    let ms = std::env::var("NOOKERY_TEST_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(Duration::from_millis(ms));
}

/// This exe copied as `<temp>\nookery.exe`, started to exit after `ms`.
fn slow_exiter(dir: &Path, ms: u64) -> (PathBuf, Child) {
    let exe = dir.join("nookery.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let child = Command::new(&exe)
        .args(["--ignored", "--exact", "slow_exit_helper", "--quiet"])
        .env("NOOKERY_TEST_SLEEP_MS", ms.to_string())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    (exe, child)
}

#[test]
fn waits_for_a_slow_exit_then_the_exe_can_go() {
    let dir = tempfile::tempdir().unwrap();
    let (exe, mut child) = slow_exiter(dir.path(), 2000);
    let started = Instant::now();
    assert!(std::fs::remove_file(&exe).is_err(), "in use while it runs");

    assert!(wait_for_exit(&exe, Duration::from_secs(15)));
    assert!(started.elapsed() >= Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_some(), "it has exited");
    std::fs::remove_file(&exe).unwrap();
}

#[test]
fn a_copy_still_running_after_the_wait_gives_false() {
    let dir = tempfile::tempdir().unwrap();
    let (exe, mut child) = slow_exiter(dir.path(), 3000);
    let started = Instant::now();
    assert!(!wait_for_exit(&exe, Duration::from_millis(300)));
    assert!(started.elapsed() < Duration::from_secs(2));
    child.wait().unwrap();
    assert!(wait_for_exit(&exe, Duration::from_millis(300)));
}

#[test]
fn nothing_running_or_no_exe_returns_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("nookery.exe");
    assert!(wait_for_exit(&exe, Duration::from_secs(5)));
    std::fs::write(&exe, "not running").unwrap();
    let started = Instant::now();
    assert!(wait_for_exit(&exe, Duration::from_secs(5)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_file_in_use_gets_more_tries_and_other_errors_none() {
    let dir = tempfile::tempdir().unwrap();
    let (exe, mut child) = slow_exiter(dir.path(), 1000);
    retry_in_use(|| std::fs::remove_file(&exe)).expect("removed once the process exited");
    child.wait().unwrap();

    let mut tries = 0;
    let started = Instant::now();
    let missing = retry_in_use(|| {
        tries += 1;
        std::fs::remove_file(dir.path().join("missing"))
    });
    assert!(missing.is_err());
    assert_eq!(tries, 1);
    assert!(started.elapsed() < Duration::from_millis(200));
}
