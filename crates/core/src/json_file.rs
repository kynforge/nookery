//! Reads and writes Nookery's JSON files: atomic saves, and a corrupt file is set aside as
//! `.bad` rather than lost.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Waits between attempts to move the temporary file into place (antivirus, sync tools and
/// indexers can hold a file for a moment).
const RETRY_DELAYS_MS: [u64; 5] = [15, 25, 40, 60, 100];

pub fn load<T: DeserializeOwned>(
    path: &Path,
    fallback: impl FnOnce() -> T,
    log: &dyn Fn(&str),
) -> io::Result<T> {
    let bytes = match read_with_retries(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(fallback()),
        Err(e) => return Err(e),
    };
    match serde_json::from_slice::<Option<T>>(&bytes) {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Ok(fallback()),
        Err(e) => {
            retry_io(|| std::fs::rename(path, with_suffix(path, ".bad")))?;
            log(&format!(
                "{name} was unreadable and has been reset ({category}). The old file is {name}.bad.",
                name = file_name(path),
                category = category(&e),
            ));
            Ok(fallback())
        }
    }
}

fn read_with_retries(path: &Path) -> io::Result<Vec<u8>> {
    let mut result = std::fs::read(path);
    for ms in RETRY_DELAYS_MS {
        match &result {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(ms));
        result = std::fs::read(path);
    }
    result
}

fn retry_io(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut result = op();
    for ms in RETRY_DELAYS_MS {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(ms));
        result = op();
    }
    result
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = with_suffix(
        path,
        &format!(".{}.{}.tmp", std::process::id(), random_hex()),
    );
    let result = write_new(&temp, &json).and_then(|()| move_into_place(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn write_new(temp: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    file.write_all(bytes)?;
    // On disk before the rename, so a power cut can't leave the new name on an empty file.
    file.sync_all()
}

fn move_into_place(temp: &Path, path: &Path) -> io::Result<()> {
    let mut result = std::fs::rename(temp, path);
    for ms in RETRY_DELAYS_MS {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(ms));
        result = std::fs::rename(temp, path);
    }
    result
}

fn category(e: &serde_json::Error) -> &'static str {
    match e.classify() {
        serde_json::error::Category::Io => "io",
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

/// 32 hex digits from the standard library's randomly keyed hasher.
fn random_hex() -> String {
    let state = RandomState::new();
    let part = |salt: u64| {
        let mut h = state.build_hasher();
        h.write_u64(salt);
        h.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}
