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

/// Apart from the app's own files (`%LOCALAPPDATA%\Programs\Nookery`), so an update or a
/// reinstall never touches the record of what's still hidden. The name is from when Velopack
/// installed the app in `%LOCALAPPDATA%\Nookery`; it's harmless, so it stays.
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

/// Whether Nooks 0.1.4 is installed (`install::old_nooks`, which setup shares). A development
/// build looks under `NOOKERY_OLD_NOOKS_ROOT` instead of `%LOCALAPPDATA%`, for tests, and sees
/// nothing without it.
pub fn old_nooks_installed() -> bool {
    nookery_win::install::old_nooks::installed_here(dev_rules())
}

/// What the normal start exits with when Nooks 0.1.4 is installed.
pub const OLD_NOOKS_EXIT: i32 = 2;
