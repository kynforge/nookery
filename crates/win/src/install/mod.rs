//! The per-user install, headless: the install folder, the Installed apps entry and the Start
//! menu shortcut. Nothing here elevates, and nothing touches anything but Nookery's own:
//!
//! - `<programs>\Nookery\` (`%LOCALAPPDATA%\Programs\Nookery`): `nookery.exe`,
//!   `nookery-ui.exe`, `LICENSE.txt`, `THIRD-PARTY-NOTICES.txt`, and `pending\` for a
//!   downloaded update (left alone here);
//! - `HKCU\` [`UNINSTALL_KEY`];
//! - `Nookery.lnk` in the Start menu's Programs folder (no desktop shortcut);
//! - on [`remove`] only, the `Nookery` value under [`RUN_KEY`] and [`STARTUP_APPROVED_KEY`].
//!
//! Under the development rules [`places`] puts all of it in the sandbox: `<sandbox>\install\
//! programs`, `<sandbox>\install\start-menu` and `<sandbox>\install\registry.json`.
//!
//! Files are written from bytes, never copied, so none carries the Mark of the Web; and they
//! go in place together or not at all ([`files`]).

pub mod files;
pub mod motw;
pub mod old_nooks;
pub mod registry;
pub mod running;
pub mod shortcut;

use files::Swap;
use nookery_core::release::Version;
use registry::{CurrentUser, FileRegistry, Registry, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, FOLDERID_UserProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::GUID;

/// The install folder's name, under the programs folder.
pub const FOLDER: &str = "Nookery";
/// The Installed apps entry.
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Nookery";
/// Start with Windows' value `Nookery` lives here (Task 5's).
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager's Startup apps page keeps its switch for the Run value.
pub const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// The Run values' name.
pub const RUN_VALUE: &str = "Nookery";
/// The Installed apps entry's publisher, the same as the exes' `CompanyName`.
pub const PUBLISHER: &str = "Kynforge";
/// The shortcut's name, in the Start menu's Programs folder.
pub const SHORTCUT: &str = "Nookery.lnk";
/// The shortcut's AppUserModelID; `nookery.exe` sets the same for itself.
pub const APP_ID: &str = "Nookery";
/// The shortcut's description.
pub const DESCRIPTION: &str = "Glass nooks that keep your desktop tidy";

/// The installed files' names.
pub const NOOKERY_EXE: &str = "nookery.exe";
pub const NOOKERY_UI_EXE: &str = "nookery-ui.exe";
pub const LICENCE_FILE: &str = "LICENSE.txt";
pub const NOTICES_FILE: &str = "THIRD-PARTY-NOTICES.txt";

/// Nookery's data folder's name, under `%LOCALAPPDATA%`: apart from the install folder, so an
/// update or a reinstall never touches the record of what's still hidden. The name is from
/// when Velopack installed the app in `%LOCALAPPDATA%\Nookery`; it's harmless, so it stays.
pub const DATA_FOLDER: &str = "Nookery Data";

/// The data folder: `%LOCALAPPDATA%\Nookery Data`, or under the development rules
/// `<sandbox>\data` (and an error without a sandbox). With no `LOCALAPPDATA` there's no data
/// folder: a stand-in would look like an empty journal, and a release would show nothing.
pub fn data_dir(dev_rules: bool, sandbox: Option<&Path>) -> io::Result<PathBuf> {
    if dev_rules {
        return sandbox.map(|s| s.join("data")).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a development build's data folder is NOOKERY_SANDBOX's",
            )
        });
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .map(|local| PathBuf::from(local).join(DATA_FOLDER))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA isn't set"))
}

/// Where an install goes.
pub struct Places {
    /// `%LOCALAPPDATA%\Programs`, or `<sandbox>\install\programs`.
    pub programs: PathBuf,
    /// The Start menu's Programs folder, or `<sandbox>\install\start-menu`.
    pub start_menu: PathBuf,
    /// `HKCU`, or `<sandbox>\install\registry.json`.
    pub registry: Box<dyn Registry>,
}

