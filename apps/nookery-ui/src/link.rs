//! The UI's end of the channel: a [`nookery_ipc::Connection`] over this process's stdin
//! (what the main process sends) and stdout (what it is sent), and what each message does.
//!
//! The connection's threads read and write; each message is handed to the Slint thread with
//! `slint::invoke_from_event_loop` and handled there by [`Session`].
//!
//! - The UI speaks first: [`ToMain::Hello`]. No window opens until the main process's
//!   [`ToUi::Hello`] matches ([`nookery_ipc::check_hello`]); on a mismatch the process shows
//!   nothing and exits with [`exit::OTHER_VERSION`](crate::exit::OTHER_VERSION).
//! - `Open` opens a window or brings it forward; `Close`, or the connection's end (the main
//!   process gone), closes every window, which ends the event loop.
//! - **Focus.** A command that makes the main process show something that should take the
//!   focus (a new nook's title editor, the folder picker, a notice inside a nook, an Explorer
//!   window) first gives
//!   the main process the right to take the foreground ([`gives_focus`]).

use crate::exit;
use crate::windows::{Kind, Windows};
use nookery_ipc::{Command, Connection, PROTOCOL, Status, ToMain, ToUi, check_hello};
use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;

/// How long the UI waits for the main process's `Hello` before it gives up and exits.
pub const HELLO_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// What the Slint thread knows of the main process: the windows, the latest `Status`, and the
/// link to send it commands (none in tests on the testing backend).
pub struct Session {
    windows: Rc<Windows>,
    link: RefCell<Option<Link>>,
    /// The window from the command line, opened once `Hello` matches.
    first: Cell<Option<Kind>>,
    /// The page Settings was asked to open at: a nook's id, or `about` (the tray's "About
    /// Nookery"; nook ids are hex, so it can't name a nook).
    nook: RefCell<Option<String>>,
    hello: Cell<bool>,
    status: RefCell<Option<Status>>,
    exit_code: Cell<i32>,
}

impl Session {
    pub fn new(
        windows: Rc<Windows>,
        link: Option<Link>,
        first: Option<Kind>,
        nook: Option<String>,
    ) -> Session {
        Session {
            windows,
            link: RefCell::new(link),
            first: Cell::new(first),
            nook: RefCell::new(nook),
            hello: Cell::new(false),
            status: RefCell::new(None),
            exit_code: Cell::new(exit::OK),
        }
    }

    /// Handles one message from the main process.
    pub fn on_message(&self, message: ToUi) {
        match message {
            ToUi::Hello { protocol, .. } => match check_hello(protocol) {
                Ok(()) => {
                    self.hello.set(true);
                    if let Some(kind) = self.first.take() {
                        if kind == Kind::Settings
                            && let Some(page) = self.nook.borrow().as_deref()
                        {
                            self.windows.set_settings_page(page);
                        }
                        self.open(kind);
                    }
                }
                Err(_) => {
                    self.exit_code.set(exit::OTHER_VERSION);
                    self.windows.close_all();
                }
            },
            ToUi::Close => self.windows.close_all(),
            // Nothing else counts before a matching `Hello`.
            _ if !self.hello.get() => {}
            ToUi::Status(status) => {
                self.windows.show_status(status.clone());
                *self.status.borrow_mut() = Some(status);
            }
            ToUi::Open { window } => {
                if let nookery_ipc::WindowRequest::Find { items } = &window {
                    self.windows.set_found(items.clone());
                }
                if let Some((kind, nook)) = Kind::of(&window) {
                    if let Some(page) = &nook {
                        self.windows.set_settings_page(page);
                    }
                    if nook.is_some() {
                        *self.nook.borrow_mut() = nook;
                    }
                    self.open(kind);
                }
            }
            ToUi::Outcome { outcome, .. } => self.windows.answered(&outcome),
            ToUi::Unknown => {}
        }
    }

    /// The connection ended: the main process is gone, or sent something unreadable.
    pub fn on_closed(&self) {
        self.windows.close_all();
    }

