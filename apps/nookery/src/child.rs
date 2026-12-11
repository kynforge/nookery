//! Starting a child process that talks over anonymous pipes on its stdin and stdout, as the
//! shell helper's client starts its helpers: only the two pipe ends are inherited (an explicit
//! `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`), no console window, no busy cursor, and, with
//! `kill_with_parent`, a job object that ends the child when this process's handle to it
//! closes: when the [`Process`] is dropped, or when this process ends, crashed or killed.
//!
//! *(The UI plan put this in `crates/win`, shared with the shell helper's client. It lives here
//! for now, beside its one user, `ui_host`; the client keeps its own copy.)*

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    ResumeThread, STARTF_FORCEOFFFEEDBACK, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// A started child: its pipes, and the process itself.
pub struct Child {
    pub stdin: File,
    pub stdout: File,
    pub process: Process,
}

/// A started child's process. Dropping it closes its handles, and with them its job: a child
/// started with `kill_with_parent` ends then, if it hasn't already.
pub struct Process {
    pub pid: u32,
    handle: OwnedHandle,
    _job: Option<OwnedHandle>,
}

impl Process {
    /// Waits up to `wait` for the process to end. True if it has.
    pub fn wait(&self, wait: Duration) -> bool {
        let ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle(), ms) == WAIT_OBJECT_0 }
    }
}

/// Starts `exe args…` in `exe`'s folder, suspended until it is in its job, with anonymous
/// pipes for its stdin and stdout and nothing for stderr. Only those two pipe ends are
/// inherited; this process's copies of them are closed here.
pub fn spawn(exe: &Path, args: &[&str], kill_with_parent: bool) -> io::Result<Child> {
    let mut line: Vec<u16> = quote(exe.as_os_str());
    for arg in args {
        line.push(u16::from(b' '));
        line.extend(quote(OsStr::new(arg)));
    }
    line.push(0);
    let folder: Option<Vec<u16>> = exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect());
    let job = if kill_with_parent {
        Some(make_job()?)
    } else {
        None
    };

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
            ptr::null(),
            folder.as_ref().map_or(ptr::null(), |f| f.as_ptr()),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // The child has its own copies now.
    drop(list);
    drop(child_in);
    drop(child_out);
    // SAFETY: CreateProcessW gave us both handles, open and ours to close.
    let (handle, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
    if let Some(job) = &job {
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle.as_raw_handle()) } == 0 {
            let e = io::Error::last_os_error();
            // SAFETY: the process handle is open; it never ran.
            unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
            return Err(e);
        }
    }
    // SAFETY: the thread handle is open; the process was made suspended.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let e = io::Error::last_os_error();
        // SAFETY: the process handle is open.
        unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
        return Err(e);
    }
    Ok(Child {
        stdin: File::from(parent_in),
        stdout: File::from(parent_out),
        process: Process {
            pid: pi.dwProcessId,
            handle,
            _job: job,
        },
    })
}

/// A job that ends its processes when its last handle closes.
fn make_job() -> io::Result<OwnedHandle> {
    // SAFETY: no security attributes (not inheritable), no name.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle, ours.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: plain data; all zeros is valid.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// An anonymous pipe, (read end, write end), neither inheritable.
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 0,
    };
    let (mut read, mut write): (HANDLE, HANDLE) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the out pointers and attributes are live.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both handles are new, open and ours.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn inheritable(handle: &OwnedHandle) -> io::Result<()> {
    // SAFETY: the handle is open.
    let ok = unsafe {
        SetHandleInformation(
            handle.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A process-thread attribute list naming the only handles a child inherits.
struct AttributeList<'a> {
    buffer: Vec<u64>,
    _handles: &'a [HANDLE],
}

impl<'a> AttributeList<'a> {
    fn new(handles: &'a [HANDLE]) -> io::Result<AttributeList<'a>> {
        let mut size = 0usize;
        // SAFETY: asks for the size only; documented to fail with ERROR_INSUFFICIENT_BUFFER.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut list = AttributeList {
            buffer: vec![0u64; size.div_ceil(8)],
            _handles: handles,
        };
        // SAFETY: the buffer is at least `size` bytes and 8-aligned.
        if unsafe { InitializeProcThreadAttributeList(list.ptr(), 1, 0, &mut size) } == 0 {
            let e = io::Error::last_os_error();
            list.buffer.clear(); // nothing to delete
            return Err(e);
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
            return Err(io::Error::last_os_error());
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
fn quote(arg: &OsStr) -> Vec<u16> {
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

#[cfg(test)]
mod tests {
    use super::quote;
    use std::ffi::OsStr;

    fn q(s: &str) -> String {
        String::from_utf16(&quote(OsStr::new(s))).unwrap()
    }

    #[test]
    fn arguments_are_quoted_only_when_they_need_it() {
        assert_eq!(q("--window"), "--window");
        assert_eq!(q(r"C:\Program Files\a.exe"), r#""C:\Program Files\a.exe""#);
        assert_eq!(q(r#"a"b"#), r#""a\"b""#);
        assert_eq!(q(r"a b\"), r#""a b\\""#);
        assert_eq!(q(""), r#""""#);
    }
}
