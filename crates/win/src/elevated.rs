//! Shared (public) desktop items belong to every account, so changing them needs admin
//! rights. Nookery batches them into one run of itself as administrator,
//! `nookery.exe --set-hidden <list file>`, behind a single UAC prompt. Each line of the list
//! is `hide` or `show`, a tab, and a path.
//!
//! The helper changes only items directly in a desktop folder, and only their Hidden flag. It
//! runs with more rights than the app that wrote the list, so it also refuses anything an app
//! without those rights could have pointed elsewhere: an item that is itself a link (a
//! junction or symlink), and an item whose path passes through one. Each item is checked and
//! changed through one open handle, so it can't be swapped between the check and the change.
//! Hard links are refused too. Where the user Desktop folder lives is the user's to set, so
//! the helper's caller passes `DesktopFolders::current_for_admin`, which leaves out a user
//! Desktop that isn't inside the user's profile folder.

use crate::desktop_folders::DesktopFolders;
use crate::hider;
use crate::path;
use nookery_core::items::elevated_allowed;
use nookery_core::paths::same;
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;
use std::{fs, iter, mem, ptr};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, MAX_PATH,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
    FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo, FileBasicInfo, FileStandardInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING,
    SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

pub const VERB: &str = "--set-hidden";

/// How a run of the helper ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The user said no to the UAC prompt.
    Declined,
    Failed,
    /// The prompt wasn't answered by the deadline ([`run_until`]). Its waiting thread was
    /// left behind; the list file is gone.
    Unanswered,
}

/// Exit codes of `handle`.
const DONE: i32 = 0;
const FAILED: i32 = 1;
const MALFORMED: i32 = 2;
const LEFT_ALONE: i32 = 3;

/// Writes the list for one run: UTF-8 without a BOM, one `hide` or `show` line per path. A
/// path holding a line break or tab would read back as something else, so it is an error and
/// nothing is written.
pub fn write_request(list_file: &Path, hide: &[String], show: &[String]) -> io::Result<()> {
    let text = request_text(hide, show)?;
    let mut file = fs::File::create(list_file)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// The list's text, as [`write_request`] writes it.
fn request_text(hide: &[String], show: &[String]) -> io::Result<String> {
    let mut text = String::new();
    for (action, paths) in [("hide", hide), ("show", show)] {
        for path in paths {
            if path.contains(['\r', '\n', '\t']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a path holds a line break or tab",
                ));
            }
            text.push_str(action);
            text.push('\t');
            text.push_str(path);
            text.push_str("\r\n");
        }
    }
    Ok(text)
}

/// The list file for one run, in a folder of the caller's, under a new random name. It is
/// deleted when this drops, on every way out of a run: the elevated child may still be
/// reading it then (after a deadline), and its open handle shares delete, so that's fine.
struct ListFile(PathBuf);

