//! Updates, the main process's side: when to check, the short-lived fetch process that does
//! the fetching, and what About and the tray are told.
//!
//! - **Off** when this build has no feed (`release::feed_url` is empty): `status()` is None and
//!   About says so. A copy that isn't the installed one never updates itself
//!   (`UpdateState::NotInstalled`).
//! - **When:** one timer on the hidden window, a minute after the start and then every 24 h,
//!   while "Check for updates automatically" is on. Waking from sleep checks only when 24 h
//!   have passed. "Check now" checks at once. At most one fetch runs at a time.
//! - **How:** `nookery-ui.exe --update-fetch --parent <pid> --dir <install folder>`, started
//!   in a job that ends with this process. It fetches the feed and the setup file over
//!   HTTPS, checks the size and SHA-256 (and the signer, when this build is signed), leaves
//!   the file in `<install folder>\pending\`, and answers with one JSON line
//!   ([`FetchReply`]). WinHTTP and TLS never load here.
//! - **Applying** is never done at start-up: a waiting file found then only makes the state
//!   `Ready`, and only if `settings.json` records it ([`PendingUpdate`], from the fetch's
//!   answer) with the same version and size; any other is deleted. The app starts the waiting
//!   setup file with `--apply-update` when asked to restart for it, or at Exit, and then
//!   closes ([`Updates::apply_command`]). Just before, the file is hashed again (BCrypt) and
//!   its signer checked (offline: the fetch checked revocation): one that no longer matches
//!   is deleted, never run.
//! - **This process's one kind of write in the install folder:** deleting `pending\` setup
//!   files: at or below its own version, unrecorded, or failing the check before a run.

use crate::log;
use nookery_core::model::PendingUpdate;
use nookery_core::release::{self, Version};
use nookery_ipc::{FetchReply, UpdateState, UpdateStatus};
use nookery_win::child;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer};

/// The hidden window's timer for the daily check.
pub const UPDATE_TIMER: usize = 8;
/// Tries a restart for an update again, while a drag, a notice or the picker holds it back.
pub const RESTART_TIMER: usize = 9;
pub const RESTART_MS: u32 = 500;

/// The first check, this long after a normal start.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// Then this often.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// A fetch still running after this long is ended.
const FETCH_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The fetch process's answer is one short line.
const MAX_ANSWER: u64 = 64 * 1024;

/// The setup file's name for a version.
pub fn setup_name(version: &str) -> String {
    format!("Nookery-Setup-{version}.exe")
}

/// The version a `pending\` file is for, from its name.
fn version_of(name: &str) -> Option<Version> {
    name.strip_prefix("Nookery-Setup-")?
        .strip_suffix(".exe")?
        .parse()
        .ok()
}

/// What a fetch came to: its answer, or a code.
type Answer = Result<FetchReply, u32>;

pub struct Updates {
    hwnd: usize,
    message: u32,
    /// This build has a feed.
    feed: bool,
    /// The install folder, and whether this copy is the one installed there.
    install: Option<(PathBuf, bool)>,
    own: Version,
    auto: bool,
    status: UpdateStatus,
    /// The waiting file as the fetch checked it (`settings.json`'s `PendingUpdate`).
    waiting: Option<PendingUpdate>,
    answers: (mpsc::Sender<Answer>, mpsc::Receiver<Answer>),
    fetching: bool,
    last_check: Option<Instant>,
    /// A restart for the update was asked for and waits for a drag, notice or picker.
    pub restart_waiting: bool,
}

impl Updates {
    /// `install`: the install folder and whether this copy is the installed one, or None if
    /// it couldn't be found.
    pub fn new(hwnd: HWND, message: u32, install: Option<(PathBuf, bool)>) -> Updates {
        let feed = !nookery_core::release::feed_url().is_empty();
        let installed = install.as_ref().is_some_and(|(_, i)| *i);
        Updates {
            hwnd: hwnd as usize,
            message,
            feed,
            install,
            own: env!("CARGO_PKG_VERSION")
                .parse()
                .expect("the package version parses"),
            auto: false,
            status: UpdateStatus {
                checked_at: None,
                state: if installed {
                    UpdateState::Idle
                } else {
                    UpdateState::NotInstalled
                },
            },
            waiting: None,
            answers: mpsc::channel(),
            fetching: false,
            last_check: None,
            restart_waiting: false,
        }
    }

