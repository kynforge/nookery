//! Pure rules for setup and updates: versions, what setup does given what's installed, and
//! the update feed.

use serde::Deserialize;
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// A version: `major.minor.patch`, with an optional pre-release (`1.0.0-rc.1`), ordered as
/// SemVer orders them: a pre-release comes before its release, and its dot-separated parts
/// compare numerically when both are numbers. Build metadata (`+…`) isn't accepted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    /// Not a pre-release.
    pub fn is_release(&self) -> bool {
        self.pre.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionError;

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a version of the form 1.2.3 or 1.2.3-rc.1")
    }
}

impl std::error::Error for VersionError {}

/// A number with no sign and no leading zero.
fn number(s: &str) -> Result<u64, VersionError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0'))
    {
        return Err(VersionError);
    }
    s.parse().map_err(|_| VersionError)
}

impl FromStr for Version {
    type Err = VersionError;

    fn from_str(s: &str) -> Result<Version, VersionError> {
        let (core, pre) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(VersionError);
        };
        if let Some(pre) = pre {
            for part in pre.split('.') {
                let ok = !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
                if !ok {
                    return Err(VersionError);
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    number(part)?;
                }
            }
        }
        Ok(Version {
            major: number(major)?,
            minor: number(minor)?,
            patch: number(patch)?,
            pre: pre.map(str::to_owned),
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_pre(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// SemVer's pre-release order: part by part, numbers numerically and below words, words by
/// ASCII; a shorter list that matches so far comes first. Parsing refused leading zeros, so
/// equal order means equal text.
fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// What setup does, given this setup's version and the installed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupAction {
    /// Nothing installed.
    Install,
    /// The same version is installed.
    Reinstall,
    /// An older version is installed.
    Update { from: Version },
    /// A newer version is installed: setup doesn't go back.
    NewerInstalled { installed: Version },
}

pub fn setup_action(this: &Version, installed: Option<&Version>) -> SetupAction {
    match installed {
        None => SetupAction::Install,
        Some(installed) => match installed.cmp(this) {
            Ordering::Equal => SetupAction::Reinstall,
            Ordering::Less => SetupAction::Update {
                from: installed.clone(),
            },
            Ordering::Greater => SetupAction::NewerInstalled {
                installed: installed.clone(),
            },
        },
    }
}

/// Where releases are published: GitHub's link to the latest release's feed.
pub const GITHUB_FEED_URL: &str =
    "https://github.com/kynforge/nookery/releases/latest/download/nookery-feed.json";

/// The update feed's address in a release build: [`GITHUB_FEED_URL`], unless
/// `NOOKERY_FEED_URL` was set at build time (an empty one turns updates off).
pub const FEED_URL: &str = match option_env!("NOOKERY_FEED_URL") {
    Some(url) => url,
    None => GITHUB_FEED_URL,
};

/// The feed's address: [`FEED_URL`] in a release build. Under the development rules (debug
/// or `measure`) only `NOOKERY_FEED_URL` at run time, so tests and sandboxes never reach the
/// real feed; without it, updates are off. Empty means updates are off.
pub fn feed_url() -> String {
    #[cfg(any(debug_assertions, feature = "measure"))]
    return std::env::var_os("NOOKERY_FEED_URL")
        .map(|url| url.to_string_lossy().into_owned())
        .unwrap_or_default();
    #[cfg(not(any(debug_assertions, feature = "measure")))]
    FEED_URL.to_owned()
}

/// The largest setup file a feed may offer.
pub const MAX_SETUP_SIZE: u64 = 64 * 1024 * 1024;
/// At most this many lines of notes are kept...
pub const MAX_NOTES: usize = 3;
/// ...of at most this many characters each.
pub const MAX_NOTE_CHARS: usize = 120;

/// The update feed: `{"Version":"1.1.0","Url":"https://…","Sha256":"…","Size":…,"Notes":[…]}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub version: Version,
    pub url: String,
    pub sha256: [u8; 32],
    pub size: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedError {
    /// Not JSON of the feed's shape (a missing or mistyped field).
    Malformed,
    BadVersion,
    /// The URL isn't `https://` with a host.
    NotHttps,
    /// `Sha256` is missing or isn't 64 hex digits.
    BadHash,
    /// `Size` is 0 or over [`MAX_SETUP_SIZE`].
    BadSize,
}

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FeedError::Malformed => "the update feed is malformed",
            FeedError::BadVersion => "the update feed's version isn't one Nookery knows",
            FeedError::NotHttps => "the update feed's link isn't HTTPS",
            FeedError::BadHash => "the update feed's SHA-256 isn't whole",
            FeedError::BadSize => "the update feed's size is out of range",
        })
    }
}

impl std::error::Error for FeedError {}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawFeed {
    version: String,
    url: String,
    #[serde(default)]
    sha256: Option<String>,
    size: u64,
    #[serde(default)]
    notes: Vec<String>,
}

pub fn parse_feed(json: &[u8]) -> Result<Feed, FeedError> {
    parse_feed_for(json, false)
}

/// As [`parse_feed`]; with `loopback_http` (a development build's local test feed), the setup
/// file's link may also be plain `http://127.0.0.1[:port]/…`, and nowhere else.
pub fn parse_feed_for(json: &[u8], loopback_http: bool) -> Result<Feed, FeedError> {
    let raw: RawFeed = serde_json::from_slice(json).map_err(|_| FeedError::Malformed)?;
    let version: Version = raw.version.parse().map_err(|_| FeedError::BadVersion)?;
    if !is_https(&raw.url) && !(loopback_http && is_loopback_http(&raw.url)) {
        return Err(FeedError::NotHttps);
    }
    let sha256 = raw
        .sha256
        .as_deref()
        .and_then(hex32)
        .ok_or(FeedError::BadHash)?;
    if raw.size == 0 || raw.size > MAX_SETUP_SIZE {
        return Err(FeedError::BadSize);
    }
    let notes = raw
        .notes
        .iter()
        .take(MAX_NOTES)
        .map(|note| {
            note.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(MAX_NOTE_CHARS)
                .collect()
        })
        .collect();
    Ok(Feed {
        version,
        url: raw.url,
        sha256,
        size: raw.size,
        notes,
    })
}

/// `https://` (any case) and a host.
fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        && url[8..]
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|host| !host.is_empty())
}

/// `http://127.0.0.1`, with a port or not, then a path or nothing.
fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
        .map(|_| &url[7..])
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = host.split_once(':').unwrap_or((host, ""));
    name == "127.0.0.1" && port.bytes().all(|b| b.is_ascii_digit())
}

/// A SHA-256 as 64 lowercase hex digits.
pub fn to_hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// 64 hex digits (either case) as a SHA-256; None for anything else.
pub fn from_hex(s: &str) -> Option<[u8; 32]> {
    hex32(s)
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Whether the feed offers a later version than the running one.
pub fn is_newer(feed: &Feed, running: &Version) -> bool {
    // A pre-release never offers itself to a release build.
    feed.version > *running && (feed.version.is_release() || !running.is_release())
}
