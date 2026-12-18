//! The messages each process sends, and the types they carry.
//!
//! Fields are PascalCase, as in Nookery's data files; each message names itself in a `type`
//! field.
//!
//! **Reading leniently.** Both processes ship together and the handshake refuses another
//! protocol, so these rules are a second line, not the contract:
//! - A message type this build doesn't know reads as `Unknown`, which the receiver skips.
//! - So does an unknown [`Command`], [`NookChange`], [`SettingChange`], [`WindowRequest`] or
//!   [`Outcome`] (a unit one; one carrying a value fails the frame).
//! - An unknown look reads as Fluent, and an unknown colour as no colour.
//! - [`Status`], [`NookSummary`], [`TidyPlan`] and [`OldNooks`] fill a missing field with its
//!   default and ignore a field they don't know.
//!
//! Anything else that doesn't parse closes the connection.
//!
//! **Logging.** Titles, folders and other names must never reach a log. Log a message by its
//! `kind()` only. `Debug` on these types prints no title or path (it says `<n chars>`
//! instead), so a stray `{:?}` is safe too, but it is not a log format.

use nookery_core::model::{Category, IconSize, NookKind, NookTint, Settings, SortOrder};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

pub use nookery_core::model::{Gradient, Look};

/// A string in `Debug` output: its length, never its text.
struct Redacted<'a>(&'a str);

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

/// A look this build knows, or Fluent.
fn lenient_look<'de, D: Deserializer<'de>>(d: D) -> Result<Look, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// What the UI process sends the main process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "PascalCase")]
pub enum ToMain {
    /// The UI's first message: the protocol it speaks. Never changes shape, whatever the
    /// protocol, so any two builds can tell they differ.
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

impl ToMain {
    /// The message's type, for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            ToMain::Hello { .. } => "Hello",
            ToMain::Command { .. } => "Command",
            ToMain::Log { .. } => "Log",
            ToMain::Unknown => "Unknown",
        }
    }
}

/// What the main process sends the UI process.
// `Status` is the large one; a message is built, sent and dropped, never kept in bulk.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "PascalCase")]
pub enum ToUi {
    /// The main process's first message: the protocol it speaks, and Nookery's version.
    /// Never changes shape, whatever the protocol, so any two builds can tell they differ.
    Hello { protocol: u32, version: String },
    /// What the windows show. Sent after `Hello`, and again after each change.
    Status(Status),
    /// Opens a window, or brings it to the front if it is open.
    Open { window: WindowRequest },
    /// What the [`ToMain::Command`] with this `seq` came to.
    Outcome { seq: u32, outcome: Outcome },
    /// The main process is exiting: close every window. Never changes shape either.
    Close,
    /// A message type this build doesn't know: skipped.
    #[serde(other)]
    Unknown,
}

impl ToUi {
    /// The message's type, for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            ToUi::Hello { .. } => "Hello",
            ToUi::Status(_) => "Status",
            ToUi::Open { .. } => "Open",
            ToUi::Outcome { .. } => "Outcome",
            ToUi::Close => "Close",
            ToUi::Unknown => "Unknown",
        }
    }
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
    /// "Find in nooks" (the hotkey), with every nook's items at the time.
    Find {
        items: Vec<FindItem>,
    },
    /// A window this build doesn't know: nothing opens.
    #[serde(other)]
    Unknown,
}

/// One item "Find in nooks" can find: its name as the nook shows it, and the nook's title.
/// The main process keeps the paths; [`Command::OpenFound`] names an item by its place in
/// the list.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct FindItem {
    pub name: String,
    pub nook: String,
}

impl fmt::Debug for FindItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FindItem")
            .field("name", &Redacted(&self.name))
            .field("nook", &Redacted(&self.nook))
            .finish()
    }
}

