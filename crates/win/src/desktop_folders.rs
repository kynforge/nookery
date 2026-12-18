//! The folders whose contents make up the desktop: the user's own, and the public one shared
//! by every account.

use crate::path::trim_ending_separator;
use nookery_core::paths::same;
use nookery_core::tidy::DesktopEntry;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::{fs, io, ptr, slice};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::TOKEN_QUERY;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures,
    FOLDERID_PublicDesktop, GetUserProfileDirectoryW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows_sys::core::{GUID, PWSTR};

#[derive(Debug, Clone)]
pub struct DesktopFolders {
    pub user: String,
    pub shared: String,
}

impl DesktopFolders {
    pub fn new(user: impl Into<String>, shared: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            shared: shared.into(),
        }
    }

    /// Read afresh each time: the Desktop folder can move (OneDrive's "back up my Desktop",
    /// Properties → Location).
    pub fn current() -> io::Result<Self> {
        Ok(Self::new(
            known_folder(&FOLDERID_Desktop)?,
            known_folder(&FOLDERID_PublicDesktop)?,
        ))
    }

    /// As `current`, for the admin helper. Where the user Desktop folder lives is stored
    /// where any app the user runs can change it, so it is kept only when it lies inside the
    /// user's profile folder, which only an administrator can move. Otherwise it is left
    /// empty, and nothing in it is changed with admin rights. The profile folder is read from
    /// this process's own token (the machine's profile list), never from the environment or
    /// the user's settings. Links inside the profile are the helper's to refuse: it changes
    /// nothing reached through one.
    pub fn current_for_admin() -> io::Result<Self> {
        let mut folders = Self::current()?;
        let profile = token_profile_folder()?;
        if !is_inside(&folders.user, &profile) {
            folders.user = String::new();
        }
        Ok(folders)
    }

    pub fn same_as(&self, other: &DesktopFolders) -> bool {
        same(&self.user, &other.user) && same(&self.shared, &other.shared)
    }

    pub fn all(&self) -> [&str; 2] {
        [&self.user, &self.shared]
    }

    pub fn is_shared(&self, path: &str) -> bool {
        parent_is(path, &self.shared)
    }

    pub fn is_on_desktop(&self, path: &str) -> bool {
        parent_is(path, &self.user) || parent_is(path, &self.shared)
    }

    /// What the desktop shows right now: items in either folder that aren't hidden or system
    /// files.
    pub fn loose_entries(&self) -> Vec<DesktopEntry> {
        let mut entries = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for folder in self.all() {
            if seen.iter().any(|s| same(s, folder)) {
                continue;
            }
            seen.push(folder);
            // An unreadable desktop folder simply contributes nothing (more).
            let Ok(listing) = fs::read_dir(folder) else {
                continue;
            };
            for entry in listing {
                let Ok(entry) = entry else { break };
                // On Windows this comes from the listing itself, and describes a link, not
                // its target.
                let Ok(meta) = entry.metadata() else { continue };
                let attributes = meta.file_attributes();
                if attributes & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
                    continue;
                }
                // A name that isn't valid Unicode can't be named in a layout: leave it be.
                let Some(path) = entry.path().to_str().map(str::to_owned) else {
                    continue;
                };
                entries.push(DesktopEntry {
                    path,
                    is_directory: attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                });
            }
        }
        entries
    }
}

fn parent_is(path: &str, folder: &str) -> bool {
    Path::new(trim_ending_separator(path))
        .parent()
        .and_then(Path::to_str)
        .is_some_and(|parent| {
            same(
                &separators(trim_ending_separator(parent)),
                &separators(trim_ending_separator(folder)),
            )
        })
}

/// Whether `path` lies strictly inside `folder`, comparing whole parts and ignoring case. A
/// path with empty, `.` or `..` parts is never inside.
fn is_inside(path: &str, folder: &str) -> bool {
    let parts = |p: &str| -> Vec<String> {
        separators(trim_ending_separator(p))
            .split('\\')
            .map(str::to_owned)
            .collect()
    };
    let (path, folder) = (parts(path), parts(folder));
    path.len() > folder.len()
        && !path.iter().any(|p| p.is_empty() || p == "." || p == "..")
        && path.iter().zip(&folder).all(|(a, b)| same(a, b))
}

