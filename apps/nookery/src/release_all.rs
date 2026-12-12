//! Puts everything back on the desktop without opening Nookery: every item Nookery hid is
//! shown again and every nook goes. Used when Nookery is uninstalled, and as a way out
//! (`--release-all`) if Nookery won't open.
//!
//! The user's own items always come back. Shared shortcuts need the admin prompt; if it's
//! declined they stay in their nook, recorded, rather than hidden with nothing to show them.
//!
//! A running copy of Nookery is closed first, and the lock held to the end, so no engine
//! runs beside the release.
//!
//! A complete release also switches off Start with Windows: while nothing is hidden, Nookery
//! needn't start. One that leaves shared items in their nook keeps it, so the next sign-in
//! starts Nookery and its journal.
//!
//! With `--report` (the uninstaller's), two JSON lines go to stdout, and nothing else does:
//! the plan before anything is shown, `{"Type":"Plan","Hidden":37,"Shared":3}` (the journal's
//! records after `catch_up`, and how many of them are shared), then the result,
//! `{"Type":"Result","Shown":34,"SharedLeft":3,"JournalReset":false,"JournalEmpty":false,
//! "Outcome":"NotShared","Code":0}`. The outcomes are `Everything`, `NotShared`,
//! `JournalReset`, `StillRunning` (Nookery didn't close) and `Failed`; `Code` is a Windows
//! error code, or 0. With it the exit code tells them apart too ([`exit`]); without it, a
//! release is 0 when everything is showing and 1 otherwise.

use crate::{log, places};
use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::Layout;
use nookery_win::autostart::AutoStart;
use nookery_win::elevated;
use nookery_win::engine::{DesktopEngine, EngineDeps};
use nookery_win::install;
use nookery_win::instance;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a running copy has to close for `--release-all`: long enough for it to finish
/// what it's doing (an admin prompt it's waiting on, say).
const CLOSE_WAIT: Duration = Duration::from_secs(15);
/// The close request is made again this often while waiting.
const CLOSE_RETRY: Duration = Duration::from_secs(1);

/// `--release-all --report`'s exit codes, one for each outcome.
pub mod exit {
    pub const EVERYTHING: i32 = 0;
    pub const FAILED: i32 = 1;
    pub const NOT_SHARED: i32 = 2;
    pub const JOURNAL_RESET: i32 = 3;
    pub const STILL_RUNNING: i32 = 4;
}

/// How a release ended, as the report names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Everything,
    NotShared,
    JournalReset,
    StillRunning,
    Failed,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Everything => "Everything",
            Outcome::NotShared => "NotShared",
            Outcome::JournalReset => "JournalReset",
            Outcome::StillRunning => "StillRunning",
            Outcome::Failed => "Failed",
        }
    }

    fn exit_code(self, report: bool) -> i32 {
        match (self, report) {
            (Outcome::Everything, _) => exit::EVERYTHING,
            (_, false) | (Outcome::Failed, true) => exit::FAILED,
            (Outcome::NotShared, true) => exit::NOT_SHARED,
            (Outcome::JournalReset, true) => exit::JOURNAL_RESET,
            (Outcome::StillRunning, true) => exit::STILL_RUNNING,
        }
    }
}

/// The result line's counts.
#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    shown: usize,
    shared_left: usize,
    journal_empty: bool,
}

