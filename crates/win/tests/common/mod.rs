//! Throwaway folders standing in for the two desktop folders, and helpers that make unusual
//! desktop items in them. Nothing here may touch a path outside the sandbox: every helper that
//! changes a file panics first if the path isn't inside it.

#![allow(dead_code)]

use nookery_win::desktop_folders::DesktopFolders;
use nookery_win::path::wide;
use std::cell::RefCell;
use std::fs;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileDispositionInfo, SetFileAttributesW, SetFileInformationByHandle,
};

pub const READONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
pub const NORMAL: u32 = 0x80;
pub const REPARSE_POINT: u32 = 0x400;
pub const COMPRESSED: u32 = 0x800;

/// A temporary folder holding `user` and `shared` (the two desktop folders) and `elsewhere`
/// (on neither). On drop it removes the deny rules it added, then deletes everything.
pub struct Sandbox {
    dir: TempDir,
    root: String,
    user: String,
    denied: RefCell<Vec<String>>,
}

impl Sandbox {
    pub fn new() -> Self {
        Self::with_user_under("")
    }

    /// A sandbox whose user folder is `<root>\<nesting>\user` instead of `<root>\user`.
    /// `nesting` may hold only plain folder names: no drive, root, `.` or `..`. It is checked
    /// before anything is created.
    pub fn with_user_under(nesting: &str) -> Self {
        assert!(
            Path::new(nesting)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
            "refusing a nesting that isn't plain folder names: {nesting}"
        );
        let dir = tempfile::Builder::new()
            .prefix("nookery-win-")
            .tempdir()
            .expect("sandbox folder");
        let root = dir.path().to_str().expect("UTF-8 temp path").to_owned();
        let user = Path::new(&root).join(nesting).join("user");
        let user = user.to_str().expect("UTF-8 path").to_owned();
        let sandbox = Self {
            dir,
            root,
            user,
            denied: RefCell::new(Vec::new()),
        };
        sandbox.check_inside(&sandbox.user);
        fs::create_dir_all(&sandbox.user).expect("user folder");
        for d in ["shared", "elsewhere"] {
            fs::create_dir(Path::new(&sandbox.root).join(d)).expect("sandbox subfolder");
        }
        sandbox
    }

    pub fn root(&self) -> String {
        self.root.clone()
    }

    pub fn user(&self) -> String {
        self.user.clone()
    }

    pub fn shared(&self) -> String {
        self.join(&self.root, "shared")
    }

    pub fn elsewhere(&self) -> String {
        self.join(&self.root, "elsewhere")
    }

    /// The sandbox's stand-ins for the user and public Desktop folders.
    pub fn folders(&self) -> DesktopFolders {
        DesktopFolders::new(self.user(), self.shared())
    }

    /// `folder\name` holding "x". `folder` is relative to the sandbox root ("user", "shared",
    /// "" for the root itself) or a full path inside the sandbox.
    pub fn new_file(&self, name: &str, folder: &str) -> String {
        let path = self.join(&self.join(&self.root, folder), name);
        self.check_inside(&path);
        fs::write(&path, "x").expect("write sandbox file");
        path
    }

    /// `folder\name` as a new folder; `folder` as for `new_file`.
    pub fn new_folder(&self, name: &str, folder: &str) -> String {
        let path = self.join(&self.join(&self.root, folder), name);
        self.check_inside(&path);
        fs::create_dir(&path).expect("create sandbox folder");
        path
    }

    /// Sets exactly these attributes, like .NET's `File.SetAttributes`.
    pub fn set_attributes(&self, path: &str, attributes: u32) {
        self.check_inside(path);
        let name = wide(path);
        // SAFETY: `name` is a live NUL-terminated UTF-16 string.
        let ok = unsafe { SetFileAttributesW(name.as_ptr(), attributes) };
        assert_ne!(ok, 0, "SetFileAttributesW failed");
    }

    /// Denies this account the right to change the item's attributes, as Windows does for
    /// shortcuts shared by all users. Undone by `allow_write_attributes` or on drop.
    pub fn deny_write_attributes(&self, path: &str) {
        self.check_inside(path);
        let account = account().expect("USERDOMAIN and USERNAME");
        let out = run(Command::new("icacls").args([path, "/deny", &format!("{account}:(WA)")]));
        assert!(out.status.success(), "icacls /deny failed: {out:?}");
        self.denied.borrow_mut().push(path.to_owned());
    }

