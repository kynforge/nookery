//! The main process's side of the UI process (`nookery-ui.exe`): Settings, Welcome and the
//! Tidy preview, shown by a separate Slint process that runs only while one of them is open.
//!
//! - **Starting.** [`UiHost::open`] starts the UI if none runs (see [`child`](nookery_win::child):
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
//! - **Limits.** A UI that misbehaves is ended (dropping its link closes its job), with one
//!   line in the log, and the next request starts a fresh one:
//!   - it sends more than [`MAX_ARRIVED`] messages or [`MAX_ARRIVED_BYTES`] before the app
//!     takes them (the app is busy in a nook's menu, say);
//!   - it stops reading, so more than [`nookery_ipc::connection::MAX_PENDING`] messages wait for it;
//!   - it says no `Hello` within [`HELLO_WAIT`] of starting;
//!   - an `Open` sent to it is still unread [`OPEN_WAIT`] later, when the user asks for a
//!     window again.
//!
//!   The hidden window is posted `message` only when what arrived goes from empty to not, so
//!   a flood of frames is one wake-up. Log lines are written on the reader thread, at most
//!   [`MAX_LOGS`] a minute.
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
//! against a path slipping into the log). A message to the UI too big for a frame is left
//! out, and logged.

use crate::commands::WindowRequest;
use crate::log;
use nookery_ipc::{Connection, PROTOCOL, Sender, Status, ToMain, ToUi};
use nookery_win::child::{self, Process};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, KillTimer, PostMessageW, SetTimer,
};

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

/// The most log lines taken from the UI a minute; the rest are left out, with one line
/// saying so.
pub const MAX_LOGS: u32 = 20;
const LOG_WINDOW: Duration = Duration::from_secs(60);

/// The most messages, and bytes of them, that wait for the app to take them.
pub const MAX_ARRIVED: usize = 64;
pub const MAX_ARRIVED_BYTES: usize = 2 * 1024 * 1024;

/// How long a new UI has to say `Hello`. The hidden window's timer [`HELLO_TIMER`] tells the
/// app ([`UiHost::hello_overdue`]); it runs only while a UI is starting.
pub const HELLO_WAIT: Duration = Duration::from_secs(10);
pub const HELLO_TIMER: usize = 6;

/// How long an `Open` may stay unread before the next request replaces the UI.
pub const OPEN_WAIT: Duration = Duration::from_secs(5);

/// What happened on the UI's connection, for the app to act on.
pub enum UiEvent {
    /// The UI said hello with this protocol.
    Hello(u32),
    Command {
        seq: u32,
        command: nookery_ipc::Command,
    },
    /// The connection ended, or was given up on.
    Closed(End),
}

/// How a UI's connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The UI exited.
    Clean,
    /// A malformed frame.
    Unreadable,
    /// The pipe broke inside a frame.
    Broken,
    /// It sent more than the app takes at once.
    SentTooMuch,
    /// It stopped reading.
    StoppedReading,
}

impl End {
    fn of(error: Option<ErrorKind>) -> End {
        match error {
            None => End::Clean,
            Some(ErrorKind::InvalidData) => End::Unreadable,
            Some(_) => End::Broken,
        }
    }
}

/// A message from the UI, as the reader thread hands it over.
enum Got {
    Hello(u32),
    Command {
        seq: u32,
        command: nookery_ipc::Command,
    },
    Closed(End),
}

/// What the reader thread hands over, by the connection's generation.
#[derive(Default)]
struct Arrived {
    got: Vec<(u64, Got)>,
    /// Messages (not ends) in `got`, and their size as frames.
    messages: usize,
    bytes: usize,
    /// The window was posted, and hasn't taken `got` since.
    posted: bool,
    /// The generation that sent too much: what it sends from then on is dropped.
    overflowed: Option<u64>,
}

impl Arrived {
    /// Takes `got`, ready for more.
    fn take(&mut self) -> Vec<(u64, Got)> {
        self.messages = 0;
        self.bytes = 0;
        self.posted = false;
        std::mem::take(&mut self.got)
    }
}

