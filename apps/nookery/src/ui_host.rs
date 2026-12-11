//! The main process's side of the UI process (`nookery-ui.exe`): Settings, Welcome and the
//! Tidy preview, shown by a separate Slint process that runs only while one of them is open.
//!
//! - **Starting.** [`UiHost::open`] starts the UI if none runs (see [`child`](crate::child):
//!   only its two pipe ends are inherited, and its job ends it with this process), with
//!   `--window settings|welcome|tidy [--nook <id>] --parent <pid> [--sandbox]`. If one runs,
//!   it is sent `Open` instead (or, before its `Hello`, the request waits for it).
//! - **Talking.** A [`Connection`] reads and writes on threads of its own. What arrives is
//!   kept here and the app's hidden window is posted `message`; the app takes it when it is
//!   free ([`UiHost::take_events`]), so commands wait out a nook's menu, a drag or an admin
//!   prompt, as the tray's do.
//! - **Hello.** The UI speaks first. On a matching protocol the app answers with `Hello`, a
//!   `Status` and the windows asked for, and from then on sends each new `Status` with
//!   `send_latest` (a slow UI never makes the queue grow). On a mismatch it sends `Hello` and
//!   `Close`, and lets the UI go.
//! - **Ending.** A malformed frame, or the UI exiting or crashing, ends the connection; the
//!   next request starts a fresh UI. [`UiHost::close`] (the app is exiting) sends `Close`,
//!   gives the UI a moment to go, then closes its job, which ends it.
//!
//! **Focus (for the UI side, Task 5).** Windows lets a process take the foreground only if the
//! foreground process allows it. The main process calls `AllowSetForegroundWindow(ui pid)`
//! before it asks the UI to show a window. The other way round, a command from the UI that
//! brings something of the main process's forward (`NewNook`, whose title editor opens, and
//! the folder picker's or a notice's nook) needs the UI to call
//! `AllowSetForegroundWindow(parent pid)` before sending it. The main side doesn't depend on
//! it: without it the nook's editor still opens, just without the focus, and nothing fails.
//!
//! **Trust.** No message from the UI carries a path. Every command goes through
//! `App::run_command`, which checks every id, title and number. Log lines from the UI are
//! written with a "UI: " prefix, and only if they hold no `\`, `/` or `:` (a cheap guard
//! against a path slipping into the log).

use crate::child::{self, Process};
use crate::commands::WindowRequest;
use crate::log;
use nookery_ipc::{Connection, PROTOCOL, Sender, Status, ToMain, ToUi};
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW};

/// The UI's executable, beside `nookery.exe`.
const UI_EXE: &str = "nookery-ui.exe";

/// How long [`UiHost::close`] waits for the queued `Close` to be written, then for the UI
/// to exit by itself, before its job ends it.
const CLOSE_FLUSH: Duration = Duration::from_millis(500);
const CLOSE_EXIT: Duration = Duration::from_millis(1000);

/// What a UI that was let go (another version) gets to exit by itself.
const LET_GO: Duration = Duration::from_secs(2);

/// The longest log line taken from the UI.
const MAX_LOG: usize = 300;

/// What happened on the UI's connection, for the app to act on.
pub enum UiEvent {
    /// The UI said hello with this protocol.
    Hello(u32),
    Command {
        seq: u32,
        command: nookery_ipc::Command,
    },
    /// The connection ended: `None` cleanly (the UI exited), or how it broke.
    Closed(Option<ErrorKind>),
}

/// What the reader thread hands over, by the connection's generation.
#[derive(Default)]
struct Arrived {
    messages: Vec<(u64, ToMain)>,
    closed: Vec<(u64, Option<ErrorKind>)>,
}

struct Link {
    generation: u64,
    connection: Connection<ToMain, ToUi>,
    process: Process,
    /// Its `Hello` came and matched.
    greeted: bool,
    /// Windows asked for before its `Hello`.
    waiting: Vec<WindowRequest>,
}

pub struct UiHost {
    hwnd: HWND,
    message: u32,
    sandbox: bool,
    link: Option<Link>,
    generation: u64,
    arrived: Arc<Mutex<Arrived>>,
}

