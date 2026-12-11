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