impl ListFile {
    /// Writes the list into a new file in `folder`. Never opens a file that was already there.
    fn write(folder: &Path, hide: &[String], show: &[String]) -> io::Result<ListFile> {
        let text = request_text(hide, show)?;
        let path = folder.join(format!("nookery-{}.txt", random_hex()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let list = ListFile(path);
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(list)
    }
}

impl Drop for ListFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Reads the list without following a link: the list must be a plain file, not a junction
/// or symbolic link (or any other reparse point), a folder, or a file with a second name.
/// Its writer runs with fewer rights than the helper, and could otherwise point it at a file
/// of another account's.
fn read_list(list: &str) -> Option<String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(list)
        .ok()?;
    let handle = file.as_raw_handle();
    let tag: FILE_ATTRIBUTE_TAG_INFO = info_of(handle, FileAttributeTagInfo).ok()?;
    if tag.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return None;
    }
    let standard: FILE_STANDARD_INFO = info_of(handle, FileStandardInfo).ok()?;
    if standard.NumberOfLinks != 1 {
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Some(text)
}

/// The helper's side, run before anything else. `args` excludes the program name. Returns
/// the exit code: 0 done; 1 something failed; 2 a malformed request; 3 part of the list
/// wasn't Nookery's to change, and was left alone.
pub fn handle(args: &[String], folders: &DesktopFolders) -> i32 {
    let [verb, list] = args else {
        return MALFORMED;
    };
    if verb != VERB {
        return MALFORMED;
    }
    let Some(text) = read_list(list) else {
        return MALFORMED;
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let lines: Vec<&str> = text.split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
    let roots = folders.all().map(str::to_owned);
    let hide = elevated_allowed(&requested(&lines, "hide"), &roots);
    let show = elevated_allowed(&requested(&lines, "show"), &roots);

    let mut changed = Vec::new();
    let mut refused = 0;
    let mut failed = 0;
    for (paths, hidden) in [(&hide, true), (&show, false)] {
        for path in paths.iter().filter(|p| hider::exists(p)) {
            match set_hidden_unlinked(path, hidden) {
                Ok(Some(is_directory)) => changed.push((path.as_str(), is_directory)),
                Ok(None) => refused += 1,
                Err(_) => failed += 1,
            }
        }
    }
    hider::announce(&changed);

    if failed > 0 {
        FAILED
    } else if hide.len() + show.len() - refused == lines.len() {
        DONE
    } else {
        LEFT_ALONE
    }
}

/// Asks Windows to run the helper as administrator, once for both lists, and waits for it.
/// `exe` is Nookery's own executable. `log` gets a message and a Win32 error code. The list
/// file, in `%TEMP%`, is always deleted before this returns.
pub fn run(
    exe: &Path,
    hide: &[String],
    show: &[String],
    log: &dyn Fn(&str, Option<u32>),
) -> Outcome {
    run_with(&std::env::temp_dir(), hide, show, log, |list| {
        start_and_wait(exe, list, log)
    })
}

/// As [`run`], giving up on an unanswered prompt at `deadline` when there is one: the prompt
/// is then waited for on its own thread, which is left behind, and this returns
/// [`Outcome::Unanswered`]. The list file is deleted as this returns, either way.
pub fn run_until(
    exe: &Path,
    hide: &[String],
    show: &[String],
    deadline: Option<Instant>,
    log: fn(&str, Option<u32>),
) -> Outcome {
    let Some(deadline) = deadline else {
        return run(exe, hide, show, &log);
    };
    let exe = exe.to_owned();
    run_with_deadline(
        &std::env::temp_dir(),
        hide,
        show,
        deadline,
        log,
        move |list| start_and_wait(&exe, &list, &log),
    )
}

/// [`run`]'s steps with the list written in `temp` and `start` standing in for the prompt and
/// the wait (tests use these, as the prompt can't be answered there). `start` gets the list
/// file's path; the file is deleted after it returns, however it went. With nothing to hide
/// or show, nothing is written or started.
pub fn run_with(
    temp: &Path,
    hide: &[String],
    show: &[String],
    log: &dyn Fn(&str, Option<u32>),
    start: impl FnOnce(&Path) -> Outcome,
) -> Outcome {
    if hide.is_empty() && show.is_empty() {
        return Outcome::Done;
    }
    match ListFile::write(temp, hide, show) {
        Ok(list) => start(&list.0),
        Err(e) => {
            log(
                "Couldn't write the admin helper's list.",
                e.raw_os_error().map(|c| c as u32),
            );
            Outcome::Failed
        }
    }
}

/// [`run_until`]'s steps with a deadline, as [`run_with`]: `start` runs on its own thread,
/// and if it hasn't returned by `deadline` it is left behind, the list file is deleted, and
/// this returns [`Outcome::Unanswered`].
pub fn run_with_deadline(
    temp: &Path,
    hide: &[String],
    show: &[String],
    deadline: Instant,
    log: fn(&str, Option<u32>),
    start: impl FnOnce(PathBuf) -> Outcome + Send + 'static,
) -> Outcome {
    run_with(temp, hide, show, &log, |list| {
        let (send, receive) = mpsc::channel();
        let path = list.to_owned();
        let spawned = std::thread::Builder::new()
            .name("nookery-admin-prompt".into())
            .spawn(move || {
                let _ = send.send(start(path));
            });
        if let Err(e) = spawned {
            log(
                "Couldn't start the admin helper's waiting thread.",
                e.raw_os_error().map(|c| c as u32),
            );
            return Outcome::Failed;
        }
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => Outcome::Unanswered,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                log("The admin helper's waiting thread stopped.", None);
                Outcome::Failed
            }
        }
    })
}

