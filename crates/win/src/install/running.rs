//! Waiting for a closed Nookery to be gone. A copy asked to close lets go of its lock first and
//! can take a few seconds more to exit, and until then its exe can't be moved or replaced.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};

/// How long [`wait_for_exit`] gives a closed copy, by default.
pub const EXIT_WAIT: Duration = Duration::from_secs(15);

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a handle this module opened, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Waits up to `wait` for every process running `exe` (other than this one) to end. True when
/// none is left; false if one still runs at the end. A process that can't be opened to ask
/// its path isn't waited for.
pub fn wait_for_exit(exe: &Path, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    let Some(want) = comparable(exe) else {
        return true;
    };
    for process in running(&want) {
        let left = deadline.saturating_duration_since(Instant::now());
        let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: an open process handle.
        if unsafe { WaitForSingleObject(process.0, ms) } == WAIT_TIMEOUT {
            return false;
        }
    }
    true
}

/// Does `attempt` and, while it fails because a file is in use (sharing violation or access
/// denied), again after 250 ms, 500 ms, 1 s and 2 s. Other errors return at once.
pub fn retry_in_use<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const SHARING_VIOLATION: i32 = 32;
    const ACCESS_DENIED: i32 = 5;
    let mut pause = Duration::from_millis(250);
    for _ in 0..4 {
        match attempt() {
            Err(e) if matches!(e.raw_os_error(), Some(SHARING_VIOLATION | ACCESS_DENIED)) => {
                std::thread::sleep(pause);
                pause *= 2;
            }
            other => return other,
        }
    }
    attempt()
}

/// `path` resolved, without `\?\`, lowercase: to compare with a process's image.
fn comparable(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).ok()?;
    let text = resolved.to_string_lossy();
    Some(text.strip_prefix(r"\?\").unwrap_or(&text).to_lowercase())
}

/// The processes (but this one) whose image is `want` (as [`comparable`] gives it), opened to
/// wait on.
fn running(want: &str) -> Vec<Owned> {
    let own = std::process::id();
    let mut found = Vec::new();
    // SAFETY: a snapshot handle, closed by `Owned`.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return found;
    }
    let snapshot = Owned(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `entry` is sized as the call requires.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        let pid = entry.th32ProcessID;
        if pid != own && pid != 0 {
            // SAFETY: plain call; a null handle means it couldn't be opened.
            let process = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
            if !process.is_null() {
                let process = Owned(process);
                if image(&process).is_some_and(|p| comparable(&p).is_some_and(|p| p == want)) {
                    found.push(process);
                }
            }
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    found
}

fn image(process: &Owned) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` u16s.
    let ok = unsafe {
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return None;
    }
    use std::os::windows::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buf[..len as usize],
    )))
}
