//! The main process's side: starts `nookery.exe --shell-host` on demand and talks to it over
//! anonymous pipes. Nothing here touches shell imaging; it only moves bytes.
//!
//! Threads: the UI thread only puts requests on a channel ([`ShellHost::request_icon`],
//! [`ShellHost::open`]) and drains answers ([`ShellHost::take_replies`]); neither waits on the
//! helper. A dispatcher thread starts helpers and writes requests (a write may block while a
//! busy helper's pipe is full, which holds up only that thread). Each helper has a reader
//! thread that matches its replies to the requests in flight, in order, and wakes the UI.
//!
//! When a helper dies (killed, crashed, or its pipe broke) every request in flight to it is
//! answered with no icon, and the next request starts a new helper. A request found with no
//! live helper before it is written goes to a new one. A helper that has been idle almost as long as its
//! own idle exit is let go before it is used again, so a request never races its exit.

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
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HWND, SetHandleInformation,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_FORCEOFFFEEDBACK,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW};

/// The helper's command-line verb.
pub const VERB: &str = "--shell-host";

/// A helper idle this long is let go before the next request: it would exit at [`IDLE`].
const STALE: Duration = Duration::from_secs(IDLE.as_secs() - 10);

/// The answer to one [`ShellHost::request_icon`]. `icon` is None when the item has no icon,
/// is missing, or the helper couldn't be reached or died first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconReply {
    pub path: String,
    pub px: u32,
    pub icon: Option<IconPixels>,
}

/// The client. Dropping it closes the helper's stdin, and the helper exits.
pub struct ShellHost {
    requests: Sender<Request>,
    shared: Arc<Shared>,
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
        let shared = Arc::new(Shared {
            book: Mutex::new(Book::default()),
            wake: Box::new(wake),
            log: Box::new(log),
        });
        let (requests, queue) = mpsc::channel();
        let worker = shared.clone();
        let spawned = thread::Builder::new()
            .name("nookery-shell-host".into())
            .spawn(move || dispatch(&exe, &worker, queue));
        if let Err(e) = spawned {
            // Requests then go nowhere and icons stay blank; the nooks still work.
            (shared.log)(
                "Couldn't start the shell helper's thread.",
                e.raw_os_error().map(|c| c as u32),
            );
        }
        ShellHost { requests, shared }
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
        self.send(Request::Icon {
            path: path.to_owned(),
            px,
        });
    }

    /// Opens `path` in the helper. Never blocks; a failure is logged with its error code.
    pub fn open(&self, path: &str) {
        self.send(Request::Open {
            path: path.to_owned(),
        });
    }

    /// The answers that have arrived, in the order they were asked for.
    pub fn take_replies(&self) -> Vec<IconReply> {
        std::mem::take(&mut self.shared.book().replies)
    }

    /// The running helper's process id, if one is running.
    pub fn helper_pid(&self) -> Option<u32> {
        let book = self.shared.book();
        book.live.and(book.pid)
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

enum Pending {
    Icon { path: String, px: u32 },
    Open,
}

impl Shared {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(|e| e.into_inner())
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
        book.pending.push_back(match request {
            Request::Icon { path, px } => Pending::Icon {
                path: path.clone(),
                px: *px,
            },
            Request::Open { .. } => Pending::Open,
        });
        true
    }

    /// A reply from helper `generation`. Err when it doesn't match what was asked: the helper
    /// is then treated as broken.
    fn answer(&self, generation: u64, reply: Reply) -> Result<(), ()> {
        let mut book = self.book();
        if book.live != Some(generation) {
            return Err(());
        }
        let was_empty = book.replies.is_empty();
        let failed_open = match (book.pending.pop_front(), reply) {
            (Some(Pending::Icon { path, px }), Reply::Icon(icon)) => {
                book.replies.push(IconReply { path, px, icon });
                None
            }
            (Some(Pending::Open), Reply::Opened(result)) => result.err(),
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
            match p {
                Pending::Icon { path, px } => book.replies.push(IconReply {
                    path,
                    px,
                    icon: None,
                }),
                Pending::Open => opens += 1,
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
    /// Ends a helper that broke. One that is let go normally is just dropped: its stdin
    /// closes and it exits.
    fn kill(self) {
        // SAFETY: the process handle is open; ending a process that already exited fails
        // harmlessly.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }
}

fn dispatch(exe: &Path, shared: &Arc<Shared>, queue: Receiver<Request>) {
    let mut helper: Option<Helper> = None;
    let mut generation = 0u64;
    let mut start_failing = false;
    while let Ok(request) = queue.recv() {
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
                match start(exe) {
                    Ok((started, stdout)) => {
                        start_failing = false;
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
                            Helper {
                                generation,
                                ..started
                            }
                            .kill();
                            break;
                        }
                        helper = Some(Helper {
                            generation,
                            ..started
                        });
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
                    // Its pipe broke: the request just pushed is answered (no icon, or a
                    // logged open) with the rest in flight. An open is never sent twice, and
                    // an icon's answer is already given; the next request starts a new helper.
                    shared.fail(h.generation);
                    if let Some(h) = helper.take() {
                        h.kill();
                    }
                    answered = true;
                    break;
                }
            }
        }
        if !answered {
            shared.give_up(&request);
        }
    }
    // The client is gone: dropping `helper` closes its stdin, and it exits.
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

/// Starts `exe --shell-host` with anonymous pipes for its stdin and stdout, no console window
/// and no busy cursor. Only the child's two pipe ends are inherited, by an explicit handle
/// list; the parent's copies of them are closed here. Returns the helper (its stdin's write
/// end) and its stdout's read end, or a Win32 error code.
fn start(exe: &Path) -> Result<(Helper, File), u32> {
    let (child_in, parent_in) = pipe()?;
    let (parent_out, child_out) = pipe()?;
    inheritable(&child_in)?;
    inheritable(&child_out)?;

    let mut line: Vec<u16> = quote(exe.as_os_str())
        .into_iter()
        .chain(format!(" {VERB}").encode_utf16())
        .chain(Some(0))
        .collect();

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
    // SAFETY: `line` is a writable NUL-terminated buffer; `si`, its attribute list and the
    // handles in it are live for the call.
    let ok = unsafe {
        CreateProcessW(
            ptr::null(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            ptr::null(),
            ptr::null(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    drop(list);
    // The child has its own copies now.
    drop(child_in);
    drop(child_out);
    // SAFETY: CreateProcessW gave us both handles, open and ours to close.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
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