/// Writes one report line to stdout, when reporting.
fn say(report: bool, line: &str) {
    if report {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn say_result(report: bool, outcome: Outcome, counts: Counts, code: u32) {
    say(
        report,
        &format!(
            r#"{{"Type":"Result","Shown":{},"SharedLeft":{},"JournalReset":{},"JournalEmpty":{},"Outcome":"{}","Code":{code}}}"#,
            counts.shown,
            counts.shared_left,
            outcome == Outcome::JournalReset,
            counts.journal_empty,
            outcome.name(),
        ),
    );
}

/// Without `report`, 0 when everything is showing and 1 otherwise; with it, the line pair
/// and one exit code for each outcome.
pub fn run(report: bool) -> i32 {
    // A development build never works on the real desktop or data folder.
    if places::dev_rules() && !places::is_sandbox() {
        eprintln!("A development build of Nookery needs NOOKERY_SANDBOX.");
        say_result(report, Outcome::Failed, Counts::default(), 0);
        return Outcome::Failed.exit_code(report);
    }
    if places::is_sandbox() {
        log::line("Running in a sandbox (NOOKERY_SANDBOX).");
    }
    log::line("Putting everything back on the desktop (--release-all).");

    // No 0.1.4 guard here, on purpose: a release only shows items listed in Nookery's own
    // journal, which is safe whether or not 0.1.4 is installed.
    //
    // Held to the end, so no copy starts while items are being shown.
    let _lock = match close_running(CLOSE_WAIT) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            log::line("Nookery is still running and didn't close, so nothing was changed.");
            say_result(report, Outcome::StillRunning, Counts::default(), 0);
            return Outcome::StillRunning.exit_code(report);
        }
        Err(e) => {
            let code = e.raw_os_error().map(|c| c as u32);
            log::report(
                "Couldn't check for a running Nookery, so nothing was changed.",
                code,
            );
            say_result(
                report,
                Outcome::Failed,
                Counts::default(),
                code.unwrap_or(0),
            );
            return Outcome::Failed.exit_code(report);
        }
    };

    let (outcome, counts, code) = match release(&|hidden, shared| {
        say(
            report,
            &format!(r#"{{"Type":"Plan","Hidden":{hidden},"Shared":{shared}}}"#),
        )
    }) {
        Ok((outcome, counts)) => {
            match outcome {
                Outcome::Everything => {
                    log::line("Everything is back on the desktop.");
                    switch_off_start_with_windows();
                }
                Outcome::NotShared => log::line(
                    "Shared shortcuts Windows wouldn't let Nookery show are still in their nook.",
                ),
                Outcome::JournalReset => log::line(
                    "The list of hidden items was unreadable, so items it listed may still be hidden.",
                ),
                _ => log::line("Some items couldn't be shown, and are still in their nook."),
            }
            (outcome, counts, 0)
        }
        Err(e) => {
            let code = e.raw_os_error().map(|c| c as u32);
            log::report("Couldn't put everything back.", code);
            (Outcome::Failed, Counts::default(), code.unwrap_or(0))
        }
    };
    say_result(report, outcome, counts, code);
    outcome.exit_code(report)
}

/// Deletes the Run value (the sandbox's registry file under the development rules).
fn switch_off_start_with_windows() {
    let sandbox = places::sandbox_root();
    let result = install::places(places::dev_rules(), sandbox.as_deref().map(Path::new))
        .and_then(|p| AutoStart::new(p.registry.as_ref()).disable());
    match result {
        Ok(()) => log::line("Start with Windows is off."),
        Err(e) => log::report(
            "Couldn't switch off Start with Windows.",
            e.raw_os_error().map(|c| c as u32),
        ),
    }
}

/// Asks a running copy to close, again every second, until it has or `wait` is up.
fn close_running(wait: Duration) -> std::io::Result<Option<instance::InstanceGuard>> {
    let until = Instant::now() + wait;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match instance::close_running(&places::instance_name(), left.min(CLOSE_RETRY))? {
            Some(lock) => return Ok(Some(lock)),
            None if left > CLOSE_RETRY => continue,
            None => return Ok(None),
        }
    }
}

