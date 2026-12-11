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
//!
//! When the UI process can't be started, "Tidy my desktop…" falls back to a task dialog with
//! the words below ([`tidy_question`], [`tidy_done`]), as 0.1.4's `TidyWindow` worded it,
//! until the UI plan's Task 8 removes it.

use nookery_core::tidy;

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

/// A button of the Tidy stopgap's task dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TidyChoice {
    Tidy,
    NotNow,
    NewEmptyNook,
    Close,
    Undo,
    Done,
}

impl TidyChoice {
    const ALL: [TidyChoice; 6] = [
        TidyChoice::Tidy,
        TidyChoice::NotNow,
        TidyChoice::NewEmptyNook,
        TidyChoice::Close,
        TidyChoice::Undo,
        TidyChoice::Done,
    ];

    /// The task dialog's id for this button (custom ids start above Windows' own).
    pub fn id(self) -> i32 {
        100 + Self::ALL.iter().position(|&c| c == self).unwrap_or(0) as i32
    }

    pub fn from_id(id: i32) -> Option<TidyChoice> {
        usize::try_from(id - 100)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
}

/// What a Tidy task dialog says, and its buttons (first is the default).
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub heading: String,
    pub body: String,
    pub buttons: Vec<(TidyChoice, String)>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `TidyWindow.ShowPlan`: the counts per category, or "already tidy" when nothing is loose.
pub fn tidy_question(plan: &TidyPlan) -> Ask {
    if plan.loose == 0 {
        return Ask {
            heading: "Tidy my desktop".to_owned(),
            body: "Your desktop is already tidy: everything on it is in a nook. Make an empty nook and drag things into it any time.".to_owned(),
            buttons: vec![
                (TidyChoice::NewEmptyNook, "New empty nook".to_owned()),
                (TidyChoice::Close, "Close".to_owned()),
            ],
        };
    }
    let rows: Vec<String> = plan
        .rows
        .iter()
        .map(|&(c, n)| format!("{}: {n}", tidy::title(c)))
        .collect();
    let mut body = format!(
        "Nookery will sort your {} like this:\n\n{}\n\nYour files never move. They stay exactly where they are on your desktop; Nookery just shows them in a nook instead, and you can undo this straight after.",
        plural(plan.loose, "desktop item", "desktop items"),
        rows.join("\n"),
    );
    if plan.shared > 0 {
        body.push_str(&format!(
            "\n\n{} of these are shortcuts shared with everyone on this PC, so tidying them also tidies them away from other accounts' desktops. Windows will ask once for your OK.",
            plan.shared
        ));
    }
    Ask {
        heading: "Tidy my desktop".to_owned(),
        body,
        buttons: vec![
            (TidyChoice::Tidy, "Tidy my desktop".to_owned()),
            (TidyChoice::NotNow, "Not now".to_owned()),
        ],
    }
}

/// `TidyWindow.Tidy`'s "All tidy": `items` in `nooks` nooks, and Undo while it can.
pub fn tidy_done(items: usize, nooks: usize, can_undo: bool) -> Ask {
    let mut buttons = Vec::new();
    if can_undo {
        buttons.push((TidyChoice::Undo, "Undo".to_owned()));
    }
    buttons.push((TidyChoice::Done, "Done".to_owned()));
    Ask {
        heading: "All tidy".to_owned(),
        body: format!(
            "{} now in {}.\n\nDrag a nook by its title to move it, and drag its edges to resize. Double-click a title to roll the nook up. Double-click an empty part of the desktop to hide everything, and again to bring it back. New files that land on your desktop are sorted into the right nook automatically.",
            if items == 1 {
                "1 item is".to_owned()
            } else {
                format!("{items} items are")
            },
            plural(nooks, "nook", "nooks"),
        ),
        buttons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nookery_core::model::Category;

    fn labels(ask: &Ask) -> Vec<&str> {
        ask.buttons.iter().map(|(_, l)| l.as_str()).collect()
    }

    #[test]
    fn the_plan_counts_each_category_and_offers_tidy_or_not_now() {
        let ask = tidy_question(&TidyPlan {
            rows: vec![(Category::Documents, 2), (Category::Pictures, 1)],
            loose: 3,
            shared: 0,
        });
        assert_eq!(ask.heading, "Tidy my desktop");
        assert!(
            ask.body
                .starts_with("Nookery will sort your 3 desktop items like this:\n\nDocuments: 2\nPictures: 1\n\nYour files never move."),
            "{}",
            ask.body
        );
        assert!(!ask.body.contains("shared"));
        assert_eq!(labels(&ask), ["Tidy my desktop", "Not now"]);
        assert_eq!(ask.buttons[0].0, TidyChoice::Tidy);
    }

    #[test]
    fn the_plan_notes_shared_shortcuts() {
        let ask = tidy_question(&TidyPlan {
            rows: vec![(Category::Apps, 1)],
            loose: 1,
            shared: 1,
        });
        assert!(ask.body.contains("your 1 desktop item like this"));
        assert!(ask.body.contains(
            "1 of these are shortcuts shared with everyone on this PC, so tidying them also tidies them away"
        ));
    }

    #[test]
    fn with_nothing_loose_the_desktop_is_already_tidy() {
        let ask = tidy_question(&TidyPlan {
            rows: vec![],
            loose: 0,
            shared: 0,
        });
        assert!(ask.body.starts_with("Your desktop is already tidy"));
        assert_eq!(labels(&ask), ["New empty nook", "Close"]);
    }

    #[test]
    fn all_tidy_counts_and_offers_undo_while_it_can() {
        let ask = tidy_done(5, 3, true);
        assert_eq!(ask.heading, "All tidy");
        assert!(ask.body.starts_with("5 items are now in 3 nooks."));
        assert_eq!(labels(&ask), ["Undo", "Done"]);
        let one = tidy_done(1, 1, false);
        assert!(one.body.starts_with("1 item is now in 1 nook."));
        assert_eq!(labels(&one), ["Done"]);
    }

    #[test]
    fn button_ids_go_both_ways() {
        for c in TidyChoice::ALL {
            assert_eq!(TidyChoice::from_id(c.id()), Some(c));
        }
        assert_eq!(TidyChoice::from_id(1), None);
        assert_eq!(TidyChoice::from_id(106), None);
    }
}
