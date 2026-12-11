//! The main process's side: starts `nookery.exe --shell-host` on demand and talks to it over
//! anonymous pipes. Nothing here touches shell imaging; it only moves bytes.
//!
//! Two lanes, each with its own helper: one for icons, one for opens, so a double-click never
//! waits behind a slow thumbnail or a hung icon helper. The open lane's helper starts at the
//! first open and goes, like the icon one, after a minute without work.
//!
//! Threads: the UI thread only puts requests on a lane's channel ([`ShellHost::request_icon`],
//! [`ShellHost::open`]) and drains answers ([`ShellHost::take_replies`]); neither waits on a
//! helper. Each lane's dispatcher thread starts helpers and writes requests; each helper has
//! a reader thread that matches its replies to the requests in flight, in order, and wakes
//! the UI.
//!
//! When a helper dies (killed, crashed, or its pipe broke) every request in flight to it is
//! answered with no icon (an open is logged), and the next request starts a new helper. A
//! request whose own write failed is tried once more on a new helper. While anything is in
//! flight, the dispatcher watches the oldest request: one unanswered for [`HANG`] means the
//! helper is stuck, and it is ended the same way. With nothing in flight no timer runs. A
//! helper idle almost as long as its own idle exit is let go before it is used again, so a
//! request never races its exit.
//!
//! Each lane's helpers are in a job object that ends them when Nookery's process ends, even
//! mid-hang. Processes a helper starts (opened apps) break away from the job silently, so
//! they outlive Nookery.

use super::protocol::{Reply, Request, read_reply, write_request};
use super::server::IDLE;
use crate::render::IconPixels;
use std::collections::VecDeque;
use std::fs::File;
use std::io::BufReader;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HWND, SetHandleInformation,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_FORCEOFFFEEDBACK,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW};

/// The helper's command-line verb.
pub const VERB: &str = "--shell-host";

/// A request unanswered this long means its helper is stuck.
pub const HANG: Duration = Duration::from_secs(12);

/// A helper idle this long is let go before the next request: it would exit at [`IDLE`].
const STALE: Duration = Duration::from_secs(IDLE.as_secs() - 10);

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

/// The client. Dropping it closes the helpers' stdin, and they exit (the job ends them if
/// they don't).
pub struct ShellHost {
    icons: Lane,
    opens: Lane,
}

type Log = dyn Fn(&str, Option<u32>) + Send + Sync;

impl ShellHost {
    /// `exe` is `nookery.exe`, started as `exe --shell-host`. `wake` runs on a worker thread
    /// when answers are waiting and none were before; call [`take_replies`](Self::take_replies)
    /// after it. `log` gets messages and Win32 error codes, never paths.
    pub fn new(
        exe: PathBuf,
        wake: impl Fn() + Send + Sync + 'static,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        let log: Arc<Log> = Arc::new(log);
        let opens_log = log.clone();
        ShellHost {
            icons: Lane::new(exe.clone(), Box::new(wake), Box::new(move |m, c| log(m, c))),
            opens: Lane::new(exe, Box::new(|| {}), Box::new(move |m, c| opens_log(m, c))),
        }
    }

    /// As [`new`](Self::new), waking the UI thread by posting `message` (wParam and lParam 0)
    /// to `window`. Posts are coalesced: one per batch of answers.
    pub fn posting(
        exe: PathBuf,
        window: HWND,
        message: u32,
        log: impl Fn(&str, Option<u32>) + Send + Sync + 'static,
    ) -> ShellHost {
        let window = window as usize;
        Self::new(
            exe,
            move || {
                // SAFETY: posting to a window that has gone fails harmlessly.
                unsafe { PostMessageW(window as HWND, message, 0, 0) };
            },
            log,
        )
    }

    /// Asks for `path`'s icon at `px` pixels. Never blocks; the answer comes through
    /// [`take_replies`](Self::take_replies).
    pub fn request_icon(&self, path: &str, px: u32) {
        self.icons.send(Request::Icon {
            path: path.to_owned(),
            px,
        });
    }

    /// Opens `path` in the open lane's helper. Never blocks; a failure is logged with its
    /// error code.
    pub fn open(&self, path: &str) {
        self.opens.send(Request::Open {
            path: path.to_owned(),
        });
    }

    /// The answers that have arrived, in the order they were asked for.
    pub fn take_replies(&self) -> Vec<IconReply> {
        std::mem::take(&mut self.icons.shared.book().replies)
    }

