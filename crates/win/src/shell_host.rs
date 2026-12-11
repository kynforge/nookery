//! The shell helper: `nookery.exe --shell-host`, a short-lived process that makes icons, opens
//! files, shows Explorer's menus and runs its verbs, copies, moves and recycles items, and
//! shows the folder picker for the main process, as the spike
//! decided. Shell imaging loads thumbnail
//! providers and other apps' shell add-ons, and about 6 MB with them; in the helper they go
//! away when it exits, 60 s after its last request.
//!
//! - [`protocol`]: the messages and their length-prefixed framing.
//! - [`serve`] and [`load_icon`]: the helper's side ([`host_main`] is its whole run); `menu`
//!   holds its owner window, Explorer's menus and the verbs ([`run_verb`]); `file_ops` the
//!   copies, moves, Recycle Bin and folder picker.
//! - [`ShellHost`]: the main process's side, which starts helpers and never blocks the UI.
//! - [`IconCache`]: icons kept by path, size and last change, bounded by entries and bytes.
//!
//! Ported from 0.1.4's `ShellIcons.cs` and `IconCache.cs` and the spike's `helper.rs`.

mod cache;
mod client;
mod file_ops;
mod menu;
pub mod protocol;
mod server;

pub use cache::{IconCache, MAX_BYTES, MAX_ENTRIES};
pub use client::{BACKOFF, HANG, HELPER_GONE, IconReply, SHORT_LIVED, ShellHost, Ticket, VERB};
#[doc(hidden)]
pub use menu::run_verb;
pub use protocol::{
    Extra, MAX_EXTRA_ID, MenuOutcome, Reply, Request, Verb, read_reply, read_request, write_reply,
    write_request,
};
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use server::TEST_HANG_PATH;
pub use server::{IDLE, MAX_ICON_PX, serve};
#[doc(hidden)]
pub use server::{host_main, load_icon, open};