    /// Checks run here: a feed, and the installed copy.
    fn active(&self) -> bool {
        self.feed && self.install.as_ref().is_some_and(|(_, i)| *i)
    }

    fn dir(&self) -> Option<&Path> {
        self.install.as_ref().map(|(d, _)| d.as_path())
    }

    /// For `Status.update`: None when this build has no feed.
    pub fn status(&self) -> Option<UpdateStatus> {
        self.feed.then(|| self.status.clone())
    }

    /// While an update waits, the version it brings.
    pub fn ready(&self) -> Option<&str> {
        match &self.status.state {
            UpdateState::Ready { version, .. } => Some(version),
            _ => None,
        }
    }

    /// The waiting file's record for `settings.json`: None once nothing waits.
    pub fn waiting(&self) -> Option<&PendingUpdate> {
        self.waiting.as_ref()
    }

    /// Whether `tried` (the version last started to install) didn't install: this one is
    /// still below it.
    pub fn tried_failed(&self, tried: &str) -> bool {
        tried.parse::<Version>().is_ok_and(|v| self.own < v)
    }

    /// At the start: tidies `pending\` and schedules the first check. `recorded`: the waiting
    /// file `settings.json` knows of; a file it doesn't match is deleted. A failed apply
    /// (`--update-failed <code>`) shows as `ApplyFailed`.
    pub fn start(
        &mut self,
        auto: bool,
        apply_failed: Option<u32>,
        recorded: Option<PendingUpdate>,
    ) {
        self.auto = auto;
        if !self.active() {
            return;
        }
        if let Some(waiting) = self.tidy_pending(recorded.as_ref()) {
            self.status.state = UpdateState::Ready {
                version: waiting.version.clone(),
                notes: Vec::new(),
            };
            self.waiting = Some(waiting);
        }
        if let Some(code) = apply_failed {
            self.status.state = UpdateState::ApplyFailed { code };
        }
        if auto {
            self.schedule(first_check());
        }
    }

    /// Deletes waiting setup files at or below this version, and any `recorded` doesn't
    /// describe (by version and size). Returns the record of the one kept.
    fn tidy_pending(&self, recorded: Option<&PendingUpdate>) -> Option<PendingUpdate> {
        let pending = self.dir()?.join("pending");
        let mut kept = None;
        for entry in std::fs::read_dir(&pending).ok()?.flatten() {
            let name = entry.file_name();
            let Some(version) = name.to_str().and_then(version_of) else {
                continue;
            };
            let matches = recorded.filter(|r| {
                version > self.own
                    && r.version.parse::<Version>().is_ok_and(|v| v == version)
                    && entry.metadata().is_ok_and(|m| m.len() == r.size)
            });
            if let Some(r) = matches {
                kept = Some(r.clone());
                continue;
            }
            if version > self.own {
                log::line("A waiting setup file had no record of its check, so it was deleted.");
            }
            if let Err(e) = std::fs::remove_file(entry.path()) {
                log::report(
                    "Couldn't delete a waiting setup file.",
                    e.raw_os_error().map(|c| c as u32),
                );
            }
        }
        kept
    }

    /// Deletes every waiting setup file (after two failed tries at installing one).
    pub fn forget_pending(&mut self) {
        self.forget_files();
        log::line("The update failed twice, so its setup file was deleted.");
    }

    /// Deletes every waiting setup file; nothing waits any more.
    fn forget_files(&mut self) {
        self.waiting = None;
        if self.ready().is_some() {
            self.status.state = UpdateState::Idle;
        }
        let Some(pending) = self.dir().map(|d| d.join("pending")) else {
            return;
        };
        if let Ok(entries) = std::fs::read_dir(&pending) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| version_of(n).is_some())
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    fn schedule(&self, after: Duration) {
        let ms = u32::try_from(after.as_millis()).unwrap_or(u32::MAX).max(1);
        // SAFETY: the app's own hidden window.
        unsafe { SetTimer(self.hwnd as HWND, UPDATE_TIMER, ms, None) };
    }