/// Where what arrives is kept, and the window to wake.
struct Inbox {
    arrived: Mutex<Arrived>,
    hwnd: usize,
    message: u32,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Arrived> {
        self.arrived.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Posts the window, unless it was posted and hasn't taken what arrived yet.
    fn wake(&self, arrived: &mut Arrived) {
        if !arrived.posted {
            arrived.posted = true;
            // SAFETY: posting to a window that has gone fails harmlessly.
            unsafe { PostMessageW(self.hwnd as HWND, self.message, 0, 0) };
        }
    }

    /// A message from generation `g`, `bytes` long as a frame.
    fn message(&self, g: u64, got: Got, bytes: usize) {
        let mut arrived = self.lock();
        if arrived.overflowed == Some(g) {
            return;
        }
        if arrived.messages >= MAX_ARRIVED || arrived.bytes + bytes > MAX_ARRIVED_BYTES {
            arrived.overflowed = Some(g);
            arrived.got.retain(|(from, _)| *from != g);
            arrived.got.push((g, Got::Closed(End::SentTooMuch)));
        } else {
            arrived.messages += 1;
            arrived.bytes += bytes;
            arrived.got.push((g, got));
        }
        self.wake(&mut arrived);
    }

    fn closed(&self, g: u64, end: End) {
        let mut arrived = self.lock();
        if arrived.overflowed != Some(g) {
            arrived.got.push((g, Got::Closed(end)));
        }
        self.wake(&mut arrived);
    }
}

/// Log lines from the UI in the current minute.
struct LogLimit {
    began: Instant,
    lines: u32,
}

impl LogLimit {
    /// Whether a line may be written now; the first one over the limit writes a line saying
    /// the rest are left out.
    fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.began) >= LOG_WINDOW {
            self.began = now;
            self.lines = 0;
        }
        self.lines = self.lines.saturating_add(1);
        if self.lines == MAX_LOGS + 1 {
            log::line("UI: more log lines were left out (too many).");
        }
        self.lines <= MAX_LOGS
    }
}

struct Link {
    generation: u64,
    connection: Connection<ToMain, ToUi>,
    process: Process,
    /// Its `Hello` came and matched.
    greeted: bool,
    /// Windows asked for before its `Hello`.
    waiting: Vec<WindowRequest>,
    /// The earliest `Open` not yet known to be written: when it was sent, and its place in
    /// the connection's queue.
    open_sent: Option<(Instant, u64)>,
    /// Messages skipped for their size, as last logged.
    skipped: u32,
}

impl Link {
    fn send_open(&mut self, window: WindowRequest) {
        // SAFETY: no preconditions; a pid that has gone fails harmlessly.
        unsafe { AllowSetForegroundWindow(self.process.pid) };
        self.connection.send(ToUi::Open { window });
        let written = self.connection.written();
        if self.open_sent.is_none_or(|(_, n)| written >= n) {
            self.open_sent = Some((Instant::now(), self.connection.queued()));
        }
    }

    /// An `Open` has stayed unread for `wait`.
    fn stuck(&self, wait: Duration) -> bool {
        self.open_sent
            .is_some_and(|(at, n)| self.connection.written() < n && at.elapsed() >= wait)
    }
}

pub struct UiHost {
    hwnd: HWND,
    sandbox: bool,
    link: Option<Link>,
    generation: u64,
    inbox: Arc<Inbox>,
}

impl UiHost {
    /// A host with no UI running. What arrives is told to `hwnd` as `message`.
    pub fn new(hwnd: HWND, message: u32, sandbox: bool) -> UiHost {
        UiHost {
            hwnd,
            sandbox,
            link: None,
            generation: 0,
            inbox: Arc::new(Inbox {
                arrived: Mutex::default(),
                hwnd: hwnd as usize,
                message,
            }),
        }
    }

    /// Whether a UI runs (or is starting).
    pub fn running(&self) -> bool {
        self.link.is_some()
    }

    /// The running UI's process id, if one runs (for the test messages).
    #[cfg(any(debug_assertions, feature = "measure"))]
    pub fn pid(&self) -> Option<u32> {
        self.link.as_ref().map(|l| l.process.pid)
    }

    /// The UI was sent an `Open` it still hasn't read [`OPEN_WAIT`] later: ends it, so the
    /// next request starts a fresh one. True if it did (the app forgets its listener).
    pub fn replace_if_stuck(&mut self) -> bool {
        let wait = test_ms("NOOKERY_TEST_UI_OPEN_MS", self.sandbox).unwrap_or(OPEN_WAIT);
        if !self
            .link
            .as_ref()
            .is_some_and(|l| l.greeted && l.stuck(wait))
        {
            return false;
        }
        log::line("The UI process stopped answering: starting a new one.");
        self.link = None;
        true
    }