    pub fn allow_write_attributes(&self, path: &str) {
        self.check_inside(path);
        let account = account().expect("USERDOMAIN and USERNAME");
        let out = run(Command::new("icacls").args([path, "/remove:d", &account]));
        assert!(out.status.success(), "icacls /remove:d failed: {out:?}");
    }

    /// Marks the file for deletion through the returned handle, which keeps it in place until
    /// it closes: until then the file is waiting to be deleted. (Opening with
    /// `FILE_FLAG_DELETE_ON_CLOSE` doesn't do this: the mark is only set as that handle closes.)
    pub fn delete_pending(&self, path: &str) -> fs::File {
        self.check_inside(path);
        let file = fs::OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(path)
            .expect("open for delete");
        // The classic disposition, not the POSIX one that removes the name at once.
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: the handle is open with DELETE access, and `info` is live and its size given.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        assert_ne!(ok, 0, "SetFileInformationByHandle failed");
        file
    }

    /// A folder link (a junction, which needs no admin rights) at `link` pointing to `target`.
    pub fn junction(&self, link: &str, target: &str) {
        self.check_inside(link);
        self.check_inside(target);
        let out =
            run(Command::new("cmd.exe").raw_arg(format!(r#"/c mklink /J "{link}" "{target}""#)));
        assert!(out.status.success(), "mklink /J failed: {out:?}");
    }

    /// Turns on NTFS compression for the file.
    pub fn compress(&self, file: &str) {
        self.check_inside(file);
        let out = run(Command::new("compact.exe").args(["/c", file]));
        assert!(out.status.success(), "compact /c failed: {out:?}");
    }

    /// Whether `path`, made absolute, lies strictly inside the sandbox root.
    pub fn is_inside(&self, path: &str) -> bool {
        let Ok(full) = std::path::absolute(path) else {
            return false;
        };
        let root = Path::new(&self.root);
        full != root && full.starts_with(root)
    }

    fn check_inside(&self, path: &str) {
        assert!(
            self.is_inside(path),
            "refusing to touch a path outside the sandbox: {path}"
        );
    }

    fn join(&self, folder: &str, name: &str) -> String {
        let path: PathBuf = Path::new(folder).join(name);
        path.to_str().expect("UTF-8 path").to_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Remove the deny rules before deleting. A test may already have removed one, or
        // renamed or deleted the item: icacls then fails, which is fine here.
        if let Some(account) = account() {
            for path in self.denied.get_mut().drain(..) {
                if fs::symlink_metadata(&path).is_ok() {
                    let _ = Command::new("icacls")
                        .args([path.as_str(), "/remove:d", &account])
                        .output();
                }
            }
        }
        // Then `dir` drops and deletes the folder. Rust's recursive delete removes a link
        // itself and never follows it.
    }
}

/// The item's own attributes (a link's, not its target's).
pub fn attributes(path: &str) -> u32 {
    fs::symlink_metadata(path)
        .expect("item exists")
        .file_attributes()
}

fn account() -> Option<String> {
    let domain = std::env::var("USERDOMAIN").ok()?;
    let user = std::env::var("USERNAME").ok()?;
    Some(format!(r"{domain}\{user}"))
}

fn run(command: &mut Command) -> Output {
    command.output().expect("start helper process")
}

// ---- the engine harness (EngineTests.cs lines 11 to 95) ----------------------------------

use nookery_core::journal::HiddenJournal;
use nookery_core::model::{Category, Layout, Nook, Placement, Rect};
use nookery_core::paths::PathKey;
use nookery_win::engine::{DesktopEngine, EngineDeps, EngineEvent};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub type AdminCall = (Vec<String>, Vec<String>);

/// A sandbox plus everything an engine needs, faked: a clock moved by `later`, the saved
/// layout and journal, a journal save that a test can make fail, and an admin helper that
/// declines (as when the user says no to UAC) and records its calls, unless a test sets
/// `on_admin`.
#[allow(clippy::type_complexity)]
pub struct Harness {
    pub sb: Sandbox,
    pub now: Rc<Cell<Instant>>,
    pub folders: Rc<RefCell<DesktopFolders>>,
    pub saved_layout: Rc<RefCell<Option<Layout>>>,
    pub saved_journal: Rc<RefCell<Option<HiddenJournal>>>,
    /// Runs as the journal is saved; an error stands for a full disk.
    pub on_save_journal: Rc<RefCell<Option<Box<dyn FnMut(&HiddenJournal) -> std::io::Result<()>>>>>,
    pub admin_calls: Rc<RefCell<Vec<AdminCall>>>,
    pub on_admin: Rc<RefCell<Option<Box<dyn FnMut(&[String], &[String]) -> bool>>>>,
    pub events: Rc<RefCell<Vec<EngineEvent>>>,
    pub keep_tidy: Rc<Cell<bool>>,
}

impl Harness {
    pub fn new() -> Self {
        let sb = Sandbox::new();
        let folders = Rc::new(RefCell::new(sb.folders()));
        Self {
            sb,
            now: Rc::new(Cell::new(Instant::now())),
            folders,
            saved_layout: Rc::default(),
            saved_journal: Rc::default(),
            on_save_journal: Rc::default(),
            admin_calls: Rc::default(),
            on_admin: Rc::default(),
            events: Rc::default(),
            keep_tidy: Rc::new(Cell::new(true)),
        }
    }

    pub fn user(&self) -> String {
        self.sb.user()
    }

    pub fn shared(&self) -> String {
        self.sb.shared()
    }

    pub fn elsewhere(&self) -> String {
        self.sb.elsewhere()
    }

    /// `name` holding "x", in the user folder or in `folder` (a full path in the sandbox).
    pub fn new_file(&self, name: &str, folder: Option<&str>) -> String {
        self.sb.new_file(name, folder.unwrap_or("user"))
    }

    pub fn later(&self, seconds: f64) {
        self.now
            .set(self.now.get() + Duration::from_secs_f64(seconds));
    }

    pub fn deny(&self, path: &str) {
        self.sb.deny_write_attributes(path);
    }

    pub fn engine(&self, layout: Option<Layout>, journal: Option<HiddenJournal>) -> DesktopEngine {
        let folders = self.folders.clone();
        let saved_layout = self.saved_layout.clone();
        let saved_journal = self.saved_journal.clone();
        let on_save = self.on_save_journal.clone();
        let calls = self.admin_calls.clone();
        let on_admin = self.on_admin.clone();
        let now = self.now.clone();
        let events = self.events.clone();
        let keep_tidy = self.keep_tidy.clone();
        DesktopEngine::new(
            layout.unwrap_or_default(),
            journal.unwrap_or_else(HiddenJournal::empty),
            EngineDeps {
                folders: Box::new(move || folders.borrow().clone()),
                save_layout: Box::new(move |l| {
                    *saved_layout.borrow_mut() = Some(l.clone());
                    Ok(())
                }),
                save_journal: Box::new(move |j| {
                    if let Some(hook) = on_save.borrow_mut().as_mut() {
                        hook(j)?;
                    }
                    *saved_journal.borrow_mut() = Some(j.clone());
                    Ok(())
                }),
                run_admin: Box::new(move |hide, show| {
                    calls.borrow_mut().push((hide.to_vec(), show.to_vec()));
                    match on_admin.borrow_mut().as_mut() {
                        Some(f) => f(hide, show),
                        None => false,
                    }
                }),
                keep_tidy: Box::new(move || keep_tidy.get()),
                clock: Box::new(move || now.get()),
                log: Box::new(|_, _| {}),
                on_event: Box::new(move |e| events.borrow_mut().push(e)),
            },
        )
    }

    pub fn started(&self, nooks: Vec<Nook>) -> DesktopEngine {
        let mut engine = self.engine(
            Some(Layout {
                nooks,
                ..Layout::default()
            }),
            None,
        );
        engine.start();
        engine
    }
}

pub fn nook(id: &str, collects: Option<Category>, items: &[&str]) -> Nook {
    let rect = |w, h| Rect {
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
    };
    Nook {
        id: id.to_owned(),
        title: id.to_owned(),
        kind: Default::default(),
        folder_path: None,
        items: items.iter().map(|s| s.to_string()).collect(),
        placement: Placement {
            display_id: "D".to_owned(),
            display_bounds: rect(1920.0, 1080.0),
            rect: rect(300.0, 200.0),
        },
        rolled_up: false,
        tint: Default::default(),
        icon_size: Default::default(),
        sort: Default::default(),
        collects,
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

pub fn hidden(path: &str) -> bool {
    nookery_win::hider::is_hidden(path)
}

/// The items of nook `id`.
pub fn items(engine: &DesktopEngine, id: &str) -> Vec<String> {
    engine.layout().find(id).expect("nook").items.clone()
}

pub fn journal_has(engine: &DesktopEngine, path: &str) -> bool {
    engine.journal().entries.contains_key(&PathKey::from(path))
}
