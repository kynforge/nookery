use std::{fs::OpenOptions, io::Write, sync::mpsc, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use velopack::VelopackApp;
use windows_sys::Win32::{
    Foundation::{GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT, ERROR_CANCELLED, CloseHandle},
    System::Threading::WaitForSingleObject,
    UI::{
        Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
        WindowsAndMessaging::{MessageBoxW, MB_OK, SW_HIDE},
    },
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn log(line: &str) {
    let path = std::env::temp_dir().join("nookery-hook-spike.txt");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn utc_now() -> String {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (s / 86400, s % 86400);
    // civil-from-days (Howard Hinnant)
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Runs `cmd.exe /c exit 0` elevated and returns the outcome text. Blocks on the UAC prompt.
fn elevate() -> String {
    let verb = wide("runas");
    let file = wide("cmd.exe");
    let params = wide("/c exit 0");
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let e = unsafe { GetLastError() };
        return if e == ERROR_CANCELLED { "declined".into() } else { format!("failed error={e}") };
    }
    let r = unsafe { WaitForSingleObject(info.hProcess, 25_000) };
    let e = unsafe { GetLastError() };
    unsafe { CloseHandle(info.hProcess) };
    match r {
        WAIT_OBJECT_0 => "accepted".into(),
        WAIT_TIMEOUT => "timed out".into(),
        _ => format!("failed wait={r} error={e}"),
    }
}

fn hook(_version: semver::Version) {
    let start = Instant::now();
    log(&format!("hook ran {}", utc_now()));
    // The 25 s budget runs from the hook's start and covers the UAC prompt.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(elevate());
    });
    let budget = Duration::from_secs(25);
    let outcome = rx
        .recv_timeout(budget.saturating_sub(start.elapsed()))
        .unwrap_or_else(|_| "timed out".into());
    log(&format!("{outcome} after {} ms", start.elapsed().as_millis()));
}

fn main() {
    VelopackApp::build().on_before_uninstall_fast_callback(hook).run();
    let text = wide("Nookery hook spike installed");
    let title = wide("Nookery spike");
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK) };
}