    /// The icon helper's process id, if one is running.
    pub fn helper_pid(&self) -> Option<u32> {
        self.icons.shared.pid()
    }

    /// The open helper's process id, if one is running.
    pub fn open_helper_pid(&self) -> Option<u32> {
        self.opens.shared.pid()
    }

    /// Development builds only, for tests: how long a request may go unanswered.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_hang_limit(&self, limit: Duration) {
        for lane in [&self.icons, &self.opens] {
            lane.shared
                .hang_ms
                .store(limit.as_millis() as u64, Ordering::Relaxed);
        }
    }
}

/// One dispatcher thread and the helper it runs.
struct Lane {
    requests: Sender<Request>,
    shared: Arc<Shared>,
}

impl Lane {
    fn new(exe: PathBuf, wake: Box<dyn Fn() + Send + Sync>, log: Box<Log>) -> Lane {
        let shared = Arc::new(Shared {
            book: Mutex::new(Book::default()),
            wake,
            log,
            hang_ms: AtomicU64::new(HANG.as_millis() as u64),
        });
        let (requests, queue) = mpsc::channel();
        let worker = shared.clone();
        let spawned = thread::Builder::new()
            .name("nookery-shell-host".into())
            .spawn(move || dispatch(&exe, &worker, queue));
        if let Err(e) = spawned {
            // Requests then get answered at once: icons stay blank; the nooks still work.
            (shared.log)(
                "Couldn't start the shell helper's thread.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
        Lane { requests, shared }
    }

    fn send(&self, request: Request) {
        if let Err(mpsc::SendError(request)) = self.requests.send(request) {
            // The dispatcher never started: answer at once.
            self.shared.give_up(&request);
        }
    }
}

// ---- what's in flight ----------------------------------------------------------------------

struct Shared {
    book: Mutex<Book>,
    wake: Box<dyn Fn() + Send + Sync>,
    log: Box<Log>,
    hang_ms: AtomicU64,
}

#[derive(Default)]
struct Book {
    /// The generation of the helper whose replies count; None while none is running.
    live: Option<u64>,
    pid: Option<u32>,
    /// Requests written to the live helper and not yet answered, oldest first.
    pending: VecDeque<Pending>,
    replies: Vec<IconReply>,
}

struct Pending {
    since: Instant,
    kind: Kind,
}

enum Kind {
    Icon { path: String, px: u32 },
    Open,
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
    }

    /// Records a request about to be written to helper `generation`. False if that helper has
    /// died meanwhile.
    fn push(&self, generation: u64, request: &Request) -> bool {
        let mut book = self.book();
        if book.live != Some(generation) {
            return false;
        }
        let kind = match request {
            Request::Icon { path, px } => Kind::Icon {
                path: path.clone(),
                px: *px,
            },
            Request::Open { .. } => Kind::Open,
        };
        book.pending.push_back(Pending {
            since: Instant::now(),
            kind,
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

    /// How long the oldest request in flight to helper `generation` has waited.
    fn oldest_wait(&self, generation: u64) -> Option<Duration> {
        let book = self.book();
        if book.live != Some(generation) {
            return None;
        }
        book.pending.front().map(|p| p.since.elapsed())
    }

    /// A reply from helper `generation`. Err when it doesn't match what was asked: the helper
    /// is then treated as broken.
    fn answer(&self, generation: u64, reply: Reply) -> Result<(), ()> {
        let mut book = self.book();
        if book.live != Some(generation) {
            return Err(());
        }
        let was_empty = book.replies.is_empty();
        let failed_open = match (book.pending.pop_front().map(|p| p.kind), reply) {
            (Some(Kind::Icon { path, px }), Reply::Icon(icon)) => {
                book.replies.push(IconReply { path, px, icon });
                None
            }
            (Some(Kind::Open), Reply::Opened(result)) => result.err(),
            _ => return Err(()),
        };
        let woke = was_empty && !book.replies.is_empty();
        drop(book);
        if let Some(code) = failed_open {
            (self.log)("Couldn't open an item.", Some(code));
        }
        if woke {
            (self.wake)();
        }
        Ok(())
    }

    /// Helper `generation` is gone: everything in flight to it is answered with no icon.
    fn fail(&self, generation: u64) {
        let mut book = self.book();
        if book.live != Some(generation) {
            return;
        }
        book.live = None;
        book.pid = None;
        let was_empty = book.replies.is_empty();
        let mut opens = 0;
        while let Some(p) = book.pending.pop_front() {
            match p.kind {
                Kind::Icon { path, px } => book.replies.push(IconReply {
                    path,
                    px,
                    icon: None,
                }),
                Kind::Open => opens += 1,
            }
        }
        let woke = was_empty && !book.replies.is_empty();
        drop(book);
        if opens > 0 {
            (self.log)("The shell helper stopped before opening an item.", None);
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
    fn give_up(&self, request: &Request) {
        match request {
            Request::Icon { path, px } => {
                let mut book = self.book();
                let was_empty = book.replies.is_empty();
                book.replies.push(IconReply {
                    path: path.clone(),
                    px: *px,
                    icon: None,
                });
                drop(book);
                if was_empty {
                    (self.wake)();
                }
            }
            Request::Open { .. } => (self.log)(
                "Couldn't open an item: the shell helper isn't running.",
                None,
            ),
        }
    }
}

// ---- the dispatcher ------------------------------------------------------------------------

struct Helper {
    generation: u64,
    pid: u32,
    process: OwnedHandle,
    stdin: File,
    last_used: Instant,
}

impl Helper {
    /// Ends a helper that broke or stuck. One that is let go normally is just dropped: its
    /// stdin closes and it exits.
    fn kill(self) {
        // SAFETY: the process handle is open; ending a process that already exited fails
        // harmlessly.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }
}

fn dispatch(exe: &Path, shared: &Arc<Shared>, queue: Receiver<Request>) {
    // Made at the first start; closing it (when this thread ends) ends any helper left.
    let mut job: Option<Option<OwnedHandle>> = None;
    let mut helper: Option<Helper> = None;
    let mut generation = 0u64;
    let mut start_failing = false;
    loop {
        // With something in flight, wait no longer than until the oldest would count as
        // stuck; with nothing in flight, just wait.
        let waited = helper
            .as_ref()
            .and_then(|h| shared.oldest_wait(h.generation));
        let request = match waited {
            None => match queue.recv() {
                Ok(r) => r,
                Err(_) => break,
            },
            Some(waited) => match queue.recv_timeout(shared.hang().saturating_sub(waited)) {
                Ok(r) => r,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(h) = &helper
                        && shared
                            .oldest_wait(h.generation)
                            .is_some_and(|w| w >= shared.hang())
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
                if h.last_used.elapsed() >= STALE && shared.retire(h.generation) {
                    helper = None; // its stdin closes; it exits
                } else if !shared.is_live(h.generation)
                    && let Some(h) = helper.take()
                {
                    h.kill();
                }
            }
            if helper.is_none() {
                generation += 1;
                let job = job.get_or_insert_with(|| {
                    let made = make_job();
                    if let Err(code) = &made {
                        (shared.log)("Couldn't make the shell helper's job.", Some(*code));
                    }
                    made.ok()
                });
                match start(exe, job.as_ref()) {
                    Ok((started, stdout)) => {
                        start_failing = false;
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
                        break;
                    }
                }
            }
            let Some(h) = helper.as_mut() else { break };
            if !shared.push(h.generation, &request) {
                continue; // died just now; the next attempt starts a new one
            }
            if matches!(request, Request::Open { .. }) {
                // So the opened app may come to the front.
                // SAFETY: no preconditions.
                unsafe { AllowSetForegroundWindow(h.pid) };
            }
            match write_request(&mut h.stdin, &request) {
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
                        h.kill();
                    }
                }
            }
        }
        if !answered {
            shared.give_up(&request);
        }
    }
    // The client is gone: dropping `helper` closes its stdin and it exits; dropping `job`
    // ends it if it hasn't.
    drop(helper);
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
    // SAFETY: plain data; all zeros is valid.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    // SAFETY: `limits` is live and the size given is its own.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(job)
}

/// Starts `exe --shell-host` in `exe`'s folder, with anonymous pipes for its stdin and
/// stdout, no console window and no busy cursor, suspended until it is in `job`. Only the
/// child's two pipe ends are inherited, by an explicit handle list; the parent's copies of
/// them are closed here. Returns the helper (its stdin's write end) and its stdout's read
/// end, or a Win32 error code.
fn start(exe: &Path, job: Option<&OwnedHandle>) -> Result<(Helper, File), u32> {
    let mut line: Vec<u16> = quote(exe.as_os_str())
        .into_iter()
        .chain(format!(" {VERB}").encode_utf16())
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
                CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT,
                ptr::null(),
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
