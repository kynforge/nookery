//! What to hide and show on the desktop, the names of files that exist only for a moment,
//! and the two short waits ("came back quickly", "sort after a moment").

use crate::journal::HiddenJournal;
use crate::paths::{PathKey, PathMap};
use std::time::{Duration, Instant};

/// What the desktop needs to change to match the layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimDiff {
    pub to_hide: Vec<String>,
    pub to_unhide: Vec<String>,
    /// Journal entries for items that are showing again already (e.g. un-hidden by the admin helper).
    pub forget: Vec<String>,
    /// Items in a nook that are hidden but missing from the journal (a partly-finished admin run, a reset
    /// journal). Adopting them means releasing them later shows them again, rather than leaving them invisible.
    pub adopt: Vec<String>,
}

/// `desired` is every item that should be in a nook (from `Layout::claimed`).
pub fn diff(
    desired: &PathMap<String>,
    journal: &HiddenJournal,
    exists: &dyn Fn(&str) -> bool,
    is_hidden: &dyn Fn(&str) -> bool,
) -> ClaimDiff {
    let present: Vec<&str> = desired
        .keys()
        .map(PathKey::as_str)
        .filter(|p| exists(p))
        .collect();
    let to_hide = present
        .iter()
        .filter(|p| !is_hidden(p))
        .map(|p| p.to_string())
        .collect();
    let adopt = present
        .iter()
        .filter(|p| is_hidden(p) && !journal.entries.contains_key(&PathKey::from(**p)))
        .map(|p| p.to_string())
        .collect();
    let released: Vec<&str> = journal
        .entries
        .keys()
        .filter(|k| !desired.contains_key(*k))
        .map(PathKey::as_str)
        .filter(|p| exists(p))
        .collect();
    ClaimDiff {
        to_hide,
        to_unhide: released
            .iter()
            .filter(|p| is_hidden(p))
            .map(|p| p.to_string())
            .collect(),
        forget: released
            .iter()
            .filter(|p| !is_hidden(p))
            .map(|p| p.to_string())
            .collect(),
        adopt,
    }
}

const TEMP_EXTENSIONS: [&str; 8] = [
    ".tmp",
    ".temp",
    ".crdownload",
    ".part",
    ".partial",
    ".download",
    ".opdownload",
    ".~tmp",
];

/// The last part of a path, as .NET's `Path.GetFileName` sees it on Windows (after a `\`, `/` or `:`).
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/', ':']).next().unwrap_or(path)
}

/// Names that saving and downloading apps use for files that only exist for a moment.
pub fn is_temporary(path: &str) -> bool {
    let trimmed = path.strip_suffix(['\\', '/']).unwrap_or(path);
    let name = file_name(trimmed);
    // Like Path.GetExtension: from the last dot, or none if the dot ends the name.
    let extension = match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[i..],
        _ => "",
    };
    if name.starts_with('~')
        || TEMP_EXTENSIONS
            .iter()
            .any(|e| e.eq_ignore_ascii_case(extension))
    {
        return true;
    }
    // Excel saves through an eight-hex-digit file with no extension.
    name.len() == 8 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Items that just left a nook in a way that might be temporary: an app saving "safely" renames the original away
/// and a new file into its place. If the same path reappears soon, it goes back to its nook and spot.
#[derive(Debug, Clone)]
pub struct PendingClaims {
    window: Duration,
    held: PathMap<(String, usize, Instant)>,
}

impl PendingClaims {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            held: PathMap::new(),
        }
    }

    pub fn hold(&mut self, path: &str, nook_id: &str, index: usize, now: Instant) {
        self.held
            .insert(path.into(), (nook_id.to_owned(), index, now));
    }

    pub fn take(&mut self, path: &str, now: Instant) -> Option<(String, usize)> {
        let (nook, index, at) = self.held.shift_remove(&PathKey::from(path))?;
        if now.saturating_duration_since(at) > self.window {
            return None;
        }
        Some((nook, index))
    }

    pub fn prune(&mut self, now: Instant) {
        let window = self.window;
        self.held
            .retain(|_, (_, _, at)| now.saturating_duration_since(*at) <= window);
    }
}

/// "Keep tidy" waits a moment before sorting a new item, so it isn't snatched while it's still being written or
/// named. Items Windows has just created with a "New ..." name wait until they've been renamed.
#[derive(Debug, Clone)]
pub struct SortQueue {
    delay: Duration,
    queued: PathMap<Instant>,
}

impl SortQueue {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            queued: PathMap::new(),
        }
    }

    pub fn add(&mut self, path: &str, now: Instant) {
        self.queued.insert(path.into(), now);
    }

    pub fn remove(&mut self, path: &str) {
        self.queued.shift_remove(&PathKey::from(path));
    }

    pub fn renamed(&mut self, old: &str, new: &str, now: Instant) {
        self.remove(old);
        self.queued.insert(new.into(), now);
    }

    pub fn is_empty(&self) -> bool {
        self.queued.is_empty()
    }

    pub fn due(&mut self, now: Instant) -> Vec<String> {
        let delay = self.delay;
        let mut due = Vec::new();
        self.queued.retain(|key, at| {
            let ready = now.saturating_duration_since(*at) >= delay
                && !file_name(key.as_str())
                    .as_bytes()
                    .get(..4)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"New "));
            if ready {
                due.push(key.as_str().to_owned());
            }
            !ready
        });
        due
    }
}
