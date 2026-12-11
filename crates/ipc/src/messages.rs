//! The messages each process sends, and the types they carry.
//!
//! Fields are PascalCase, as in Nookery's data files; each message names itself in a `type`
//! field. A message type this build doesn't know reads as `Unknown`, which the receiver
//! skips. Anything else that doesn't parse closes the connection.
//!
//! [`Command`], [`Outcome`], [`Status`] and [`TidyPlan`] are the main process's command API
//! (the shell features plan's `apps/nookery/src/commands.rs`), which the UI calls over the pipe.

use nookery_core::model::{Category, IconSize, NookKind, NookTint, Settings, SortOrder};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------------------------
// TODO(core-appearance): `Look` and `Gradient` belong to `nookery_core::model` (the UI process
// plan's Task 1). Until that lands, these mirror its interface, variant for variant, so the
// protocol can be built and tested now. When it lands, delete both enums and write
//     pub use nookery_core::model::{Gradient, Look};
// in their place. Both serialize as their variant's name, so the wire format doesn't change.
// ---------------------------------------------------------------------------------------------

/// A nook's whole look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Look {
    #[default]
    Fluent,
    Glass,
    Neon,
    Minimal,
}

/// A gradient colour theme, used in place of a solid tint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gradient {
    Aurora,
    Cyber,
    Ember,
    DeepSpace,
    Matrix,
}

// ---------------------------------------------------------------------------------------------

/// What the UI process sends the main process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "PascalCase")]
pub enum ToMain {
    /// The UI's first message: the protocol it speaks.
    Hello { protocol: u32 },
    /// Runs `command`. The main process answers with [`ToUi::Outcome`] and the same `seq`.
    Command { seq: u32, command: Command },
    /// The UI's own failures, for the main process's log. Fixed text and a code, never a
    /// path, name or title (the UI writes no files).
    Log { message: String, code: Option<u32> },
    /// A message type this build doesn't know: skipped.
    #[serde(other)]
    Unknown,
}

/// What the main process sends the UI process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "PascalCase")]
pub enum ToUi {
    /// The main process's first message: the protocol it speaks, and Nookery's version.
    Hello { protocol: u32, version: String },
    /// What the windows show. Sent after `Hello`, and again after each change.
    Status(Status),
    /// Opens a window, or brings it to the front if it is open.
    Open { window: WindowRequest },
    /// What the [`ToMain::Command`] with this `seq` came to.
    Outcome { seq: u32, outcome: Outcome },
    /// The main process is exiting: close every window.
    Close,
    /// A message type this build doesn't know: skipped.
    #[serde(other)]
    Unknown,
}

/// A window the UI process shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all_fields = "PascalCase")]
pub enum WindowRequest {
    /// Settings, open at a nook's own page when `nook` names one (by id).
    Settings {
        nook: Option<String>,
    },
    Welcome,
    Tidy,
}

/// What a person can ask the app for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all_fields = "PascalCase")]
pub enum Command {
    /// A new empty nook, with its title's editor open.
    NewNook,
    /// Windows' folder picker (in the shell helper), then a folder view of the folder picked.
    NewFolderView,
    RenameNook {
        id: String,
        title: String,
    },
    /// Asks inside the nook first ("Delete this nook?").
    DeleteNook {
        id: String,
    },
    /// Deletes at once: Settings asked already.
    DeleteNookNow {
        id: String,
    },
    /// Opens "Tidy my desktop" (its preview, then the tidy and an undo).
    OpenTidy,
    /// Tidies at once, with no preview: what the preview's "Tidy my desktop" button does.
    Tidy,
    /// Undoes the last Tidy, while its layout is still kept (until the next Tidy or exit).
    UndoTidy,
    /// Shows everything and empties the layout; Nookery keeps running.
    ReleaseEverything,
    /// Saves the settings and applies them at once.
    SetSettings(Settings),
    /// "Hide nooks" or "Show nooks".
    ToggleHidden,
    Exit,
    /// Changes one thing about one nook.
    SetNook {
        id: String,
        change: NookChange,
    },
    /// Gives every nook this look, and makes it the look new nooks take.
    ApplyLookToAll(Look),
    /// Opens Nookery's data folder in Explorer (the main process knows where it is).
    OpenDataFolder,
    /// Opens Nookery's log folder in Explorer.
    OpenLogFolder,
    /// Welcome closed: it won't open by itself again.
    Welcomed,
    /// Refused until the ship plan handles it; its switch is hidden until then.
    SetStartWithWindows(bool),
    /// Refused until the ship plan handles it: imports 0.1.4's nooks.
    BringNooksOver,
    /// Refused until the ship plan handles it: shows what 0.1.4 left hidden.
    ShowLeftovers,
}

