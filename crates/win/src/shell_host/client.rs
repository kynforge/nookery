//! The main process's side: starts `nookery.exe --shell-host` on demand and talks to it over
//! anonymous pipes. Nothing here touches shell imaging or Explorer's menus; it only moves
//! bytes.
//!
//! Three lanes, each with its own helper: one for icons, one for opens, and the shell lane for
//! menus, verbs, copies, moves, the Recycle Bin and the folder picker. A double-click never waits behind a slow thumbnail or a hung icon helper,
//! and a menu or a long copy never holds up icons or opens. The open and shell lanes' helpers
//! start at their first request and go, like the icon one, after a minute without work.
//!
//! Threads: the UI thread only puts requests on a lane's channel ([`ShellHost::request_icon`],
//! [`ShellHost::open`], [`ShellHost::menu`] and so on) and drains answers
//! ([`ShellHost::take_replies`], [`ShellHost::take_shell_replies`]); none waits on a helper.
//! Each lane's dispatcher thread starts helpers and writes requests; each helper has a reader
//! thread that matches its replies to the requests in flight, in order, and wakes the UI.
//!
//! When a helper dies (killed, crashed, or its pipe broke) every request in flight to it is
//! answered: an icon with none, anything else with an error. The next request starts a new
//! helper. A request whose own write failed is tried once more on a new helper. While an icon,
//! `Prepare` or test request is first in line, the dispatcher watches it: one unanswered for
//! [`HANG`] means the helper is stuck, and it is ended the same way. Requests that wait for
//! the user (a menu, a verb, an open, a copy or move, a delete, the folder picker) have no
//! limit. With nothing in flight no timer runs. A
//! helper idle almost as long as its own idle exit is let go before it is used again, so a
//! request never races its exit.
//!
//! A helper that can't be started, or that dies on its own (not by an idle exit) within
//! [`SHORT_LIVED`] of starting, puts its lane in a [`BACKOFF`]: for that long no helper is
//! started for it, and its requests are answered at once as if the helper had died (an icon
//! with none, a hover warm-up dropped, a menu with an error). A helper that crashes at start
//! is so never respawned in a tight loop by the next hover or right-click.
//!
//! Each lane's helpers are in a job object that ends them if Nookery's process ends without
//! dropping its [`ShellHost`] (a crash), even mid-hang. Dropping the host is the graceful
//! shutdown: each dispatcher closes its helper's stdin, then clears the job's kill-on-close
//! limit before closing it, so a helper with a Properties sheet open (or a shell add-on still
//! holding it) stays until that's done, and flushes the clipboard as it exits. Processes a
//! helper starts (opened apps) break away from the job silently, so they outlive Nookery.

use super::protocol::{Extra, MenuOutcome, Reply, Request, Verb, read_reply, write_request};
use super::server::IDLE;
use crate::render::IconPixels;
use std::collections::VecDeque;
use std::fs::File;
use std::io::BufReader;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HWND, POINT, SetHandleInformation,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcessId,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_FORCEOFFFEEDBACK,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW};

/// The helper's command-line verb.
pub const VERB: &str = "--shell-host";

/// A request unanswered this long means its helper is stuck.
pub const HANG: Duration = Duration::from_secs(12);

/// A helper idle this long is let go before the next request: it would exit at [`IDLE`].
const STALE: Duration = Duration::from_secs(IDLE.as_secs() - 10);

/// How often a dispatcher looks again while only requests with no hang limit are in flight,
/// in case one with a limit has come to the front meanwhile.
const RECHECK: Duration = Duration::from_secs(1);

/// A helper that dies on its own this soon after it started counts as a failed start.
pub const SHORT_LIVED: Duration = Duration::from_secs(5);

/// How long a lane starts no helper after a failed or short-lived start.
pub const BACKOFF: Duration = Duration::from_secs(30);

/// How long dropping a [`ShellHost`] waits for each lane to let its helper go.
const SHUTDOWN: Duration = Duration::from_secs(2);

/// The error a request gets when its helper died, broke or couldn't be started first.
pub const HELPER_GONE: u32 = ERROR_BROKEN_PIPE;

/// Held while a helper's pipe ends are inheritable, so two lanes (or two hosts) starting
/// helpers at once never hand each other's pipe ends to the wrong child. Each child gets only
/// the handles in its own list anyway; this covers anything else this process starts with
/// `CreateProcessW` through here. `std::process::Command` doesn't take it: a `Command` run
/// at the same moment could inherit a helper's pipe end, which would only delay that helper
/// seeing its pipe close until the other child exits. Nookery's main process starts no
/// other children with inherited handles (the admin helper goes through `ShellExecuteExW`).
static SPAWN: Mutex<()> = Mutex::new(());

/// The answer to one [`ShellHost::request_icon`]. `icon` is None when the item has no icon,
/// is missing, or the helper couldn't be reached, died or stuck first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconReply {
    pub path: String,
    pub px: u32,
    pub icon: Option<IconPixels>,
}

/// Names one request on the open or shell lane; its reply comes back with it from
/// [`ShellHost::take_shell_replies`].
pub type Ticket = u64;

/// The client. Dropping it closes the helpers' stdin, and they exit once no window of their
/// own is open and nothing else holds them. The drop waits up to [`SHUTDOWN`] for each
/// lane's dispatcher to let its helper go.
pub struct ShellHost {
    icons: Lane,
    opens: Lane,
    shell: Lane,
    out: Arc<Out>,
    next_ticket: AtomicU64,
}

