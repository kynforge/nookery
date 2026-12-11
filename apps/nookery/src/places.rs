//! Where Nookery keeps its data and which folders are the desktop. A development build can be
//! pointed at a throwaway desktop instead with `NOOKERY_SANDBOX`, so nothing real is touched.

use nookery_win::desktop_folders::DesktopFolders;
use std::io;
use std::path::PathBuf;

/// `NOOKERY_SANDBOX`, in development builds only (and measurement builds, see `dev_rules`):
/// it names a throwaway desktop (its `user` and `shared` folders) and data folder (`data`). A
/// shipped release build never reads it.
fn sandbox() -> Option<PathBuf> {
    if !dev_rules() {
        return None;
    }
    std::env::var_os("NOOKERY_SANDBOX")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Whether this build follows the development rules: a debug build, or a release build made
/// with `--features measure` for sandbox measurements (never shipped).
pub const fn dev_rules() -> bool {
    cfg!(any(debug_assertions, feature = "measure"))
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

/// The single-instance name: `Nookery`, or in a sandbox one of its own
/// (`Nookery.Sandbox.<hash of the sandbox folder>`), so a sandbox run never meets the real
/// Nookery or another sandbox.
pub fn instance_name() -> String {
    match sandbox() {
        Some(root) => nookery_win::instance::sandbox_name(&root),
        None => "Nookery".to_owned(),
    }
}

/// 0.1.4's install folder, under `%LOCALAPPDATA%`.
const OLD_NOOKS_FOLDER: &str = "Clearpane.Nooks";

/// Whether Nooks 0.1.4 is installed: `%LOCALAPPDATA%\Clearpane.Nooks` exists. Only looks; it
/// never reads or writes inside. A development build looks under `NOOKERY_OLD_NOOKS_ROOT`
/// instead of `%LOCALAPPDATA%`, for tests, and sees nothing without it.
pub fn old_nooks_installed() -> bool {
    let root = if dev_rules() {
        std::env::var_os("NOOKERY_OLD_NOOKS_ROOT")
    } else {
        std::env::var_os("LOCALAPPDATA")
    };
    root.filter(|r| !r.is_empty())
        .is_some_and(|r| old_nooks_under(std::path::Path::new(&r)))
}

fn old_nooks_under(root: &std::path::Path) -> bool {
    root.join(OLD_NOOKS_FOLDER).is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_nooks_installed_sees_a_fake_root() {
        let root = tempfile::tempdir().unwrap();
        assert!(!old_nooks_under(root.path()));
        std::fs::create_dir(root.path().join("Clearpane.Nooks")).unwrap();
        assert!(old_nooks_under(root.path()));
    }
}
