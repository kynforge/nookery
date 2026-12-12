//! The uninstaller: `nookery-ui.exe --uninstall [--silent]`, from Installed apps. Everything
//! Nookery hid goes back on the desktop first; only then does Nookery go.
//!
//! 1. The installed `nookery-ui.exe` copies its own bytes to
//!    `%TEMP%\Nookery-uninstall-<pid>\nookery-ui.exe`, starts that copy with
//!    `--uninstall [--silent] --from "<install folder>"`, and exits, so the install folder can be
//!    deleted ([`hop`]).
//! 2. The copy asks (the window's Confirm screen), then runs the installed
//!    `nookery.exe --release-all --report` ([`Uninstall::release`]) and waits for it with no
//!    deadline: the admin prompt for shared shortcuts waits for the user. That closes a running
//!    Nookery first.
//! 3. Unless everything is back ([`Outcome::Everything`]), it stops: shared shortcuts still in
//!    their nook ([`Outcome::NotShared`]) can be tried again, or left, and the rest of Nookery
//!    removed; anything else removes nothing. Nookery is never removed while its nooks hold
//!    items it could still show.
//! 4. [`Uninstall::remove`]: [`install::remove`] on the install folder ([`Places::dir`], never
//!    anywhere `--from` names), then the data folder, only when asked, after a complete release
//!    whose journal is empty. It is the one place another process deletes the main process's
//!    data folder, and only [`install::data_dir`] (`%LOCALAPPDATA%\Nookery Data`).
//! 5. At exit the copy's folder deletes itself ([`clean_up_temp_copy`]); if that fails, it is
//!    left in `%TEMP%`, which Storage Sense clears.
//!
//! `--silent`: the same with no window, and settings kept. 0 when complete; 1 with nothing
//! removed; 2 when shared shortcuts stay hidden and everything but the data folder is removed.
//! The first process waits for the copy and exits with its code, so Installed apps and scripts
//! see the real result. Its exe is running from the install folder meanwhile, so before the
//! folder goes the copy moves that exe into its own folder in `%TEMP%` (a running exe can be
//! moved, not deleted), where it goes with the rest; on a failure it's moved back.

use super::dev_rules;
use nookery_core::journal::HiddenJournal;
use nookery_win::child;
use nookery_win::install::{self, NOOKERY_EXE, NOOKERY_UI_EXE, Places};
use serde::Deserialize;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The uninstaller's exit codes.
pub mod exit {
    /// Uninstalled, or the user kept Nookery.
    pub const OK: i32 = 0;
    /// Nothing was removed: the release didn't finish, or the removal failed and was undone.
    pub const FAILED: i32 = 1;
    /// Shared shortcuts are still hidden; everything but the data folder was removed.
    pub const SHARED_LEFT: i32 = 2;
}

/// The temp copy's folder's name, before `-<pid>`.
const TEMP_FOLDER: &str = "Nookery-uninstall";

/// The release's plan: the journal's records, and how many are shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Plan {
    pub hidden: usize,
    pub shared: usize,
}

/// How the release ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Outcome {
    Everything,
    /// Shared shortcuts Windows wouldn't let Nookery show (the prompt was declined) are still
    /// in their nook.
    NotShared,
    /// The journal was unreadable, so what it listed may still be hidden.
    JournalReset,
    /// A running Nookery didn't close.
    StillRunning,
    Failed,
}

/// The release's result line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Released {
    pub shown: usize,
    pub shared_left: usize,
    pub journal_reset: bool,
    pub journal_empty: bool,
    pub outcome: Outcome,
    #[serde(default)]
    pub code: u32,
}

impl Released {
    fn failed(code: u32) -> Released {
        Released {
            shown: 0,
            shared_left: 0,
            journal_reset: false,
            journal_empty: false,
            outcome: Outcome::Failed,
            code,
        }
    }

    /// Why nothing will be removed, as `<stage>.<code>`: 5 the release failed (with its Windows
    /// error), 6 Nookery didn't close, 7 the journal was unreadable. None when the rest of
    /// Nookery can go.
    pub fn stop_code(&self) -> Option<String> {
        match self.outcome {
            Outcome::Everything | Outcome::NotShared => None,
            Outcome::Failed => Some(format!("5.{}", self.code)),
            Outcome::StillRunning => Some("6.0".into()),
            Outcome::JournalReset => Some("7.0".into()),
        }
    }
}

