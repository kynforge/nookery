//! The Mark of the Web: a `Zone.Identifier` stream on a downloaded file, which makes
//! SmartScreen ask before every start. Nookery writes its installed files from bytes, never
//! by copying the downloaded file, so they never carry one; this checks, and removes one if
//! it is somehow there.

use std::io;
use std::path::{Path, PathBuf};

fn stream(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    PathBuf::from(name)
}

/// Whether `path` has a `Zone.Identifier` stream.
pub fn has_mark(path: &Path) -> bool {
    std::fs::metadata(stream(path)).is_ok()
}

/// Removes `path`'s `Zone.Identifier` stream; none is fine.
pub fn remove_mark(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(stream(path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