/// What a person can ask the app for.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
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
    /// Opens a folder view's folder in Explorer. The main process finds the folder from the
    /// id: the UI never sends a path.
    OpenNookFolder {
        id: String,
    },
    /// Opens "Tidy my desktop" (its preview, then the tidy and an undo).
    OpenTidy,
    /// Tidies at once: what the preview's "Tidy my desktop" button does. `plan` is the
    /// [`TidyPlan::id`] of the plan the preview showed, echoed as the main process sent it:
    /// the main process refuses if the desktop's plan differs now, so nothing is tidied
    /// differently from what was shown.
    Tidy {
        plan: u64,
    },
    /// Undoes the last Tidy, while its layout is still kept (until the next Tidy or exit).
    UndoTidy,
    /// Shows everything and empties the layout; Nookery keeps running.
    ReleaseEverything,
    /// Saves one setting and applies it at once.
    SetSetting(SettingChange),
    /// "Hide nooks" or "Show nooks".
    ToggleHidden,
    Exit,
    /// Changes one thing about one nook.
    SetNook {
        id: String,
        change: NookChange,
    },
    /// Gives every nook this look, and makes it the look new nooks take.
    ApplyLookToAll(#[serde(deserialize_with = "lenient_look")] Look),
    /// Opens Nookery's data folder in Explorer (the main process knows where it is).
    OpenDataFolder,
    /// Opens Nookery's log folder in Explorer.
    OpenLogFolder,
    /// Welcome closed: it won't open by itself again.
    Welcomed,
    /// Settings' Start with Windows switch. Refused in guard mode.
    SetStartWithWindows(bool),
    /// About's "Check now": checks the update feed at once. Refused while updates are off.
    CheckForUpdatesNow,
    /// "Restart now" (About) or "Restart to update" (the tray): the waiting update is installed
    /// and Nookery starts again. Waits through drags, menus, notices and the folder picker.
    RestartToUpdate,
    /// Opens the item at `index` in the list the last "Find in nooks" was sent.
    OpenFound {
        index: u32,
    },
    /// Not offered: 0.1.4's layout isn't imported (decided 2026-12-11). Refused.
    BringNooksOver,
    /// Not offered: 0.1.4's layout isn't imported (decided 2026-12-11). Refused.
    ShowLeftovers,
    /// A command this build doesn't know: refused.
    #[serde(other)]
    Unknown,
}

impl Command {
    /// The command's name, for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Command::NewNook => "NewNook",
            Command::NewFolderView => "NewFolderView",
            Command::RenameNook { .. } => "RenameNook",
            Command::DeleteNook { .. } => "DeleteNook",
            Command::DeleteNookNow { .. } => "DeleteNookNow",
            Command::OpenNookFolder { .. } => "OpenNookFolder",
            Command::OpenTidy => "OpenTidy",
            Command::Tidy { .. } => "Tidy",
            Command::UndoTidy => "UndoTidy",
            Command::ReleaseEverything => "ReleaseEverything",
            Command::SetSetting(_) => "SetSetting",
            Command::ToggleHidden => "ToggleHidden",
            Command::Exit => "Exit",
            Command::SetNook { .. } => "SetNook",
            Command::ApplyLookToAll(_) => "ApplyLookToAll",
            Command::OpenDataFolder => "OpenDataFolder",
            Command::OpenLogFolder => "OpenLogFolder",
            Command::Welcomed => "Welcomed",
            Command::SetStartWithWindows(_) => "SetStartWithWindows",
            Command::CheckForUpdatesNow => "CheckForUpdatesNow",
            Command::RestartToUpdate => "RestartToUpdate",
            Command::OpenFound { .. } => "OpenFound",
            Command::BringNooksOver => "BringNooksOver",
            Command::ShowLeftovers => "ShowLeftovers",
            Command::Unknown => "Unknown",
        }
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::RenameNook { id, title } => f
                .debug_struct("RenameNook")
                .field("id", id)
                .field("title", &Redacted(title))
                .finish(),
            Command::DeleteNook { id } => f.debug_struct("DeleteNook").field("id", id).finish(),
            Command::DeleteNookNow { id } => {
                f.debug_struct("DeleteNookNow").field("id", id).finish()
            }
            Command::OpenNookFolder { id } => {
                f.debug_struct("OpenNookFolder").field("id", id).finish()
            }
            Command::SetSetting(change) => f.debug_tuple("SetSetting").field(change).finish(),
            Command::SetNook { id, change } => f
                .debug_struct("SetNook")
                .field("id", id)
                .field("change", change)
                .finish(),
            Command::ApplyLookToAll(look) => f.debug_tuple("ApplyLookToAll").field(look).finish(),
            Command::SetStartWithWindows(on) => {
                f.debug_tuple("SetStartWithWindows").field(on).finish()
            }
            other => f.write_str(other.kind()),
        }
    }
}