type Log = dyn Fn(&str, Option<u32>) + Send + Sync;
type Wake = dyn Fn() + Send + Sync;

impl ShellHost {
    /// `exe` is `nookery.exe`, started as `exe --shell-host --parent <this pid>`. `wake` runs
    /// on a worker thread when icon answers are waiting and none were before; call
    /// [`take_replies`](Self::take_replies) after it. `log` gets messages and Win32 error
    /// codes, never paths. The open and shell lanes' answers are dropped (a failed open is
    /// still logged): use [`with_shell`](Self::with_shell) to have them.
    pub fn new(
        exe: PathBuf,
        wake: impl Fn() + Send + Sync + 'static,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        Self::build(exe, Box::new(wake), None, Arc::new(log))
    }

    /// As [`new`](Self::new), and `shell_wake` runs on a worker thread when open or shell
    /// answers are waiting and none were before; call
    /// [`take_shell_replies`](Self::take_shell_replies) after it.
    pub fn with_shell(
        exe: PathBuf,
        wake: impl Fn() + Send + Sync + 'static,
        shell_wake: impl Fn() + Send + Sync + 'static,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        Self::build(
            exe,
            Box::new(wake),
            Some(Box::new(shell_wake)),
            Arc::new(log),
        )
    }

    fn build(
        exe: PathBuf,
        wake: Box<Wake>,
        shell_wake: Option<Box<Wake>>,
        log: Arc<Log>,
    ) -> ShellHost {
        let keep = shell_wake.is_some();
        let out = Arc::new(Out {
            replies: Mutex::new(Vec::new()),
            wake: shell_wake.unwrap_or_else(|| Box::new(|| {})),
            keep,
            menu_open: AtomicBool::new(false),
        });
        let (l1, l2) = (log.clone(), log.clone());
        ShellHost {
            icons: Lane::new(
                exe.clone(),
                wake,
                out.clone(),
                Box::new(move |m, c| l1(m, c)),
            ),
            opens: Lane::new(
                exe.clone(),
                Box::new(|| {}),
                out.clone(),
                Box::new(move |m, c| l2(m, c)),
            ),
            shell: Lane::new(
                exe,
                Box::new(|| {}),
                out.clone(),
                Box::new(move |m, c| log(m, c)),
            ),
            out,
            next_ticket: AtomicU64::new(1),
        }
    }

    /// As [`new`](Self::new), waking the UI thread by posting `message` (wParam and lParam 0)
    /// to `window`. Posts are coalesced: one per batch of answers. Open and shell answers are
    /// dropped: use [`posting_with_shell`](Self::posting_with_shell) to have them.
    pub fn posting(
        exe: PathBuf,
        window: HWND,
        message: u32,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        let window = window as usize;
        Self::new(exe, move || post(window, message), log)
    }

    /// As [`with_shell`](Self::with_shell), posting `icons_message` for icon answers and
    /// `shell_message` for open and shell answers to `window`.
    pub fn posting_with_shell(
        exe: PathBuf,
        window: HWND,
        icons_message: u32,
        shell_message: u32,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        let window = window as usize;
        Self::with_shell(
            exe,
            move || post(window, icons_message),
            move || post(window, shell_message),
            log,
        )
    }

    fn ticket(&self) -> Ticket {
        self.next_ticket.fetch_add(1, Ordering::Relaxed)
    }

    /// Asks for `path`'s icon at `px` pixels. Never blocks; the answer comes through
    /// [`take_replies`](Self::take_replies).
    pub fn request_icon(&self, path: &str, px: u32) {
        self.icons.send(Job {
            request: Request::Icon {
                path: path.to_owned(),
                px,
            },
            ticket: 0,
        });
    }

    /// Opens `path` in the open lane's helper. Never blocks; a failure is logged with its
    /// error code, and the answer comes through [`take_shell_replies`](Self::take_shell_replies).
    pub fn open(&self, path: &str) -> Ticket {
        let ticket = self.ticket();
        self.opens.send(Job {
            request: Request::Open {
                path: path.to_owned(),
            },
            ticket,
        });
        ticket
    }

    /// Builds Explorer's menu for `paths` in the shell helper and throws it away, so the next
    /// menu is warm. Starts the helper if none is running. No answer comes back.
    pub fn prepare(&self, paths: &[String]) {
        self.shell.send(Job {
            request: Request::Prepare {
                paths: paths.to_vec(),
            },
            ticket: 0,
        });
    }

    /// Shows Explorer's menu for `paths` (all in one folder) at `at`, in physical screen
    /// pixels, with `extras` on top. Only one menu is open at a time: asked for while one is,
    /// it is answered `Dismissed` at once and never reaches the helper.
    pub fn menu(&self, paths: &[String], at: POINT, extended: bool, extras: Vec<Extra>) -> Ticket {
        let ticket = self.ticket();
        if self.out.menu_open.swap(true, Ordering::SeqCst) {
            self.out
                .push(ticket, Reply::Menu(Ok(MenuOutcome::Dismissed)));
            return ticket;
        }
        self.shell.send(Job {
            request: Request::Menu {
                paths: paths.to_vec(),
                at: (at.x, at.y),
                extended,
                extras,
            },
            ticket,
        });
        ticket
    }

    /// Runs `verb` on `path` in the shell helper.
    pub fn verb(&self, path: &str, verb: Verb) -> Ticket {
        let ticket = self.ticket();
        self.shell.send(Job {
            request: Request::Verb {
                path: path.to_owned(),
                verb,
            },
            ticket,
        });
        ticket
    }

    /// Copies (`copy`) or moves `sources` into `folder` in the shell helper, with Explorer's
    /// progress and conflict dialogs. A source already in `folder` is skipped. The answer,
    /// [`Reply::Transferred`], lists what arrived under its final name.
    pub fn transfer(&self, sources: &[String], folder: &str, copy: bool) -> Ticket {
        self.shell_job(Request::Transfer {
            sources: sources.to_vec(),
            folder: folder.to_owned(),
            copy,
        })
    }

    /// Sends `paths` to the Recycle Bin in the shell helper, with Windows' confirmation. The
    /// answer is [`Reply::Recycled`]: `Ok(false)` when the user said no.
    pub fn recycle(&self, paths: &[String]) -> Ticket {
        self.shell_job(Request::Recycle {
            paths: paths.to_vec(),
        })
    }

    /// Windows' folder picker, shown by the shell helper with `title`. The answer is
    /// [`Reply::Picked`].
    pub fn pick_folder(&self, title: &str) -> Ticket {
        self.shell_job(Request::PickFolder {
            title: title.to_owned(),
        })
    }

    fn shell_job(&self, request: Request) -> Ticket {
        let ticket = self.ticket();
        self.shell.send(Job { request, ticket });
        ticket
    }

    /// Development builds only, for tests: the canonical verbs Explorer's menu offers.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn verbs(&self, paths: &[String]) -> Ticket {
        let ticket = self.ticket();
        self.shell.send(Job {
            request: Request::Verbs {
                paths: paths.to_vec(),
            },
            ticket,
        });
        ticket
    }

    /// Development builds only, for tests: the shell helper opens a plain visible window of
    /// its own (1 by 1 pixel, off screen) that closes itself after `ms`.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn test_window(&self, ms: u32) -> Ticket {
        let ticket = self.ticket();
        self.shell.send(Job {
            request: Request::TestWindow { ms },
            ticket,
        });
        ticket
    }

    /// The icon answers that have arrived, in the order they were asked for.
    pub fn take_replies(&self) -> Vec<IconReply> {
        std::mem::take(&mut self.icons.shared.book().replies)
    }

    /// The open and shell lanes' answers that have arrived, in arrival order. Empty unless
    /// made [`with_shell`](Self::with_shell) or [`posting_with_shell`](Self::posting_with_shell).
    pub fn take_shell_replies(&self) -> Vec<(Ticket, Reply)> {
        std::mem::take(&mut *self.out.lock())
    }

    /// The icon helper's process id, if one is running.
    pub fn helper_pid(&self) -> Option<u32> {
        self.icons.shared.pid()
    }

    /// The open helper's process id, if one is running.
    pub fn open_helper_pid(&self) -> Option<u32> {
        self.opens.shared.pid()
    }

    /// The shell helper's process id, if one is running.
    pub fn shell_helper_pid(&self) -> Option<u32> {
        self.shell.shared.pid()
    }

    /// Development builds only, for tests: how long a request may go unanswered.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_hang_limit(&self, limit: Duration) {
        for lane in [&self.icons, &self.opens, &self.shell] {
            lane.shared
                .hang_ms
                .store(limit.as_millis() as u64, Ordering::Relaxed);
        }
    }

    /// Development builds only, for tests: how long a lane starts no helper after a failed or
    /// short-lived start ([`BACKOFF`] unless changed). Zero for tests that kill helpers on
    /// purpose and want the next request to start a new one at once.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_restart_backoff(&self, backoff: Duration) {
        for lane in [&self.icons, &self.opens, &self.shell] {
            lane.shared
                .backoff_ms
                .store(backoff.as_millis() as u64, Ordering::Relaxed);
        }
    }

    /// Development builds only, for tests: how many helpers the shell lane has started.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn shell_helper_starts(&self) -> u64 {
        self.shell.shared.starts.load(Ordering::Relaxed)
    }

    /// Development builds only, for tests: environment variables (the helper's test
    /// switches) set for the helpers started from now on, on top of this process's own.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_helper_env(&self, vars: &[(&str, &str)]) {
        for lane in [&self.icons, &self.opens, &self.shell] {
            let mut env = lane.shared.env.lock().unwrap_or_else(|e| e.into_inner());
            for (k, v) in vars {
                env.retain(|(key, _)| !key.eq_ignore_ascii_case(k));
                env.push(((*k).to_owned(), (*v).to_owned()));
            }
        }
    }
}

