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

pub mod frame;
pub mod messages;

pub use frame::{MAX_FRAME, read_frame, write_frame};
pub use messages::{
    Command, Gradient, Look, NookChange, NookColour, NookSummary, OldNooks, Outcome, Status,
    TidyPlan, ToMain, ToUi, WindowRequest,
};

/// The protocol's version. Bumped on any change that an older peer would misread: a
/// message, variant or field renamed, removed or given a new meaning. Both processes ship in
/// one package, so they differ only when an update replaced one while the other ran.
pub const PROTOCOL: u32 = 1;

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