impl Places {
    /// `<programs>\Nookery`.
    pub fn dir(&self) -> PathBuf {
        self.programs.join(FOLDER)
    }

    /// The Start menu shortcut.
    pub fn shortcut(&self) -> PathBuf {
        self.start_menu.join(SHORTCUT)
    }
}

/// The real places, or under the development rules the sandbox's. The development rules
/// without a sandbox are an error: no test or development run installs for real.
pub fn places(dev_rules: bool, sandbox: Option<&Path>) -> io::Result<Places> {
    if dev_rules {
        let Some(sandbox) = sandbox else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a development build installs only into NOOKERY_SANDBOX",
            ));
        };
        let root = sandbox.join("install");
        return Ok(Places {
            programs: root.join("programs"),
            start_menu: root.join("start-menu"),
            registry: Box::new(FileRegistry::new(root.join("registry.json"))),
        });
    }
    Ok(Places {
        programs: known_folder(&FOLDERID_UserProgramFiles)?,
        start_menu: known_folder(&FOLDERID_Programs)?,
        registry: Box::new(CurrentUser),
    })
}

/// How many times this process has looked up a real known folder through [`places`]. Tests
/// check it stays 0.
static REAL_FOLDER_LOOKUPS: AtomicUsize = AtomicUsize::new(0);

pub fn real_folder_lookups() -> usize {
    REAL_FOLDER_LOOKUPS.load(Ordering::SeqCst)
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    REAL_FOLDER_LOOKUPS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `id` is a live GUID; no token (the current user).
    let raw = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
    // SAFETY: on success `raw` is a NUL-terminated string, freed once below.
    let path = unsafe { raw.to_string() };
    // SAFETY: SHGetKnownFolderPath's string is the caller's to free with CoTaskMemFree.
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    path.map(PathBuf::from)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// What's installed, from the Installed apps entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub dir: PathBuf,
    pub version: Version,
}

/// The installed copy, if the Uninstall key names one with a version Nookery can read, in
/// Nookery's own install folder ([`Places::dir`]). An entry whose `InstallLocation` is
/// anywhere else isn't one this setup made, so it counts as nothing installed: setup never
/// acts on a folder it doesn't own.
pub fn installed(p: &Places) -> Option<Installed> {
    let string = |name| match p.registry.get(UNINSTALL_KEY, name) {
        Ok(Some(Value::String(s))) if !s.is_empty() => Some(s),
        _ => None,
    };
    let location = string("InstallLocation")?;
    let dir = p.dir();
    let ours = dir
        .to_str()
        .is_some_and(|d| nookery_core::paths::same(&location, d));
    if !ours {
        return None;
    }
    Some(Installed {
        dir,
        version: string("DisplayVersion")?.parse().ok()?,
    })
}

/// How an install or removal is getting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The install folder's files.
    Copying,
    /// The Start menu shortcut.
    AddingToStart,
    /// The Installed apps entry (and, in [`remove`], the Run values).
    Registering,
    Done,
}

/// The files an install writes, as bytes.
pub struct Payload<'a> {
    pub nookery: &'a [u8],
    pub nookery_ui: &'a [u8],
    pub licence: &'a str,
    pub notices: &'a str,
}

/// Installs `payload` as `version`: the four files, the shortcut and the Installed apps entry,
/// all or nothing. Leaves `pending\` and the Run values alone. Returns the install folder.
pub fn install(
    p: &Places,
    payload: &Payload,
    version: &Version,
    progress: &mut dyn FnMut(Step),
) -> io::Result<PathBuf> {
    let dir = p.dir();
    let made_dir = !dir.exists();
    fs::create_dir_all(&dir)?;
    files::clear_leftovers(&dir);
    let mut swap = Swap::new();
    match put_in_place(p, payload, version, &dir, &mut swap, progress) {
        Ok(()) => {
            swap.finish();
            progress(Step::Done);
            Ok(dir)
        }
        Err(e) => {
            swap.roll_back();
            if made_dir {
                let _ = fs::remove_dir(&dir);
            }
            Err(e)
        }
    }
}

