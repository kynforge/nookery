//! Hides and shows desktop items by flipping only their Hidden flag. Nothing is moved, renamed
//! or deleted. The desktop is told straight away, so the icon disappears or reappears without
//! a refresh.

use crate::path;
use nookery_core::paths::PathSet;
use std::path::Path;
use std::{iter, ptr};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_BAD_PATHNAME,
    ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_DRIVE, ERROR_INVALID_HANDLE,
    ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NETWORK_ACCESS_DENIED,
    ERROR_NETWORK_UNREACHABLE, ERROR_NOT_READY, ERROR_PATH_NOT_FOUND, GetLastError,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FindClose,
    FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, GetFileAttributesW,
    INVALID_FILE_ATTRIBUTES, SetFileAttributesW, WIN32_FIND_DATAW,
};
use windows_sys::Win32::UI::Shell::{
    SHCNE_ID, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM, SHCNF_FLUSHNOWAIT, SHCNF_PATHW, SHChangeNotify,
};

/// What `set_hidden` did with each path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HideResult {
    /// Paths whose Hidden flag is now as asked.
    pub done: Vec<String>,
    /// Paths Windows wouldn't let this account change (shared desktop items).
    pub need_admin: Vec<String>,
    /// Paths that failed for another reason, with the Win32 error code.
    pub failed: Vec<(String, u32)>,
}

pub fn exists(path: &str) -> bool {
    attributes(path).is_ok()
}

pub fn is_hidden(path: &str) -> bool {
    attributes(path).is_ok_and(|a| a & FILE_ATTRIBUTE_HIDDEN != 0)
}

pub fn set_hidden(paths: &[String], hidden: bool) -> HideResult {
    let mut result = HideResult::default();
    let mut changed = Vec::new();
    for path in paths {
        match flip(path, hidden) {
            Ok(is_directory) => {
                changed.push((path.as_str(), is_directory));
                result.done.push(path.clone());
            }
            Err(ERROR_ACCESS_DENIED) => result.need_admin.push(path.clone()),
            Err(code) => result.failed.push((path.clone(), code)),
        }
    }
    announce(&changed);
    result
}

/// Tells Explorer these items (each with whether it is a folder) changed, then refreshes each
/// of their folders once at the end, not once per item, so hiding hundreds of items doesn't
/// redraw the desktop hundreds of times.
pub(crate) fn announce(changed: &[(&str, bool)]) {
    let mut folders = PathSet::new();
    for &(path, is_directory) in changed {
        let event = if is_directory {
            SHCNE_UPDATEDIR
        } else {
            SHCNE_UPDATEITEM
        };
        notify(event, path);
        if let Some(folder) = Path::new(path).parent().and_then(Path::to_str)
            && !folder.is_empty()
        {
            folders.insert(folder.into());
        }
    }
    for folder in &folders {
        notify(SHCNE_UPDATEDIR, folder.as_str());
    }
}

/// The item's own attributes (a link's, not its target's), or the Win32 error code.
pub(crate) fn attributes(path: &str) -> Result<u32, u32> {
    attributes_of(&path::checked(path)?)
}

/// As `attributes`, for a name already made by `path::checked`.
///
/// When `GetFileAttributesW` fails for a reason other than the item or its path being out of
/// reach, the attributes are read from the folder listing instead, as .NET (and so 0.1.4)
/// does. A file waiting to be deleted refuses `GetFileAttributesW` with access denied but is
/// still listed, so it still counts as present and keeps its Hidden flag.
fn attributes_of(name: &[u16]) -> Result<u32, u32> {
    // SAFETY: `name` is a live NUL-terminated UTF-16 string.
    let attributes = unsafe { GetFileAttributesW(name.as_ptr()) };
    if attributes != INVALID_FILE_ATTRIBUTES {
        return Ok(attributes);
    }
    // SAFETY: no preconditions; it reads this thread's last error.
    let code = unsafe { GetLastError() };
    if is_out_of_reach(code) {
        return Err(code);
    }
    listed_attributes(name).ok_or(code)
}

