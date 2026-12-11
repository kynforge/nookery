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

/// The sandbox folder, as text, in a sandbox run.
pub fn sandbox_root() -> Option<String> {
    sandbox().and_then(|p| p.into_os_string().into_string().ok())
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

/// 0.1.4's exe, under `%LOCALAPPDATA%`: Velopack installed it as `current\Nooks.exe` in
/// 0.1.4's install folder, `Clearpane.Nooks` (`pack-nooks.ps1`).
const OLD_NOOKS_EXE: &str = r"Clearpane.Nooks\current\Nooks.exe";

/// Whether Nooks 0.1.4 is installed: `%LOCALAPPDATA%\Clearpane.Nooks\current\Nooks.exe` is a
/// file. A `Clearpane.Nooks` folder without it (logs, a half-finished uninstall, an empty
/// folder) doesn't count. Only looks, with one metadata call; it never reads inside or writes.
/// A development build looks under `NOOKERY_OLD_NOOKS_ROOT` instead of `%LOCALAPPDATA%`, for
/// tests, and sees nothing without it.
pub fn old_nooks_installed() -> bool {
    // The test variable's name stays out of shipped builds.
    #[cfg(any(debug_assertions, feature = "measure"))]
    let test_root = std::env::var_os("NOOKERY_OLD_NOOKS_ROOT");
    #[cfg(not(any(debug_assertions, feature = "measure")))]
    let test_root = None;
    old_nooks_guard(dev_rules(), test_root, std::env::var_os("LOCALAPPDATA")).is_some()
}

/// What the normal start exits with when Nooks 0.1.4 is installed.
pub const OLD_NOOKS_EXIT: i32 = 2;

/// The 0.1.4 guard's decision, from what it reads: under the development rules it looks
/// under `test_root` (`NOOKERY_OLD_NOOKS_ROOT`), otherwise under `local_app_data`
/// (`%LOCALAPPDATA%`). `Some(OLD_NOOKS_EXIT)` when 0.1.4's exe is there.
fn old_nooks_guard(
    dev_rules: bool,
    test_root: Option<std::ffi::OsString>,
    local_app_data: Option<std::ffi::OsString>,
) -> Option<i32> {
    let root = if dev_rules { test_root } else { local_app_data };
    root.filter(|r| !r.is_empty())
        .is_some_and(|r| old_nooks_under(std::path::Path::new(&r)))
        .then_some(OLD_NOOKS_EXIT)
}

/// Whether `root\Clearpane.Nooks\current\Nooks.exe` is a file.
fn old_nooks_under(root: &std::path::Path) -> bool {
    root.join(OLD_NOOKS_EXE).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake 0.1.4 install: `root\Clearpane.Nooks\current\Nooks.exe`, an empty file.
    fn fake_0_1_4(root: &std::path::Path) {
        let current = root.join("Clearpane.Nooks").join("current");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(current.join("Nooks.exe"), b"").unwrap();
    }

    #[test]
    fn old_nooks_installed_needs_0_1_4s_exe() {
        let root = tempfile::tempdir().unwrap();
        assert!(!old_nooks_under(root.path()));
        fake_0_1_4(root.path());
        assert!(old_nooks_under(root.path()));
    }

    #[test]
    fn a_clearpane_nooks_folder_without_its_exe_is_not_0_1_4() {
        // Only the folder.
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Clearpane.Nooks");
        std::fs::create_dir(&folder).unwrap();
        assert!(!old_nooks_under(root.path()));
        // Logs left behind.
        std::fs::create_dir(folder.join("logs")).unwrap();
        std::fs::write(folder.join("logs").join("x.log"), b"x").unwrap();
        assert!(!old_nooks_under(root.path()));
        // `Nooks.exe` that is a folder.
        std::fs::create_dir_all(folder.join("current").join("Nooks.exe")).unwrap();
        assert!(!old_nooks_under(root.path()));
    }

    #[test]
    fn the_release_guard_stops_the_start_when_local_app_data_holds_0_1_4() {
        let local = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let os = |p: &std::path::Path| Some(p.as_os_str().to_owned());
        // Release rules read LOCALAPPDATA only.
        assert_eq!(old_nooks_guard(false, None, os(local.path())), None);
        std::fs::create_dir(local.path().join("Clearpane.Nooks")).unwrap();
        assert_eq!(old_nooks_guard(false, None, os(local.path())), None);
        fake_0_1_4(local.path());
        assert_eq!(
            old_nooks_guard(false, None, os(local.path())),
            Some(OLD_NOOKS_EXIT)
        );
        assert_eq!(OLD_NOOKS_EXIT, 2);
        // ... and never the test root.
        assert_eq!(
            old_nooks_guard(false, os(local.path()), os(other.path())),
            None
        );
        // No or an empty LOCALAPPDATA: nothing to find.
        assert_eq!(old_nooks_guard(false, None, None), None);
        assert_eq!(old_nooks_guard(false, None, Some("".into())), None);
        // Development rules read the test root only.
        assert_eq!(old_nooks_guard(true, None, os(local.path())), None);
        assert_eq!(
            old_nooks_guard(true, os(local.path()), None),
            Some(OLD_NOOKS_EXIT)
        );
    }
}
