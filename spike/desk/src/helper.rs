//! `spike-desk.exe --shell-host <op> …`: the short-lived shell helper, and how the window process starts it.
//!
//! - `menu <path> <x> <y> <t0>`: Explorer's right-click menu for `path` at screen point (x, y). `t0` is the
//!   right-click's `GetSystemTimePreciseAsFileTime`; the helper appends `t1 − t0` (ms) at its first `WM_INITMENUPOPUP`,
//!   and the time since `t0` at three stages on the way: its `main`, OLE and the owner window ready, and
//!   `QueryContextMenu` done.
//! - `copy <path> <folder>`: `IFileOperation::CopyItem`, then `PerformOperations`, with Explorer's progress window.
//! - `pick`: `IFileOpenDialog` with `FOS_PICKFOLDERS`.
//!
//! Then `--run <pid>` (the window process), `--label <step>`, and `--auto`: the menu and the picker close themselves,
//! and no menu command is ever invoked.
//!
//! After its operation the helper waits 60 s, pumping messages, then exits. As it exits it appends its
//! `PeakPagefileUsage` (peak private bytes) and module counts to `%TEMP%\nookery-helper.csv`.

use crate::{
    measure::{self, Tag, log},
    shell,
};
use std::{
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::Ole::{OleInitialize, OleUninitialize},
    core::w,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            CreateProcessW, GetCurrentProcessId, PROCESS_INFORMATION, STARTF_FORCEOFFFEEDBACK, STARTUPINFOW, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, MSG,
        MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassExW, SM_CXSCREEN,
        SM_CYSCREEN, TranslateMessage, WM_QUIT, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
    },
};

/// How long the helper stays after its operation.
const LINGER: Duration = Duration::from_secs(60);

struct Args {
    op: String,
    positional: Vec<String>,
    run: u32,
    label: String,
    auto: bool,
}

fn parse(args: &[String]) -> Args {
    let mut positional = Vec::new();
    let (mut run, mut label, mut auto) = (0, "interactive".to_string(), false);
    let mut it = args.iter();
    let op = it.next().cloned().unwrap_or_default();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--run" => run = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--label" => label = it.next().cloned().unwrap_or_default(),
            "--auto" => auto = true,
            _ => positional.push(a.clone()),
        }
    }
    Args { op, positional, run, label, auto }
}

unsafe extern "system" fn owner_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = shell::on_message(hwnd, msg, wparam, lparam) {
        return result;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The hidden owner window for the menu, the progress window and the picker, at `(x, y)`.
fn owner_window(x: i32, y: i32) -> HWND {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(owner_proc),
            hInstance: instance,
            lpszClassName: w!("NookerySpikeShellHost").0,
            ..Default::default()
        };
        RegisterClassExW(&class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("NookerySpikeShellHost").0,
            w!("Nookery spike shell helper").0,
            WS_POPUP,
            x,
            y,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    }
}