fn separators(path: &str) -> String {
    path.replace('/', r"\")
}

/// The profile folder of the account this process runs as, from its token.
fn token_profile_folder() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo-handle for this process needs no closing; `token` is live.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u16; 260];
    let mut result = Err(io::Error::from(io::ErrorKind::InvalidData));
    for _ in 0..2 {
        let mut size = buffer.len() as u32;
        // SAFETY: the token is open with TOKEN_QUERY; the buffer holds `size` units.
        if unsafe { GetUserProfileDirectoryW(token, buffer.as_mut_ptr(), &mut size) } != 0 {
            let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            result = String::from_utf16(&buffer[..len])
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
            break;
        }
        result = Err(io::Error::last_os_error());
        // Too small: `size` is now the length needed.
        buffer.resize((size as usize).max(buffer.len() + 1), 0);
    }
    // SAFETY: the token was opened above and is closed once.
    unsafe { CloseHandle(token) };
    result
}

/// A folder of the user's that a folder view can show in one click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserFolder {
    Downloads,
    Documents,
    Pictures,
}

impl UserFolder {
    pub const ALL: [UserFolder; 3] = [
        UserFolder::Downloads,
        UserFolder::Documents,
        UserFolder::Pictures,
    ];

    pub fn name(self) -> &'static str {
        match self {
            UserFolder::Downloads => "Downloads",
            UserFolder::Documents => "Documents",
            UserFolder::Pictures => "Pictures",
        }
    }

    /// Where the folder is (Windows can move it, to OneDrive say).
    pub fn path(self) -> io::Result<String> {
        known_folder(match self {
            UserFolder::Downloads => &FOLDERID_Downloads,
            UserFolder::Documents => &FOLDERID_Documents,
            UserFolder::Pictures => &FOLDERID_Pictures,
        })
    }
}

fn known_folder(id: &GUID) -> io::Result<String> {
    let mut raw: PWSTR = ptr::null_mut();
    // SAFETY: `id` points to a live GUID and `raw` to a live pointer for the result; a null
    // token means the current user.
    let hr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, ptr::null_mut(), &mut raw) };
    let result = if hr < 0 || raw.is_null() {
        Err(io::Error::from_raw_os_error(hr))
    } else {
        // SAFETY: on success `raw` is a NUL-terminated UTF-16 string, live until it is freed
        // below.
        let path = unsafe {
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            slice::from_raw_parts(raw, len)
        };
        String::from_utf16(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    };
    // SAFETY: the string is freed exactly once, whether or not the call succeeded, as
    // SHGetKnownFolderPath requires; freeing null does nothing.
    unsafe { CoTaskMemFree(raw.cast()) };
    result
}

#[cfg(test)]
mod tests {
    use super::DesktopFolders;

    #[test]
    fn an_item_is_on_the_desktop_only_directly_in_one_of_its_folders() {
        let f = DesktopFolders::new(r"C:\Users\m\Desktop", r"C:\Users\Public\Desktop\");

        assert!(f.is_on_desktop(r"c:\users\M\desktop\a.txt"));
        assert!(f.is_on_desktop(r"C:\Users\m\Desktop\Work\"));
        assert!(f.is_on_desktop("C:/Users/m/Desktop/a.txt"));
        assert!(f.is_shared(r"C:\Users\Public\Desktop\Steam.lnk"));
        assert!(!f.is_shared(r"C:\Users\m\Desktop\a.txt"));
        assert!(!f.is_on_desktop(r"C:\Users\m\Desktop\Work\a.txt"));
        assert!(!f.is_on_desktop(r"C:\Users\m\Desktop"));
        assert!(!f.is_on_desktop(r"C:\"));
        assert!(!f.is_on_desktop(""));
    }

    #[test]
    fn a_folder_is_inside_another_only_by_whole_parts() {
        let profile = r"C:\Users\m";
        assert!(super::is_inside(r"C:\Users\m\Desktop", profile));
        assert!(super::is_inside(r"c:\users\M\OneDrive\Desktop\", profile));
        assert!(!super::is_inside(r"C:\Users\m", profile));
        assert!(!super::is_inside(r"C:\Users\mallory\Desktop", profile));
        assert!(!super::is_inside(r"C:\Users\m\..\x\Desktop", profile));
        assert!(!super::is_inside(r"C:\Windows\System32", profile));
        assert!(!super::is_inside("", profile));
    }

    #[test]
    fn folders_are_the_same_whatever_their_case() {
        let f = DesktopFolders::new(r"C:\Users\m\Desktop", r"C:\Users\Public\Desktop");

        assert!(f.same_as(&DesktopFolders::new(
            r"c:\users\m\DESKTOP",
            r"C:\USERS\public\desktop"
        )));
        assert!(!f.same_as(&DesktopFolders::new(
            r"D:\Desktop",
            r"C:\Users\Public\Desktop"
        )));
        assert_eq!(f.all(), [r"C:\Users\m\Desktop", r"C:\Users\Public\Desktop"]);
    }
}
