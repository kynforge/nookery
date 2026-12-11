//! The file-safety heart of Nookery, with no UI so it can be tested on real folders. It owns
//! the layout and the journal of what Nookery hid, keeps the Hidden flags in step with them,
//! and follows the desktop changing underneath: renames, apps saving "safely", items moved off
//! the desktop, the Desktop folder itself moving, and new files for "Keep tidy".
//!
//! The promise it keeps: nothing Nookery hid ever ends up invisible outside a nook.
//!
//! Single-threaded: the app calls it from its window thread, tests from theirs. Logs carry
//! counts and error codes, never paths or names.

use crate::desktop_folders::DesktopFolders;
use crate::hider;
use crate::identity::{self, Lookup};
use crate::path::trim_ending_separator;
use crate::watcher::{DesktopChange, DesktopChangeKind};
use nookery_core::claims::{self, PendingClaims, SortQueue, is_temporary};
use nookery_core::journal::HiddenJournal;
use nookery_core::model::{Layout, NookKind};
use nookery_core::paths::{PathKey, PathMap, PathSet, same};
use nookery_core::tidy::{DesktopEntry, category_of};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// A moment for an app's "safe save" to re-create a vanished item before looking for it.
pub const MISSING_DELAY: Duration = Duration::from_secs(2);
/// How long a save's backup copy may stay hidden.
pub const SETTLE_TIME: Duration = Duration::from_secs(15);
/// How long items dragged out to another app stay shown after the drag, counted from the
/// last change to them: that app may still be copying them on a thread of its own.
pub const HANDOFF_SETTLE: Duration = Duration::from_secs(10);
/// How long "Keep tidy" waits before sorting a new item.
pub const SORT_DELAY: Duration = Duration::from_secs(8);