fn post(window: usize, message: u32) {
    // SAFETY: posting to a window that has gone fails harmlessly.
    unsafe { PostMessageW(window as HWND, message, 0, 0) };
}

/// One request on its way to a lane's dispatcher. `ticket` is 0 for icons and `Prepare`.
struct Job {
    request: Request,
    ticket: Ticket,
}

/// One dispatcher thread and the helper it runs.
struct Lane {
    /// None once the lane is shutting down.
    requests: Option<Sender<Job>>,
    shared: Arc<Shared>,
    /// Ends (its sender drops) when the dispatcher has let its helper go.
    done: Option<Receiver<()>>,
}

impl Lane {
    fn new(exe: PathBuf, wake: Box<Wake>, out: Arc<Out>, log: Box<Log>) -> Lane {
        let shared = Arc::new(Shared {
            book: Mutex::new(Book::default()),
            wake,
            out,
            log,
            hang_ms: AtomicU64::new(HANG.as_millis() as u64),
            backoff_ms: AtomicU64::new(BACKOFF.as_millis() as u64),
            starts: AtomicU64::new(0),
            env: Mutex::new(Vec::new()),
        });
        let (requests, queue) = mpsc::channel();
        let (finished, done) = mpsc::channel::<()>();
        let worker = shared.clone();
        let spawned = thread::Builder::new()
            .name("nookery-shell-host".into())
            .spawn(move || {
                dispatch(&exe, &worker, queue);
                drop(finished);
            });
        if let Err(e) = spawned {
            // Requests then get answered at once: icons stay blank; the nooks still work.
            (shared.log)(
                "Couldn't start the shell helper's thread.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
        Lane {
            requests: Some(requests),
            shared,
            done: Some(done),
        }
    }

    fn send(&self, job: Job) {
        let Some(requests) = &self.requests else {
            return self.shared.give_up(&job);
        };
        if let Err(mpsc::SendError(job)) = requests.send(job) {
            // The dispatcher never started: answer at once.
            self.shared.give_up(&job);
        }
    }
}

impl Drop for Lane {
    /// The graceful shutdown: the dispatcher sees its queue close, closes its helper's stdin
    /// and releases the job's kill-on-close limit. Waited for, but never past [`SHUTDOWN`]
    /// (a dispatcher stuck writing to a hung helper leaves the limit in place, and the job
    /// ends that helper with Nookery).
    fn drop(&mut self) {
        self.requests = None;
        if let Some(done) = self.done.take() {
            let _ = done.recv_timeout(SHUTDOWN);
        }
    }
}

// ---- what's in flight ----------------------------------------------------------------------

/// The open and shell lanes' answers, shared by both.
struct Out {
    replies: Mutex<Vec<(Ticket, Reply)>>,
    wake: Box<Wake>,
    /// Whether answers are kept for the app (else only logged).
    keep: bool,
    /// A menu is in flight.
    menu_open: AtomicBool,
}

impl Out {
    fn lock(&self) -> MutexGuard<'_, Vec<(Ticket, Reply)>> {
        self.replies.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, ticket: Ticket, reply: Reply) {
        if !self.keep {
            return;
        }
        let mut replies = self.lock();
        let was_empty = replies.is_empty();
        replies.push((ticket, reply));
        drop(replies);
        if was_empty {
            (self.wake)();
        }
    }
}

struct Shared {
    book: Mutex<Book>,
    wake: Box<Wake>,
    out: Arc<Out>,
    log: Box<Log>,
    hang_ms: AtomicU64,
    /// [`BACKOFF`], changeable by tests.
    backoff_ms: AtomicU64,
    /// Helpers started, for tests.
    starts: AtomicU64,
    /// Environment variables set for helpers on top of this process's (tests only).
    env: Mutex<Vec<(String, String)>>,
}

#[derive(Default)]
struct Book {
    /// The generation of the helper whose replies count; None while none is running.
    live: Option<u64>,
    pid: Option<u32>,
    /// Requests written to the live helper and not yet answered, oldest first.
    pending: VecDeque<Pending>,
    replies: Vec<IconReply>,
    /// When the live helper last answered.
    last_answer: Option<Instant>,
}

struct Pending {
    /// When it was written, or came to the front of the line, whichever is later.
    since: Instant,
    kind: Kind,
}

/// What a request in flight was, enough to answer it.
enum Kind {
    Icon {
        path: String,
        px: u32,
    },
    Open(Ticket),
    Prepare,
    Menu(Ticket),
    Verb(Ticket),
    #[cfg(debug_assertions)]
    Verbs(Ticket),
    #[cfg(debug_assertions)]
    TestWindow(Ticket),
    Transfer(Ticket),
    Recycle(Ticket),
    PickFolder(Ticket),
}

impl Kind {
    fn of(job: &Job) -> Kind {
        let t = job.ticket;
        match &job.request {
            Request::Icon { path, px } => Kind::Icon {
                path: path.clone(),
                px: *px,
            },
            Request::Open { .. } => Kind::Open(t),
            Request::Prepare { .. } => Kind::Prepare,
            Request::Menu { .. } => Kind::Menu(t),
            Request::Verb { .. } => Kind::Verb(t),
            #[cfg(debug_assertions)]
            Request::Verbs { .. } => Kind::Verbs(t),
            #[cfg(debug_assertions)]
            Request::TestWindow { .. } => Kind::TestWindow(t),
            Request::Transfer { .. } => Kind::Transfer(t),
            Request::Recycle { .. } => Kind::Recycle(t),
            Request::PickFolder { .. } => Kind::PickFolder(t),
        }
    }

