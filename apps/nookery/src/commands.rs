//! The app's one entry point for what a person asks of it (0.1.4's `NookManager` methods that
//! the tray, the nook menu, Settings, Welcome and the Tidy window called), and what it reports
//! back. The tray, the nook menu and the test messages all go through
//! [`App::run_command`](crate::app::App::run_command); the UI process plan's Settings, Welcome
//! and Tidy windows will call the same API over their pipe, which then only adds a transport:
//!
//! - [`Command`]: what to do, sent with `App::run_command`.
//! - [`Status`]: what Settings shows, from `App::status`; `App::on_status_changed` calls back
//!   with a fresh one after each change.
//! - [`TidyPlan`]: what "Tidy my desktop" would do, from `App::tidy_plan`, for its preview.
//!
//! These are `nookery_ipc`'s types, re-exported: the UI process sends and reads the same ones.

pub use nookery_ipc::{
    Command, NookChange, NookColour, NookSummary, Outcome, SettingChange, Status, TidyPlan,
    WindowRequest,
};

/// Development builds: the test message's answer for this outcome.
#[cfg(any(debug_assertions, feature = "measure"))]
pub fn outcome_test_code(outcome: &Outcome) -> isize {
    match outcome {
        Outcome::Done => 0,
        Outcome::Started => 1,
        Outcome::NothingToDo => 2,
        Outcome::NoUndo => 3,
        Outcome::SharedStayPut => 4,
        Outcome::NotAllBack => 5,
        Outcome::Refused(_) => 6,
        Outcome::Unknown => 7,
    }
}

/// Names a status listener, to remove it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenerId(pub u64);

/// Development builds, for tests: the counts on one line, then `title|kind|items` for each
/// nook.
#[cfg(debug_assertions)]
pub fn status_test_line(status: &Status) -> String {
    let mut text = format!(
        "nooks={} claimed={} loose={} shared_loose={} stuck={} hidden={} quick_hide={} keep_tidy={} shows_hidden_files={} can_undo={}",
        status.nooks.len(),
        status.claimed,
        status.loose,
        status.shared_loose,
        status.stuck,
        status.nooks_hidden,
        status.settings.quick_hide,
        status.settings.keep_tidy,
        status.shows_hidden_files,
        status.can_undo,
    );
    for n in &status.nooks {
        text.push_str(&format!(
            "
{}|{:?}|{}",
            n.title, n.kind, n.items
        ));
    }
    text
}
