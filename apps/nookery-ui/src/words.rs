//! Every sentence the windows build from what the main process sends, as pure functions
//! (0.1.4's `SettingsWindow.Refresh` and `ConfirmDialog`'s words). Fixed sentences live in the
//! `.slint` files.

use nookery_core::model::NookKind;
use nookery_core::tidy;
use nookery_ipc::{NookSummary, Status, UpdateState};

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// "Your nooks"' summary line.
pub fn nooks_summary(s: &Status) -> String {
    let nooks = s.nooks.len();
    if nooks == 0 {
        return "No nooks yet. Make one, or let Nookery tidy your desktop for you.".into();
    }
    format!(
        "{nooks} nook{} holding {} item{}. {} still loose on the desktop.",
        plural(nooks),
        s.claimed,
        plural(s.claimed),
        s.loose
    )
}

/// A nook's detail in its row: "12 items · collects documents", or "folder view of …".
pub fn nook_detail(n: &NookSummary) -> String {
    if n.kind == NookKind::Folder {
        return match &n.folder {
            Some(folder) => format!("folder view of {folder}"),
            None => "folder view".into(),
        };
    }
    let mut detail = format!("{} item{}", n.items, plural(n.items));
    if let Some(c) = n.collects {
        detail.push_str(" · collects ");
        detail.push_str(&tidy::title(c).to_lowercase());
    }
    detail
}

/// The note under "Your files are safe" about shared shortcuts left hidden. `None` for 0.
pub fn stuck_note(stuck: usize) -> Option<String> {
    match stuck {
        0 => None,
        1 => Some(
            "1 shared shortcut is still hidden from an earlier session. Use the button below to put it back."
                .into(),
        ),
        n => Some(format!(
            "{n} shared shortcuts are still hidden from an earlier session. Use the button below to put them back."
        )),
    }
}

/// The question "Use this look on every nook" asks first.
pub fn apply_look_title(look: &str, nooks: usize) -> String {
    if nooks == 1 {
        format!("Use {look} on your nook?")
    } else {
        format!("Use {look} on all {nooks} nooks?")
    }
}

/// The About page's line.
pub fn about(version: &str) -> String {
    format!("Version {version}. Free. Everything stays on this PC.")
}

// ---- updates (About) ------------------------------------------------------------------------