    /// Whether [`HANG`] applies: requests that wait for the user have no limit.
    fn hangs(&self) -> bool {
        match self {
            Kind::Icon { .. } | Kind::Prepare => true,
            #[cfg(debug_assertions)]
            Kind::Verbs(_) | Kind::TestWindow(_) => true,
            Kind::Open(_)
            | Kind::Menu(_)
            | Kind::Verb(_)
            | Kind::Transfer(_)
            | Kind::Recycle(_)
            | Kind::PickFolder(_) => false,
        }
    }

    /// Whether the request shows UI, so its helper may need to come to the front.
    fn shows_ui(&self) -> bool {
        matches!(
            self,
            Kind::Open(_)
                | Kind::Menu(_)
                | Kind::Verb(_)
                | Kind::Transfer(_)
                | Kind::Recycle(_)
                | Kind::PickFolder(_)
        )
    }
}

/// How the dispatcher should wait for its next request.
enum InFlight {
    Nothing,
    /// Only requests with no hang limit at the front.
    Unlimited,
    /// The front request has waited this long.
    Waited(Duration),
}

impl Shared {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn hang(&self) -> Duration {
        Duration::from_millis(self.hang_ms.load(Ordering::Relaxed))
    }

    fn pid(&self) -> Option<u32> {
        let book = self.book();
        book.live.and(book.pid)
    }

