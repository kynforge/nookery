//! Every sentence the windows build from what the main process sends, as pure functions
//! (0.1.4's `SettingsWindow.Refresh` and `ConfirmDialog`'s words). Fixed sentences live in the
//! `.slint` files.

use nookery_core::model::NookKind;
use nookery_core::tidy;
use nookery_ipc::{NookSummary, Status};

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