/// Shows everything in the journal. `plan` gets the journal's records and how many are
/// shared, before anything is shown. The outcome is `Everything`; `NotShared` when only shared
/// items Windows wouldn't let Nookery show stay in their nook; `JournalReset` when the journal
/// couldn't be parsed and was set aside, so what it listed is unknown; or `Failed` when other
/// items stay (a drive that couldn't be reached, say).
fn release(plan: &dyn Fn(usize, usize)) -> std::io::Result<(Outcome, Counts)> {
    let data = places::data_dir()?;
    let folders = places::desktop_folders()?;
    let layout_path = data.join("layout.json");
    let journal_path = data.join("hidden.json");
    let journal_file = journal_path.clone();
    // A file that can't be read stops the release rather than being taken as empty: an
    // empty journal would show nothing.
    let layout = json_file::load(&layout_path, Layout::default, &|m| log::line(m))?;
    // `load` logs only when it sets an unparseable file aside.
    let reset = std::cell::Cell::new(false);
    let journal = json_file::load(&journal_path, HiddenJournal::empty, &|m| {
        reset.set(true);
        log::line(m);
    })?;

    let mut engine = DesktopEngine::new(
        layout,
        journal,
        EngineDeps {
            folders: Box::new(move || folders.clone()),
            save_layout: Box::new(move |l| json_file::save(&layout_path, l)),
            save_journal: Box::new(move |j| json_file::save(&journal_path, j)),
            run_admin: Box::new(run_admin),
            keep_tidy: Box::new(|| false),
            clock: Box::new(Instant::now),
            log: Box::new(log::report),
            on_event: Box::new(|_| {}),
        },
    );
    // Finds anything renamed or moved since, so it can be shown wherever it is now. Not
    // `start`, which would hide what's in nooks first.
    engine.catch_up();
    let folders = engine.folders().clone();
    let shared_in = |journal: &HiddenJournal| {
        journal
            .entries
            .keys()
            .filter(|p| folders.is_shared(p.as_str()))
            .count()
    };
    let hidden = engine.journal().entries.len();
    plan(hidden, shared_in(engine.journal()));

    let everything = engine.release_everything();
    let left = engine.journal().entries.len();
    let shared_left = shared_in(engine.journal());
    // What's on disk now, read back: an empty journal in memory that couldn't be saved isn't
    // an empty journal.
    let journal_empty = json_file::load(&journal_file, HiddenJournal::empty, &|_| {})
        .is_ok_and(|j| j.entries.is_empty())
        && left == 0
        && !set_aside_journal(&data);
    let counts = Counts {
        shown: hidden.saturating_sub(left),
        shared_left,
        journal_empty,
    };
    let outcome = if reset.get() {
        Outcome::JournalReset
    } else if everything {
        Outcome::Everything
    } else if left == shared_left {
        Outcome::NotShared
    } else {
        Outcome::Failed
    };
    Ok((outcome, counts))
}

/// Whether the data folder holds a `hidden.json…` file besides the journal (a
/// `hidden.json.bad` set aside as unreadable, say): it may still list hidden items, so the
/// journal doesn't count as empty. A folder that can't be read counts as holding one.
fn set_aside_journal(data: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(data) else {
        return true;
    };
    entries.into_iter().any(|e| {
        e.map_or(true, |e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with("hidden.json") && name != "hidden.json"
        })
    })
}

/// Runs the admin helper and waits for its answer.
fn run_admin(hide: &[String], show: &[String]) -> bool {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            log::report(
                "Couldn't find Nookery's own program file.",
                e.raw_os_error().map(|c| c as u32),
            );
            return false;
        }
    };
    // Development builds: a sandbox test declines the prompt without one.
    #[cfg(debug_assertions)]
    if places::is_sandbox() && std::env::var("NOOKERY_TEST_ADMIN").is_ok_and(|v| v == "decline") {
        log::line("Admin helper declined (test).");
        return false;
    }
    // An unanswered prompt's waiting thread is left behind; the list file goes either way.
    match elevated::run_until(&exe, hide, show, None, log::report) {
        elevated::Outcome::Unanswered => {
            log::line("The admin prompt wasn't answered in time.");
            false
        }
        outcome => {
            log::line(&format!(
                "Admin helper (hide {}, show {}): {outcome:?}.",
                hide.len(),
                show.len()
            ));
            outcome == elevated::Outcome::Done
        }
    }
}