    fn is_live(&self, generation: u64) -> bool {
        self.book().live == Some(generation)
    }

    fn started(&self, generation: u64, pid: u32) {
        let mut book = self.book();
        book.live = Some(generation);
        book.pid = Some(pid);
        book.pending.clear();
        book.last_answer = None;
    }

    /// When the live helper last answered, if it has.
    fn last_answer(&self) -> Option<Instant> {
        self.book().last_answer
    }

    /// Records a request about to be written to helper `generation`. False if that helper has
    /// died meanwhile.
    fn push(&self, generation: u64, job: &Job) -> bool {
        let mut book = self.book();
        if book.live != Some(generation) {
            return false;
        }
        book.pending.push_back(Pending {
            since: Instant::now(),
            kind: Kind::of(job),
        });
        true
    }

    /// Takes back the request just pushed to helper `generation`, whose write failed (so the
    /// helper never saw it and can't have answered it).
    fn unpush(&self, generation: u64) {
        let mut book = self.book();
        if book.live == Some(generation) {
            book.pending.pop_back();
        }
    }

    /// What is in flight to helper `generation`, for the watchdog.
    fn in_flight(&self, generation: u64) -> InFlight {
        let book = self.book();
        if book.live != Some(generation) {
            return InFlight::Nothing;
        }
        match book.pending.front() {
            None => InFlight::Nothing,
            Some(p) if p.kind.hangs() => InFlight::Waited(p.since.elapsed()),
            Some(_) => InFlight::Unlimited,
        }
    }

    /// A reply from helper `generation`. Err when it doesn't match what was asked: the helper
    /// is then treated as broken.
    fn answer(&self, generation: u64, reply: Reply) -> Result<(), ()> {
        let mut book = self.book();
        if book.live != Some(generation) {
            return Err(());
        }
        let was_empty = book.replies.is_empty();
        let Some(front) = book.pending.pop_front() else {
            return Err(());
        };
        book.last_answer = Some(Instant::now());
        // The next in line starts its wait now: it waited behind this one, not on the helper.
        if let Some(next) = book.pending.front_mut() {
            next.since = Instant::now();
        }
        let mut out = None;
        match (front.kind, reply) {
            (Kind::Icon { path, px }, Reply::Icon(icon)) => {
                book.replies.push(IconReply { path, px, icon });
            }
            (Kind::Open(t), reply @ Reply::Opened(_)) => out = Some((t, reply)),
            (Kind::Prepare, Reply::Prepared) => {}
            (Kind::Menu(t), reply @ Reply::Menu(_)) => out = Some((t, reply)),
            (Kind::Verb(t), reply @ Reply::Verb(_)) => out = Some((t, reply)),
            #[cfg(debug_assertions)]
            (Kind::Verbs(t), reply @ Reply::Verbs(_)) => out = Some((t, reply)),
            #[cfg(debug_assertions)]
            (Kind::TestWindow(t), reply @ Reply::TestWindow) => out = Some((t, reply)),
            (Kind::Transfer(t), reply @ Reply::Transferred(_)) => out = Some((t, reply)),
            (Kind::Recycle(t), reply @ Reply::Recycled(_)) => out = Some((t, reply)),
            (Kind::PickFolder(t), reply @ Reply::Picked(_)) => out = Some((t, reply)),
            _ => return Err(()),
        }
        let woke = was_empty && !book.replies.is_empty();
        drop(book);
        if let Some((ticket, reply)) = out {
            self.deliver(ticket, reply);
        }
        if woke {
            (self.wake)();
        }
        Ok(())
    }

    /// Hands an open or shell answer to the app, logging a failed open (with no path) and
    /// noting a menu's end.
    fn deliver(&self, ticket: Ticket, reply: Reply) {
        match &reply {
            Reply::Opened(Err(code)) if *code == HELPER_GONE => {
                (self.log)("The shell helper stopped before opening an item.", None)
            }
            Reply::Opened(Err(code)) => (self.log)("Couldn't open an item.", Some(*code)),
            Reply::Transferred(Err(code)) => {
                (self.log)("Couldn't copy or move items.", Some(*code))
            }
            Reply::Recycled(Err(code)) => {
                (self.log)("Couldn't send items to the Recycle Bin.", Some(*code))
            }
            Reply::Menu(_) => self.out.menu_open.store(false, Ordering::SeqCst),
            _ => {}
        }
        self.out.push(ticket, reply);
    }

    /// The answer for a request its helper will never give: no icon, or an error.
    fn failed(&self, kind: Kind) -> Option<(Ticket, Reply)> {
        let gone = Err(HELPER_GONE);
        Some(match kind {
            Kind::Icon { .. } | Kind::Prepare => return None,
            Kind::Open(t) => (t, Reply::Opened(gone)),
            Kind::Menu(t) => (t, Reply::Menu(Err(HELPER_GONE))),
            Kind::Verb(t) => (t, Reply::Verb(gone)),
            #[cfg(debug_assertions)]
            Kind::Verbs(t) => (t, Reply::Verbs(Err(HELPER_GONE))),
            #[cfg(debug_assertions)]
            Kind::TestWindow(_) => return None,
            Kind::Transfer(t) => (t, Reply::Transferred(Err(HELPER_GONE))),
            Kind::Recycle(t) => (t, Reply::Recycled(Err(HELPER_GONE))),
            Kind::PickFolder(t) => (t, Reply::Picked(None)),
        })
    }