fn requested(lines: &[&str], action: &str) -> Vec<String> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix(action)?.strip_prefix('\t'))
        .map(str::to_owned)
        .collect()
}

/// Sets or clears Hidden on `path` through one handle, leaving every other attribute alone.
/// `Ok(Some(is_directory))` when done; `Ok(None)` when refused because the item is a link or
/// is reached through one; `Err` with the Win32 error code otherwise.
fn set_hidden_unlinked(path: &str, hidden: bool) -> Result<Option<bool>, u32> {
    let handle = OwnedHandle::open(path)?;
    let tag: FILE_ATTRIBUTE_TAG_INFO = handle.info(FileAttributeTagInfo)?;
    if tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && is_name_surrogate(tag.ReparseTag) {
        return Ok(None); // a junction or symlink
    }
    // A hard link is another name for a file that may live anywhere on the drive, perhaps one
    // this account can't change.
    let standard: FILE_STANDARD_INFO = handle.info(FileStandardInfo)?;
    if standard.NumberOfLinks > 1 {
        return Ok(None);
    }
    // The path Windows actually opened must be the one asked for, so no part of it was a
    // link. This also refuses short (8.3) names, which the list never holds.
    match handle.final_path() {
        Some(opened) if same(&opened, path::trim_ending_separator(path)) => {}
        Some(_) => return Ok(None),
        None => return Err(last_error()),
    }
    let mut basic: FILE_BASIC_INFO = handle.info(FileBasicInfo)?;
    let attributes = basic.FileAttributes;
    let wanted = if hidden {
        attributes | FILE_ATTRIBUTE_HIDDEN
    } else {
        attributes & !FILE_ATTRIBUTE_HIDDEN
    };
    if wanted != attributes {
        // Zero times mean "leave as they are"; zero attributes would too, so none is NORMAL.
        basic.CreationTime = 0;
        basic.LastAccessTime = 0;
        basic.LastWriteTime = 0;
        basic.ChangeTime = 0;
        basic.FileAttributes = if wanted == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            wanted
        };
        // SAFETY: the handle is open with FILE_WRITE_ATTRIBUTES, and `basic` is live and its
        // size given.
        let ok = unsafe {
            SetFileInformationByHandle(
                handle.0,
                FileBasicInfo,
                (&raw const basic).cast(),
                mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
    }
    Ok(Some(attributes & FILE_ATTRIBUTE_DIRECTORY != 0))
}

/// Junctions and symlinks are "name surrogates": they stand for another place. Other
/// reparse points (cloud placeholders, deduplicated files) are the item itself.
fn is_name_surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

fn start_and_wait(exe: &Path, list: &Path, log: &dyn Fn(&str, Option<u32>)) -> Outcome {
    let (Some(exe), Some(list)) = (exe.to_str(), list.to_str()) else {
        log("The admin helper's paths aren't valid Unicode.", None);
        return Outcome::Failed;
    };
    let file = wide_plain(exe);
    let parameters = wide_plain(&format!("{VERB} \"{list}\""));
    let verb = wide_plain("runas");
    // SAFETY: SHELLEXECUTEINFOW is plain data; all zeros is a valid value.
    let mut info: SHELLEXECUTEINFOW = unsafe { mem::zeroed() };
    info.cbSize = mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = SW_HIDE;

    // ShellExecuteEx may hand the work to shell extensions, which want COM. Initialising can
    // fail if this thread already chose another model; the call still works then.
    // SAFETY: no reserved pointer; balanced below only when it succeeded.
    let com = unsafe {
        CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: `info` and the strings it points to are live for the call.
    let started = unsafe { ShellExecuteExW(&mut info) } != 0;
    let error = last_error();
    if com >= 0 {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    if !started {
        if error == ERROR_CANCELLED {
            return Outcome::Declined;
        }
        log("Couldn't start the admin helper.", Some(error));
        return Outcome::Failed;
    }
    if info.hProcess.is_null() {
        log(
            "The admin helper started without a process to wait for.",
            None,
        );
        return Outcome::Failed;
    }
    let process = OwnedHandle(info.hProcess);
    // SAFETY: the process handle is open.
    if unsafe { WaitForSingleObject(process.0, INFINITE) } != WAIT_OBJECT_0 {
        log("Couldn't wait for the admin helper.", Some(last_error()));
        return Outcome::Failed;
    }
    let mut code = 0u32;
    // SAFETY: the process handle is open and `code` is live.
    if unsafe { GetExitCodeProcess(process.0, &mut code) } == 0 {
        log(
            "Couldn't read the admin helper's exit code.",
            Some(last_error()),
        );
        return Outcome::Failed;
    }
    if code == 0 {
        Outcome::Done
    } else {
        log("The admin helper reported a problem.", Some(code));
        Outcome::Failed
    }
}

/// A NUL-terminated UTF-16 string, with no long-path prefix (for the shell).
fn wide_plain(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(iter::once(0)).collect()
}

fn last_error() -> u32 {
    // SAFETY: no preconditions; it reads this thread's last error.
    unsafe { GetLastError() }
}

fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let state = RandomState::new();
    let part = |salt: u64| {
        let mut h = state.build_hasher();
        h.write_u64(salt);
        h.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}

/// One of the plain-data information classes of `GetFileInformationByHandleEx`, for an open
/// `handle`. Callers pass a plain-data struct `T` matching `class`.
fn info_of<T>(handle: HANDLE, class: i32) -> Result<T, u32> {
    // SAFETY: `T` is a plain-data struct matching `class`; all zeros is valid.
    let mut value: T = unsafe { mem::zeroed() };
    // SAFETY: the handle is open and `value` is live and its size given.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            (&raw mut value).cast(),
            mem::size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(last_error())
    } else {
        Ok(value)
    }
}

/// An open handle, closed when dropped.
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Opens the item itself, never what a link points to, to read and write its attributes.
    fn open(path: &str) -> Result<Self, u32> {
        let name = path::checked(path)?;
        // SAFETY: `name` is a live NUL-terminated UTF-16 string; no security attributes or
        // template.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(last_error())
        } else {
            Ok(Self(handle))
        }
    }

    /// One of the plain-data information classes of `GetFileInformationByHandleEx`.
    fn info<T>(&self, class: i32) -> Result<T, u32> {
        info_of(self.0, class)
    }

    /// The path Windows opened, without the `\\?\` prefix it gives.
    fn final_path(&self) -> Option<String> {
        let mut buffer = vec![0u16; MAX_PATH as usize];
        for _ in 0..4 {
            // SAFETY: the handle is open and the buffer is live and holds `buffer.len()`.
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    self.0,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
                )
            } as usize;
            if len == 0 {
                return None;
            }
            if len < buffer.len() {
                let found = String::from_utf16(&buffer[..len]).ok()?;
                return Some(if let Some(rest) = found.strip_prefix(r"\\?\UNC\") {
                    format!(r"\\{rest}")
                } else if let Some(rest) = found.strip_prefix(r"\\?\") {
                    rest.to_owned()
                } else {
                    found
                });
            }
            buffer.resize(len.max(buffer.len() + 1), 0);
        }
        None
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::is_name_surrogate;

    #[test]
    fn junctions_and_symlinks_are_name_surrogates_and_cloud_files_are_not() {
        assert!(is_name_surrogate(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT (junction)
        assert!(is_name_surrogate(0xA000_000C)); // IO_REPARSE_TAG_SYMLINK
        assert!(!is_name_surrogate(0x9000_601A)); // IO_REPARSE_TAG_CLOUD_6 (OneDrive)
        assert!(!is_name_surrogate(0x8000_0013)); // IO_REPARSE_TAG_DEDUP
    }
}