fn put_in_place(
    p: &Places,
    payload: &Payload,
    version: &Version,
    dir: &Path,
    swap: &mut Swap,
    progress: &mut dyn FnMut(Step),
) -> io::Result<()> {
    progress(Step::Copying);
    let contents: [(&str, &[u8]); 4] = [
        (NOOKERY_EXE, payload.nookery),
        (NOOKERY_UI_EXE, payload.nookery_ui),
        (LICENCE_FILE, payload.licence.as_bytes()),
        (NOTICES_FILE, payload.notices.as_bytes()),
    ];
    for (staged, target) in swap.stage(dir, &contents)? {
        swap.place(&staged, &target)?;
    }

    progress(Step::AddingToStart);
    fs::create_dir_all(&p.start_menu)?;
    clear_old_shortcuts(&p.start_menu);
    // Saved under another name first, so a failure never leaves half a shortcut.
    let temp = p.start_menu.join(format!("~{SHORTCUT}.new.lnk"));
    let _ = fs::remove_file(&temp);
    swap.staged_elsewhere(&temp);
    shortcut::write(&temp, &dir.join(NOOKERY_EXE), DESCRIPTION, APP_ID)?;
    swap.place(&temp, &p.shortcut())?;

    progress(Step::Registering);
    let bytes: u64 = contents.iter().map(|(_, b)| b.len() as u64).sum();
    register(p.registry.as_ref(), dir, version, bytes)
}

