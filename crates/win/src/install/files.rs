//! Putting files in place so that a failed install or update changes nothing:
//!
//! 1. Every new file is written first, beside where it goes (`<dir>\.new\` for the install
//!    folder's files).
//! 2. For each target, the old file is renamed to `<name>.old`, then the new file is renamed
//!    into place.
//! 3. On any error, the new files are removed, the `.old` files renamed back, and `.new\`
//!    removed ([`Swap::roll_back`]).
//! 4. The `.old` files are deleted last ([`Swap::finish`]). One still locked (a running exe)
//!    stays, and is removed at the next setup or update ([`clear_leftovers`]).
//!
//! A swap dropped without either (a panic unwinding through the install) rolls back.

use super::motw;
use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The folder new files are written to before they go in place.
pub const NEW_FOLDER: &str = ".new";

thread_local! {
    /// Development builds: the rename (counted from 1 on this thread) that fails, for tests.
    static FAIL_AT: Cell<Option<usize>> = const { Cell::new(None) };
    static RENAMES: Cell<usize> = const { Cell::new(0) };
}

/// Development builds, for tests: makes the `n`th rename on this thread from now fail, or
/// none with None. Does nothing in a release build.
pub fn fail_rename_for_tests(n: Option<usize>) {
    if cfg!(debug_assertions) {
        FAIL_AT.with(|f| f.set(n));
        RENAMES.with(|r| r.set(0));
    }
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if cfg!(debug_assertions) {
        let n = RENAMES.with(|r| {
            r.set(r.get() + 1);
            r.get()
        });
        if FAIL_AT.with(Cell::get) == Some(n) {
            return Err(io::Error::other("a rename failed (test)"));
        }
    }
    fs::rename(from, to)
}

/// `path` with `suffix` added to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Removes what an earlier setup or update left in `dir`: `.old` files (deleted at last, now
/// that they are no longer running) and a `.new\` folder. What is still locked stays.
pub fn clear_leftovers(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join(NEW_FOLDER));
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let old = entry.file_name().to_string_lossy().ends_with(".old");
            if old && entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// A file put in place, and where its old one went.
struct Placed {
    target: PathBuf,
    old: Option<PathBuf>,
}

/// Files staged and put in place, undone together on failure.
#[derive(Default)]
pub struct Swap {
    staged: Vec<PathBuf>,
    folders: Vec<PathBuf>,
    placed: Vec<Placed>,
}

impl Swap {
    pub fn new() -> Swap {
        Swap::default()
    }

    /// Writes `files` (name, bytes) to `dir\.new\`, making `dir` if need be. Returns each
    /// one's staged path and target, in order.
    pub fn stage(
        &mut self,
        dir: &Path,
        files: &[(&str, &[u8])],
    ) -> io::Result<Vec<(PathBuf, PathBuf)>> {
        let new = dir.join(NEW_FOLDER);
        fs::create_dir_all(&new)?;
        self.folders.push(new.clone());
        let mut out = Vec::new();
        for (name, bytes) in files {
            let staged = new.join(name);
            self.staged.push(staged.clone());
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            out.push((staged, dir.join(name)));
        }
        Ok(out)
    }

    /// Notes a file the caller wrote itself (such as a shortcut), so it is removed if it is
    /// never put in place.
    pub fn staged_elsewhere(&mut self, staged: &Path) {
        self.staged.push(staged.to_owned());
    }

    /// Puts `staged` in place at `target`: the old one (if any) becomes `<target>.old`, then
    /// `staged` takes its name. If the second step fails the old one goes back at once. On an
    /// error the caller rolls the whole swap back.
    pub fn place(&mut self, staged: &Path, target: &Path) -> io::Result<()> {
        let old = if fs::symlink_metadata(target).is_ok() {
            let old = free_old_name(target)?;
            rename(target, &old)?;
            Some(old)
        } else {
            None
        };
        if let Err(e) = rename(staged, target) {
            if let Some(old) = &old {
                let _ = fs::rename(old, target);
            }
            return Err(e);
        }
        self.staged.retain(|s| s != staged);
        self.placed.push(Placed {
            target: target.to_owned(),
            old,
        });
        // Written from bytes, it has no mark; this makes sure.
        motw::remove_mark(target)
    }

    /// Undoes every [`place`](Swap::place), newest first, and removes what was staged.
    pub fn roll_back(mut self) {
        self.undo();
    }

    fn undo(&mut self) {
        for placed in self.placed.drain(..).rev() {
            let _ = fs::remove_file(&placed.target);
            if let Some(old) = &placed.old {
                let _ = fs::rename(old, &placed.target);
            }
        }
        self.clear_staged();
    }

    /// Keeps what was placed: deletes the `.old` files (a locked one stays for next time) and
    /// what's left of the staging.
    pub fn finish(mut self) {
        for placed in self.placed.drain(..) {
            if let Some(old) = &placed.old {
                let _ = fs::remove_file(old);
            }
        }
        self.clear_staged();
    }

    fn clear_staged(&mut self) {
        for staged in self.staged.drain(..) {
            let _ = fs::remove_file(staged);
        }
        for folder in self.folders.drain(..) {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

/// Neither finished nor rolled back (a panic unwound through the install): rolls back.
impl Drop for Swap {
    fn drop(&mut self) {
        self.undo();
    }
}

/// `<target>.old`, or if a locked one is in the way, `<target>.<n>.old`.
fn free_old_name(target: &Path) -> io::Result<PathBuf> {
    for n in 0..16 {
        let old = if n == 0 {
            with_suffix(target, ".old")
        } else {
            with_suffix(target, &format!(".{n}.old"))
        };
        match fs::remove_file(&old) {
            Ok(()) => return Ok(old),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(old),
            Err(_) => continue,
        }
    }
    Err(io::Error::other("too many old files are locked"))
}