    /// Helper `generation` is gone: everything in flight to it is answered with no icon or an
    /// error.
    fn fail(&self, generation: u64) {
        let mut book = self.book();
        if book.live != Some(generation) {
            return;
        }
        book.live = None;
        book.pid = None;
        let was_empty = book.replies.is_empty();
        let mut others = Vec::new();
        while let Some(p) = book.pending.pop_front() {
            match p.kind {
                Kind::Icon { path, px } => book.replies.push(IconReply {
                    path,
                    px,
                    icon: None,
                }),
                kind => others.extend(self.failed(kind)),
            }
        }
        let woke = was_empty && !book.replies.is_empty();
        drop(book);
        for (ticket, reply) in others {
            self.deliver(ticket, reply);
        }
        if woke {
            (self.wake)();
        }
    }

    /// Lets helper `generation` go if nothing is in flight to it. Whether it was let go.
    fn retire(&self, generation: u64) -> bool {
        let mut book = self.book();
        if book.live != Some(generation) || !book.pending.is_empty() {
            return false;
        }
        book.live = None;
        book.pid = None;
        true
    }

    /// Answers a request no helper will see.
    fn give_up(&self, job: &Job) {
        match Kind::of(job) {
            Kind::Icon { path, px } => {
                let mut book = self.book();
                let was_empty = book.replies.is_empty();
                book.replies.push(IconReply {
                    path,
                    px,
                    icon: None,
                });
                drop(book);
                if was_empty {
                    (self.wake)();
                }
            }
            Kind::Open(t) => {
                (self.log)(
                    "Couldn't open an item: the shell helper isn't running.",
                    None,
                );
                self.out.push(t, Reply::Opened(Err(HELPER_GONE)));
            }
            kind => {
                if let Some((ticket, reply)) = self.failed(kind) {
                    self.deliver(ticket, reply);
                }
            }
        }
    }

    /// The environment block for a new helper: None to inherit this process's as it is.
    fn env_block(&self) -> Option<Vec<u16>> {
        let extra = self.env.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if extra.is_empty() {
            return None;
        }
        let mut vars: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)))
            .collect();
        vars.extend(extra);
        vars.sort_by_key(|(k, _)| k.to_uppercase());
        let mut block: Vec<u16> = Vec::new();
        for (k, v) in vars {
            block.extend(format!("{k}={v}").encode_utf16());
            block.push(0);
        }
        block.push(0);
        Some(block)
    }
}

// ---- the dispatcher ------------------------------------------------------------------------

struct Helper {
    generation: u64,
    pid: u32,
    process: OwnedHandle,
    stdin: File,
    last_used: Instant,
    started: Instant,
}

impl Helper {
    /// It died on its own soon after starting: not an idle exit (which ends with 0), and not
    /// one this client ended (it is still running then, and is killed after this is asked).
    fn died_young(&self) -> bool {
        if self.started.elapsed() >= SHORT_LIVED {
            return false;
        }
        let mut code = 0u32;
        // SAFETY: the process handle is open. A short wait lets an exit that closed the pipe
        // finish, so its code is set.
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), 200);
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code);
        }
        code != 0
    }

    /// Ends a helper that broke or stuck. One that is let go normally is just dropped: its
    /// stdin closes and it exits.
    fn kill(self) {
        // SAFETY: the process handle is open; ending a process that already exited fails
        // harmlessly.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }
}

