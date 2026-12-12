//! Setup: `nookery-ui.exe --setup [--silent]`, or the exe run with no arguments under any
//! other name (`Nookery-Setup-<version>.exe`). It installs Nookery just for this user, with
//! [`nookery_win::install`], and shows the installer's screens ([`screens`]).
//!
//! - **What it writes:** only through `install`: `<programs>\Nookery\`, the Installed apps
//!   entry and the Start menu shortcut. Under the development rules all three are the
//!   sandbox's, and it refuses to run without `NOOKERY_SANDBOX`. It writes no log: before
//!   Nookery is installed there's nowhere of Nookery's own to write one.
//! - **The payload:** `nookery.exe`, embedded at build time with the `setup` feature
//!   (`tools/pack.ps1`); `nookery-ui.exe` is this exe's own bytes, so the installed copy never
//!   carries the setup file's Mark of the Web; and the licence texts.
//! - **Never elevated:** run as administrator it refuses, changing nothing. Files written
//!   elevated couldn't later be replaced by an update.
//! - **Update and Reinstall** close a running Nookery first and start it again afterwards.
//!
//! Like `nookery.exe --set-hidden`, this is a command-line mode apart from the window mode
//! (`--parent`): the two never run in one process.

pub mod apply;
pub mod fetch;
pub mod screens;
pub mod uninstall;

use nookery_core::release::{SetupAction, Version, setup_action};
use nookery_win::install::{self, Installed, Payload, Places, Step};
use nookery_win::instance;
use std::borrow::Cow;
use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// This setup's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How long a running Nookery has to close for an update or a reinstall, as for
/// `--release-all`.
pub const CLOSE_WAIT: Duration = Duration::from_secs(15);

/// The licence, installed as `LICENSE.txt`.
pub const LICENCE: &str = include_str!("../../../../LICENSE");
/// The third-party notices, installed as `THIRD-PARTY-NOTICES.txt` (the same text About shows).
pub const NOTICES: &str = crate::present::NOTICES;

/// Setup's exit codes.
pub mod exit {
    /// Installed, or nothing needed doing, or the user closed setup.
    pub const OK: i32 = 0;
    /// Refused (run as administrator, or a development build without a sandbox), or the
    /// install failed and was rolled back, or a running Nookery didn't close.
    pub const FAILED: i32 = 1;
    /// This build has no `nookery.exe` to install.
    pub const NO_PAYLOAD: i32 = 3;
}

/// A setup mode, picked from the command line before anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Setup {
        silent: bool,
    },
    /// `--uninstall [--silent] [--from <folder>]`: `from` is given to the copy in `%TEMP%`
    /// ([`uninstall::hop`]).
    Uninstall {
        silent: bool,
        from: Option<PathBuf>,
    },
    /// `--update-fetch --parent <pid> --dir <install folder>` ([`fetch`]), in any order.
    UpdateFetch {
        parent: u32,
        dir: PathBuf,
    },
    /// `--apply-update --wait <pid> [--relaunch]` ([`apply`]), in any order.
    ApplyUpdate {
        wait: u32,
        relaunch: bool,
    },
}

/// The setup mode the command line (the arguments after the exe's name) and the exe's file
/// name ask for, or None for the window modes. `--setup` with `--silent` or nothing else; or
/// under any name but `nookery-ui.exe`, no arguments at all, or just `--silent` (the setup
/// file run silently); or `--uninstall`, with
/// `--silent` and `--from <folder>` or neither, in any order.
pub fn mode(args: &[String], exe_name: &str) -> Option<Mode> {
    if args.iter().any(|a| a == "--uninstall") {
        return uninstall_mode(args);
    }
    if args.iter().any(|a| a == "--update-fetch") {
        return fetch_mode(args);
    }
    if args.iter().any(|a| a == "--apply-update") {
        return apply_mode(args);
    }
    let setup_file = !exe_name.eq_ignore_ascii_case("nookery-ui.exe");
    match args {
        [] if setup_file => Some(Mode::Setup { silent: false }),
        [a] if a == "--silent" && setup_file => Some(Mode::Setup { silent: true }),
        [a] if a == "--setup" => Some(Mode::Setup { silent: false }),
        [a, b] if (a == "--setup" && b == "--silent") || (a == "--silent" && b == "--setup") => {
            Some(Mode::Setup { silent: true })
        }
        _ => None,
    }
}