/// Errors that mean the item or its path can't be reached, so a listing would say the same.
/// The list is .NET's `IsPathUnreachableError`.
fn is_out_of_reach(code: u32) -> bool {
    matches!(
        code,
        ERROR_FILE_NOT_FOUND
            | ERROR_PATH_NOT_FOUND
            | ERROR_NOT_READY
            | ERROR_INVALID_NAME
            | ERROR_BAD_PATHNAME
            | ERROR_BAD_NETPATH
            | ERROR_BAD_NET_NAME
            | ERROR_INVALID_PARAMETER
            | ERROR_NETWORK_UNREACHABLE
            | ERROR_NETWORK_ACCESS_DENIED
            | ERROR_INVALID_HANDLE
            | ERROR_FILENAME_EXCED_RANGE
            | ERROR_INVALID_DRIVE
    )
}

/// The item's attributes as its folder lists them, or `None`. A name ending in a separator,
/// or whose last part holds a wildcard (which would list other items; `<`, `>` and `"` are
/// wildcards to NTFS too), is never looked up.
fn listed_attributes(name: &[u16]) -> Option<u32> {
    let text = &name[..name.len() - 1]; // without the NUL
    let last = text
        .iter()
        .rposition(|&c| c == u16::from(b'\\') || c == u16::from(b'/'))
        .map_or(text, |i| &text[i + 1..]);
    let wildcard = |c: u16| u8::try_from(c).is_ok_and(|b| b"*?<>\"".contains(&b));
    if last.is_empty() || last.iter().any(|&c| wildcard(c)) {
        return None;
    }
    // SAFETY: WIN32_FIND_DATAW is plain data; all zeros is a valid value.
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is a live NUL-terminated UTF-16 string and `data` is the right struct for
    // FindExInfoBasic; the filter and flags are unused.
    let handle = unsafe {
        FindFirstFileExW(
            name.as_ptr(),
            FindExInfoBasic,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            ptr::null(),
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `handle` is a live search handle from FindFirstFileExW, closed once.
    unsafe { FindClose(handle) };
    Some(data.dwFileAttributes)
}

/// Sets or clears Hidden and leaves every other attribute as it was. Returns whether the item
/// is a folder. A file waiting to be deleted is found (see `attributes_of`) but can't be
/// changed: Windows answers access denied, so it lands in `need_admin`, as in 0.1.4.
fn flip(path: &str, hidden: bool) -> Result<bool, u32> {
    let name = path::checked(path)?;
    let attributes = attributes_of(&name)?;
    let wanted = if hidden {
        attributes | FILE_ATTRIBUTE_HIDDEN
    } else {
        attributes & !FILE_ATTRIBUTE_HIDDEN
    };
    if wanted != attributes {
        // SetFileAttributesW documents NORMAL, not 0, for "no attributes" (0 works too today).
        let wanted = if wanted == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            wanted
        };
        // SAFETY: `name` is a live NUL-terminated UTF-16 string.
        if unsafe { SetFileAttributesW(name.as_ptr(), wanted) } == 0 {
            // SAFETY: as above.
            return Err(unsafe { GetLastError() });
        }
    }
    Ok(attributes & FILE_ATTRIBUTE_DIRECTORY != 0)
}

/// Tells Explorer an item or folder changed, so the desktop shows or drops its icon now. The
/// shell gets the plain path, never a `\\?\` one.
fn notify(event: SHCNE_ID, path: &str) {
    let plain: Vec<u16> = path.encode_utf16().chain(iter::once(0)).collect();
    // SAFETY: `plain` is a live NUL-terminated UTF-16 string, as SHCNF_PATHW says; the second
    // item is unused and null.
    unsafe {
        SHChangeNotify(
            event as i32,
            SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
            plain.as_ptr().cast(),
            ptr::null(),
        )
    };
}

#[cfg(test)]
mod tests {
    use super::listed_attributes;
    use crate::path::wide;
    use std::fs;

    #[test]
    fn a_listing_never_looks_up_a_wildcard_or_a_folder_ending_in_a_separator() {
        let dir = tempfile::Builder::new()
            .prefix("nookery-hider-")
            .tempdir()
            .unwrap();
        let root = dir.path().to_str().unwrap();
        fs::write(format!(r"{root}\abc.txt"), "x").unwrap();
        fs::create_dir(format!(r"{root}\sub")).unwrap();

        assert!(listed_attributes(&wide(&format!(r"{root}\abc.txt"))).is_some());
        for name in [
            r"a*.txt",
            r"ab?.txt",
            r"a<",
            r"abc>txt",
            "abc\".txt",
            r"sub\",
        ] {
            assert_eq!(
                listed_attributes(&wide(&format!(r"{root}\{name}"))),
                None,
                "{name}"
            );
        }
    }
}