    /// The setting changed.
    pub fn set_auto(&mut self, on: bool) {
        self.auto = on;
        if !self.active() {
            return;
        }
        if on {
            let due = self
                .last_check
                .map_or(first_check(), |t| EVERY.saturating_sub(t.elapsed()));
            self.schedule(due);
        } else {
            // SAFETY: the app's own hidden window.
            unsafe { KillTimer(self.hwnd as HWND, UPDATE_TIMER) };
        }
    }

    /// The daily timer fired.
    pub fn on_timer(&mut self) {
        if self.auto && self.active() {
            self.check();
            self.schedule(EVERY);
        } else {
            // SAFETY: the app's own hidden window.
            unsafe { KillTimer(self.hwnd as HWND, UPDATE_TIMER) };
        }
    }

    /// Woke from sleep: a check only if the last was a day ago or more.
    pub fn on_resume(&mut self) {
        if self.auto && self.active() && self.last_check.is_some_and(|t| t.elapsed() >= EVERY) {
            self.check();
            self.schedule(EVERY);
        }
    }

    /// "Check now". Err with why not.
    pub fn check_now(&mut self) -> Result<(), &'static str> {
        if !self.feed {
            return Err("this build doesn't check for updates");
        }
        if !self.active() {
            return Err("this copy of Nookery isn't the installed one");
        }
        self.check();
        Ok(())
    }

    /// Starts the fetch process, unless one runs. The state shows `Checking` (a waiting
    /// update stays `Ready` meanwhile).
    fn check(&mut self) {
        if self.fetching {
            return;
        }
        let Some(dir) = self.dir().map(Path::to_path_buf) else {
            return;
        };
        self.last_check = Some(Instant::now());
        match self.spawn_fetch(&dir) {
            Ok(()) => {
                self.fetching = true;
                if self.ready().is_none() {
                    self.status.state = UpdateState::Checking;
                }
                log::line("Checking for updates.");
            }
            Err(e) => {
                let code = e.raw_os_error().map_or(1, |c| c as u32);
                log::report("Couldn't start the update check.", Some(code));
                self.status.checked_at = Some(now());
                self.status.state = UpdateState::Failed { code };
            }
        }
    }

    fn spawn_fetch(&self, dir: &Path) -> std::io::Result<()> {
        let exe = crate::ui_host::ui_exe()?;
        let pid = std::process::id().to_string();
        let args: [&OsStr; 5] = [
            OsStr::new("--update-fetch"),
            OsStr::new("--parent"),
            OsStr::new(&pid),
            OsStr::new("--dir"),
            dir.as_os_str(),
        ];
        let child = child::spawn(&exe, &args, true)?;
        let child::Child {
            stdin,
            stdout,
            process,
        } = child;
        drop(stdin);
        let process = Arc::new(process);
        let watchdog = process.clone();
        std::thread::Builder::new()
            .name("nookery-update-watchdog".into())
            .spawn(move || {
                if !watchdog.wait(FETCH_LIMIT) {
                    watchdog.kill();
                }
            })?;
        let sender = self.answers.0.clone();
        let (hwnd, message) = (self.hwnd, self.message);
        std::thread::Builder::new()
            .name("nookery-update-fetch".into())
            .spawn(move || {
                let mut line = String::new();
                let _ = stdout.take(MAX_ANSWER).read_to_string(&mut line);
                process.wait(Duration::from_secs(10));
                let answer = FetchReply::parse(line.lines().next().unwrap_or(""))
                    .ok_or_else(|| process.exit_code().filter(|c| *c != 0).unwrap_or(1));
                let _ = sender.send(answer);
                // SAFETY: posting to the app's window, which may be gone (then it fails).
                unsafe { PostMessageW(hwnd as HWND, message, 0, 0) };
            })?;
        Ok(())
    }

    /// The fetch's answer, if it came. Returns a version newly ready, for the tray to
    /// announce.
    pub fn take_answers(&mut self) -> Option<String> {
        let mut fresh = None;
        while let Ok(answer) = self.answers.1.try_recv() {
            self.fetching = false;
            self.status.checked_at = Some(now());
            match answer {
                Ok(FetchReply::UpToDate) => {
                    log::line("Nookery is up to date.");
                    self.status.state = UpdateState::Idle;
                }
                Ok(FetchReply::Ready {
                    version,
                    notes,
                    sha256,
                    size,
                }) => {
                    log::line("An update is ready to install.");
                    fresh = Some(version.clone());
                    self.waiting = Some(PendingUpdate {
                        version: version.clone(),
                        sha256,
                        size,
                    });
                    self.status.state = UpdateState::Ready { version, notes };
                }
                Ok(FetchReply::Failed(code)) | Err(code) => {
                    log::report("Couldn't check for updates.", Some(code));
                    // A waiting update is still there to install.
                    if self.ready().is_none() {
                        self.status.state = UpdateState::Failed { code };
                    }
                }
            }
        }
        fresh
    }

    /// The waiting setup file and the arguments that install it, once this process has
    /// gone: `--apply-update [--relaunch] --wait <pid>`. The file is checked again first
    /// ([`check_waiting`]); one that fails is deleted and None returned.
    pub fn apply_command(&mut self, relaunch: bool) -> Option<(PathBuf, Vec<String>)> {
        let version = self.ready()?.to_owned();
        let exe = self.dir()?.join("pending").join(setup_name(&version));
        let record = self.waiting.as_ref().filter(|w| w.version == version);
        if let Err(why) = check_waiting(&exe, record) {
            log::line(&format!(
                "The waiting update's setup file failed its check ({why}), so it was deleted."
            ));
            self.forget_files();
            return None;
        }
        let mut args = vec!["--apply-update".to_owned()];
        if relaunch {
            args.push("--relaunch".to_owned());
        }
        args.push("--wait".to_owned());
        args.push(std::process::id().to_string());
        Some((exe, args))
    }

    /// Kills the timers at exit.
    pub fn stop(&self) {
        // SAFETY: the app's own hidden window.
        unsafe {
            KillTimer(self.hwnd as HWND, UPDATE_TIMER);
            KillTimer(self.hwnd as HWND, RESTART_TIMER);
        }
    }
}

