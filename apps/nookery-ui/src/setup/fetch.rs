//! `nookery-ui.exe --update-fetch --parent <pid> --dir <install folder>`: the update check,
//! in a process of its own so WinHTTP and TLS never load into `nookery.exe`. No window. It
//! answers on stdout with one JSON line ([`FetchReply`]) and exits.
//!
//! 1. The feed ([`fetch::feed_url`]), at most 64 KiB, parsed with [`release::parse_feed_for`]
//!    (a plain-http `127.0.0.1` link only under the development rules).
//! 2. Not newer than this version: `{"UpToDate":true}`.
//! 3. Newer: the setup file is downloaded to `<dir>\pending\Nookery-Setup-<v>.exe.part`, its
//!    size and SHA-256 checked as it is written, its signer checked against
//!    [`fetch::SIGNER_SHA256`] (nothing, while releases are unsigned), and renamed to drop
//!    `.part`. One already there with the right hash isn't downloaded again.
//! 4. Every other file in `pending\` is deleted. Answer `{"Ready":"1.1.0","Notes":[…]}`.
//! 5. Anything wrong: `{"Failed":<code>}` ([`fetch::Error::code`], a Windows error, or
//!    [`FEED_UNREADABLE`]), and no file is left half-written.
//!
//! It writes only in `<dir>\pending\`, and only when `<dir>` is Nookery's own install folder
//! (the sandbox's under the development rules).

use super::dev_rules;
use nookery_core::release::{self, Version};
use nookery_ipc::FetchReply;
use nookery_win::fetch::{self, Rules};
use nookery_win::install;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The feed is at most this big.
const MAX_FEED: u64 = 64 * 1024;
/// The feed's own time limit.
const FEED_TIMEOUT: Duration = Duration::from_secs(30);
/// The setup file's: the main process ends a fetch still running after 30 minutes anyway.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// The feed couldn't be read as one (malformed, a bad version, link, hash or size).
pub const FEED_UNREADABLE: u32 = 9007;
/// `--dir` isn't Nookery's install folder.
pub const NOT_THE_INSTALL: u32 = 9008;
/// This build has no feed.
pub const NO_FEED: u32 = 9009;

/// The setup file's name for a version, as the main process looks for it.
pub fn setup_name(version: &Version) -> String {
    format!("Nookery-Setup-{version}.exe")
}

/// The check, for the install folder `dir`.
pub fn run(dir: &Path) -> FetchReply {
    match check(dir) {
        Ok(reply) => reply,
        Err(code) => FetchReply::Failed(code),
    }
}

fn check(dir: &Path) -> Result<FetchReply, u32> {
    let own = install_dir().ok_or(NOT_THE_INSTALL)?;
    if !same_folder(dir, &own) {
        return Err(NOT_THE_INSTALL);
    }
    let url = fetch::feed_url();
    if url.is_empty() {
        return Err(NO_FEED);
    }
    let rules = Rules::for_build();
    let body = fetch::get(&url, rules, MAX_FEED, FEED_TIMEOUT).map_err(fetch::Error::code)?;
    let feed = release::parse_feed_for(&body, rules.loopback_http).map_err(|_| FEED_UNREADABLE)?;
    let running: Version = super::VERSION.parse().expect("the crate's version parses");
    if !release::is_newer(&feed, &running) {
        return Ok(FetchReply::UpToDate);
    }

    let pending = own.join("pending");
    std::fs::create_dir_all(&pending).map_err(|e| os(&e))?;
    let file = pending.join(setup_name(&feed.version));
    // A file already waiting is kept only if it passes every check a download would.
    let have = file.is_file()
        && fetch::sha256_file(&file).is_ok_and(|h| h == feed.sha256)
        && std::fs::metadata(&file).is_ok_and(|m| m.len() == feed.size)
        && fetch::verify_signature(&file, fetch::SIGNER_SHA256.as_ref()).is_ok();
    if !have {
        let mut part = file.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        fetch::download(
            &feed.url,
            rules,
            feed.size,
            &feed.sha256,
            DOWNLOAD_TIMEOUT,
            &part,
        )
        .map_err(fetch::Error::code)?;
        if let Err(e) = fetch::verify_signature(&part, fetch::SIGNER_SHA256.as_ref()) {
            let _ = std::fs::remove_file(&part);
            return Err(e.code());
        }
        let _ = std::fs::remove_file(&file);
        if let Err(e) = std::fs::rename(&part, &file) {
            let _ = std::fs::remove_file(&part);
            return Err(os(&e));
        }
    }
    clear_others(&pending, &file);
    Ok(FetchReply::Ready {
        version: feed.version.to_string(),
        notes: feed.notes,
        sha256: release::to_hex(&feed.sha256),
        size: feed.size,
    })
}

/// Deletes every file in `pending` but `keep`. One still in use stays for next time.
fn clear_others(pending: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(pending) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path != keep && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Nookery's install folder: the real one, or under the development rules the sandbox's
/// (None without a sandbox).
fn install_dir() -> Option<PathBuf> {
    let sandbox = if dev_rules() {
        Some(PathBuf::from(
            std::env::var_os("NOOKERY_SANDBOX").filter(|s| !s.is_empty())?,
        ))
    } else {
        None
    };
    install::places(dev_rules(), sandbox.as_deref())
        .ok()
        .map(|p| p.dir())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let text = |p: &Path| {
        std::path::absolute(p)
            .unwrap_or_else(|_| p.to_owned())
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_lowercase()
    };
    text(a) == text(b)
}

fn os(e: &std::io::Error) -> u32 {
    e.raw_os_error().map_or(1, |c| c as u32)
}

/// `--update-fetch`: the check, its answer on stdout. 0 when it answered.
pub fn run_and_answer(dir: &Path) -> i32 {
    use std::io::Write;
    let line = run(dir).to_line();
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_ok() {
        0
    } else {
        1
    }
}
