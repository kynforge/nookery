//! Whether Clearpane Nooks 0.1.4 is installed: the guard both exes share. `nookery.exe` runs in
//! guard mode while it is (Welcome says why), and setup shows a line about it. Only looks, with
//! one metadata call; it never reads inside 0.1.4's folder or writes anything.

use std::ffi::OsString;
use std::path::Path;

/// 0.1.4's exe, under `%LOCALAPPDATA%`: Velopack installed it as `current\Nooks.exe` in
/// 0.1.4's install folder, `Clearpane.Nooks` (`pack-nooks.ps1`).
const OLD_NOOKS_EXE: &str = r"Clearpane.Nooks\current\Nooks.exe";

/// Whether 0.1.4's exe is there. Under the development rules it looks under `test_root`
/// (`NOOKERY_OLD_NOOKS_ROOT`) only, otherwise under `local_app_data` (`%LOCALAPPDATA%`) only.
/// No or an empty root: nothing to find.
pub fn installed(
    dev_rules: bool,
    test_root: Option<OsString>,
    local_app_data: Option<OsString>,
) -> bool {
    let root = if dev_rules { test_root } else { local_app_data };
    root.filter(|r| !r.is_empty())
        .is_some_and(|r| under(Path::new(&r)))
}

/// Whether `root\Clearpane.Nooks\current\Nooks.exe` is a file. A `Clearpane.Nooks` folder
/// without it (logs, a half-finished uninstall, an empty folder) doesn't count.
pub fn under(root: &Path) -> bool {
    root.join(OLD_NOOKS_EXE).is_file()
}

/// As [`installed`], from this process's environment: `NOOKERY_OLD_NOOKS_ROOT` is read only
/// by a build that follows the development rules, so its name stays out of shipped builds.
pub fn installed_here(dev_rules: bool) -> bool {
    #[cfg(any(debug_assertions, feature = "measure"))]
    let test_root = std::env::var_os("NOOKERY_OLD_NOOKS_ROOT");
    #[cfg(not(any(debug_assertions, feature = "measure")))]
    let test_root = None;
    installed(dev_rules, test_root, std::env::var_os("LOCALAPPDATA"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake 0.1.4 install: `root\Clearpane.Nooks\current\Nooks.exe`, an empty file.
    fn fake_0_1_4(root: &Path) {
        let current = root.join("Clearpane.Nooks").join("current");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(current.join("Nooks.exe"), b"").unwrap();
    }

    #[test]
    fn old_nooks_installed_needs_0_1_4s_exe() {
        let root = tempfile::tempdir().unwrap();
        assert!(!under(root.path()));
        fake_0_1_4(root.path());
        assert!(under(root.path()));
    }

    #[test]
    fn a_clearpane_nooks_folder_without_its_exe_is_not_0_1_4() {
        // Only the folder.
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Clearpane.Nooks");
        std::fs::create_dir(&folder).unwrap();
        assert!(!under(root.path()));
        // Logs left behind.
        std::fs::create_dir(folder.join("logs")).unwrap();
        std::fs::write(folder.join("logs").join("x.log"), b"x").unwrap();
        assert!(!under(root.path()));
        // `Nooks.exe` that is a folder.
        std::fs::create_dir_all(folder.join("current").join("Nooks.exe")).unwrap();
        assert!(!under(root.path()));
    }

    #[test]
    fn release_rules_read_local_app_data_and_development_rules_the_test_root() {
        let local = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let os = |p: &Path| Some(p.as_os_str().to_owned());
        // Release rules read LOCALAPPDATA only.
        assert!(!installed(false, None, os(local.path())));
        std::fs::create_dir(local.path().join("Clearpane.Nooks")).unwrap();
        assert!(!installed(false, None, os(local.path())));
        fake_0_1_4(local.path());
        assert!(installed(false, None, os(local.path())));
        // ... and never the test root.
        assert!(!installed(false, os(local.path()), os(other.path())));
        // No or an empty LOCALAPPDATA: nothing to find.
        assert!(!installed(false, None, None));
        assert!(!installed(false, None, Some("".into())));
        // Development rules read the test root only.
        assert!(!installed(true, None, os(local.path())));
        assert!(installed(true, os(local.path()), None));
    }
}