fn fetch_mode(args: &[String]) -> Option<Mode> {
    let (mut verb, mut parent, mut dir) = (false, None, None);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--update-fetch" if !verb => verb = true,
            "--parent" if parent.is_none() => parent = Some(rest.next()?.parse().ok()?),
            "--dir" if dir.is_none() => dir = Some(PathBuf::from(rest.next()?)),
            _ => return None,
        }
    }
    Some(Mode::UpdateFetch {
        parent: parent?,
        dir: dir?,
    })
}

fn apply_mode(args: &[String]) -> Option<Mode> {
    let (mut verb, mut wait, mut relaunch) = (false, None, false);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--apply-update" if !verb => verb = true,
            "--wait" if wait.is_none() => wait = Some(rest.next()?.parse().ok()?),
            "--relaunch" if !relaunch => relaunch = true,
            _ => return None,
        }
    }
    Some(Mode::ApplyUpdate {
        wait: wait?,
        relaunch,
    })
}

fn uninstall_mode(args: &[String]) -> Option<Mode> {
    let (mut uninstall, mut silent, mut from) = (false, false, None);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--uninstall" if !uninstall => uninstall = true,
            "--silent" if !silent => silent = true,
            "--from" if from.is_none() => from = Some(PathBuf::from(rest.next()?)),
            _ => return None,
        }
    }
    Some(Mode::Uninstall { silent, from })
}

/// Whether this build follows the development rules, as `nookery.exe` does: a debug build, or
/// a `measure` build (never shipped).
pub const fn dev_rules() -> bool {
    cfg!(any(debug_assertions, feature = "measure"))
}

/// The files an install writes.
pub struct OwnedPayload {
    pub nookery: Cow<'static, [u8]>,
    pub nookery_ui: Vec<u8>,
    pub licence: &'static str,
    pub notices: &'static str,
}

impl OwnedPayload {
    fn as_payload(&self) -> Payload<'_> {
        Payload {
            nookery: &self.nookery,
            nookery_ui: &self.nookery_ui,
            licence: self.licence,
            notices: self.notices,
        }
    }
}

/// `nookery.exe`, as built into the setup file.
fn embedded_nookery() -> Option<&'static [u8]> {
    #[cfg(feature = "setup")]
    return Some(include_bytes!(env!("NOOKERY_PAYLOAD_EXE")));
    #[cfg(not(feature = "setup"))]
    None
}

/// The payload: `nookery.exe` embedded, or (development builds without the `setup` feature)
/// read from the file `NOOKERY_PAYLOAD` names; and this exe's own bytes as `nookery-ui.exe`.
/// None when there's no `nookery.exe` to install.
pub fn payload() -> io::Result<Option<OwnedPayload>> {
    let nookery = match embedded_nookery() {
        Some(bytes) => Cow::Borrowed(bytes),
        None => match dev_payload() {
            Some(path) => Cow::Owned(std::fs::read(path)?),
            None => return Ok(None),
        },
    };
    Ok(Some(OwnedPayload {
        nookery,
        nookery_ui: std::fs::read(std::env::current_exe()?)?,
        licence: LICENCE,
        notices: NOTICES,
    }))
}

/// `NOOKERY_PAYLOAD`, read only by a build that follows the development rules.
fn dev_payload() -> Option<PathBuf> {
    #[cfg(any(debug_assertions, feature = "measure"))]
    return std::env::var_os("NOOKERY_PAYLOAD")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    #[cfg(not(any(debug_assertions, feature = "measure")))]
    None
}

/// Everything setup needs to know before it shows anything.
pub struct Setup {
    /// `NOOKERY_SANDBOX` under the development rules: where [`Setup::places`] are.
    pub sandbox: Option<PathBuf>,
    pub payload: OwnedPayload,
    /// The version this setup installs.
    pub version: Version,
    /// Run as administrator.
    pub elevated: bool,
    /// Clearpane Nooks 0.1.4 is installed.
    pub old_nooks: bool,
    /// The single-instance name of the Nookery it installs (its sandbox's in a sandbox).
    pub instance: String,
    /// Development builds, for tests: the rename (counted from 1) that fails.
    pub fail_rename_at: Option<usize>,
}

/// What setup shows first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum First {
    /// Run as administrator: refused.
    Elevated,
    Action(SetupAction),
}

/// What setup does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Install,
    Reinstall,
    Update,
}

/// How a job is getting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Asking a running Nookery to close.
    Closing,
    Step(Step),
}

/// A finished job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// Nookery was running, and was started again.
    pub restarted: bool,
}

