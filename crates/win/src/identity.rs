//! A file's permanent identity on its volume (volume serial + NTFS file id), which survives
//! renames and moves on the same drive. Nookery records it for every item it hides, so if an
//! item is renamed or moved behind its back (by another app, while Nookery wasn't running, by
//! OneDrive moving the Desktop folder) it can still find it and show it again.

use crate::hider;
use crate::path::{self, trim_ending_separator};
use nookery_core::paths::same;
use std::cmp::Reverse;
use std::path::Path;
use std::{mem, ptr};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_DESCRIPTOR,
    FILE_ID_DESCRIPTOR_0, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdType, GetFileInformationByHandle,
    GetFinalPathNameByHandleW, OPEN_EXISTING, OpenFileById, VOLUME_NAME_DOS,
};

const SHARE_ALL: FILE_SHARE_MODE = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// Folders need backup semantics to be opened at all. Links (junctions, symlinks, cloud
/// placeholders) are opened themselves rather than followed, so a link on the desktop is
/// identified and found as the link, never as the folder it points to, and a cloud-only file
/// is never downloaded.
const OPEN_FLAGS: FILE_FLAGS_AND_ATTRIBUTES =
    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;

/// Where an item is now (`Found`), that it no longer exists (`Gone`), or that Nookery can't
/// tell from here (`Unknown`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Found(String),
    Gone,
    Unknown,
}

/// `"volume:fileid"` in hex, as 0.1.4 wrote it, or `None` if the item can't be opened.
pub fn of(path: &str) -> Option<String> {
    let handle = open(path)?;
    let info = info(&handle)?;
    Some(format!(
        "{:08X}:{:016X}",
        info.dwVolumeSerialNumber,
        index_of(&info)
    ))
}

/// Finds the item with this identity. `places` are folders, or paths inside them, on the
/// item's drive: the desktop folders and where the item used to be. They tell Windows which
/// drive to search, and an item found inside one of them is reported under that folder's own
/// path, even when the folder is a link to another drive.
///
/// `Found` with its path; `Gone` when it no longer exists; `Unknown` when Nookery can't tell
/// from here (none of the places is on its drive, or the drive can't be searched by identity,
/// like a network share).
pub fn locate(id: &str, places: &[&str]) -> Lookup {
    let Some((serial, index)) = parse(id) else {
        return Lookup::Unknown;
    };
    let mut folders: Vec<String> = Vec::new();
    for folder in places.iter().filter_map(|p| nearest_folder(p)) {
        if !folders.iter().any(|f| same(f, &folder)) {
            folders.push(folder);
        }
    }
    for folder in &folders {
        let Some(hint) = open_following_links(folder) else {
            continue;
        };
        let Some(info) = info(&hint) else { continue };
        if info.dwVolumeSerialNumber != serial {
            continue;
        }
        if let Some(file) = open_by_id(&hint, index) {
            return match final_path(&file) {
                Some(found) => Lookup::Found(under_places(found, &folders)),
                None => Lookup::Unknown,
            };
        }
        // Gone, or this drive can't be searched by identity at all: look up something known
        // to be there to tell which.
        return match open_by_id(&hint, index_of(&info)) {
            Some(_) => Lookup::Gone,
            None => Lookup::Unknown,
        };
    }
    Lookup::Unknown
}