    /// Opens `window`, starting the UI if none runs. An error only when it couldn't start.
    pub fn open(&mut self, window: WindowRequest) -> io::Result<()> {
        if let Some(link) = &mut self.link {
            if link.greeted {
                link.send_open(window);
                self.check();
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
            WindowRequest::Find { .. } => {
                args.push("find");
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
        let args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
        let child = child::spawn(&exe, &args, true)?;
        // SAFETY: no preconditions.
        unsafe { AllowSetForegroundWindow(child.process.pid) };
        self.generation += 1;
        let generation = self.generation;
        let (on_message, on_closed) = (self.inbox.clone(), self.inbox.clone());
        let logs = Mutex::new(LogLimit {
            began: Instant::now(),
            lines: 0,
        });
        // Dropping `child.process` on an error closes its job, which ends the UI.
        let connection = Connection::try_new(
            child.stdout,
            child.stdin,
            move |m: ToMain| match m {
                ToMain::Hello { protocol } => {
                    on_message.message(generation, Got::Hello(protocol), 16);
                }
                ToMain::Command { seq, command } => {
                    let bytes = frame_len(&command);
                    on_message.message(generation, Got::Command { seq, command }, bytes);
                }
                // Written here, on the reader thread: the app's thread never waits on them.
                ToMain::Log { message, code } => {
                    let mut logs = logs.lock().unwrap_or_else(|e| e.into_inner());
                    if logs.allow(Instant::now()) {
                        log::report(&ui_log_line(&message), code);
                    }
                }
                ToMain::Unknown => {}
            },
            move |end: Option<io::Error>| {
                on_closed.closed(generation, End::of(end.map(|e| e.kind())));
            },
        )?;
        log::line("Started the UI process.");
        let hello_wait = test_ms("NOOKERY_TEST_UI_HELLO_MS", self.sandbox).unwrap_or(HELLO_WAIT);
        // SAFETY: the hidden window is ours.
        unsafe { SetTimer(self.hwnd, HELLO_TIMER, hello_wait.as_millis() as u32, None) };
        self.link = Some(Link {
            generation,
            connection,
            process: child.process,
            greeted: false,
            waiting: vec![window],
            open_sent: None,
            skipped: 0,
        });
        Ok(())
    }

    /// [`HELLO_TIMER`] fired: a UI that hasn't said hello yet is ended; the next request
    /// starts a fresh one.
    pub fn hello_overdue(&mut self) {
        self.stop_hello_timer();
        if self.link.as_ref().is_some_and(|l| !l.greeted) {
            log::line("The UI process didn't say hello in time: it was ended.");
            self.link = None;
        }
    }

    fn stop_hello_timer(&self) {
        // SAFETY: the hidden window is ours; a timer that isn't set is ignored.
        unsafe { KillTimer(self.hwnd, HELLO_TIMER) };
    }

    /// What arrived from the running UI since last asked, in order; anything from an earlier
    /// one is dropped.
    pub fn take_events(&mut self) -> Vec<UiEvent> {
        let got = self.inbox.lock().take();
        let Some(generation) = self.link.as_ref().map(|l| l.generation) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for (g, m) in got {
            if g != generation {
                continue;
            }
            match m {
                Got::Hello(protocol) => events.push(UiEvent::Hello(protocol)),
                Got::Command { seq, command } => events.push(UiEvent::Command { seq, command }),
                Got::Closed(end) => {
                    events.push(UiEvent::Closed(end));
                    return events;
                }
            }
        }
        if let Some(link) = &mut self.link {
            if link.connection.overflowed() {
                events.push(UiEvent::Closed(End::StoppedReading));
            } else {
                let skipped = link.connection.skipped();
                if skipped != link.skipped {
                    link.skipped = skipped;
                    log::line("A message to the UI process was too big: it was left out.");
                }
            }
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
        for window in std::mem::take(&mut link.waiting) {
            link.send_open(window);
        }
        let sender = link.connection.sender();
        self.stop_hello_timer();
        self.check();
        Some(sender)
    }

    /// The UI's `Hello` didn't match: tells it so and lets it go.
    pub fn refuse(&mut self) {
        self.stop_hello_timer();
        let Some(link) = self.link.take() else {
            return;
        };
        log::line("The UI process is from another version.");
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
            self.check();
        }
    }

    /// A connection that stopped taking messages, or skipped one, is told to the app through
    /// [`UiHost::take_events`]: wakes it for that.
    fn check(&self) {
        if let Some(link) = &self.link
            && (link.connection.overflowed() || link.connection.skipped() != link.skipped)
        {
            self.inbox.wake(&mut self.inbox.lock());
        }
    }

    /// Whether the running UI has greeted.
    pub fn greeted(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.greeted)
    }

    /// The connection ended or was given up on (`UiEvent::Closed`): forgets the UI, ending
    /// its process if it still runs.
    pub fn closed(&mut self, end: End) {
        self.stop_hello_timer();
        if self.link.take().is_none() {
            return;
        }
        log::line(match end {
            End::Clean => "The UI process closed.",
            End::Unreadable => "The UI process sent something unreadable.",
            End::Broken => "The UI process's connection broke.",
            End::SentTooMuch => "The UI process sent too much at once: it was ended.",
            End::StoppedReading => "The UI process stopped reading: it was ended.",
        });
    }

    /// The app is exiting: sends `Close`, waits a moment for the UI to go by itself, then
    /// ends it.
    pub fn close(&mut self) {
        self.stop_hello_timer();
        let Some(link) = self.link.take() else {
            return;
        };
        link.connection.send(ToUi::Close);
        link.connection.close(CLOSE_FLUSH);
        link.process.wait(CLOSE_EXIT);
        // Dropping the process closes its job: a UI still running ends here.
    }
}

/// How long `name` says to wait, in a development build's sandbox run (the tests).
fn test_ms(name: &str, sandbox: bool) -> Option<Duration> {
    if !cfg!(debug_assertions) || !sandbox {
        return None;
    }
    let ms = std::env::var(name).ok()?.parse::<u64>().ok()?;
    Some(Duration::from_millis(ms))
}

/// A command's size as a frame (what it was read from, near enough).
fn frame_len(command: &nookery_ipc::Command) -> usize {
    struct Count(usize);
    impl io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // A command too big to write again is as big as a frame gets.
    match nookery_ipc::write_frame(&mut count, command) {
        Ok(()) => count.0,
        Err(_) => nookery_ipc::MAX_FRAME,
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

/// Where the UI's executable is: beside `nookery.exe`, or in a development build's sandbox
/// run, `NOOKERY_UI_EXE` if it is set (the tests' stub UI).
pub(crate) fn ui_exe() -> io::Result<PathBuf> {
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

    fn inbox() -> Inbox {
        Inbox {
            arrived: Mutex::default(),
            // Posting to no window fails harmlessly.
            hwnd: 0,
            message: 0,
        }
    }

    #[test]
    fn too_many_messages_before_the_app_takes_them_end_the_ui() {
        let inbox = inbox();
        for seq in 0..MAX_ARRIVED as u32 {
            inbox.message(1, Got::Hello(seq), 10);
        }
        inbox.message(1, Got::Hello(99), 10);
        inbox.message(1, Got::Hello(100), 10);
        inbox.closed(1, End::Clean);
        let got = inbox.lock().take();
        assert_eq!(got.len(), 1, "only the end is left");
        assert!(matches!(got[0], (1, Got::Closed(End::SentTooMuch))));
        // Taken: nothing more from it is kept.
        inbox.message(1, Got::Hello(1), 10);
        assert!(inbox.lock().got.is_empty());
    }

    #[test]
    fn too_many_bytes_before_the_app_takes_them_end_the_ui() {
        let inbox = inbox();
        inbox.message(1, Got::Hello(1), MAX_ARRIVED_BYTES - 10);
        inbox.message(1, Got::Hello(2), 10);
        assert!(inbox.lock().overflowed.is_none());
        inbox.message(1, Got::Hello(3), 1);
        assert_eq!(inbox.lock().overflowed, Some(1));
    }

    #[test]
    fn the_window_is_posted_once_until_it_takes_what_arrived() {
        let inbox = inbox();
        inbox.message(1, Got::Hello(1), 10);
        assert!(inbox.lock().posted);
        inbox.message(1, Got::Hello(2), 10);
        assert_eq!(inbox.lock().take().len(), 2);
        assert!(!inbox.lock().posted);
        inbox.closed(1, End::Clean);
        assert!(inbox.lock().posted);
    }

    #[test]
    fn log_lines_from_the_ui_are_limited_a_minute() {
        let start = Instant::now();
        let mut limit = LogLimit {
            began: start,
            lines: 0,
        };
        let allowed = (0..100).filter(|_| limit.allow(start)).count();
        assert_eq!(allowed, MAX_LOGS as usize);
        assert!(limit.allow(start + LOG_WINDOW), "a new minute");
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
