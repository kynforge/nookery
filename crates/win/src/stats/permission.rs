//! "Turn on FPS": adds this account to Performance Log Users, the group Windows lets read
//! present events without admin. One admin prompt; the change takes effect at the next sign-in.

use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::Security::{
    CreateWellKnownSid, LookupAccountSidW, WinBuiltinPerfLoggingUsersSid,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// The group's name on this PC: it is translated on Windows in other languages, so it is
/// looked up from its well-known SID (S-1-5-32-559).
pub fn group_name() -> Option<String> {
    let mut sid = [0u8; 68];
    let mut size = sid.len() as u32;
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let (mut n, mut d, mut use_) = (name.len() as u32, domain.len() as u32, 0);
    // SAFETY: buffers sized as passed.
    unsafe {
        if CreateWellKnownSid(
            WinBuiltinPerfLoggingUsersSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr().cast(),
            &mut size,
        ) == 0
        {
            return None;
        }
        if LookupAccountSidW(
            std::ptr::null(),
            sid.as_mut_ptr().cast(),
            name.as_mut_ptr(),
            &mut n,
            domain.as_mut_ptr(),
            &mut d,
            &mut use_,
        ) == 0
        {
            return None;
        }
    }
    Some(String::from_utf16_lossy(&name[..n as usize]))
}

/// This account as `net localgroup` takes it: `DOMAIN\user`.
fn account() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?;
    Some(match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Runs `net localgroup "<group>" "<me>" /add` as administrator (Windows asks first) and
/// waits. `Ok(true)` once added (or already a member), `Ok(false)` if the prompt was refused.
pub fn add_me() -> io::Result<bool> {
    let group = group_name().ok_or_else(|| io::Error::other("group not found"))?;
    let me = account().ok_or_else(|| io::Error::other("account not found"))?;
    let params = wide(&format!("localgroup \"{group}\" \"{me}\" /add"));
    let verb = wide("runas");
    let file = wide("net.exe");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        nShow: SW_HIDE,
        // SAFETY: plain data; the rest zero.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: strings outlive the call; the process handle is closed below.
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            let e = io::Error::last_os_error();
            // ERROR_CANCELLED: the admin prompt was refused.
            return if e.raw_os_error() == Some(1223) {
                Ok(false)
            } else {
                Err(e)
            };
        }
        if info.hProcess.is_null() {
            return Ok(true);
        }
        let mut code = 1u32;
        if WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
            GetExitCodeProcess(info.hProcess, &mut code);
        }
        CloseHandle(info.hProcess);
        // `net` exits 2 for "already a member" (error 1378), which is fine too.
        Ok(code == 0 || code == 2)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_group_has_a_name() {
        assert!(!super::group_name().unwrap().is_empty());
    }
}