/// An open handle, closed when dropped.
struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> Option<Self> {
        (handle != INVALID_HANDLE_VALUE && !handle.is_null()).then_some(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

fn create(path: &str, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<Handle> {
    let name = path::checked(path).ok()?;
    // SAFETY: `name` is a live NUL-terminated UTF-16 string; no security attributes or
    // template.
    Handle::new(unsafe {
        CreateFileW(
            name.as_ptr(),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            ptr::null(),
            OPEN_EXISTING,
            flags,
            ptr::null_mut(),
        )
    })
}

fn open(path: &str) -> Option<Handle> {
    create(path, OPEN_FLAGS)
}

/// Opens a folder through any links, to reach the drive it really lives on.
fn open_following_links(folder: &str) -> Option<Handle> {
    create(folder, FILE_FLAG_BACKUP_SEMANTICS)
}

fn open_by_id(volume_hint: &Handle, index: u64) -> Option<Handle> {
    let id = FILE_ID_DESCRIPTOR {
        dwSize: mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            FileId: index as i64,
        },
    };
    // SAFETY: the hint is an open handle and `id` a live, sized descriptor; no security
    // attributes.
    Handle::new(unsafe {
        OpenFileById(
            volume_hint.0,
            &id,
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            ptr::null(),
            OPEN_FLAGS,
        )
    })
}

fn info(handle: &Handle) -> Option<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open and `info` is live and writable.
    (unsafe { GetFileInformationByHandle(handle.0, &mut info) } != 0).then_some(info)
}

fn index_of(info: &BY_HANDLE_FILE_INFORMATION) -> u64 {
    (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)
}

/// The volume serial and file index in an identity, or `None` if it isn't one.
fn parse(id: &str) -> Option<(u32, u64)> {
    let mut parts = id.split(':');
    let (Some(serial), Some(index), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    Some((u32::try_from(hex(serial)?).ok()?, hex(index)?))
}

/// Hex digits, with white space around them allowed, as .NET's `NumberStyles.HexNumber`.
fn hex(s: &str) -> Option<u64> {
    let s = s.trim_matches(|c| matches!(c, '\t'..='\r' | ' '));
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

/// The path itself if it's a folder, otherwise its nearest folder that exists.
fn nearest_folder(path: &str) -> Option<String> {
    let full = std::path::absolute(path).ok()?;
    let mut p: &Path = &full;
    loop {
        let s = p.to_str()?;
        if s.is_empty() {
            return None;
        }
        if hider::attributes(s).is_ok_and(|a| a & FILE_ATTRIBUTE_DIRECTORY != 0) {
            return Some(s.to_owned());
        }
        p = p.parent()?;
    }
}

/// Rewrites a found (real) path under whichever place holds it, so a desktop reached through a
/// link keeps its own path.
fn under_places(found: String, folders: &[String]) -> String {
    let mut holders: Vec<(&str, String)> = folders
        .iter()
        .filter_map(|folder| {
            let real = final_path(&open_following_links(folder)?)?;
            Some((
                trim_ending_separator(folder),
                trim_ending_separator(&real).to_owned(),
            ))
        })
        .collect();
    holders.sort_by_key(|(_, real)| Reverse(real.len())); // the most specific folder wins
    for (folder, real) in &holders {
        if let Some(rest) = strip_prefix_ignoring_case(&found, real)
            && rest.starts_with('\\')
        {
            return format!("{folder}{rest}");
        }
    }
    found
}

/// What follows `prefix` in `s`, if `s` starts with it compared as paths are (ignoring case).
fn strip_prefix_ignoring_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    // Case folding keeps the number of characters, not always the number of bytes.
    let n = prefix.chars().count();
    let end = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    same(&s[..end], prefix).then(|| &s[end..])
}

/// The handle's full path, without the `\\?\` prefix Windows gives it.
fn final_path(handle: &Handle) -> Option<String> {
    let mut buffer = vec![0u16; MAX_PATH as usize];
    // A second try is enough unless the item is renamed in between; a few more cover that.
    for _ in 0..4 {
        // SAFETY: the handle is open and the buffer is live and holds `buffer.len()` units.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle.0,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0 {
            return None;
        }
        if len < buffer.len() {
            let path = String::from_utf16(&buffer[..len]).ok()?;
            return Some(if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{rest}")
            } else if let Some(rest) = path.strip_prefix(r"\\?\") {
                rest.to_owned()
            } else {
                path
            });
        }
        // Too small: `len` is the size needed, counting the terminating NUL.
        buffer.resize(len.max(buffer.len() + 1), 0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse, strip_prefix_ignoring_case};

    #[test]
    fn identities_parse_as_0_1_4_wrote_them() {
        assert_eq!(
            parse("A1B2C3D4:0001000000001F2E"),
            Some((0xA1B2_C3D4, 0x0001_0000_0000_1F2E))
        );
        assert_eq!(parse("a1b2c3d4:1f2e"), Some((0xA1B2_C3D4, 0x1F2E)));
        for bad in [
            "not-an-id",
            "",
            ":",
            "1:2:3",
            "+1:2",
            "0x1:2",
            "100000000:1",
            "1:",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_prefix_matches_ignoring_case_even_when_the_bytes_differ() {
        assert_eq!(
            strip_prefix_ignoring_case(r"C:\Ärger\a.txt", r"c:\ärger"),
            Some(r"\a.txt")
        );
        // 'ſ' upper-cases to 'S': two bytes against one.
        assert_eq!(strip_prefix_ignoring_case(r"C:\ſ\a", r"c:\s"), Some(r"\a"));
        assert_eq!(strip_prefix_ignoring_case(r"C:\a", r"C:\ab"), None);
    }
}