/// Why a job didn't finish. Either way nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The running Nookery didn't close within [`CLOSE_WAIT`].
    NotClosed,
    /// The install failed and was rolled back: a code, `<stage>.<Windows error>`, never a
    /// path or a message.
    Failed(String),
}

/// Where a failure happened, the first half of its code.
#[derive(Debug, Clone, Copy)]
enum Stage {
    Closing = 1,
    Copying = 2,
    AddingToStart = 3,
    Registering = 4,
}

fn code(stage: Stage, e: &io::Error) -> String {
    format!("{}.{}", stage as u8, e.raw_os_error().unwrap_or(0))
}

impl Setup {
    /// Setup for this process: its payload, environment and token. Err is the exit code, after
    /// a line on stderr: no payload, or a development build without a sandbox.
    pub fn from_env() -> Result<Setup, i32> {
        let payload = match payload() {
            Ok(Some(payload)) => payload,
            Ok(None) => {
                eprintln!("This build has no setup payload.");
                return Err(exit::NO_PAYLOAD);
            }
            Err(_) => {
                eprintln!("Setup couldn't read its payload.");
                return Err(exit::FAILED);
            }
        };
        let sandbox = if dev_rules() {
            let Some(sandbox) = std::env::var_os("NOOKERY_SANDBOX").filter(|s| !s.is_empty())
            else {
                eprintln!("A development build of Nookery Setup needs NOOKERY_SANDBOX.");
                return Err(exit::FAILED);
            };
            Some(std::path::absolute(PathBuf::from(sandbox)).map_err(|_| exit::FAILED)?)
        } else {
            None
        };
        let instance = sandbox
            .as_deref()
            .map_or_else(|| "Nookery".to_owned(), instance::sandbox_name);
        Ok(Setup {
            sandbox,
            payload,
            version: VERSION.parse().expect("the crate's version is a Version"),
            elevated: is_elevated(),
            old_nooks: install::old_nooks::installed_here(dev_rules()),
            instance,
            fail_rename_at: dev_fail_rename_at(),
        })
    }

    /// Where the install goes: the real places, or the sandbox's.
    pub fn places(&self) -> io::Result<Places> {
        install::places(dev_rules(), self.sandbox.as_deref())
    }

    pub fn installed(&self) -> Option<Installed> {
        self.places().ok().as_ref().and_then(install::installed)
    }

    pub fn first(&self) -> First {
        if self.elevated {
            return First::Elevated;
        }
        let installed = self.installed();
        First::Action(setup_action(
            &self.version,
            installed.as_ref().map(|i| &i.version),
        ))
    }

    /// Does `job`, reporting progress. A running Nookery is closed first (one can run before
    /// an install, too: an install left without its entry, say), its lock held until the files
    /// are in place, and it's started again afterwards (also after a failure, which changed
    /// nothing): in the background, so it comes back as it was, not at Welcome. Runs on any
    /// thread.
    pub fn run(&self, job: Job, progress: &mut dyn FnMut(Progress)) -> Result<Done, Failure> {
        let places = self
            .places()
            .map_err(|e| Failure::Failed(code(Stage::Copying, &e)))?;
        let was_running = instance::is_running(&self.instance);
        let lock = if job != Job::Install || was_running {
            progress(Progress::Closing);
            match instance::close_running(&self.instance, CLOSE_WAIT) {
                // It lets go of the lock before it has exited: its exe stays in use until then.
                Ok(Some(lock)) => {
                    let exe = places.dir().join(install::NOOKERY_EXE);
                    if !install::running::wait_for_exit(&exe, install::running::EXIT_WAIT) {
                        return Err(Failure::NotClosed);
                    }
                    Some(lock)
                }
                Ok(None) => return Err(Failure::NotClosed),
                Err(e) => return Err(Failure::Failed(code(Stage::Closing, &e))),
            }
        } else {
            None
        };

        #[cfg(debug_assertions)]
        install::files::fail_rename_for_tests(self.fail_rename_at);
        let stage = Cell::new(Stage::Copying);
        // A file still in use (a process just gone, a scanner) gets a few more tries.
        let installed = install::running::retry_in_use(|| {
            install::install(
                &places,
                &self.payload.as_payload(),
                &self.version,
                &mut |step| {
                    match step {
                        Step::Copying => stage.set(Stage::Copying),
                        Step::AddingToStart => stage.set(Stage::AddingToStart),
                        Step::Registering => stage.set(Stage::Registering),
                        Step::Done => {}
                    }
                    progress(Progress::Step(step));
                },
            )
        });
        #[cfg(debug_assertions)]
        install::files::fail_rename_for_tests(None);

        // Let go of the lock before starting Nookery again, or the new copy would find it held
        // and exit.
        drop(lock);
        let restarted = was_running
            && launch_with(
                &places.dir().join(install::NOOKERY_EXE),
                self.restart_args(),
            )
            .is_ok();
        match installed {
            Ok(_) => Ok(Done { restarted }),
            Err(e) => Err(Failure::Failed(code(stage.get(), &e))),
        }
    }
}