/// One setting, from Settings. The main process's own fields (`HasWelcomed`,
/// `AutoStartDecided`) are not here: only the main process sets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingChange {
    /// Double-click empty desktop to hide or show nooks and icons.
    QuickHide(bool),
    /// Sort new desktop files into nooks that collect their category.
    KeepTidy(bool),
    CheckForUpdates(bool),
    /// The look new nooks (Tidy's included) take.
    DefaultLook(#[serde(deserialize_with = "lenient_look")] Look),
    /// A setting this build doesn't know: refused.
    #[serde(other)]
    Unknown,
}

/// One change to one nook, from its Settings page. The main process checks every value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum NookChange {
    Title(String),
    Look(#[serde(deserialize_with = "lenient_look")] Look),
    Colour(NookColour),
    /// Percent, `0..=90` in steps of 5; the main process clamps anything else.
    Transparency(u8),
    IconSize(IconSize),
    Sort(SortOrder),
    Collects(Option<Category>),
    /// Auto-sort rules; the main process normalises them.
    SortRules(Vec<String>),
    RolledUp(bool),
    /// A change this build doesn't know: refused.
    #[serde(other)]
    Unknown,
}

impl fmt::Debug for NookChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NookChange::Title(title) => f.debug_tuple("Title").field(&Redacted(title)).finish(),
            NookChange::Look(v) => f.debug_tuple("Look").field(v).finish(),
            NookChange::Colour(v) => f.debug_tuple("Colour").field(v).finish(),
            NookChange::Transparency(v) => f.debug_tuple("Transparency").field(v).finish(),
            NookChange::IconSize(v) => f.debug_tuple("IconSize").field(v).finish(),
            NookChange::Sort(v) => f.debug_tuple("Sort").field(v).finish(),
            NookChange::Collects(v) => f.debug_tuple("Collects").field(v).finish(),
            NookChange::SortRules(v) => f.debug_tuple("SortRules").field(&v.len()).finish(),
            NookChange::RolledUp(v) => f.debug_tuple("RolledUp").field(v).finish(),
            NookChange::Unknown => f.write_str("Unknown"),
        }
    }
}

/// A nook's colour: one of 0.1.4's solid tints, or a gradient theme. A colour or gradient
/// this build doesn't know reads as no colour (`Solid(None)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NookColour {
    Solid(NookTint),
    Gradient(Gradient),
}

impl Default for NookColour {
    fn default() -> Self {
        NookColour::Solid(NookTint::None)
    }
}

impl<'de> Deserialize<'de> for NookColour {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        enum Known {
            Solid(NookTint),
            Gradient(Gradient),
        }
        let value = serde_json::Value::deserialize(d)?;
        Ok(match serde_json::from_value(value) {
            Ok(Known::Solid(tint)) => NookColour::Solid(tint),
            Ok(Known::Gradient(gradient)) => NookColour::Gradient(gradient),
            Err(_) => NookColour::default(),
        })
    }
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
    /// An outcome this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// One nook, as Settings lists it.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NookSummary {
    pub id: String,
    pub title: String,
    pub kind: NookKind,
    /// The items it shows: a group's own, or what a folder view's folder holds.
    pub items: usize,
    /// A folder view's folder, for its page. Shown, never logged, and never sent back.
    pub folder: Option<String>,
    pub collects: Option<Category>,
    /// Auto-sort rules. Shown, never logged.
    pub sort_rules: Vec<String>,
    pub rolled_up: bool,
    #[serde(deserialize_with = "lenient_look")]
    pub look: Look,
    pub colour: NookColour,
    /// Percent, `0..=90`.
    pub transparency: u8,
    pub icon_size: IconSize,
    pub sort: SortOrder,
}

impl fmt::Debug for NookSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NookSummary")
            .field("id", &self.id)
            .field("title", &Redacted(&self.title))
            .field("kind", &self.kind)
            .field("items", &self.items)
            .field("folder", &self.folder.as_deref().map(Redacted))
            .field("collects", &self.collects)
            .field("sort_rules", &self.sort_rules.len())
            .field("rolled_up", &self.rolled_up)
            .field("look", &self.look)
            .field("colour", &self.colour)
            .field("transparency", &self.transparency)
            .field("icon_size", &self.icon_size)
            .field("sort", &self.sort)
            .finish()
    }
}

