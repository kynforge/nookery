//! The channel between the main process (`nookery.exe`) and the UI process
//! (`nookery-ui.exe`): the messages each sends, their framing, and the version handshake.
//!
//! The main process starts the UI itself and talks to it over two anonymous pipes on the
//! child's stdin and stdout, as it does with the shell helper. Each message is one frame (see
//! [`frame`]): its body's length as a little-endian `u32`, then one JSON object whose `type`
//! names the message. Both sides send [`ToMain::Hello`] / [`ToUi::Hello`] first, and close the
//! connection unless [`check_hello`] passes.
//!
//! The main process owns every file and every decision: no message from the UI carries a path,
//! and the main process checks every id, title and number it is sent.

pub mod connection;
pub mod frame;
pub mod messages;

pub use connection::{Connection, Message, Sender};
pub use frame::{MAX_FRAME, read_frame, write_frame};
pub use messages::{
    Command, FetchReply, FindItem, Gradient, Look, NookChange, NookColour, NookSummary, OldNooks,
    Outcome, SettingChange, Status, TidyPlan, ToMain, ToUi, UpdateState, UpdateStatus,
    WindowRequest,
};

/// The protocol's version. Both processes ship in one package, so they differ only when an
/// update replaced one while the other ran; the handshake then closes the connection.
///
/// Bump it on any change that an older peer would misread or refuse:
/// - a message, variant or field renamed, removed or given a new meaning;
/// - a new variant that carries a value (an older peer's `#[serde(other)]` catches only unit
///   ones, so the whole frame fails);
/// - a new field the reader can't do without (an older writer leaves it out, and the reader
///   fills in its default).
///
/// A new unit variant, or a new field whose default is right, needs no bump. `Hello` and
/// `Close` never change shape, so any two builds can always tell they differ.
pub const PROTOCOL: u32 = 4;

/// The peer speaks another protocol: the connection closes (and the UI is started afresh).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    pub ours: u32,
    pub theirs: u32,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the other process speaks protocol {}, this one {}",
            self.theirs, self.ours
        )
    }
}

impl std::error::Error for Mismatch {}

/// Checks the protocol in the peer's `Hello`: only an equal one passes.
pub fn check_hello(theirs: u32) -> Result<(), Mismatch> {
    if theirs == PROTOCOL {
        Ok(())
    } else {
        Err(Mismatch {
            ours: PROTOCOL,
            theirs,
        })
    }
}