impl UiHost {
    /// A host with no UI running. What arrives is told to `hwnd` as `message`.
    pub fn new(hwnd: HWND, message: u32, sandbox: bool) -> UiHost {
        UiHost {
            hwnd,
            message,
            sandbox,
            link: None,
            generation: 0,
            arrived: Arc::default(),
        }
    }

    /// The running UI's process id, if one runs (for the test messages).
    #[cfg(debug_assertions)]
    pub fn pid(&self) -> Option<u32> {
        self.link.as_ref().map(|l| l.process.pid)
    }

    /// Opens `window`, starting the UI if none runs. An error only when it couldn't start.
    pub fn open(&mut self, window: WindowRequest) -> io::Result<()> {
        if let Some(link) = &mut self.link {
            if link.greeted {
                // SAFETY: no preconditions; a pid that has gone fails harmlessly.
                unsafe { AllowSetForegroundWindow(link.process.pid) };
                link.connection.send(ToUi::Open { window });
            } else if !link.waiting.contains(&window) {
                link.waiting.push(window);
            }
            return Ok(());
        }
        let exe = ui_exe()?;
        let parent = std::process::id().to_string();
        let mut args: Vec<&str> = vec!["--window"];
        let nook = match &window {
            WindowRequest::Settings { nook } => {
                args.push("settings");
                nook.as_deref().filter(|id| plain_id(id))
            }
            WindowRequest::Welcome => {
                args.push("welcome");
                None
            }
            WindowRequest::Tidy => {
                args.push("tidy");
                None
            }
            WindowRequest::Unknown => return Ok(()),
        };
        if let Some(id) = nook {
            args.extend(["--nook", id]);
        }
        args.extend(["--parent", &parent]);
        if self.sandbox {
            args.push("--sandbox");
        }
        let child = child::spawn(&exe, &args, true)?;
        // SAFETY: no preconditions.
        unsafe { AllowSetForegroundWindow(child.process.pid) };
        self.generation += 1;
        let generation = self.generation;
        let wake = self.hwnd as usize;
        let message = self.message;
        let (on_message, on_closed) = (self.arrived.clone(), self.arrived.clone());
        let connection = Connection::new(
            child.stdout,
            child.stdin,
            move |m: ToMain| {
                lock(&on_message).messages.push((generation, m));
                // SAFETY: posting to a window that has gone fails harmlessly.
                unsafe { PostMessageW(wake as HWND, message, 0, 0) };
            },
            move |end: Option<io::Error>| {
                lock(&on_closed)
                    .closed
                    .push((generation, end.map(|e| e.kind())));
                // SAFETY: as above.
                unsafe { PostMessageW(wake as HWND, message, 0, 0) };
            },
        );
        log::line("Started the settings window's process.");
        self.link = Some(Link {
            generation,
            connection,
            process: child.process,
            greeted: false,
            waiting: vec![window],
        });
        Ok(())
    }

    /// What arrived from the running UI since last asked, in order; anything from an earlier
    /// one is dropped. Log lines are written here.
    pub fn take_events(&mut self) -> Vec<UiEvent> {
        let arrived = std::mem::take(&mut *lock(&self.arrived));
        let Some(generation) = self.link.as_ref().map(|l| l.generation) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for (g, m) in arrived.messages {
            if g != generation {
                continue;
            }
            match m {
                ToMain::Hello { protocol } => events.push(UiEvent::Hello(protocol)),
                ToMain::Command { seq, command } => events.push(UiEvent::Command { seq, command }),
                ToMain::Log { message, code } => log_from_ui(&message, code),
                ToMain::Unknown => {}
            }
        }
        if let Some(&(_, end)) = arrived.closed.iter().find(|(g, _)| *g == generation) {
            events.push(UiEvent::Closed(end));
        }
        events
    }

