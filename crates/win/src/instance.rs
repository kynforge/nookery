//! One copy of Nookery at a time. A second start asks the first to show itself, then exits.
//! `--release-all` and the uninstall hook ask a running copy to close and hold the lock until
//! they're done, so no engine runs beside them. Ported from 0.1.4's `SingleInstance.cs`.
//!
//! Names: mutex `Local\<name>.SingleInstance`, events `Local\<name>.Show` and
//! `Local\<name>.Exit` (both auto-reset).
//!
//! A Win32 mutex belongs to the thread that took it, and only that thread can release it.
//! `Instance` takes and releases it on its own waiting thread, so it can be dropped from any
//! thread, `on_exit` included. `InstanceGuard` is released by the thread that took it, so it
//! can't be sent to another.

use std::io;
use std::marker::PhantomData;
use std::path::Path;
use std::ptr;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, WAIT_ABANDONED_0, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, MUTEX_MODIFY_STATE, OpenMutexW, ReleaseMutex,
    SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

/// The running copy's hold on the lock, with its show and exit events watched on a thread.
pub struct Instance {
    stop: Arc<Handle>,
    thread: Option<JoinHandle<()>>,
    thread_id: ThreadId,
}

impl Instance {
    /// None when another copy holds the lock; that copy has been asked to show itself.
    /// `on_show` runs on each show request and `on_exit` on the first exit request, both on
    /// the waiting thread.
    pub fn acquire(
        name: &str,
        on_show: impl Fn() + Send + 'static,
        on_exit: impl Fn() + Send + 'static,
    ) -> io::Result<Option<Instance>> {
        let stop = Arc::new(Handle::new(unsafe {
            CreateEventW(ptr::null(), 0, 0, ptr::null())
        })?);
        let thread_stop = stop.clone();
        let name = name.to_owned();
        let (report, outcome) = mpsc::channel::<io::Result<bool>>();
        let thread = thread::Builder::new()
            .name("nookery-instance".into())
            .spawn(move || {
                let held = match take(&name) {
                    Ok(Some(held)) => held,
                    Ok(None) => {
                        let _ = report.send(Ok(false));
                        return;
                    }
                    Err(e) => {
                        let _ = report.send(Err(e));
                        return;
                    }
                };
                let _ = report.send(Ok(true));
                held.watch(&thread_stop, &on_show, &on_exit);
            })?;
        let thread_id = thread.thread().id();
        let got = outcome
            .recv()
            .map_err(|_| io::Error::other("the instance thread stopped"))?;
        match got {
            Ok(true) => Ok(Some(Instance {
                stop,
                thread: Some(thread),
                thread_id,
            })),
            Ok(false) => {
                let _ = thread.join();
                Ok(None)
            }
            Err(e) => {
                let _ = thread.join();
                Err(e)
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { SetEvent(self.stop.0) };
        // Dropped from `on_exit` (on the waiting thread itself): it releases the lock as soon
        // as the callback returns, and can't be waited for here.
        if thread::current().id() != self.thread_id
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// The lock held by `close_running`; no copy can start until it drops.
pub struct InstanceGuard {
    mutex: Handle,
    /// Released by the thread that took it.
    _not_send: PhantomData<*const ()>,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.mutex.0) };
    }
}

/// Asks a running copy to close, then holds the lock so none can start until the guard drops.
/// None if a copy is still running after `wait`. A copy that ended without releasing the lock
/// (it crashed) counts as closed.
pub fn close_running(name: &str, wait: Duration) -> io::Result<Option<InstanceGuard>> {
    let mutex =
        Handle::new(unsafe { CreateMutexW(ptr::null(), 0, wide(&mutex_name(name)).as_ptr()) })?;
    // Created if it isn't there yet, so a copy that has the lock but hasn't made its events
    // yet still sees the request. Kept open until the wait ends.
    let exit =
        Handle::new(unsafe { CreateEventW(ptr::null(), 0, 0, wide(&exit_name(name)).as_ptr()) })?;
    unsafe { SetEvent(exit.0) };
    let ms = u32::try_from(wait.as_millis()).unwrap_or(INFINITE - 1);
    match unsafe { WaitForSingleObject(mutex.0, ms) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED_0 => Ok(Some(InstanceGuard {
            mutex,
            _not_send: PhantomData,
        })),
        WAIT_TIMEOUT => Ok(None),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Whether a copy holds the lock now. Setup asks before an update, to start Nookery again
/// afterwards only if it was running. A lock its holder abandoned (it crashed) is free.
pub fn is_running(name: &str) -> bool {
    let Ok(mutex) = Handle::new(unsafe {
        OpenMutexW(
            SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
            0,
            wide(&mutex_name(name)).as_ptr(),
        )
    }) else {
        return false;
    };
    match unsafe { WaitForSingleObject(mutex.0, 0) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED_0 => {
            unsafe { ReleaseMutex(mutex.0) };
            false
        }
        _ => true,
    }
}

/// The instance name for a sandbox run: its own per sandbox folder, so sandbox runs never
/// meet the real Nookery or each other. Stable for a folder however it's written: relative or
/// absolute, any case, with or without a trailing separator.
pub fn sandbox_name(sandbox: &Path) -> String {
    let absolute = std::path::absolute(sandbox).unwrap_or_else(|_| sandbox.to_path_buf());
    let text = absolute
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_lowercase();
    // FNV-1a, 64-bit: the same in every build, so tests can work out a copy's name.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("Nookery.Sandbox.{hash:016x}")
}

fn mutex_name(name: &str) -> String {
    format!(r"Local\{name}.SingleInstance")
}

fn show_name(name: &str) -> String {
    format!(r"Local\{name}.Show")
}

fn exit_name(name: &str) -> String {
    format!(r"Local\{name}.Exit")
}

/// The lock and events, owned by the waiting thread.
struct Held {
    mutex: Handle,
    show: Handle,
    exit: Handle,
}

/// Takes the lock on this thread, or asks its holder to show itself and returns None.
fn take(name: &str) -> io::Result<Option<Held>> {
    let mutex =
        Handle::new(unsafe { CreateMutexW(ptr::null(), 0, wide(&mutex_name(name)).as_ptr()) })?;
    let show =
        Handle::new(unsafe { CreateEventW(ptr::null(), 0, 0, wide(&show_name(name)).as_ptr()) })?;
    match unsafe { WaitForSingleObject(mutex.0, 0) } {
        // An abandoned lock (its holder ended without releasing it) is ours now.
        WAIT_OBJECT_0 | WAIT_ABANDONED_0 => {}
        WAIT_TIMEOUT => {
            unsafe { SetEvent(show.0) };
            return Ok(None);
        }
        _ => return Err(io::Error::last_os_error()),
    }
    let exit = match Handle::new(unsafe {
        CreateEventW(ptr::null(), 0, 0, wide(&exit_name(name)).as_ptr())
    }) {
        Ok(exit) => exit,
        Err(e) => {
            unsafe { ReleaseMutex(mutex.0) };
            return Err(e);
        }
    };
    Ok(Some(Held { mutex, show, exit }))
}

impl Held {
    /// Waits for show and exit requests until `stop` is set, then releases the lock. Exit is
    /// passed on once, as 0.1.4 did. The lock lasts exactly as long as the `Instance`: a
    /// callback that panics, or a wait that fails, never lets it go early, or a second copy
    /// or a release could start beside a running engine.
    fn watch(self, stop: &Handle, on_show: &dyn Fn(), on_exit: &dyn Fn()) {
        let mut exit_pending = true;
        loop {
            let handles = [stop.0, self.show.0, self.exit.0];
            let count = if exit_pending { 3 } else { 2 };
            match unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, INFINITE) } {
                WAIT_OBJECT_0 => break,
                w if w == WAIT_OBJECT_0 + 1 => guarded(on_show),
                w if w == WAIT_OBJECT_0 + 2 => {
                    exit_pending = false;
                    guarded(on_exit);
                }
                // The wait failed: requests can't be watched any more, but the lock is kept
                // until the `Instance` drops.
                _ => {
                    wait_for_stop(stop);
                    break;
                }
            }
        }
        unsafe { ReleaseMutex(self.mutex.0) };
    }
}

/// Runs a callback, keeping a panic in it from ending the waiting thread (which would leave
/// the lock abandoned, so free, while this copy runs on).
fn guarded(callback: &dyn Fn()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback));
}

/// Blocks until `stop` is set. Should even that wait fail, it tries again a little later: this
/// runs only after something has already gone wrong, so the polling costs nothing normally.
fn wait_for_stop(stop: &Handle) {
    while unsafe { WaitForSingleObject(stop.0, INFINITE) } != WAIT_OBJECT_0 {
        thread::sleep(Duration::from_millis(100));
    }
}

/// A handle closed on drop.
struct Handle(HANDLE);

// Kernel handles can be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn new(h: HANDLE) -> io::Result<Handle> {
        if h.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