/// One line of the report.
#[derive(Deserialize)]
#[serde(tag = "Type")]
enum Line {
    Plan(Plan),
    Result(Released),
}

/// What was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    pub settings: bool,
}

/// The uninstaller's places.
pub struct Uninstall {
    /// `NOOKERY_SANDBOX` under the development rules.
    pub sandbox: Option<PathBuf>,
    /// Where the installed `nookery-ui.exe` is moved before the install folder is removed:
    /// the temp copy's own folder. None leaves it to [`install::remove`].
    pub park: Option<PathBuf>,
}

/// The installed `nookery-ui.exe`'s name once moved into the temp copy's folder.
const PARKED_UI: &str = "installed-nookery-ui.exe";

impl Uninstall {
    /// For this process. `from` is the install folder the first process ran from: it must be
    /// [`Places::dir`], or nothing is done. Err is the exit code, after a line on stderr.
    pub fn from_env(from: &Path) -> Result<Uninstall, i32> {
        let sandbox = if dev_rules() {
            let Some(sandbox) = std::env::var_os("NOOKERY_SANDBOX").filter(|s| !s.is_empty())
            else {
                eprintln!("A development build of Nookery's uninstaller needs NOOKERY_SANDBOX.");
                return Err(exit::FAILED);
            };
            Some(std::path::absolute(PathBuf::from(sandbox)).map_err(|_| exit::FAILED)?)
        } else {
            None
        };
        let park = std::env::current_exe()
            .ok()
            .and_then(|me| me.parent().map(Path::to_owned));
        let uninstall = Uninstall { sandbox, park };
        let dir = uninstall.places().map_err(|_| exit::FAILED)?.dir();
        if !same_folder(from, &dir) {
            eprintln!("The uninstaller only removes Nookery's own install folder.");
            return Err(exit::FAILED);
        }
        Ok(uninstall)
    }

    /// The install's places: the real ones, or the sandbox's.
    pub fn places(&self) -> io::Result<Places> {
        install::places(dev_rules(), self.sandbox.as_deref())
    }

    /// Nookery's data folder: the real one, or the sandbox's.
    pub fn data_dir(&self) -> io::Result<PathBuf> {
        install::data_dir(dev_rules(), self.sandbox.as_deref())
    }

    /// Runs the installed `nookery.exe --release-all --report` and waits for it, however long
    /// it takes. `plan` gets the plan line when it comes. A run that can't start, or ends
    /// without a result, is `Failed`.
    pub fn release(&self, plan: &mut dyn FnMut(Plan)) -> Released {
        let exe = match self.places() {
            Ok(p) => p.dir().join(NOOKERY_EXE),
            Err(e) => return Released::failed(os_code(&e)),
        };
        let args: [&OsStr; 2] = ["--release-all".as_ref(), "--report".as_ref()];
        let child = match child::spawn(&exe, &args, true) {
            Ok(child) => child,
            Err(e) => return Released::failed(os_code(&e)),
        };
        let child::Child {
            stdin,
            stdout,
            process,
        } = child;
        drop(stdin);
        let mut result = None;
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str::<Line>(&line) {
                Ok(Line::Plan(p)) => plan(p),
                Ok(Line::Result(r)) => result = Some(r),
                Err(_) => {}
            }
        }
        // Its stdout has closed: it has finished, or nearly.
        process.wait(Duration::from_secs(60));
        result.unwrap_or_else(|| Released::failed(0))
    }

    /// Removes Nookery after a release that allows it: the install ([`install::remove`]),
    /// then the data folder when `settings` is asked for, the release was complete and its
    /// journal is empty. Err is a code, `8.<Windows error>`: the removal was undone.
    pub fn remove(&self, released: &Released, settings: bool) -> Result<Removed, String> {
        if released.stop_code().is_some() {
            return Err("8.0".into());
        }
        let places = self.places().map_err(|e| format!("8.{}", os_code(&e)))?;
        // The release closed a running Nookery, which lets go of its lock before it has
        // exited: its exe can't be moved until it has. Then a file still in use gets a few
        // more tries.
        let _ = install::running::wait_for_exit(
            &places.dir().join(NOOKERY_EXE),
            install::running::EXIT_WAIT,
        );
        let parked = self.park_installed_ui(&places);
        if let Err(e) = install::running::retry_in_use(|| install::remove(&places, &mut |_| {})) {
            if let Some((from, to)) = parked {
                let _ = std::fs::rename(to, from);
            }
            return Err(format!("8.{}", os_code(&e)));
        }
        let settings = settings
            && released.outcome == Outcome::Everything
            && released.journal_empty
            && self.data_dir().is_ok_and(|data| {
                !data.exists() || (journal_gone(&data) && std::fs::remove_dir_all(&data).is_ok())
            });
        Ok(Removed { settings })
    }
}