    /// The UI's `Hello` matched: answers with `Hello`, `status` and the windows asked for.
    /// Returns a sender for the status listener. None if no UI runs, or it greeted already.
    pub fn greet(&mut self, status: Status) -> Option<Sender<ToUi>> {
        let link = self.link.as_mut().filter(|l| !l.greeted)?;
        link.greeted = true;
        link.connection.send(ToUi::Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        });
        link.connection.send_latest(ToUi::Status(status));
        // SAFETY: no preconditions.
        unsafe { AllowSetForegroundWindow(link.process.pid) };
        for window in std::mem::take(&mut link.waiting) {
            link.connection.send(ToUi::Open { window });
        }
        Some(link.connection.sender())
    }

    /// The UI's `Hello` didn't match: tells it so and lets it go.
    pub fn refuse(&mut self) {
        let Some(link) = self.link.take() else {
            return;
        };
        log::line("The settings window is from another version.");
        link.connection.send(ToUi::Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        });
        link.connection.send(ToUi::Close);
        let_go(link);
    }

    /// Sends `message` to the UI, if one runs and has greeted.
    pub fn send(&self, message: ToUi) {
        if let Some(link) = self.link.as_ref().filter(|l| l.greeted) {
            link.connection.send(message);
        }
    }

    /// Whether the running UI has greeted.
    pub fn greeted(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.greeted)
    }

    /// The connection ended (`UiEvent::Closed`): forgets the UI, ending its process if it
    /// still runs.
    pub fn closed(&mut self, end: Option<ErrorKind>) {
        if self.link.take().is_none() {
            return;
        }
        log::line(match end {
            None => "The settings window closed.",
            Some(ErrorKind::InvalidData) => "The settings window sent something unreadable.",
            Some(_) => "The settings window's connection broke.",
        });
    }

    /// The app is exiting: sends `Close`, waits a moment for the UI to go by itself, then
    /// ends it.
    pub fn close(&mut self) {
        let Some(link) = self.link.take() else {
            return;
        };
        link.connection.send(ToUi::Close);
        link.connection.close(CLOSE_FLUSH);
        link.process.wait(CLOSE_EXIT);
        // Dropping the process closes its job: a UI still running ends here.
    }
}

/// Lets a UI go without waiting on the UI thread: its queued messages are written, then it
/// gets [`LET_GO`] to exit by itself before its job ends it.
fn let_go(link: Link) {
    let Link {
        connection,
        process,
        ..
    } = link;
    drop(connection);
    let _ = std::thread::Builder::new()
        .name("nookery-ui-let-go".into())
        .spawn(move || {
            process.wait(LET_GO);
            drop(process);
        });
}

fn lock(arrived: &Mutex<Arrived>) -> std::sync::MutexGuard<'_, Arrived> {
    arrived.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the UI's executable is: beside `nookery.exe`, or in a development build's sandbox
/// run, `NOOKERY_UI_EXE` if it is set (the tests' stub UI).
fn ui_exe() -> io::Result<PathBuf> {
    #[cfg(debug_assertions)]
    if crate::places::is_sandbox()
        && let Some(exe) = std::env::var_os("NOOKERY_UI_EXE").filter(|v| !v.is_empty())
    {
        return Ok(PathBuf::from(exe));
    }
    Ok(std::env::current_exe()?.with_file_name(UI_EXE))
}

/// A nook id safe to pass on a command line: Nookery's own ids are ten hex digits. Any other
/// id still reaches the UI, in the `Open` sent after its `Hello`.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Writes a log line from the UI, unless it could hold a path.
fn log_from_ui(message: &str, code: Option<u32>) {
    log::report(&ui_log_line(message), code);
}

/// The line written for a log message from the UI.
fn ui_log_line(message: &str) -> String {
    if message.contains(['\\', '/', ':']) {
        return "UI: a log line was left out (it looked like it held a path).".to_owned();
    }
    let one_line: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_LOG)
        .collect();
    format!("UI: {one_line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_from_the_ui_are_prefixed_and_never_hold_a_path() {
        assert_eq!(
            ui_log_line("Couldn't draw a window."),
            "UI: Couldn't draw a window."
        );
        for bad in [r"C:\Users\x", "a/b", "file: x"] {
            assert_eq!(
                ui_log_line(bad),
                "UI: a log line was left out (it looked like it held a path)."
            );
        }
        assert_eq!(ui_log_line("two\nlines"), "UI: two lines");
        assert_eq!(ui_log_line(&"x".repeat(1000)).len(), 4 + MAX_LOG);
    }

    #[test]
    fn only_plain_ids_go_on_the_command_line() {
        assert!(plain_id("0123456789"));
        assert!(plain_id("a-b_c"));
        assert!(!plain_id(""));
        assert!(!plain_id("a b"));
        assert!(!plain_id("a\"b"));
        assert!(!plain_id(&"a".repeat(65)));
    }
}
