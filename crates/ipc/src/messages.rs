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
    /// A window this build doesn't know: nothing opens.
    #[serde(other)]
    Unknown,
}

/// What a person can ask the app for.
///
/// Read through [`Command`]'s own `Deserialize`, which also takes an older sender's bare
/// `"Tidy"` (no plan); the derived impl is kept as `Command::deserialize` (`remote = "Self"`).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all_fields = "PascalCase")]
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
    /// Tidies at once: what the preview's "Tidy my desktop" button does. `shown` is the plan
    /// the preview showed: the main process refuses if the desktop's plan differs now, so
    /// nothing is tidied differently from what was shown. `None` (an older sender, or no
    /// preview) tidies what is loose now.
    Tidy {
        #[serde(default)]
        shown: Option<TidyPlan>,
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
    /// Refused until the ship plan handles it; its switch is hidden until then.
    SetStartWithWindows(bool),
    /// Refused until the ship plan handles it: imports 0.1.4's nooks.
    BringNooksOver,
    /// Refused until the ship plan handles it: shows what 0.1.4 left hidden.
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
            Command::BringNooksOver => "BringNooksOver",
            Command::ShowLeftovers => "ShowLeftovers",
            Command::Unknown => "Unknown",
        }
    }
}

impl Serialize for Command {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Command::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for Command {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        // A bare "Tidy" came before Tidy carried its plan.
        let value = if value == "Tidy" {
            serde_json::json!({ "Tidy": {} })
        } else {
            value
        };
        Command::deserialize(value).map_err(serde::de::Error::custom)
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
    /// `None` until the ship plan: the switch is hidden.
    pub start_with_windows: Option<bool>,
    /// `Some` only in guard mode (Clearpane Nooks 0.1.4 is installed).
    pub old_nooks: Option<OldNooks>,
}

/// Clearpane Nooks 0.1.4, as Welcome's import offer sees it in guard mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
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
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TidyPlan {
    pub rows: Vec<(Category, usize)>,
    pub loose: usize,
    /// Loose items shared with everyone on the PC: tidying them needs Windows' OK once.
    pub shared: usize,
}