impl Uninstall {
    /// Moves the installed `nookery-ui.exe` into [`Uninstall::park`], when there is one: the
    /// silent first process is still running from it. Returns (where it was, where it is). If
    /// it can't be moved (another drive, say), it stays, and the removal fails only if that
    /// exe is still running.
    fn park_installed_ui(&self, places: &Places) -> Option<(PathBuf, PathBuf)> {
        let park = self.park.as_ref()?;
        let from = places.dir().join(NOOKERY_UI_EXE);
        if !from.is_file() {
            return None;
        }
        let to = park.join(PARKED_UI);
        let _ = std::fs::remove_file(&to);
        std::fs::rename(&from, &to).ok()?;
        Some((from, to))
    }
}

/// Whether the data folder `data` holds no record of anything hidden: `hidden.json` absent or
/// readable with no records, and no other `hidden.json…` file (a `hidden.json.bad` set aside
/// as unreadable, a leftover from a save) that could still list hidden items. Anything in
/// doubt keeps the folder.
pub fn journal_gone(data: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(data) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.starts_with("hidden.json") && name != "hidden.json" {
            return false;
        }
    }
    match std::fs::read(data.join("hidden.json")) {
        Err(e) => e.kind() == io::ErrorKind::NotFound,
        Ok(bytes) => serde_json::from_slice::<Option<HiddenJournal>>(&bytes)
            .is_ok_and(|j| j.is_none_or(|j| j.entries.is_empty())),
    }
}

fn os_code(e: &io::Error) -> u32 {
    e.raw_os_error().map_or(0, |c| c as u32)
}

/// Whether `a` and `b` are one folder (both resolved when they exist, otherwise compared as
/// written, ignoring case).
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            let text = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
            text(a) == text(b)
        }
    }
}

/// `--uninstall --silent`: everything, with no window, keeping the data folder.
pub fn run_silent(uninstall: &Uninstall) -> i32 {
    let released = uninstall.release(&mut |_| {});
    if released.stop_code().is_some() {
        return exit::FAILED;
    }
    match uninstall.remove(&released, false) {
        Err(_) => exit::FAILED,
        Ok(_) if released.outcome == Outcome::NotShared => exit::SHARED_LEFT,
        Ok(_) => exit::OK,
    }
}

/// Step 1: copies this exe to `%TEMP%\Nookery-uninstall-<pid>\nookery-ui.exe`, starts it with
/// `--uninstall [--silent] --from "<this exe's folder>"`, and lets it take the foreground.
/// With its window, returns 0 at once; `--silent`, waits for it and returns its exit code. 1
/// when it couldn't start (nothing was changed).
pub fn hop(silent: bool) -> i32 {
    let started = (|| -> io::Result<std::process::Child> {
        let me = std::env::current_exe()?;
        let from = me
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let folder = make_temp_folder(&std::env::temp_dir())?;
        let copy = folder.join(NOOKERY_UI_EXE);
        std::fs::copy(&me, &copy)?;
        let mut command = std::process::Command::new(&copy);
        command.arg("--uninstall");
        if silent {
            command.arg("--silent");
        }
        command.arg("--from").arg(from).current_dir(&folder);
        let child = command.spawn()?;
        // SAFETY: plain Win32 call.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id())
        };
        Ok(child)
    })();
    match started {
        Ok(mut child) if silent => child
            .wait()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(exit::FAILED),
        Ok(child) => {
            // Kept until the copy's window is up (at most 5 s): the foreground it was allowed
            // is this process's to give, and lapses if this one has already gone.
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the child's own handle, live while `child` is.
            unsafe {
                windows_sys::Win32::System::Threading::WaitForInputIdle(child.as_raw_handle(), 5000)
            };
            exit::OK
        }
        Err(_) => {
            eprintln!("The uninstaller couldn't start its copy in %TEMP%, so nothing was changed.");
            exit::FAILED
        }
    }
}