/// One change to one nook, from its Settings page. The main process checks every value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NookChange {
    Title(String),
    Look(Look),
    Colour(NookColour),
    /// Percent, `0..=90` in steps of 5; the main process clamps anything else.
    Transparency(u8),
    IconSize(IconSize),
    Sort(SortOrder),
    Collects(Option<Category>),
    RolledUp(bool),
}

/// A nook's colour: one of 0.1.4's solid tints, or a gradient theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NookColour {
    Solid(NookTint),
    Gradient(Gradient),
}

/// What a [`Command`] came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Done,
    /// Something of its own is showing (the folder picker, the Tidy window, the "Delete this
    /// nook?" notice): its answer comes later.
    Started,
    /// Tidy found nothing loose.
    NothingToDo,
    /// UndoTidy with no Tidy to undo: none yet, or something changed since.
    NoUndo,
    /// Shared shortcuts stayed in their nook: Windows didn't give its OK to show them.
    SharedStayPut,
    /// Every nook went, but some hidden item couldn't be reached to show it yet.
    NotAllBack,
    /// Not done, and why: fixed text from the main process, never a path.
    Refused(String),
}

/// One nook, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct NookSummary {
    pub id: String,
    pub title: String,
    pub kind: NookKind,
    /// The items it shows: a group's own, or what a folder view's folder holds.
    pub items: usize,
    /// A folder view's folder, for its page. Shown, never logged, and never sent back.
    pub folder: Option<String>,
    pub collects: Option<Category>,
    pub rolled_up: bool,
    pub look: Look,
    pub colour: NookColour,
    /// Percent, `0..=90`.
    pub transparency: u8,
    pub icon_size: IconSize,
    pub sort: SortOrder,
}

/// What the windows show (0.1.4's `NookManager` properties that Settings read).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Status {
    pub nooks: Vec<NookSummary>,
    /// Items in group nooks.
    pub claimed: usize,
    /// Desktop items in no nook.
    pub loose: usize,
    /// Of those, the ones shared with everyone on the PC.
    pub shared_loose: usize,
    /// Items Nookery hid that are in no nook and couldn't be shown again.
    pub stuck: usize,
    pub settings: Settings,
    /// Explorer shows hidden files, so a nook's items still show on the desktop, faded.
    pub shows_hidden_files: bool,
    pub nooks_hidden: bool,
    /// The last Tidy can still be undone (nothing changed since).
    pub can_undo: bool,
    /// What "Tidy my desktop" would do now, for its preview.
    pub tidy: TidyPlan,
    /// Nookery's version, for Settings' About card.
    pub version: String,
    /// `None` until the ship plan: the switch is hidden.
    pub start_with_windows: Option<bool>,
    /// `Some` only in guard mode (Clearpane Nooks 0.1.4 is installed).
    pub old_nooks: Option<OldNooks>,
}

/// Clearpane Nooks 0.1.4, as Welcome's import offer sees it in guard mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct OldNooks {
    /// Its layout can be brought over.
    pub import_available: bool,
    /// A copy of its layout has been taken already.
    pub copy_taken: bool,
    /// Items it left hidden on the desktop.
    pub leftovers: usize,
}

/// What "Tidy my desktop" would do: the nooks it fills, by category, with how many items
/// each, in category order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TidyPlan {
    pub rows: Vec<(Category, usize)>,
    pub loose: usize,
    /// Loose items shared with everyone on the PC: tidying them needs Windows' OK once.
    pub shared: usize,
}