/// What the windows show (0.1.4's `NookManager` properties that Settings read).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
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
    /// Whether Nookery starts with Windows (on in the registry, and not switched off in Task
    /// Manager). `None` in guard mode: the switch is hidden.
    pub start_with_windows: Option<bool>,
    /// `Some` only in guard mode (Clearpane Nooks 0.1.4 is installed).
    pub old_nooks: Option<OldNooks>,
    /// Updates, for About. `None` when this build has no update feed (or in guard mode): About
    /// says updates are off. Boxed: it is rarely there, and keeps [`ToUi`]'s variants close in
    /// size.
    pub update: Option<Box<UpdateStatus>>,
}

/// Where updates stand, for About.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct UpdateStatus {
    /// When the feed was last read, in seconds since 1970 (UTC). None before the first check.
    pub checked_at: Option<u64>,
    pub state: UpdateState,
}

/// What the last update check came to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all_fields = "PascalCase")]
pub enum UpdateState {
    /// Up to date (or not checked yet).
    #[default]
    Idle,
    Checking,
    /// A checked setup file is waiting in the install folder: it installs at the next
    /// restart. `notes`: up to three lines from the feed.
    Ready {
        version: String,
        notes: Vec<String>,
    },
    /// The check or the download failed, with this code.
    Failed {
        code: u32,
    },
    /// Installing the waiting update failed, with this code; the old version still runs.
    ApplyFailed {
        code: u32,
    },
    /// This copy isn't the installed one, so it doesn't update itself.
    NotInstalled,
    /// A state this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// The update fetch process's one line of answer (`nookery-ui.exe --update-fetch`):
/// `{"UpToDate":true}`, `{"Ready":"1.1.0","Notes":[…],"Sha256":"…","Size":n}` or
/// `{"Failed":12007}`. `Ready`'s SHA-256 (64 hex digits) and size are the feed's, which the
/// waiting file was checked against: the main process checks it again before running it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchReply {
    UpToDate,
    Ready {
        version: String,
        notes: Vec<String>,
        sha256: String,
        size: u64,
    },
    Failed(u32),
}

impl FetchReply {
    /// The line, without its newline.
    pub fn to_line(&self) -> String {
        let value = match self {
            FetchReply::UpToDate => serde_json::json!({ "UpToDate": true }),
            FetchReply::Ready {
                version,
                notes,
                sha256,
                size,
            } => {
                serde_json::json!({ "Ready": version, "Notes": notes, "Sha256": sha256, "Size": size })
            }
            FetchReply::Failed(code) => serde_json::json!({ "Failed": code }),
        };
        value.to_string()
    }

    /// Reads a line; None for anything else.
    pub fn parse(line: &str) -> Option<FetchReply> {
        let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        if value["UpToDate"] == true {
            return Some(FetchReply::UpToDate);
        }
        if let Some(version) = value["Ready"].as_str() {
            let notes = value["Notes"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|n| n.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            // Without its hash and size, a ready file can't be checked again: not an answer.
            return Some(FetchReply::Ready {
                version: version.to_owned(),
                notes,
                sha256: value["Sha256"].as_str()?.to_owned(),
                size: value["Size"].as_u64()?,
            });
        }
        let code = value["Failed"].as_u64()?;
        Some(FetchReply::Failed(u32::try_from(code).unwrap_or(u32::MAX)))
    }
}

/// Clearpane Nooks 0.1.4, as Welcome's import offer sees it in guard mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct OldNooks {
    /// Not offered: 0.1.4's layout isn't imported (decided 2026-12-11). Always false, so
    /// Welcome shows no import controls.
    pub import_available: bool,
    /// Not offered: 0.1.4's layout isn't imported (decided 2026-12-11). Always false.
    pub copy_taken: bool,
    /// Not offered: 0.1.4's layout isn't imported (decided 2026-12-11). Always 0.
    pub leftovers: usize,
}

/// What "Tidy my desktop" would do: the nooks it fills, by category, with how many items
/// each, in category order.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TidyPlan {
    /// The plan's fingerprint, the main process's own: opaque to the UI, which only echoes it
    /// in [`Command::Tidy`] (it never re-encodes the plan, so a category it doesn't know
    /// can't change it).
    pub id: u64,
    pub rows: Vec<(Category, usize)>,
    pub loose: usize,
    /// Loose items shared with everyone on the PC: tidying them needs Windows' OK once.
    pub shared: usize,
}