/// Makes a new folder `Nookery-uninstall-<pid>-<random>` in `temp`: never one that's there
/// already (a few names are tried), and never a link to somewhere else.
pub fn make_temp_folder(temp: &Path) -> io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..8 {
        let mut random = std::collections::hash_map::RandomState::new().build_hasher();
        random.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        let folder = temp.join(format!(
            "{TEMP_FOLDER}-{}-{:016x}",
            std::process::id(),
            random.finish()
        ));
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                if is_link(&folder) {
                    return Err(io::Error::other("the new folder is a link"));
                }
                return Ok(folder);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

/// Whether `path` is a reparse point (a junction or a link), or can't be looked at.
fn is_link(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(path).map_or(true, |m| {
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    })
}

/// The arguments for `cmd.exe` that wait two seconds, then delete `folder`; None for a path
/// `cmd` could read as anything but a path (`%`, `^`, `!` or `"` in it).
pub fn self_delete_command(folder: &Path) -> Option<String> {
    let text = folder.to_str()?;
    if text.contains(['%', '^', '!', '"']) || text.is_empty() {
        return None;
    }
    Some(format!(
        r#"/d /c ping -n 3 127.0.0.1 > nul & rmdir /s /q "{text}""#
    ))
}

/// Step 5, at the temp copy's exit: when this exe runs from `%TEMP%\Nookery-uninstall-<n>\`,
/// starts a hidden `cmd.exe` that waits two seconds for this process to end, then deletes the
/// folder. Anything else is left alone: a folder that's a link, or whose path `cmd` would
/// read as more than a path ([`self_delete_command`]), stays for Storage Sense.
pub fn clean_up_temp_copy() {
    let Some(folder) = std::env::current_exe()
        .ok()
        .and_then(|me| me.parent().map(Path::to_owned))
    else {
        return;
    };
    let named = folder
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(&format!("{TEMP_FOLDER}-")));
    let Some(parent) = folder.parent() else {
        return;
    };
    if !named || !same_folder(parent, &std::env::temp_dir()) || is_link(&folder) {
        return;
    }
    let Some(arguments) = self_delete_command(&folder) else {
        return;
    };
    let cmd = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join(r"System32\cmd.exe"))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(cmd)
        .raw_arg(arguments)
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_self_delete_refuses_paths_cmd_would_read_otherwise() {
        let ok = Path::new(r"C:\Users\a b\AppData\Local\Temp\Nookery-uninstall-1-ab");
        assert_eq!(
            self_delete_command(ok).unwrap(),
            r#"/d /c ping -n 3 127.0.0.1 > nul & rmdir /s /q "C:\Users\a b\AppData\Local\Temp\Nookery-uninstall-1-ab""#
        );
        for bad in [
            r"C:\Users\%USERNAME%\Temp\Nookery-uninstall-1",
            r"C:\Users\a^b\Temp\Nookery-uninstall-1",
            r"C:\Users\a!b!\Temp\Nookery-uninstall-1",
            r#"C:\Users\a" & del x & "\Temp\Nookery-uninstall-1"#,
        ] {
            assert_eq!(self_delete_command(Path::new(bad)), None, "{bad}");
        }
    }

    #[test]
    fn the_hop_folder_is_always_new_and_never_a_link() {
        let temp = tempfile::tempdir().unwrap();
        let a = make_temp_folder(temp.path()).unwrap();
        let b = make_temp_folder(temp.path()).unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        let name = a.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with(&format!("Nookery-uninstall-{}-", std::process::id())));
        assert!(!is_link(&a));
        // A junction is a link.
        let junction = temp.path().join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&a)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
        assert!(is_link(&junction));
    }

    #[test]
    fn the_journal_is_gone_only_when_nothing_could_still_list_hidden_items() {
        let data = tempfile::tempdir().unwrap();
        let d = data.path();
        assert!(journal_gone(d), "no journal at all");
        std::fs::write(d.join("hidden.json"), r#"{"Entries":{},"Ids":{}}"#).unwrap();
        assert!(journal_gone(d), "an empty journal");
        std::fs::write(d.join("hidden.json"), "null").unwrap();
        assert!(journal_gone(d), "null, as an empty journal");
        std::fs::write(d.join("hidden.json.bad"), "{ not json").unwrap();
        assert!(!journal_gone(d), "a journal set aside as unreadable");
        std::fs::remove_file(d.join("hidden.json.bad")).unwrap();
        std::fs::write(d.join("hidden.json"), "{ not json").unwrap();
        assert!(!journal_gone(d), "an unreadable journal");
        assert!(
            !journal_gone(&d.join("missing")),
            "a folder that can't be read"
        );
    }
}