/// Checks a waiting setup file just before it runs: it is there, its size and SHA-256 are
/// still `record`'s, and its signer is this build's (when it is signed). Err with why not.
pub fn check_waiting(exe: &Path, record: Option<&PendingUpdate>) -> Result<(), &'static str> {
    use nookery_win::verify;
    let record = record.ok_or("no record of its check")?;
    let want = release::from_hex(&record.sha256).ok_or("no record of its check")?;
    let size = std::fs::metadata(exe).map_err(|_| "it is gone")?.len();
    if size != record.size {
        return Err("its size changed");
    }
    if verify::sha256_file(exe).map_err(|_| "it couldn't be read")? != want {
        return Err("its SHA-256 changed");
    }
    verify::verify_signature_with(
        exe,
        verify::SIGNER_SHA256.as_ref(),
        verify::Revocation::Offline,
    )
    .map_err(|_| "its signature didn't verify")
}

/// Starts the installing setup file outside this process's job, so it outlives it.
pub fn start_apply(exe: &Path, args: &[String]) -> std::io::Result<()> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let child = child::spawn_with(exe, &args, None, child::Job::Outside)?;
    drop(child);
    Ok(())
}

/// The first check's delay: a minute, or in a development (or `measure`) build's sandbox,
/// `NOOKERY_TEST_UPDATE_DELAY_MS`.
fn first_check() -> Duration {
    #[cfg(any(debug_assertions, feature = "measure"))]
    if crate::places::is_sandbox()
        && let Some(ms) = std::env::var("NOOKERY_TEST_UPDATE_DELAY_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    FIRST_CHECK
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_names_give_their_versions() {
        assert_eq!(
            version_of("Nookery-Setup-1.1.0.exe"),
            Some("1.1.0".parse().unwrap())
        );
        assert_eq!(
            version_of(&setup_name("2.0.0-rc.1")),
            Some("2.0.0-rc.1".parse().unwrap())
        );
        for other in [
            "Nookery-Setup-1.1.0.exe.part",
            "Nookery-Setup-x.exe",
            "notes.txt",
            "Nookery-Setup-.exe",
        ] {
            assert_eq!(version_of(other), None, "{other}");
        }
    }
}