impl Setup {
    /// What a restarted Nookery is given: `--background`, so it comes back without Welcome.
    /// In guard mode (0.1.4 installed) nothing: a background start exits at once there, and
    /// guard mode's Welcome is what was showing.
    fn restart_args(&self) -> &'static str {
        if self.old_nooks { "" } else { "--background" }
    }
}

/// Development builds, for tests: `NOOKERY_SETUP_FAIL_AT`, the rename that fails.
fn dev_fail_rename_at() -> Option<usize> {
    #[cfg(debug_assertions)]
    return std::env::var("NOOKERY_SETUP_FAIL_AT")
        .ok()
        .and_then(|n| n.parse().ok());
    #[cfg(not(debug_assertions))]
    None
}

/// `--setup --silent`: no window. 0 when installed (or a newer one already is), 1 when refused
/// or rolled back.
pub fn run_silent(setup: &Setup) -> i32 {
    let job = match setup.first() {
        First::Elevated => return exit::FAILED,
        First::Action(SetupAction::NewerInstalled { .. }) => return exit::OK,
        First::Action(SetupAction::Install) => Job::Install,
        First::Action(SetupAction::Reinstall) => Job::Reinstall,
        First::Action(SetupAction::Update { .. }) => Job::Update,
    };
    match setup.run(job, &mut |_| {}) {
        Ok(_) => exit::OK,
        Err(_) => exit::FAILED,
    }
}

/// Whether this process runs elevated (`TokenElevation`). A development build can pretend
/// it is, for tests, with `NOOKERY_FAKE_ELEVATED`.
pub fn is_elevated() -> bool {
    #[cfg(any(debug_assertions, feature = "measure"))]
    if std::env::var_os("NOOKERY_FAKE_ELEVATED").is_some() {
        return true;
    }
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process's pseudo handle and a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size = 0u32;
    // SAFETY: a live token, and a buffer of the size given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    // SAFETY: opened above.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Starts `exe` with no arguments, detached, through the shell (as a double-click would), and
/// lets it take the foreground, so its Welcome comes to the front.
pub fn launch(exe: &Path) -> io::Result<()> {
    launch_with(exe, "")
}

/// As [`launch`], with `args` as its command line's arguments.
pub fn launch_with(exe: &Path, args: &str) -> io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::GetProcessId;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, SW_SHOWNORMAL};

    let wide = |s: &std::ffi::OsStr| -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.encode_wide().chain(Some(0)).collect()
    };
    let file = wide(exe.as_os_str());
    let dir = wide(exe.parent().unwrap_or(exe).as_os_str());
    let verb = wide("open".as_ref());
    let params = wide(args.as_ref());
    // SAFETY: all zeros is a valid SHELLEXECUTEINFOW; the fields set below point at live
    // NUL-terminated strings for the call.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpDirectory = dir.as_ptr();
    info.lpParameters = if args.is_empty() {
        std::ptr::null()
    } else {
        params.as_ptr()
    };
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: no reserved pointer; balanced below when it succeeded.
    let com = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: `info` is filled in as above.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    let error = io::Error::last_os_error();
    if com >= 0 {
        // SAFETY: balances the CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    if ok == 0 {
        return Err(error);
    }
    if !info.hProcess.is_null() {
        // SAFETY: a live process handle, ours to close.
        unsafe {
            AllowSetForegroundWindow(GetProcessId(info.hProcess));
            CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// Puts `text` on the clipboard ("Copy details").
pub fn copy_text(text: &str) -> io::Result<()> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len() * size_of::<u16>();
    // SAFETY: plain clipboard calls; the memory is filled within its size, and once
    // SetClipboardData takes it the clipboard owns it.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            EmptyClipboard();
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if memory.is_null() {
                return Err(io::Error::last_os_error());
            }
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                GlobalFree(memory);
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
            GlobalUnlock(memory);
            if SetClipboardData(CF_UNICODETEXT as u32, memory).is_null() {
                GlobalFree(memory);
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}
