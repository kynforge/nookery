//! Puts everything back on the desktop without opening Nookery: every item Nookery hid is
//! shown again and every nook goes. Used when Nookery is uninstalled, and as a way out
//! (`--release-all`) if Nookery won't open.
//!
//! The user's own items always come back. Shared shortcuts need the admin prompt; if it's
//! declined (or, while uninstalling, not answered in time) they stay in their nook, recorded,
//! rather than hidden with nothing to show them.
//!
//! A running copy of Nookery is closed first, and the lock held to the end, so no engine
//! runs beside the release.
//!
//! A complete release also switches off Start with Windows: while nothing is hidden, Nookery
//! needn't start. One that leaves shared items in their nook keeps it, so the next sign-in
//! starts Nookery and its journal.

use crate::{log, places};
use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::Layout;
use nookery_win::autostart::AutoStart;
use nookery_win::elevated::{self, Outcome};
use nookery_win::engine::{DesktopEngine, EngineDeps};
use nookery_win::install;
use nookery_win::instance;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a running copy has to close for `--release-all`: long enough for it to finish
/// what it's doing (an admin prompt it's waiting on, say).
const CLOSE_WAIT: Duration = Duration::from_secs(15);
/// The same while uninstalling, where it comes out of the hook's 25 s: at most 8 s, so the
/// release's own admin prompt (for shared items) keeps most of the time Velopack allows.
const CLOSE_WAIT_UNINSTALL: Duration = Duration::from_secs(8);
/// The close request is made again this often while waiting.
const CLOSE_RETRY: Duration = Duration::from_secs(1);

/// 0 when everything is showing, otherwise 1. With a deadline, an admin prompt still
/// unanswered then is given up on.
pub fn run(deadline: Option<Duration>) -> i32 {
    let deadline = deadline.map(|d| Instant::now() + d);
    if places::is_sandbox() {
        log::line("Running in a sandbox (NOOKERY_SANDBOX).");
    }
    log::line(if deadline.is_some() {
        "Nookery is being uninstalled: putting everything back on the desktop."
    } else {
        "Putting everything back on the desktop (--release-all)."
    });

    // No 0.1.4 guard here, on purpose: a release only shows items listed in Nookery's own
    // journal, which is safe whether or not 0.1.4 is installed.
    //
    // Held to the end, so no copy starts while items are being shown.
    let wait = if deadline.is_some() {
        CLOSE_WAIT_UNINSTALL
    } else {
        CLOSE_WAIT
    };
    let _lock = match close_running(wait) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            log::line("Nookery is still running and didn't close, so nothing was changed.");
            return 1;
        }
        Err(e) => {
            log::report(
                "Couldn't check for a running Nookery, so nothing was changed.",
                e.raw_os_error().map(|c| c as u32),
            );
            return 1;
        }
    };

    let done = match release(deadline) {
        Ok(Released::Everything) => {
            log::line("Everything is back on the desktop.");
            switch_off_start_with_windows();
            true
        }
        Ok(Released::NotShared) => {
            log::line(
                "Shared shortcuts Windows wouldn't let Nookery show are still in their nook.",
            );
            false
        }
        Ok(Released::JournalReset) => {
            log::line(
                "The list of hidden items was unreadable, so items it listed may still be hidden.",
            );
            false
        }
        Err(e) => {
            log::report(
                "Couldn't put everything back.",
                e.raw_os_error().map(|c| c as u32),
            );
            false
        }
    };
    if done { 0 } else { 1 }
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

enum Released {
    Everything,
    /// Shared items Windows wouldn't let Nookery show stay in their nook.
    NotShared,
    /// The journal couldn't be parsed and was set aside, so what it listed is unknown.
    JournalReset,
}

fn release(deadline: Option<Instant>) -> std::io::Result<Released> {
    let data = places::data_dir()?;
    let folders = places::desktop_folders()?;
    let layout_path = data.join("layout.json");
    let journal_path = data.join("hidden.json");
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
            run_admin: Box::new(move |hide, show| run_admin_before(deadline, hide, show)),
            keep_tidy: Box::new(|| false),
            clock: Box::new(Instant::now),
            log: Box::new(log::report),
            on_event: Box::new(|_| {}),
        },
    );
    // Finds anything renamed or moved since, so it can be shown wherever it is now. Not
    // `start`, which would hide what's in nooks first.
    engine.catch_up();
    let everything = engine.release_everything();
    Ok(if reset.get() {
        Released::JournalReset
    } else if everything {
        Released::Everything
    } else {
        Released::NotShared
    })
}

/// Runs the admin helper, giving up on an unanswered prompt at `deadline` when there is one.
fn run_admin_before(deadline: Option<Instant>, hide: &[String], show: &[String]) -> bool {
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
    match elevated::run_until(&exe, hide, show, deadline, log::report) {
        Outcome::Unanswered => {
            log::line("The admin prompt wasn't answered in time.");
            false
        }
        outcome => {
            log::line(&format!(
                "Admin helper (hide {}, show {}): {outcome:?}.",
                hide.len(),
                show.len()
            ));
            outcome == Outcome::Done
        }
    }
}