/// What the engine needs from outside, so tests can stand in for each part.
// The fields are spelled out so each reads as what it is.
#[allow(clippy::type_complexity)]
pub struct EngineDeps {
    /// Where the desktop folders are now (read afresh: the Desktop folder can move).
    pub folders: Box<dyn Fn() -> DesktopFolders>,
    pub save_layout: Box<dyn FnMut(&Layout) -> io::Result<()>>,
    /// May fail (a full disk): the engine then hides nothing more until a save works.
    pub save_journal: Box<dyn FnMut(&HiddenJournal) -> io::Result<()>>,
    /// Runs the admin helper once on (items to hide, items to show); says whether it
    /// reported success.
    pub run_admin: Box<dyn FnMut(&[String], &[String]) -> bool>,
    /// Whether "Keep tidy" is on.
    pub keep_tidy: Box<dyn Fn() -> bool>,
    pub clock: Box<dyn Fn() -> Instant>,
    /// A message and, when there is one, a Win32 error code.
    pub log: Box<dyn Fn(&str, Option<u32>)>,
    pub on_event: Box<dyn FnMut(EngineEvent)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineEvent {
    /// The layout, or which items are still showing, changed.
    Changed,
    /// The Desktop folder moved: watch `folders()` instead.
    FoldersChanged,
    /// Work was queued for `tick`: call it about once a second while `has_pending_work`.
    WorkQueued,
}

pub struct DesktopEngine {
    layout: Layout,
    journal: HiddenJournal,
    folders: DesktopFolders,
    deps: EngineDeps,
    /// Left a nook, may be back in a moment.
    pending: PendingClaims,
    /// New desktop items waiting for "Keep tidy".
    sort_queue: SortQueue,
    /// Hidden items that vanished: find where they went.
    missing: PathMap<Instant>,
    /// A save's backup copy, left hidden briefly.
    settling: PathMap<Instant>,
    /// Shown for a drag; not hidden again until it ends.
    dragging: PathSet,
    /// Shown on their way to the Recycle Bin or a folder; not hidden again until the caller
    /// says they've left ([`DesktopEngine::finish_leaving`]).
    leaving: PathSet,
    /// Dragged out to another app (also in `leaving`), with their last change: shown until
    /// they leave the desktop or [`HANDOFF_SETTLE`] passes.
    handed_off: PathMap<Instant>,
    still_showing: PathSet,
}

impl DesktopEngine {
    pub fn new(layout: Layout, journal: HiddenJournal, deps: EngineDeps) -> Self {
        let folders = (deps.folders)();
        Self {
            layout,
            journal,
            folders,
            deps,
            pending: PendingClaims::new(SETTLE_TIME),
            sort_queue: SortQueue::new(SORT_DELAY),
            missing: PathMap::new(),
            settling: PathMap::new(),
            dragging: PathSet::new(),
            leaving: PathSet::new(),
            handed_off: PathMap::new(),
            still_showing: PathSet::new(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn journal(&self) -> &HiddenJournal {
        &self.journal
    }

    pub fn folders(&self) -> &DesktopFolders {
        &self.folders
    }

    /// Items in a nook that still show on the desktop (shared shortcuts Windows wouldn't let
    /// Nookery hide yet).
    pub fn still_showing(&self) -> &PathSet {
        &self.still_showing
    }

    /// Items Nookery hid that aren't in any nook and couldn't be shown again (shared ones the
    /// user didn't approve).
    pub fn stuck_count(&self) -> usize {
        let claimed = self.layout.claimed();
        self.journal
            .entries
            .keys()
            .filter(|p| !claimed.contains_key(*p))
            .filter(|p| hider::exists(p.as_str()) && hider::is_hidden(p.as_str()))
            .count()
    }

    /// Something is waiting for `tick`.
    pub fn has_pending_work(&self) -> bool {
        !self.missing.is_empty()
            || !self.settling.is_empty()
            || !self.sort_queue.is_empty()
            || !self.handed_off.is_empty()
    }

    /// Desktop items not in any nook.
    pub fn loose_items(&self) -> Vec<DesktopEntry> {
        let claimed = self.layout.claimed();
        self.folders
            .loose_entries()
            .into_iter()
            .filter(|e| !claimed.contains_key(&PathKey::from(e.path.as_str())))
            .collect()
    }

    // ---- start, and the one way the layout changes --------------------------------------

    /// At startup: anything Nookery hid that's no longer where it was is looked up by its
    /// identity (renamed or moved while Nookery wasn't running, or the Desktop folder itself
    /// moved). Then what's in nooks is hidden and what isn't is shown.
    pub fn start(&mut self) {
        self.catch_up();
        self.sync_claims(false);
        self.save_layout();
    }

    /// The first half of `start`: follows what was renamed or moved while Nookery wasn't
    /// running, and fills in missing identities, but hides and shows nothing. Releasing
    /// everything starts with this alone, so it never hides an item just before showing it
    /// (an uninstaller stopped in between would leave it hidden).
    pub fn catch_up(&mut self) {
        let missing = self.missing_items();
        if !missing.is_empty() {
            self.follow_missing(&missing, false);
        }

        // Journals written before identities were recorded: fill them in for everything still
        // where it was.
        let unidentified: Vec<(String, String)> = self
            .journal
            .entries
            .iter()
            .filter(|(p, _)| self.journal.id_of(p.as_str()).is_none() && hider::exists(p.as_str()))
            .map(|(p, n)| (p.as_str().to_owned(), n.clone()))
            .collect();
        for (path, nook) in &unidentified {
            if let Some(id) = identity::of(path) {
                self.journal = self.journal.with(path, nook, Some(&id));
            }
        }
        if !unidentified.is_empty() {
            let journal = self.journal.clone();
            self.try_save_journal(&journal);
        }
    }

    /// Looks at everything again, as at startup: finds items renamed or moved without the
    /// watcher seeing it (its buffer overflowed, or the PC slept), then re-applies the Hidden
    /// flags.
    pub fn recheck(&mut self) {
        self.refresh_folders();
        let missing = self.missing_items();
        if !missing.is_empty() {
            self.follow_missing(&missing, true);
        }
        self.refresh(false);
    }

    pub fn change(&mut self, f: impl FnOnce(&Layout) -> Layout, ask_for_admin: bool) {
        let next = f(&self.layout);
        if next == self.layout {
            // Nothing to save, but the flags are still brought in step, as 0.1.4 always did:
            // releasing an item no nook holds still shows it.
            self.refresh(ask_for_admin);
            return;
        }
        self.set_layout(next, ask_for_admin);
    }

    /// Re-applies the Hidden flags (say, "Hide them" for shared shortcuts) and tells
    /// listeners.
    pub fn refresh(&mut self, ask_for_admin: bool) {
        self.sync_claims(ask_for_admin);
        self.emit(EngineEvent::Changed);
    }

    /// Before shared items leave a nook they must be shown again, which may need admin
    /// rights. Returns false if that didn't happen (the user declined): the caller must then
    /// leave them in their nook, so nothing is left hidden outside one.
    pub fn ensure_releasable(&mut self, paths: &[String]) -> bool {
        let shared: Vec<String> = paths
            .iter()
            .filter(|p| self.folders.is_shared(p) && self.in_journal(p) && hider::is_hidden(p))
            .cloned()
            .collect();
        if shared.is_empty() {
            return true;
        }
        // First without admin rights: it's often allowed.
        let need_admin = hider::set_hidden(&shared, false).need_admin;
        if need_admin.is_empty() {
            return true;
        }
        (self.deps.run_admin)(&[], &need_admin);
        need_admin.iter().all(|p| !hider::is_hidden(p))
    }

    /// False if shared items couldn't be shown again, in which case nothing changed.
    pub fn release(&mut self, paths: &[String]) -> bool {
        if !self.ensure_releasable(paths) {
            return false;
        }
        self.change(|l| l.remove_items(paths), false);
        true
    }

    /// Puts everything back: every item Nookery hid is shown again and every nook goes. The
    /// user's own items come back first, with no admin prompt, so a prompt that's declined or
    /// never answered (or an uninstaller giving up on it) can't hold them back. Shared items
    /// Windows still won't let Nookery show stay in their nook, so nothing is hidden outside
    /// one. True when everything is back.
    pub fn release_everything(&mut self) -> bool {
        let mut all = PathSet::new();
        all.extend(self.layout.claimed().into_keys());
        all.extend(self.journal.entries.keys().cloned());
        let shared: Vec<String> = all
            .iter()
            .map(PathKey::as_str)
            .filter(|p| self.folders.is_shared(p) && self.in_journal(p) && hider::is_hidden(p))
            .map(str::to_owned)
            .collect();
        // Often allowed without admin rights.
        let need_admin = hider::set_hidden(&shared, false).need_admin;
        // The admin helper only changes items directly on a desktop (see `sync_claims`).
        let as_admin: Vec<String> = need_admin
            .iter()
            .filter(|p| self.folders.is_on_desktop(p))
            .cloned()
            .collect();

        // Everything else comes back now. Always applied, even when the layout is unchanged,
        // so items only the journal knows of are shown too.
        let next = only_holding(&self.layout, &need_admin);
        self.set_layout(next, false);
        if !need_admin.is_empty() {
            if !as_admin.is_empty() {
                (self.deps.run_admin)(&[], &as_admin);
            }
            let still: Vec<String> = need_admin
                .iter()
                .filter(|p| hider::is_hidden(p))
                .cloned()
                .collect();
            let next = only_holding(&self.layout, &still);
            self.set_layout(next, false);
        }
        // Every record gone means every item is showing. One kept (its drive couldn't be
        // reached, or it wouldn't show) may still be hidden, so that isn't everything.
        self.layout.nooks.is_empty() && self.journal.entries.is_empty()
    }

    /// Shows Nookery's own items before they're recycled or moved into a folder, so they
    /// arrive visible. Shared items, and items the user hid themselves, are left alone. They
    /// stay shown, whatever else changes meanwhile, until [`finish_leaving`]
    /// (Self::finish_leaving).
    pub fn show_before_leaving(&mut self, paths: &[String]) {
        let own: Vec<String> = paths
            .iter()
            .filter(|p| self.in_journal(p) && !self.folders.is_shared(p))
            .cloned()
            .collect();
        self.leaving
            .extend(own.iter().map(|p| PathKey::from(p.as_str())));
        hider::set_hidden(&own, false);
    }

    /// The items shown with [`show_before_leaving`](Self::show_before_leaving) have gone, or
    /// the user kept them: the next refresh hides any still in a nook again.
    pub fn finish_leaving(&mut self, paths: &[String]) {
        for p in paths {
            self.leaving.shift_remove(&PathKey::from(p.as_str()));
        }
    }

    // ---- the work queued for later ------------------------------------------------------

    /// Handles whatever is due: vanished items, settled backup copies, items waiting for
    /// "Keep tidy".
    pub fn tick(&mut self) {
        let now = self.now();

        let gone = take_due(&mut self.missing, now, MISSING_DELAY);
        if !gone.is_empty() {
            self.follow_missing(&gone, true);
        }

        // A save's backup copy that's still here: show it rather than leave it hidden.
        let settled = take_due(&mut self.settling, now, SETTLE_TIME);
        // Dragged out to another app, and nothing has happened to them for a while: whatever
        // is still in a nook is hidden again.
        let handed = take_due(&mut self.handed_off, now, HANDOFF_SETTLE);
        for p in &handed {
            self.leaving.shift_remove(&PathKey::from(p.as_str()));
        }
        if !settled.is_empty() || !handed.is_empty() {
            self.refresh(false);
        }

        for path in self.sort_queue.due(now) {
            self.auto_sort(&path);
        }
        self.pending.prune(now);
    }

    // ---- the desktop changing underneath ------------------------------------------------

    pub fn on_desktop_change(&mut self, change: DesktopChange) {
        let path = change.path.as_str();
        let now = self.now();
        let key = PathKey::from(path);
        if self.handed_off.contains_key(&key) {
            if change.kind == DesktopChangeKind::Deleted {
                // Moved away by the app it was dragged to: it left, visible.
                self.handed_off.shift_remove(&key);
                self.leaving.shift_remove(&key);
            } else {
                self.handed_off.insert(key, now);
            }
        }
        let claimed = self.layout.claimed();
        match change.kind {
            DesktopChangeKind::Created => {
                if let Some((nook, index)) = self.pending.take(path, now)
                    && self.layout.find(&nook).is_some()
                {
                    // An app saved it by writing a new copy: back in its place.
                    self.change(
                        |l| l.add_items(&nook, &[path.to_owned()], Some(index)),
                        false,
                    );
                } else if let Some(former) = self.journal_nook(path)
                    && hider::is_hidden(path)
                {
                    if self.layout.find(&former).is_some() {
                        self.change(|l| l.add_items(&former, &[path.to_owned()], None), false);
                    } else {
                        self.refresh(false);
                    }
                } else if !claimed.contains_key(&PathKey::from(path)) {
                    self.queue_for_sorting(path);
                }
            }
            DesktopChangeKind::Deleted => {
                self.sort_queue.remove(path);
                // A save's backup copy, deleted as expected.
                self.settling.shift_remove(&PathKey::from(path));
                if let Some(nook) = claimed.get(&PathKey::from(path)) {
                    // Deleted, recycled, or moved somewhere else. Hold its place in case it's
                    // back in a moment (some apps save by deleting and re-creating), then look
                    // for it by identity.
                    let index = index_in(&self.layout, nook, path).unwrap_or(0);
                    self.pending.hold(path, nook, index, now);
                    self.missing.insert(path.into(), now);
                    self.emit(EngineEvent::WorkQueued);
                    self.change(|l| l.remove_items(&[path.to_owned()]), false);
                } else if self.in_journal(path) {
                    self.missing.insert(path.into(), now);
                    self.emit(EngineEvent::WorkQueued);
                }
            }
            DesktopChangeKind::Renamed => {
                if let Some(old) = &change.old_path {
                    self.on_renamed(old, path, false);
                }
            }
            // The watcher missed changes: look at everything again.
            DesktopChangeKind::Rescan => self.recheck(),
        }
    }

    /// An item was renamed, by Nookery (`ours`) or by anything else. Nookery's own renames
    /// are never an app's "safe save", whatever the new name looks like.
    pub fn on_renamed(&mut self, old: &str, new: &str, ours: bool) {
        let now = self.now();
        let claimed = self.layout.claimed();
        // An item shown for the moment (on its way out, or being dragged) stays shown under
        // its new name.
        for set in [&mut self.leaving, &mut self.dragging] {
            if set.shift_remove(&PathKey::from(old)) {
                set.insert(PathKey::from(new));
            }
        }
        if self.handed_off.shift_remove(&PathKey::from(old)).is_some() {
            self.handed_off.insert(PathKey::from(new), now);
        }

        if let Some(nook) = claimed.get(&PathKey::from(old)) {
            self.journal = self.journal.moved(old, new); // only items Nookery hid are carried
            let journal = self.journal.clone();
            if is_temporary(new) && !ours {
                // An app saving "safely": the original is renamed to a backup and a new file
                // will take its name. Keep the place for the new file, and leave the backup
                // hidden for a moment (it's usually deleted straight away).
                let index = index_in(&self.layout, nook, old).unwrap_or(0);
                self.pending.hold(old, nook, index, now);
                self.settling.insert(new.into(), now);
                self.emit(EngineEvent::WorkQueued);
                self.try_save_journal(&journal);
                self.change(|l| l.remove_items(&[old.to_owned()]), false);
            } else {
                self.try_save_journal(&journal);
                self.change(|l| l.rename_item(old, new), false);
            }
            return;
        }

        if let Some((nook, index)) = self.pending.take(new, now)
            && self.layout.find(&nook).is_some()
        {
            // The newly saved file takes the original's place.
            self.change(
                |l| l.add_items(&nook, &[new.to_owned()], Some(index)),
                false,
            );
            return;
        }

        if self.in_journal(old) {
            self.journal = self.journal.moved(old, new);
            let journal = self.journal.clone();
            self.try_save_journal(&journal);
            if self.settling.shift_remove(&PathKey::from(old)).is_some() {
                self.settling.insert(new.into(), now);
            }
            return;
        }

        // A new item being named, or a download finishing.
        self.sort_queue.renamed(old, new, now);
        if !is_temporary(new) {
            self.queue_for_sorting(new);
        }
    }

    // ---- drags out ----------------------------------------------------------------------

    /// Before items are dragged out they're shown again, so wherever they land (a folder, an
    /// app) they arrive visible, and they stay shown until the drag ends. Shared items stay
    /// hidden (that needs admin) and can only move between nooks. True when the drag may
    /// carry real files to other apps.
    pub fn prepare_drag_out(&mut self, paths: &[String]) -> bool {
        if paths.iter().any(|p| self.folders.is_shared(p)) {
            return false;
        }
        self.dragging
            .extend(paths.iter().map(|p| PathKey::from(p.as_str())));
        let ours: Vec<String> = paths
            .iter()
            .filter(|p| self.in_journal(p) && hider::is_hidden(p))
            .cloned()
            .collect();
        hider::set_hidden(&ours, false);
        true
    }

    /// After a drag: dropped on the bare desktop, the items go back on the desktop. Handed
    /// to another app (`handed_off`), they stay shown until each leaves the desktop or nothing
    /// has happened to it for [`HANDOFF_SETTLE`] (the app may still be copying or moving them
    /// after the drag ends, and a copy must arrive visible). Otherwise anything still in a
    /// nook is hidden again at once.
    pub fn finish_drag_out(
        &mut self,
        paths: &[String],
        dropped_on_desktop: bool,
        handed_off: bool,
    ) {
        self.dragging.clear();
        if dropped_on_desktop && !paths.iter().any(|p| self.folders.is_shared(p)) {
            self.change(|l| l.remove_items(paths), false);
            return;
        }
        if handed_off {
            let now = self.now();
            for p in paths.iter().filter(|p| !self.folders.is_shared(p)) {
                self.leaving.insert(PathKey::from(p.as_str()));
                self.handed_off.insert(PathKey::from(p.as_str()), now);
            }
            if !self.handed_off.is_empty() {
                self.emit(EngineEvent::WorkQueued);
            }
        }
        self.refresh(false);
    }

    // ---- inside -------------------------------------------------------------------------

    fn now(&self) -> Instant {
        (self.deps.clock)()
    }

    fn emit(&mut self, event: EngineEvent) {
        (self.deps.on_event)(event);
    }

    fn log(&self, message: &str, code: Option<u32>) {
        (self.deps.log)(message, code);
    }

    fn in_journal(&self, path: &str) -> bool {
        self.journal.entries.contains_key(&PathKey::from(path))
    }

    fn journal_nook(&self, path: &str) -> Option<String> {
        self.journal.entries.get(&PathKey::from(path)).cloned()
    }

    /// Saves and applies a new layout, whether or not it differs.
    fn set_layout(&mut self, layout: Layout, ask_for_admin: bool) {
        self.layout = layout;
        self.save_layout();
        self.sync_claims(ask_for_admin);
        self.emit(EngineEvent::Changed);
    }

    /// A failed save is logged and the engine carries on: the journal is the safety net.
    fn save_layout(&mut self) {
        if let Err(e) = (self.deps.save_layout)(&self.layout) {
            self.log("Couldn't save the layout.", os_code(&e));
        }
    }

    fn try_save_journal(&mut self, journal: &HiddenJournal) -> bool {
        match (self.deps.save_journal)(journal) {
            Ok(()) => true,
            Err(e) => {
                self.log(
                    "Couldn't save the list of hidden items, so nothing more is hidden until it can be.",
                    os_code(&e),
                );
                false
            }
        }
    }

    /// Hides what's in nooks and shows what's been released, keeping the journal (with each
    /// file's identity) in step.
    fn sync_claims(&mut self, ask_for_admin: bool) {
        let desired = self.layout.claimed();
        let now = self.now();
        let diff = claims::diff(&desired, &self.journal, &hider::exists, &hider::is_hidden);
        let mut to_hide: Vec<String> = diff
            .to_hide
            .iter()
            .filter(|p| {
                let key = PathKey::from(p.as_str());
                !self.dragging.contains(&key) && !self.leaving.contains(&key)
            })
            .cloned()
            .collect();

        // Written ahead: an item is in the journal before it's hidden, so a crash at any
        // moment (even while the admin prompt is up) can't leave it hidden with no record. If
        // the journal can't be saved, nothing more is hidden.
        if !to_hide.is_empty() || !diff.adopt.is_empty() {
            if !diff.adopt.is_empty() {
                self.log(
                    &format!(
                        "Recorded {} hidden item(s) in nooks that weren't in the journal.",
                        diff.adopt.len()
                    ),
                    None,
                );
            }
            let recorded: Vec<String> = to_hide.iter().chain(&diff.adopt).cloned().collect();
            let ahead = self.journal.apply(&desired, &recorded, &[], &identity::of);
            if self.try_save_journal(&ahead) {
                self.journal = ahead;
            } else {
                to_hide.clear();
            }
        }

        let hid = hider::set_hidden(&to_hide, true);
        let unhide: Vec<String> = diff
            .to_unhide
            .iter()
            .filter(|p| {
                !self
                    .settling
                    .get(&PathKey::from(p.as_str()))
                    .is_some_and(|at| now.saturating_duration_since(*at) < SETTLE_TIME)
            })
            .cloned()
            .collect();
        let shown = hider::set_hidden(&unhide, false);
        for (_, code) in hid.failed.iter().chain(&shown.failed) {
            self.log("Couldn't change an item's Hidden flag.", Some(*code));
        }

        // The admin helper only changes items directly on a desktop, so anything else (say, a
        // shared shortcut that went to the Recycle Bin while hidden) would only raise a
        // pointless prompt. Those are reported as stuck instead.
        let on_desktop = |paths: &[String]| -> Vec<String> {
            if ask_for_admin {
                paths
                    .iter()
                    .filter(|p| self.folders.is_on_desktop(p))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            }
        };
        let hide_as_admin = on_desktop(&hid.need_admin);
        let show_as_admin = on_desktop(&shown.need_admin);
        if !hide_as_admin.is_empty() || !show_as_admin.is_empty() {
            (self.deps.run_admin)(&hide_as_admin, &show_as_admin); // one run, one prompt
        }

        // Record what really happened (the helper may manage some items and not others):
        // items written ahead that didn't get hidden come out of the journal again, and so do
        // items that are showing now.
        let leaving: Vec<String> = to_hide
            .iter()
            .filter(|p| !hider::is_hidden(p))
            .chain(&shown.done)
            .chain(&diff.forget)
            .chain(show_as_admin.iter().filter(|p| !hider::is_hidden(p)))
            .cloned()
            .collect();
        if !leaving.is_empty() {
            self.journal = self.journal.apply(&desired, &[], &leaving, &identity::of);
            // If this fails, the journal still lists items that are showing anyway: harmless.
            let journal = self.journal.clone();
            self.try_save_journal(&journal);
        }
        self.still_showing = desired
            .keys()
            .filter(|p| hider::exists(p.as_str()) && !hider::is_hidden(p.as_str()))
            .cloned()
            .collect();
    }

    fn missing_items(&self) -> Vec<String> {
        let mut all = PathSet::new();
        all.extend(self.journal.entries.keys().cloned());
        all.extend(self.layout.claimed().into_keys());
        all.iter()
            .map(PathKey::as_str)
            .filter(|p| !hider::exists(p))
            .map(str::to_owned)
            .collect()
    }

    fn refresh_folders(&mut self) {
        let current = (self.deps.folders)();
        if current.same_as(&self.folders) {
            return;
        }
        self.log("The Desktop folder moved.", None);
        self.folders = current;
        self.emit(EngineEvent::FoldersChanged);
    }

    /// Items Nookery hid that are no longer at their path: each is found by its identity.
    /// Still on a desktop: it keeps its place in its nook under its new name. Anywhere else
    /// (another folder, the Recycle Bin): it's shown again there. Gone for good: forgotten.
    fn follow_missing(&mut self, paths: &[String], apply: bool) {
        self.refresh_folders();
        let now = self.now();
        let mut layout = self.layout.clone();
        let mut journal = self.journal.clone();
        for path in paths {
            if hider::exists(path) {
                continue; // it came back
            }
            let claimed = layout
                .claimed()
                .get(&PathKey::from(path.as_str()))
                .map(|nook| (nook.clone(), index_in(&layout, nook, path)));
            let held = self.pending.take(path, now);
            let home: Option<(String, Option<usize>)> = held
                .map(|(nook, index)| (nook, Some(index)))
                .or(claimed)
                .or_else(|| {
                    journal
                        .entries
                        .get(&PathKey::from(path.as_str()))
                        .map(|nook| (nook.clone(), None))
                });

            let lookup = match journal.id_of(path) {
                Some(id) => identity::locate(id, &[&self.folders.user, &self.folders.shared, path]),
                None => Lookup::Gone,
            };
            let unknown = lookup == Lookup::Unknown;
            let found = match lookup {
                Lookup::Found(found) => Some(found),
                _ => self.same_name_on_moved_desktop(path),
            };
            layout = layout.remove_items(std::slice::from_ref(path));

            match found {
                None if unknown => {
                    // Its drive can't be searched from here (a network desktop, an unplugged
                    // drive). Keep the record: if the item comes back at this path it returns
                    // to its nook, and Release everything can still show it.
                    self.log(
                        "Couldn't look for a missing item (its drive can't be searched from here); keeping its record.",
                        None,
                    );
                }
                None => {
                    journal = journal.without(path);
                    self.log("An item Nookery hid has gone.", None);
                }
                Some(found) if self.folders.is_on_desktop(&found) => {
                    journal = journal.moved(path, &found);
                    if let Some((nook, index)) = home
                        && layout.find(&nook).is_some()
                    {
                        layout = layout.add_items(&nook, &[found], index);
                    }
                    self.log(
                        "An item was renamed or moved on the desktop; it keeps its place.",
                        None,
                    );
                }
                Some(found) => {
                    let shown = hider::set_hidden(std::slice::from_ref(&found), false);
                    if shown.done.is_empty() {
                        journal = journal.moved(path, &found);
                        self.log(
                            "An item moved off the desktop; couldn't show it there.",
                            None,
                        );
                    } else {
                        journal = journal.without(path);
                        self.log("An item moved off the desktop; shown again there.", None);
                    }
                }
            }
        }

        self.journal = journal.clone();
        self.try_save_journal(&journal);
        if apply {
            self.set_layout(layout, false);
        } else {
            self.layout = layout;
        }
    }

    /// When the Desktop folder moved to another drive, its items were copied (new
    /// identities): they're matched by name. Only for items that were in a former Desktop
    /// folder (a folder of the same name), never ones recorded elsewhere, like the Recycle
    /// Bin, which could otherwise claim an unrelated hidden file that shares a name.
    fn same_name_on_moved_desktop(&self, path: &str) -> Option<String> {
        let parent = Path::new(path).parent()?.to_str()?;
        let parent = trim_ending_separator(parent);
        if self
            .folders
            .all()
            .iter()
            .any(|f| same(trim_ending_separator(f), parent))
        {
            return None;
        }
        let user = trim_ending_separator(&self.folders.user);
        let parent_name = Path::new(parent).file_name()?.to_str()?;
        let user_name = Path::new(user).file_name()?.to_str()?;
        if !same(parent_name, user_name) {
            return None;
        }
        let name = Path::new(path).file_name()?;
        let candidate = Path::new(&self.folders.user).join(name);
        let candidate = candidate.to_str()?.to_owned();
        (hider::exists(&candidate) && hider::is_hidden(&candidate)).then_some(candidate)
    }

    fn queue_for_sorting(&mut self, path: &str) {
        if !(self.deps.keep_tidy)()
            || !self.folders.is_on_desktop(path)
            || self.folders.is_shared(path)
            || is_temporary(path)
        {
            return;
        }
        let now = self.now();
        self.sort_queue.add(path, now);
        self.emit(EngineEvent::WorkQueued);
    }

    /// "Keep tidy": a new item on the user's desktop goes into the nook that collects its
    /// kind.
    fn auto_sort(&mut self, path: &str) {
        if !(self.deps.keep_tidy)()
            || !self.folders.is_on_desktop(path)
            || self.folders.is_shared(path)
        {
            return;
        }
        if is_temporary(path) || self.layout.claimed().contains_key(&PathKey::from(path)) {
            return;
        }
        if !hider::exists(path) || hider::is_hidden(path) {
            return;
        }
        let category = category_of(path, Path::new(path).is_dir());
        let Some(nook) = self
            .layout
            .nooks
            .iter()
            .find(|n| n.kind == NookKind::Group && n.collects == Some(category))
            .map(|n| n.id.clone())
        else {
            return;
        };
        self.log("Keep tidy sorted a new item into its nook.", None);
        self.change(|l| l.add_items(&nook, &[path.to_owned()], None), false);
    }
}

/// The layout with only these items left, each in its own nook; folder views and nooks left
/// empty go.
fn only_holding(layout: &Layout, keep: &[String]) -> Layout {
    let keep: PathSet = keep.iter().map(|p| PathKey::from(p.as_str())).collect();
    let mut next = layout.clone();
    next.nooks = layout
        .nooks
        .iter()
        .filter(|n| n.kind == NookKind::Group)
        .map(|n| {
            let mut n = n.clone();
            n.items
                .retain(|i| keep.contains(&PathKey::from(i.as_str())));
            n
        })
        .filter(|n| !n.items.is_empty())
        .collect();
    next
}

fn index_in(layout: &Layout, nook_id: &str, path: &str) -> Option<usize> {
    layout
        .find(nook_id)?
        .items
        .iter()
        .position(|p| same(p, path))
}

/// Removes and returns the paths that have waited at least `wait`.
fn take_due(waiting: &mut PathMap<Instant>, now: Instant, wait: Duration) -> Vec<String> {
    let mut due = Vec::new();
    waiting.retain(|path, at| {
        let ready = now.saturating_duration_since(*at) >= wait;
        if ready {
            due.push(path.as_str().to_owned());
        }
        !ready
    });
    due
}

fn os_code(e: &io::Error) -> Option<u32> {
    e.raw_os_error().map(|c| c as u32)
}
