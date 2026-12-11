//! Reports items appearing, disappearing and being renamed in the desktop folders (or any
//! folders). Attribute changes, Nookery's own hiding included, aren't reported. One thread
//! watches every folder; callbacks arrive on that thread.

use nookery_core::paths::same;
use std::path::Path;
use std::thread::JoinHandle;
use std::{io, mem, ptr, slice, thread};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ACTION_ADDED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME,
    FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopChangeKind {
    Created,
    Deleted,
    Renamed,
    /// The watcher lost track (its buffer overflowed, or the folder can't be read): look at
    /// the folder again. The change's path is the folder.
    Rescan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopChange {
    pub kind: DesktopChangeKind,
    pub path: String,
    /// For a rename, the item's previous path.
    pub old_path: Option<String>,
}

impl DesktopChange {
    fn new(kind: DesktopChangeKind, path: String, old_path: Option<String>) -> Self {
        Self {
            kind,
            path,
            old_path,
        }
    }
}

/// Watches until dropped. Dropping stops the thread and waits for it to finish, so never drop
/// it from its own callback, or while holding a lock the callback takes. A callback that
/// panics ends the watching.
pub struct DesktopWatcher {
    stop: Event,
    thread: Option<JoinHandle<()>>,
}

/// 64 KiB per folder, as 0.1.4 asked of .NET. `u32`s keep it aligned for the records.
const BUFFER_WORDS: usize = 64 * 1024 / 4;
/// One wait covers 64 handles, one of them the stop event.
pub const MAX_FOLDERS: usize = 63;
const WANTED: u32 = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;

impl DesktopWatcher {
    /// Watches each of `folders` that exists, once however it is spelled. At most
    /// `MAX_FOLDERS` distinct folders: one thread waits on them all.
    pub fn start(
        folders: &[String],
        on_change: Box<dyn Fn(DesktopChange) + Send>,
    ) -> io::Result<DesktopWatcher> {
        let mut distinct: Vec<&str> = Vec::new();
        for folder in folders {
            if Path::new(folder).is_dir() && !distinct.iter().any(|d| same(d, folder)) {
                distinct.push(folder);
            }
        }
        if distinct.len() > MAX_FOLDERS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many folders for one watcher",
            ));
        }
        let mut watches = Vec::new();
        for folder in distinct {
            let mut watch = Watch::open(folder)?;
            watch.read()?;
            watches.push(watch);
        }
        let stop = Event::new()?;
        let thread_stop = Sendable(stop.0);
        let thread = thread::Builder::new()
            .name("desktop watcher".into())
            .spawn(move || {
                let stop = thread_stop;
                watch_until_stopped(watches, stop.0, &*on_change);
            })?;
        Ok(DesktopWatcher {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for DesktopWatcher {
    fn drop(&mut self) {
        // SAFETY: the event is open until `self.stop` drops, after the thread has finished.
        unsafe { SetEvent(self.stop.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch_until_stopped(mut watches: Vec<Watch>, stop: HANDLE, on_change: &dyn Fn(DesktopChange)) {
    loop {
        let mut handles: Vec<HANDLE> = watches.iter().map(|w| w.event.0).collect();
        handles.push(stop);
        // SAFETY: every handle in the list is an open event, live for the call.
        let woke =
            unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
        if woke == WAIT_FAILED {
            return;
        }
        let index = woke.wrapping_sub(WAIT_OBJECT_0) as usize;
        if index >= watches.len() {
            return; // the stop event, or an abandoned wait
        }
        let watch = &mut watches[index];
        let changes = watch.finish();
        for change in changes {
            on_change(change);
        }
        if watch.read().is_err() {
            // The folder can no longer be watched (deleted, or its drive went away): say so
            // once, then leave it.
            on_change(DesktopChange::new(
                DesktopChangeKind::Rescan,
                watch.folder.clone(),
                None,
            ));
            watches.remove(index);
        }
    }
    // Each `Watch` cancels its read and waits for it as it drops.
}

/// One folder: its handle, a read in flight, and the buffer that read fills.
struct Watch {
    folder: String,
    directory: HANDLE,
    event: Event,
    /// Boxed so their addresses stay put while a read is in flight.
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u32]>,
    reading: bool,
    /// A rename's old name, waiting for its new one.
    renamed_from: Option<String>,
}

impl Watch {
    fn open(folder: &str) -> io::Result<Self> {
        let name = crate::path::wide(folder);
        // SAFETY: `name` is a live NUL-terminated UTF-16 string; no security attributes or
        // template.
        let directory = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if directory == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let event = match Event::new() {
            Ok(e) => e,
            Err(e) => {
                // SAFETY: the handle was opened above and is closed once.
                unsafe { CloseHandle(directory) };
                return Err(e);
            }
        };
        // SAFETY: OVERLAPPED is plain data; all zeros is a valid value.
        let mut overlapped: Box<OVERLAPPED> = Box::new(unsafe { mem::zeroed() });
        overlapped.hEvent = event.0;
        Ok(Self {
            folder: folder.to_owned(),
            directory,
            event,
            overlapped,
            buffer: vec![0u32; BUFFER_WORDS].into_boxed_slice(),
            reading: false,
            renamed_from: None,
        })
    }

    /// Starts the next read.
    fn read(&mut self) -> io::Result<()> {
        // SAFETY: the event is open.
        unsafe { ResetEvent(self.event.0) };
        // SAFETY: the handle is open for listing with FILE_FLAG_OVERLAPPED; the buffer and
        // OVERLAPPED are boxed and outlive the read, which `finish` or `drop` waits for.
        let ok = unsafe {
            ReadDirectoryChangesW(
                self.directory,
                self.buffer.as_mut_ptr().cast(),
                (self.buffer.len() * 4) as u32,
                0,
                WANTED,
                ptr::null_mut(),
                &mut *self.overlapped,
                None,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.reading = true;
        Ok(())
    }

    /// Collects the finished read's changes. An overflow or error is a `Rescan`.
    fn finish(&mut self) -> Vec<DesktopChange> {
        let mut bytes = 0u32;
        // SAFETY: a read was started with this OVERLAPPED on this handle. Its event is set,
        // so the read has finished and waiting for it returns at once; waiting means a second
        // read can never be started over one still running.
        let ok = unsafe { GetOverlappedResult(self.directory, &*self.overlapped, &mut bytes, 1) };
        self.reading = false;
        if ok == 0 || bytes == 0 {
            // ERROR_NOTIFY_ENUM_DIR, or no room to say what changed: look again.
            self.renamed_from = None;
            return vec![DesktopChange::new(
                DesktopChangeKind::Rescan,
                self.folder.clone(),
                None,
            )];
        }
        // SAFETY: the read wrote `bytes` bytes into the buffer, which is u32-aligned.
        let filled =
            unsafe { slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), bytes as usize) };
        let mut changes = Vec::new();
        for (action, name) in records(filled) {
            let path = join(&self.folder, &name);
            if let Some(old) = self.renamed_from.take() {
                if action == FILE_ACTION_RENAMED_NEW_NAME {
                    changes.push(DesktopChange::new(
                        DesktopChangeKind::Renamed,
                        path,
                        Some(old),
                    ));
                    continue;
                }
                // The new name never came (renamed into a folder not watched): it left.
                changes.push(DesktopChange::new(DesktopChangeKind::Deleted, old, None));
            }
            match action {
                FILE_ACTION_ADDED => {
                    changes.push(DesktopChange::new(DesktopChangeKind::Created, path, None))
                }
                FILE_ACTION_REMOVED => {
                    changes.push(DesktopChange::new(DesktopChangeKind::Deleted, path, None))
                }
                FILE_ACTION_RENAMED_OLD_NAME => self.renamed_from = Some(path),
                // A new name without an old one: it arrived.
                FILE_ACTION_RENAMED_NEW_NAME => {
                    changes.push(DesktopChange::new(DesktopChangeKind::Created, path, None))
                }
                _ => {}
            }
        }
        changes
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.reading {
            let mut bytes = 0u32;
            // SAFETY: the read in flight uses this handle and OVERLAPPED; after cancelling,
            // waiting for it ensures Windows no longer writes into the buffer before it is
            // freed.
            unsafe {
                CancelIoEx(self.directory, &*self.overlapped);
                GetOverlappedResult(self.directory, &*self.overlapped, &mut bytes, 1);
            }
        }
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.directory) };
    }
}

/// The (action, name) of each FILE_NOTIFY_INFORMATION record in `filled`.
fn records(filled: &[u8]) -> Vec<(u32, String)> {
    let header = mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + header <= filled.len() {
        let word = |offset: usize| {
            let b = &filled[at + offset..at + offset + 4];
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        };
        let next = word(mem::offset_of!(FILE_NOTIFY_INFORMATION, NextEntryOffset)) as usize;
        let action = word(mem::offset_of!(FILE_NOTIFY_INFORMATION, Action));
        let length = word(mem::offset_of!(FILE_NOTIFY_INFORMATION, FileNameLength)) as usize;
        let start = at + header;
        let Some(name_bytes) = filled.get(start..start + length) else {
            break;
        };
        let units: Vec<u16> = name_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        out.push((action, String::from_utf16_lossy(&units)));
        if next == 0 {
            break;
        }
        at += next;
    }
    out
}

fn join(folder: &str, name: &str) -> String {
    if folder.ends_with(['\\', '/']) {
        format!("{folder}{name}")
    } else {
        format!(r"{folder}\{name}")
    }
}

/// A manual-reset event, closed when dropped.
struct Event(HANDLE);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: no security attributes or name; manual reset, not signalled.
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

/// A raw handle moved to the watcher thread. The stop event stays open until the watcher has
/// joined that thread.
struct Sendable(HANDLE);
// SAFETY: kernel handles may be used from any thread; see the type's comment for lifetime.
unsafe impl Send for Sendable {}
// SAFETY: as for `Sendable`: the thread owns every `Watch` it is given and nothing else
// touches them.
unsafe impl Send for Watch {}

#[cfg(test)]
mod tests {
    use super::records;

    fn record(next: u32, action: u32, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut out = Vec::new();
        out.extend(next.to_le_bytes());
        out.extend(action.to_le_bytes());
        out.extend(((units.len() * 2) as u32).to_le_bytes());
        for u in units {
            out.extend(u.to_le_bytes());
        }
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out
    }

    #[test]
    fn records_are_read_in_order_and_a_cut_short_one_is_dropped() {
        let length = record(0, 4, "ä.txt").len() as u32;
        let mut filled = record(length, 4, "ä.txt");
        filled.extend(record(0, 5, "b.txt"));

        assert_eq!(
            records(&filled),
            vec![(4, "ä.txt".to_owned()), (5, "b.txt".to_owned())]
        );
        let cut = &filled[..filled.len() - 4];
        assert_eq!(records(cut), vec![(4, "ä.txt".to_owned())]);
    }
}