fn dispatch(exe: &Path, shared: &Arc<Shared>, queue: Receiver<Job>) {
    // Made at the first start; closing it (when this thread ends) ends any helper left.
    let mut job_object: Option<Option<OwnedHandle>> = None;
    let mut helper: Option<Helper> = None;
    let mut generation = 0u64;
    let mut start_failing = false;
    // No helper is started before this (a failed or short-lived start).
    let mut backoff_until: Option<Instant> = None;
    let back_off = |until: &mut Option<Instant>, why: &str| {
        let wait = Duration::from_millis(shared.backoff_ms.load(Ordering::Relaxed));
        if !wait.is_zero() {
            (shared.log)(why, None);
            *until = Some(Instant::now() + wait);
        }
    };
    loop {
        // With something in flight that may hang, wait no longer than until it would count as
        // stuck; with only requests that wait for the user, look again now and then; with
        // nothing in flight, just wait.
        let in_flight = helper
            .as_ref()
            .map_or(InFlight::Nothing, |h| shared.in_flight(h.generation));
        let wait = match in_flight {
            InFlight::Nothing => None,
            InFlight::Unlimited => Some(RECHECK),
            InFlight::Waited(waited) => Some(shared.hang().saturating_sub(waited)),
        };
        let job = match wait {
            None => match queue.recv() {
                Ok(r) => r,
                Err(_) => break,
            },
            Some(wait) => match queue.recv_timeout(wait) {
                Ok(r) => r,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(h) = &helper
                        && matches!(
                            shared.in_flight(h.generation),
                            InFlight::Waited(w) if w >= shared.hang()
                        )
                    {
                        (shared.log)("The shell helper stopped answering.", None);
                        shared.fail(h.generation);
                        if let Some(h) = helper.take() {
                            h.kill();
                        }
                    }
                    continue;
                }
            },
        };

        let mut answered = false;
        for _attempt in 0..2 {
            if let Some(h) = &helper {
                // Busy until its last answer, not just its last request.
                let used = shared
                    .last_answer()
                    .map_or(h.last_used, |a| a.max(h.last_used));
                if used.elapsed() >= STALE && shared.retire(h.generation) {
                    helper = None; // its stdin closes; it exits
                } else if !shared.is_live(h.generation)
                    && let Some(h) = helper.take()
                {
                    if h.died_young() {
                        back_off(
                            &mut backoff_until,
                            "The shell helper ended soon after starting: not starting it again for a while.",
                        );
                    }
                    h.kill();
                }
            }
            if helper.is_none() {
                if backoff_until.is_some_and(|t| Instant::now() < t) {
                    break; // answered at once below
                }
                backoff_until = None;
                generation += 1;
                let job_object = job_object.get_or_insert_with(|| {
                    let made = make_job();
                    if let Err(code) = &made {
                        (shared.log)("Couldn't make the shell helper's job.", Some(*code));
                    }
                    made.ok()
                });
                match start(exe, job_object.as_ref(), shared.env_block()) {
                    Ok((started, stdout)) => {
                        start_failing = false;
                        shared.starts.fetch_add(1, Ordering::Relaxed);
                        let started = Helper {
                            generation,
                            ..started
                        };
                        shared.started(generation, started.pid);
                        let reader = shared.clone();
                        let spawned = thread::Builder::new()
                            .name("nookery-shell-host-replies".into())
                            .spawn(move || read_replies(generation, stdout, &reader));
                        if let Err(e) = spawned {
                            (shared.log)(
                                "Couldn't start the shell helper's reader.",
                                e.raw_os_error().map(|c| c as u32),
                            );
                            shared.fail(generation);
                            started.kill();
                            break;
                        }
                        helper = Some(started);
                    }
                    Err(code) => {
                        if !start_failing {
                            (shared.log)("Couldn't start the shell helper.", Some(code));
                            start_failing = true;
                        }
                        back_off(
                            &mut backoff_until,
                            "Not starting the shell helper again for a while.",
                        );
                        break;
                    }
                }
            }
            let Some(h) = helper.as_mut() else { break };
            if !shared.push(h.generation, &job) {
                continue; // died just now; the next attempt starts a new one
            }
            if Kind::of(&job).shows_ui() {
                // So the opened app, the menu or the dialog may come to the front.
                // SAFETY: no preconditions.
                unsafe { AllowSetForegroundWindow(h.pid) };
            }
            match write_request(&mut h.stdin, &job.request) {
                Ok(()) => {
                    h.last_used = Instant::now();
                    answered = true;
                    break;
                }
                Err(_) => {
                    // Its pipe broke before this request got through, so the helper never
                    // saw it: take it back, answer the rest in flight, and try it once on a
                    // new helper.
                    shared.unpush(h.generation);
                    shared.fail(h.generation);
                    if let Some(h) = helper.take() {
                        if h.died_young() {
                            back_off(
                                &mut backoff_until,
                                "The shell helper ended soon after starting: not starting it again for a while.",
                            );
                        }
                        h.kill();
                    }
                }
            }
        }
        if !answered {
            shared.give_up(&job);
        }
    }
    // The client is gone, gracefully: dropping `helper` closes its stdin and it exits once
    // nothing of its own is open. Clearing the kill-on-close limit first means closing the
    // job (below, as this returns) doesn't end it mid-Properties or before it has flushed the
    // clipboard. Only this path clears it: if Nookery's process ends without getting here,
    // the job closes with the limit still set and ends every helper in it.
    drop(helper);
    if let Some(Some(job)) = &job_object {
        release_job(job);
    }
}

/// Clears the job's kill-on-close limit, keeping silent breakaway.
fn release_job(job: &OwnedHandle) {
    let _ = set_limits(job, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK);
}

fn set_limits(job: &OwnedHandle, flags: u32) -> Result<(), u32> {
    // SAFETY: plain data; all zeros is valid.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: `limits` is live and the size given is its own.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    if ok == 0 { Err(last_error()) } else { Ok(()) }
}

fn read_replies(generation: u64, stdout: File, shared: &Shared) {
    let mut stdout = BufReader::new(stdout);
    while let Ok(Some(reply)) = read_reply(&mut stdout) {
        if shared.answer(generation, reply).is_err() {
            break;
        }
    }
    shared.fail(generation);
}

// ---- starting a helper ---------------------------------------------------------------------

/// A job that ends its processes when its last handle closes. Children of those processes
/// (apps a helper opens) are left out of it.
fn make_job() -> Result<OwnedHandle, u32> {
    // SAFETY: no security attributes (not inheritable), no name.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return Err(last_error());
    }
    // SAFETY: a new handle, ours.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    set_limits(
        &job,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    )?;
    Ok(job)
}