/// A moment in local time, as the windows show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl LocalTime {
    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    fn days(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(self.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// When the last check was, beside `now`: "today at 09:14", "yesterday" or "on 3 December
/// 2026".
pub fn checked_when(checked: LocalTime, now: LocalTime) -> String {
    match now.days() - checked.days() {
        0 => format!("today at {:02}:{:02}", checked.hour, checked.minute),
        1 => "yesterday".to_owned(),
        _ => format!(
            "on {} {} {}",
            checked.day,
            MONTHS[(checked.month.clamp(1, 12) - 1) as usize],
            checked.year
        ),
    }
}

/// About's line when this build has no update feed.
pub const UPDATES_OFF: &str = "This build of Nookery doesn't check for updates.";

/// About's update line. `checked`: [`checked_when`]'s words, or None before the first check;
/// `running`: this version.
pub fn update_line(state: &UpdateState, checked: Option<&str>, running: &str) -> String {
    match state {
        UpdateState::Idle => match checked {
            Some(when) => format!("Up to date. Checked {when}."),
            None => "Not checked yet.".to_owned(),
        },
        UpdateState::Checking => "Checking…".to_owned(),
        UpdateState::Ready { version, .. } => {
            format!("Nookery {version} is ready. It installs the next time Nookery restarts.")
        }
        UpdateState::Failed { code } => format!("Couldn't check for updates (error {code})."),
        UpdateState::ApplyFailed { code } => format!(
            "The update couldn't be installed (error {code}). Nookery {running} is still installed."
        ),
        UpdateState::NotInstalled => {
            "This copy of Nookery isn't the installed one, so it doesn't update itself.".to_owned()
        }
        UpdateState::Unknown => String::new(),
    }
}

// ---- Tidy my desktop and Welcome (0.1.4's `TidyWindow`) ------------------------------------

/// What Tidy and Welcome say first, when there is something to tidy: the plan's lead-in.
/// Welcome says what Nookery is before it.
pub fn tidy_plan_body(loose: usize, welcome: bool) -> String {
    format!(
        "{}Nookery will sort your {loose} desktop item{} like this:",
        if welcome {
            "Nookery keeps your desktop tidy in labelled glass panels that sit on the desktop, under your windows. "
        } else {
            ""
        },
        plural(loose)
    )
}

/// With nothing loose: the desktop is already tidy.
pub fn already_tidy_body(welcome: bool) -> String {
    format!(
        "{}Your desktop is already tidy: everything on it is in a nook. Make an empty nook and drag things into it any time.",
        if welcome {
            "Nookery keeps your desktop tidy in labelled glass panels. "
        } else {
            ""
        }
    )
}

/// The note under the plan: files never move, and shared shortcuts need Windows' OK.
pub fn tidy_note(shared: usize) -> String {
    let mut note = "Your files never move. They stay exactly where they are on your desktop; Nookery just shows them in a nook instead, and you can undo this straight after.".to_owned();
    if shared > 0 {
        note.push_str(&format!(
            "\n\n{shared} of these are shortcuts shared with everyone on this PC, so tidying them also tidies them away from other accounts' desktops. Windows will ask once for your OK."
        ));
    }
    note
}

/// Above the plan when the desktop changed before Tidy could run.
pub const DESKTOP_CHANGED_NOTICE: &str =
    "Your desktop changed, so nothing was tidied yet. This is the plan as it is now.";

/// "All tidy"'s line: `items` in `nooks` nooks.
pub fn tidy_done_body(items: usize, nooks: usize) -> String {
    format!(
        "{items} item{} now in {nooks} nook{}.",
        if items == 1 { " is" } else { "s are" },
        plural(nooks)
    )
}

/// "All tidy"'s tips, and the Start with Windows sentence when the switch is known.
pub fn tidy_tips(start_with_windows: Option<bool>) -> String {
    let mut tips = "Drag a nook by its title to move it, and drag its edges to resize. Double-click a title to roll the nook up. Double-click an empty part of the desktop to hide everything, and again to bring it back. New files that land on your desktop are sorted into the right nook automatically.".to_owned();
    if let Some(sentence) = start_with_windows_sentence(start_with_windows) {
        tips.push_str("\n\n");
        tips.push_str(sentence);
    }
    tips
}

/// 0.1.4's sentence about Start with Windows. `None` while the switch is hidden.
pub fn start_with_windows_sentence(on: Option<bool>) -> Option<&'static str> {
    match on? {
        true => Some(
            "Nookery starts with Windows, so your nooks are always there (you can change this in Settings).",
        ),
        false => Some(
            "Nookery isn't set to start with Windows, so after a restart the items in your nooks stay out of sight until you open Nookery. You can switch it on in Settings.",
        ),
    }
}

// ---- Welcome while 0.1.4 is installed (guard mode). Drafts: the ship plan may change them. --

/// What Welcome says while Clearpane Nooks 0.1.4 is installed (its old message box's words).
pub const GUARD_BODY: &str = "Clearpane Nooks 0.1.4 is still installed, and it looks after your desktop until it's uninstalled. Nookery hasn't changed anything. Uninstall Clearpane Nooks from Installed apps, then start Nookery again.";

/// Beside "Bring my nooks over".
pub const IMPORT_EXPLANATION: &str = "Nookery copies your nooks' layout now. Uninstalling Clearpane Nooks then puts every file back on your desktop, and Nookery tidies them into the same nooks the next time it starts.";

/// Beside "Copy them again", once the layout is copied.
pub const COPY_TAKEN: &str =
    "Your nooks are copied. Now uninstall Clearpane Nooks from Installed apps.";

/// Beside "Show them": what 0.1.4 left hidden.
pub fn leftovers(n: usize) -> String {
    format!("Clearpane Nooks left {n} item{} hidden.", plural(n))
}