/// Pumps messages until `wait` has passed.
fn pump_for(wait: Duration) {
    let deadline = Instant::now() + wait;
    let mut msg = MSG::default();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        unsafe { MsgWaitForMultipleObjectsEx(0, std::ptr::null(), left.as_millis() as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                continue;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn hr_of(r: &windows::core::Result<impl Sized>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("hr=0x{:08X}", e.code().0),
    }
}

/// `--shell-host …`. Returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let a = parse(args);
    let tag = Tag { run: a.run, op: a.op.clone(), label: a.label.clone() };
    let pid = unsafe { GetCurrentProcessId() };
    let say = |line: &str| log(&format!("helper {pid} {} {}: {line}", a.op, a.label));
    // For a menu, where the delay goes: milliseconds since the right-click's t0 at each stage.
    let num = |i: usize| a.positional.get(i).and_then(|v| v.parse::<i64>().ok());
    let t0 = if a.op == "menu" { num(3).map(|t| t as u64) } else { None };
    let stage = |metric: &str| {
        if let Some(t0) = t0 {
            measure::record(&tag, metric, measure::filetime_now().saturating_sub(t0) as f64 / 10_000.0);
        }
    };
    stage("at_main_ms");

    // An STA with OLE, as the menu's Copy and Cut need.
    let ole = unsafe { OleInitialize(None) };
    if let Err(e) = &ole {
        say(&format!("OleInitialize failed: hr=0x{:08X}", e.code().0));
    }
    let (x, y) = match a.op.as_str() {
        "menu" => (num(1).unwrap_or(0) as i32, num(2).unwrap_or(0) as i32),
        _ => unsafe { (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 3) },
    };
    let owner = owner_window(x, y);
    stage("at_ready_ms");

    let code = match (a.op.as_str(), a.positional.as_slice()) {
        ("menu", [path, ..]) if t0.is_some() => {
            let t0 = t0.unwrap_or(0);
            let result = shell::show_menu(owner, &PathBuf::from(path), POINT { x, y }, t0, a.auto, tag.clone());
            match &result {
                Ok(m) => {
                    measure::record(&tag, "menu_items", f64::from(m.items));
                    measure::record(&tag, "foreground", f64::from(u8::from(m.foreground)));
                    say(&format!(
                        "menu closed; {} entries; came to the front {}; command {}; invoked {}",
                        m.items,
                        m.foreground,
                        m.command,
                        m.invoked.as_ref().map_or("nothing".into(), hr_of)
                    ));
                }
                Err(e) => say(&format!("menu failed: hr=0x{:08X}", e.code().0)),
            }
            i32::from(result.is_err())
        }
        ("copy", [source, folder, ..]) => {
            let started = Instant::now();
            let result = shell::copy(owner, &PathBuf::from(source), &PathBuf::from(folder));
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            measure::record(&tag, "copy_ms", ms);
            measure::record(&tag, "ok", f64::from(u8::from(matches!(result, Ok(false)))));
            say(&format!("copy {} in {ms:.0} ms; aborted {}", hr_of(&result), result.as_ref().is_ok_and(|&a| a)));
            i32::from(!matches!(result, Ok(false)))
        }
        ("pick", _) => {
            let result = shell::pick(owner, a.auto);
            match &result {
                Ok(p) => {
                    measure::record(&tag, "shown", f64::from(u8::from(p.shown)));
                    say(&format!("picker closed: hr=0x{:08X}; seen visible {}; WM_CLOSE posted {} time(s)", p.hr, p.shown, p.closes));
                }
                Err(e) => say(&format!("picker failed: hr=0x{:08X}", e.code().0)),
            }
            i32::from(result.is_err())
        }
        _ => {
            say("unknown operation or missing arguments");
            2
        }
    };

    say(&format!("operation done; waiting {} s", LINGER.as_secs()));
    pump_for(LINGER);

    let peak = measure::peak_private();
    let (private, _) = measure::memory();
    let (modules, outside) = measure::module_counts();
    measure::record(&tag, "peak_private_bytes", peak as f64);
    measure::record(&tag, "private_bytes_at_exit", private as f64);
    measure::record(&tag, "modules", modules as f64);
    measure::record(&tag, "modules_outside_windows", outside as f64);
    say(&format!(
        "exit: peak private {:.1} MB, private {:.1} MB; {modules} modules, {outside} from outside the Windows folder",
        measure::mb(peak),
        measure::mb(private)
    ));
    unsafe {
        DestroyWindow(owner);
        if ole.is_ok() {
            OleUninitialize();
        }
    }
    code
}

// ---- the window side ----------------------------------------------------------------------------------------------

/// A started helper.
pub struct Started {
    process: HANDLE,
}

impl Started {
    pub fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.process, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.process) };
    }
}

/// Quotes one argument for `CommandLineToArgvW` and the Rust runtime's parser.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Starts `spike-desk.exe --shell-host <args…>` with `CreateProcessW`, then `AllowSetForegroundWindow(pid)` so its
/// menu or dialog may come to the front. Logs whether that grant was allowed.
pub fn start(args: &[String]) -> windows::core::Result<Started> {
    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_thread())?;
    let mut line = quote(&exe.to_string_lossy());
    line.push_str(" --shell-host");
    for a in args {
        line.push(' ');
        line.push_str(&quote(a));
    }
    let mut line: Vec<u16> = std::ffi::OsStr::new(&line).encode_wide().chain(Some(0)).collect();
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_FORCEOFFFEEDBACK, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(windows::core::Error::from_thread());
    }
    let allowed = unsafe { AllowSetForegroundWindow(pi.dwProcessId) } != 0;
    let grant = if allowed { "allowed".to_string() } else { format!("refused, error {}", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)) };
    log(&format!("started helper {} ({}); AllowSetForegroundWindow {grant}", pi.dwProcessId, args.first().map_or("", String::as_str)));
    unsafe { CloseHandle(pi.hThread) };
    Ok(Started { process: pi.hProcess })
}