/// Starts `exe --shell-host --parent <this pid>` in `exe`'s folder, with anonymous pipes for
/// its stdin and stdout, no console window and no busy cursor, suspended until it is in
/// `job`. `env` is its environment block, or None for this process's. Only the child's two
/// pipe ends are inherited, by an explicit handle list; the parent's copies of them are
/// closed here. Returns the helper (its stdin's write end) and its stdout's read end, or a
/// Win32 error code.
fn start(
    exe: &Path,
    job: Option<&OwnedHandle>,
    env: Option<Vec<u16>>,
) -> Result<(Helper, File), u32> {
    // SAFETY: no preconditions.
    let parent = unsafe { GetCurrentProcessId() };
    let mut line: Vec<u16> = quote(exe.as_os_str())
        .into_iter()
        .chain(format!(" {VERB} --parent {parent}").encode_utf16())
        .chain(Some(0))
        .collect();
    let folder: Option<Vec<u16>> = exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect());

    let (parent_in, parent_out, pi) = {
        let _held = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let (child_in, parent_in) = pipe()?;
        let (parent_out, child_out) = pipe()?;
        inheritable(&child_in)?;
        inheritable(&child_out)?;

        let handles: [HANDLE; 2] = [child_in.as_raw_handle(), child_out.as_raw_handle()];
        let mut list = AttributeList::new(&handles)?;
        // SAFETY: STARTUPINFOEXW is plain data; all zeros is a valid value.
        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_FORCEOFFFEEDBACK;
        si.StartupInfo.hStdInput = handles[0];
        si.StartupInfo.hStdOutput = handles[1];
        si.StartupInfo.hStdError = ptr::null_mut();
        si.lpAttributeList = list.ptr();
        // SAFETY: PROCESS_INFORMATION is plain data.
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `line` is a writable NUL-terminated buffer; `folder` is NUL-terminated or
        // absent; `si`, its attribute list and the handles in it are live for the call.
        let ok = unsafe {
            CreateProcessW(
                ptr::null(),
                line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                CREATE_NO_WINDOW
                    | CREATE_SUSPENDED
                    | EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT,
                env.as_ref().map_or(ptr::null(), |e| e.as_ptr().cast()),
                folder.as_ref().map_or(ptr::null(), |f| f.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        // The child has its own copies now; ours close here, inside the lock.
        drop(list);
        drop(child_in);
        drop(child_out);
        (parent_in, parent_out, pi)
    };
    // SAFETY: CreateProcessW gave us both handles, open and ours to close.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
    if let Some(job) = job {
        // A failure leaves the helper outside the job: it still exits when its stdin closes.
        // SAFETY: both handles are open.
        unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) };
    }
    // SAFETY: the thread handle is open; the process was made suspended.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let code = last_error();
        // SAFETY: the process handle is open.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(code);
    }
    drop(thread);
    Ok((
        Helper {
            generation: 0,
            pid: pi.dwProcessId,
            process,
            stdin: File::from(parent_in),
            last_used: Instant::now(),
            started: Instant::now(),
        },
        File::from(parent_out),
    ))
}

/// An anonymous pipe, (read end, write end), neither inheritable.
fn pipe() -> Result<(OwnedHandle, OwnedHandle), u32> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 0,
    };
    let (mut read, mut write): (HANDLE, HANDLE) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the out pointers and attributes are live.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(last_error());
    }
    // SAFETY: both handles are new, open and ours.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn inheritable(handle: &OwnedHandle) -> Result<(), u32> {
    // SAFETY: the handle is open.
    let ok = unsafe {
        SetHandleInformation(
            handle.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if ok == 0 { Err(last_error()) } else { Ok(()) }
}

/// A process-thread attribute list naming the only handles a child inherits.
struct AttributeList<'a> {
    buffer: Vec<u64>,
    _handles: &'a [HANDLE],
}

impl<'a> AttributeList<'a> {
    fn new(handles: &'a [HANDLE]) -> Result<AttributeList<'a>, u32> {
        let mut size = 0usize;
        // SAFETY: asks for the size only; this call is documented to fail with
        // ERROR_INSUFFICIENT_BUFFER.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(last_error());
        }
        let mut list = AttributeList {
            buffer: vec![0u64; size.div_ceil(8)],
            _handles: handles,
        };
        // SAFETY: the buffer is at least `size` bytes and 8-aligned.
        if unsafe { InitializeProcThreadAttributeList(list.ptr(), 1, 0, &mut size) } == 0 {
            let code = last_error();
            list.buffer.clear(); // nothing to delete
            return Err(code);
        }
        // SAFETY: the list is initialised; `handles` outlives it (the borrow says so).
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(list)
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr().cast()
    }
}

impl Drop for AttributeList<'_> {
    fn drop(&mut self) {
        if !self.buffer.is_empty() {
            // SAFETY: the list was initialised.
            unsafe { DeleteProcThreadAttributeList(self.ptr()) };
        }
    }
}

/// One argument quoted for `CommandLineToArgvW` and the Rust runtime's parser, as UTF-16.
fn quote(arg: &std::ffi::OsStr) -> Vec<u16> {
    let units: Vec<u16> = arg.encode_wide().collect();
    let plain = !units.is_empty()
        && !units
            .iter()
            .any(|&u| u == u16::from(b' ') || u == u16::from(b'\t') || u == u16::from(b'"'));
    if plain {
        return units;
    }
    let (backslash, quote) = (u16::from(b'\\'), u16::from(b'"'));
    let mut out = vec![quote];
    let mut backslashes = 0;
    for u in units {
        if u == backslash {
            backslashes += 1;
        } else if u == quote {
            out.extend(std::iter::repeat_n(backslash, backslashes * 2 + 1));
            out.push(quote);
            backslashes = 0;
        } else {
            out.extend(std::iter::repeat_n(backslash, backslashes));
            out.push(u);
            backslashes = 0;
        }
    }
    out.extend(std::iter::repeat_n(backslash, backslashes * 2));
    out.push(quote);
    out
}

fn last_error() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetLastError() }
}
