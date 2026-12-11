//! Hides and shows desktop items by flipping only their Hidden flag. Nothing is moved, renamed
//! or deleted. The desktop is told straight away, so the icon disappears or reappears without
//! a refresh.

use crate::path;
use nookery_core::paths::PathSet;
use std::path::Path;
use std::{iter, ptr};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, GetFileAttributesW,
    INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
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
    let mut folders = PathSet::new();
    for path in paths {
        match flip(path, hidden) {
            Ok(is_directory) => {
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
                result.done.push(path.clone());
            }
            Err(ERROR_ACCESS_DENIED) => result.need_admin.push(path.clone()),
            Err(code) => result.failed.push((path.clone(), code)),
        }
    }
    // Each folder is refreshed once at the end, not once per item, so hiding hundreds of items
    // doesn't redraw the desktop hundreds of times.
    for folder in &folders {
        notify(SHCNE_UPDATEDIR, folder.as_str());
    }
    result
}

/// The item's own attributes (a link's, not its target's), or the Win32 error code.
pub(crate) fn attributes(path: &str) -> Result<u32, u32> {
    attributes_of(&path::checked(path)?)
}

/// As `attributes`, for a name already made by `path::checked`.
fn attributes_of(name: &[u16]) -> Result<u32, u32> {
    // SAFETY: `name` is a live NUL-terminated UTF-16 string.
    let attributes = unsafe { GetFileAttributesW(name.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        // SAFETY: no preconditions; it reads this thread's last error.
        Err(unsafe { GetLastError() })
    } else {
        Ok(attributes)
    }
}

/// Sets or clears Hidden and leaves every other attribute as it was. Returns whether the item
/// is a folder.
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
