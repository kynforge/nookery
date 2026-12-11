//! Where Nookery keeps its data and which folders are the desktop. A development build can be
//! pointed at a throwaway desktop instead with `NOOKERY_SANDBOX`, so nothing real is touched.

use nookery_win::desktop_folders::DesktopFolders;
use std::io;
use std::path::PathBuf;

/// `NOOKERY_SANDBOX`, in development builds only: it names a throwaway desktop (its `user`
/// and `shared` folders) and data folder (`data`). A release build never reads it.
fn sandbox() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os("NOOKERY_SANDBOX")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn is_sandbox() -> bool {
    sandbox().is_some()
}

/// Not `%LOCALAPPDATA%\Nookery`: Velopack installs the app there, and uninstalling deletes
/// that folder, which would take the record of what's still hidden with it.
const DATA_FOLDER: &str = "Nookery Data";

/// `%LOCALAPPDATA%\Nookery Data`, or `<sandbox>\data`. With no `LOCALAPPDATA` there's no data
/// folder: a stand-in would look like an empty journal, and a release would show nothing.
pub fn data_dir() -> io::Result<PathBuf> {
    if let Some(root) = sandbox() {
        return Ok(root.join("data"));
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .map(|local| PathBuf::from(local).join(DATA_FOLDER))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA isn't set"))
}

/// The real desktop folders, or `<sandbox>\user` and `<sandbox>\shared`.
pub fn desktop_folders() -> io::Result<DesktopFolders> {
    match sandbox() {
        Some(root) => sandboxed(root),
        None => DesktopFolders::current(),
    }
}

/// As `desktop_folders`, for the admin helper (see `DesktopFolders::current_for_admin`).
pub fn admin_folders() -> io::Result<DesktopFolders> {
    match sandbox() {
        Some(root) => sandboxed(root),
        None => DesktopFolders::current_for_admin(),
    }
}

fn sandboxed(root: PathBuf) -> io::Result<DesktopFolders> {
    let text = |p: PathBuf| {
        p.into_os_string()
            .into_string()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "sandbox path isn't Unicode"))
    };
    Ok(DesktopFolders::new(
        text(root.join("user"))?,
        text(root.join("shared"))?,
    ))
}