/// The Installed apps entry's values.
fn uninstall_values(dir: &Path, version: &Version, bytes: u64) -> Vec<(&'static str, Value)> {
    let d = dir.display();
    let s = |v: String| Value::String(v);
    let kb = u32::try_from(bytes.div_ceil(1024).max(1)).unwrap_or(u32::MAX);
    vec![
        ("DisplayName", s("Nookery".into())),
        ("DisplayVersion", s(version.to_string())),
        ("Publisher", s(PUBLISHER.into())),
        ("DisplayIcon", s(format!(r#""{d}\{NOOKERY_EXE}",0"#))),
        ("InstallLocation", s(d.to_string())),
        (
            "UninstallString",
            s(format!(r#""{d}\{NOOKERY_UI_EXE}" --uninstall"#)),
        ),
        (
            "QuietUninstallString",
            s(format!(r#""{d}\{NOOKERY_UI_EXE}" --uninstall --silent"#)),
        ),
        ("NoModify", Value::Dword(1)),
        ("NoRepair", Value::Dword(1)),
        ("EstimatedSize", Value::Dword(kb)),
        ("InstallDate", s(today())),
    ]
}

/// Writes the Installed apps entry. On a failure it puts back the values that were there
/// (or removes the key, if there was none) before returning the error.
fn register(r: &dyn Registry, dir: &Path, version: &Version, bytes: u64) -> io::Result<()> {
    let values = uninstall_values(dir, version, bytes);
    let mut before = Vec::new();
    for (name, _) in &values {
        before.push((*name, r.get(UNINSTALL_KEY, name)?));
    }
    let written = values
        .iter()
        .try_for_each(|(name, value)| r.set(UNINSTALL_KEY, name, value));
    if written.is_err() {
        if before.iter().all(|(_, v)| v.is_none()) {
            let _ = r.delete_key(UNINSTALL_KEY);
        } else {
            for (name, value) in &before {
                let _ = match value {
                    Some(value) => r.set(UNINSTALL_KEY, name, value),
                    None => r.delete_value(UNINSTALL_KEY, name),
                };
            }
        }
    }
    written
}

/// Today's local date as `yyyymmdd`.
fn today() -> String {
    // SAFETY: SYSTEMTIME is plain data; all zeros is valid, and the call fills it.
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: `t` is live.
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay)
}

/// Removes `Nookery.lnk.old` and `Nookery.lnk.<n>.old` that an earlier setup couldn't delete
/// in the Start menu folder. Nothing else there is touched.
fn clear_old_shortcuts(start_menu: &Path) {
    let Ok(entries) = fs::read_dir(start_menu) else {
        return;
    };
    let prefix = format!("{SHORTCUT}.").to_ascii_lowercase();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with(&prefix)
            && name.ends_with(".old")
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The Installed apps entry's value names, for putting it back.
const UNINSTALL_NAMES: [&str; 11] = [
    "DisplayName",
    "DisplayVersion",
    "Publisher",
    "DisplayIcon",
    "InstallLocation",
    "UninstallString",
    "QuietUninstallString",
    "NoModify",
    "NoRepair",
    "EstimatedSize",
    "InstallDate",
];

/// Removes the install. The install folder is first moved aside to a sibling
/// (`Nookery.removing-<n>`): if that fails (a file in it is open), nothing is changed. Then
/// the shortcut, the Run values and the Installed apps entry go, and last the moved folder.
/// If deleting the folder fails, it is moved back and the Installed apps entry put back, so
/// Installed apps still offers the uninstall. What isn't there is fine. Reports the install's
/// steps as each is undone ([`Step::Copying`] for the move, [`Step::AddingToStart`],
/// [`Step::Registering`], [`Step::Copying`] for the delete, then [`Step::Done`]).
pub fn remove(p: &Places, progress: &mut dyn FnMut(Step)) -> io::Result<()> {
    progress(Step::Copying);
    let dir = p.dir();
    let aside = if dir.exists() {
        let aside = free_sibling(&dir)?;
        fs::rename(&dir, &aside)?;
        Some(aside)
    } else {
        None
    };
    let move_back = |aside: &Option<PathBuf>| {
        if let Some(aside) = aside {
            let _ = fs::rename(aside, &dir);
        }
    };

    let mut entry = Vec::new();
    for name in UNINSTALL_NAMES {
        match p.registry.get(UNINSTALL_KEY, name) {
            Ok(value) => entry.push((name, value)),
            Err(e) => {
                move_back(&aside);
                return Err(e);
            }
        }
    }
    let put_entry_back = || {
        for (name, value) in &entry {
            if let Some(value) = value {
                let _ = p.registry.set(UNINSTALL_KEY, name, value);
            }
        }
    };

    let unregistered = (|| {
        progress(Step::AddingToStart);
        for link in [
            p.shortcut(),
            p.start_menu.join(format!("~{SHORTCUT}.new.lnk")),
        ] {
            match fs::remove_file(&link) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        clear_old_shortcuts(&p.start_menu);
        progress(Step::Registering);
        p.registry.delete_value(RUN_KEY, RUN_VALUE)?;
        p.registry.delete_value(STARTUP_APPROVED_KEY, RUN_VALUE)?;
        p.registry.delete_key(UNINSTALL_KEY)
    })();
    if let Err(e) = unregistered {
        move_back(&aside);
        return Err(e);
    }

    progress(Step::Copying);
    if let Some(aside) = &aside
        && let Err(e) = fs::remove_dir_all(aside)
    {
        move_back(&Some(aside.clone()));
        put_entry_back();
        return Err(e);
    }
    progress(Step::Done);
    Ok(())
}

/// A name beside `dir` that nothing has: `<dir>.removing-<n>`.
fn free_sibling(dir: &Path) -> io::Result<PathBuf> {
    for n in 0..100 {
        let mut name = dir.as_os_str().to_owned();
        name.push(format!(".removing-{n}"));
        let candidate = PathBuf::from(name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(io::Error::other(
        "no free name to move the install folder to",
    ))
}