    fn open(&self, kind: Kind) {
        if self.windows.open(kind).is_err() {
            self.window_failed();
        }
    }

    /// A window couldn't be made: logged; with no other window open, the process ends with
    /// [`exit::NO_WINDOW`].
    pub fn window_failed(&self) {
        self.log("The settings window couldn't open a window.", None);
        if self.windows.open_count() == 0 {
            self.exit_code.set(exit::NO_WINDOW);
            self.windows.close_all();
        }
    }

    /// [`HELLO_WAIT`] has passed since the start: without the main process's `Hello`, the
    /// process ends with [`exit::NO_HELLO`].
    pub fn hello_timed_out(&self) {
        if !self.hello.get() {
            self.exit_code.set(exit::NO_HELLO);
            self.windows.close_all();
        }
    }

    /// Asks the main process to run `command` (see [`Link::command`]). `None` without a link.
    pub fn command(&self, command: Command) -> Option<u32> {
        self.link.borrow().as_ref().map(|l| l.command(command))
    }

    /// A line for the main process's log (see [`Link::log`]).
    pub fn log(&self, message: &'static str, code: Option<u32>) {
        if let Some(link) = self.link.borrow().as_ref() {
            link.log(message, code);
        }
    }

    /// The link, for closing at exit.
    pub fn take_link(&self) -> Option<Link> {
        self.link.borrow_mut().take()
    }

    pub fn windows(&self) -> &Rc<Windows> {
        &self.windows
    }

    /// The latest `Status`, once one came.
    pub fn status(&self) -> std::cell::Ref<'_, Option<Status>> {
        self.status.borrow()
    }

    /// The nook Settings was last asked to open at.
    pub fn nook(&self) -> Option<String> {
        self.nook.borrow().clone()
    }

    /// The process's exit code once the event loop ends.
    pub fn exit_code(&self) -> i32 {
        self.exit_code.get()
    }
}

/// Commands after which the main process shows something that should take the focus.
pub fn gives_focus(command: &Command) -> bool {
    matches!(
        command,
        Command::NewNook
            | Command::NewFolderView
            | Command::RenameNook { .. }
            | Command::DeleteNook { .. }
            | Command::OpenNookFolder { .. }
            | Command::OpenDataFolder
            | Command::OpenLogFolder
    )
}

/// The connection to the main process, for sending.
pub struct Link {
    connection: Connection<ToUi, ToMain>,
    parent: u32,
    seq: Cell<u32>,
}

impl Link {
    /// Starts the connection over `read` and `write` and sends `Hello`. `on_message` and
    /// `on_closed` run on the reader thread. An error if the connection's threads couldn't
    /// start.
    pub fn start(
        parent: u32,
        read: impl io::Read + Send + 'static,
        write: impl io::Write + Send + 'static,
        on_message: impl Fn(ToUi) + Send + 'static,
        on_closed: impl FnOnce() + Send + 'static,
    ) -> io::Result<Link> {
        let connection = Connection::try_new(read, write, on_message, move |_| on_closed())?;
        connection.send(ToMain::Hello { protocol: PROTOCOL });
        Ok(Link {
            connection,
            parent,
            seq: Cell::new(0),
        })
    }

    /// Asks the main process to run `command`; its `Outcome` comes back with the returned
    /// `seq`.
    pub fn command(&self, command: Command) -> u32 {
        if gives_focus(&command) {
            // SAFETY: a plain Win32 call; failure only costs the focus.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(self.parent)
            };
        }
        let seq = self.seq.get().wrapping_add(1);
        self.seq.set(seq);
        self.connection.send(ToMain::Command { seq, command });
        seq
    }

    /// A line for the main process's log: fixed text and a code, never a path, name or title.
    pub fn log(&self, message: &'static str, code: Option<u32>) {
        self.connection.send(ToMain::Log {
            message: message.into(),
            code,
        });
    }

    /// Writes what is queued (waiting up to `wait`), then closes the pipe.
    pub fn close(self, wait: std::time::Duration) {
        self.connection.close(wait);
    }
}
