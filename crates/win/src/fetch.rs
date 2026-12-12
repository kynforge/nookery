//! Fetching the update feed and the setup file it names, over WinHTTP, synchronously. Used
//! only by the short-lived fetch process (`nookery-ui.exe --update-fetch`): `nookery.exe`
//! never calls it, so WinHTTP and TLS never load into the main process.
//!
//! - HTTPS only. Plain http is allowed for `127.0.0.1` alone, and only under the development
//!   rules ([`Rules::for_build`]), for tests against a local server.
//! - Redirects are followed by hand (at most five), each checked by the same rules, so no
//!   redirect can lead to plain http.
//! - Nothing is sent but `User-Agent: Nookery/<version>`: no cookies, no ids.
//! - Every read stops at a cap. A download is hashed (SHA-256, BCrypt) as it is written, and
//!   a wrong size or hash leaves no file.
//! - The hashing and the signature check are in [`crate::verify`] (re-exported here), which
//!   the main process uses too without linking any of WinHTTP.

use crate::verify::Sha256;
pub use crate::verify::{
    Revocation, SIGNER_SHA256, sha256, sha256_file, signer, signer_with, verify_signature,
    verify_signature_with,
};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
    WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTP,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows_sys::core::w;

/// What went wrong. [`Error::code`] is what About shows ("error 12007").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A WinHTTP or Windows error code (12002 timeout, 12007 name not resolved, …).
    Win32(u32),
    /// The server answered with this HTTP status.
    Status(u32),
    /// Not https (or, under the development rules, not http on 127.0.0.1).
    NotHttps,
    /// More bytes than allowed.
    TooBig,
    /// A download whose size isn't the feed's.
    WrongSize,
    /// A download whose SHA-256 isn't the feed's.
    WrongHash,
    /// Not signed by the expected signer.
    WrongSigner,
    /// More than five redirects.
    TooManyRedirects,
}

impl Error {
    /// The number shown and logged. Nookery's own reasons are 9001 and up, clear of
    /// Windows' and HTTP's codes.
    pub fn code(self) -> u32 {
        match self {
            Error::Win32(c) | Error::Status(c) => c,
            Error::NotHttps => 9001,
            Error::TooBig => 9002,
            Error::WrongSize => 9003,
            Error::WrongHash => 9004,
            Error::WrongSigner => 9005,
            Error::TooManyRedirects => 9006,
        }
    }

    fn last() -> Error {
        // SAFETY: no preconditions.
        Error::Win32(unsafe { GetLastError() })
    }

    pub(crate) fn io(e: &io::Error) -> Error {
        Error::Win32(e.raw_os_error().map_or(1, |c| c as u32))
    }
}

/// Which addresses may be fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// Plain http to `127.0.0.1` too: the development rules' local test feed.
    pub loopback_http: bool,
}

impl Rules {
    /// This build's: loopback http only under the development rules (a debug build, or a
    /// `measure` build, never shipped).
    pub fn for_build() -> Rules {
        Rules {
            loopback_http: cfg!(any(debug_assertions, feature = "measure")),
        }
    }
}

/// The feed's address ([`nookery_core::release::feed_url`], where `nookery.exe` reads it
/// without linking this module).
pub use nookery_core::release::feed_url;

const MAX_REDIRECTS: usize = 5;

/// `url`'s body, at most `max_bytes` of it.
pub fn get(url: &str, rules: Rules, max_bytes: u64, timeout: Duration) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    fetch(url, rules, max_bytes, timeout, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

/// Downloads `url` to `to`, which must come to exactly `size` bytes with SHA-256 `sha256`.
/// On any failure `to` is deleted.
pub fn download(
    url: &str,
    rules: Rules,
    size: u64,
    sha256: &[u8; 32],
    timeout: Duration,
    to: &Path,
) -> Result<(), Error> {
    let result = (|| {
        let mut file = File::create(to).map_err(|e| Error::io(&e))?;
        let mut hash = Sha256::new()?;
        let got = fetch(url, rules, size, timeout, &mut |chunk| {
            hash.update(chunk)?;
            file.write_all(chunk).map_err(|e| Error::io(&e))
        })?;
        file.sync_all().map_err(|e| Error::io(&e))?;
        if got != size {
            return Err(Error::WrongSize);
        }
        if hash.finish()? != *sha256 {
            return Err(Error::WrongHash);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(to);
    }
    result
}

// ---- WinHTTP --------------------------------------------------------------------------------

/// A WinHTTP handle, closed when dropped.
struct Internet(*mut core::ffi::c_void);

impl Internet {
    fn new(h: *mut core::ffi::c_void) -> Result<Internet, Error> {
        if h.is_null() {
            Err(Error::last())
        } else {
            Ok(Internet(h))
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: an open WinHTTP handle, closed once.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// A URL that the rules allow, cracked.
struct Target {
    https: bool,
    host: Vec<u16>,
    port: u16,
    /// Path and query, NUL-terminated.
    object: Vec<u16>,
    loopback: bool,
}

fn crack(url: &str, rules: Rules) -> Result<Target, Error> {
    let wide: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    let mut c = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        dwSchemeLength: u32::MAX,
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    // SAFETY: `wide` is NUL-terminated and outlives `c`, whose pointers point into it.
    if url.is_empty() || unsafe { WinHttpCrackUrl(wide.as_ptr(), 0, 0, &mut c) } == 0 {
        return Err(Error::NotHttps);
    }
    let part = |p: *mut u16, len: u32| -> Vec<u16> {
        if p.is_null() {
            Vec::new()
        } else {
            // SAFETY: WinHTTP points into `wide`, with this length.
            unsafe { std::slice::from_raw_parts(p, len as usize) }.to_vec()
        }
    };
    let host = part(c.lpszHostName, c.dwHostNameLength);
    let loopback = String::from_utf16_lossy(&host) == "127.0.0.1";
    let https = c.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
    let allowed =
        https || (c.nScheme == WINHTTP_INTERNET_SCHEME_HTTP && rules.loopback_http && loopback);
    if !allowed || host.is_empty() {
        return Err(Error::NotHttps);
    }
    let mut object = part(c.lpszUrlPath, c.dwUrlPathLength);
    object.extend(part(c.lpszExtraInfo, c.dwExtraInfoLength));
    if object.is_empty() {
        object.push(u16::from(b'/'));
    }
    object.push(0);
    Ok(Target {
        https,
        host: host.into_iter().chain(Some(0)).collect(),
        port: c.nPort,
        object,
        loopback,
    })
}

/// Fetches `url`, handing each chunk to `sink`, and returns how many bytes there were.
fn fetch(
    url: &str,
    rules: Rules,
    max_bytes: u64,
    timeout: Duration,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut target = crack(url, rules)?;
    let agent: Vec<u16> = format!("Nookery/{}", env!("CARGO_PKG_VERSION"))
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let access = if target.loopback {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    // SAFETY: `agent` is NUL-terminated; no proxy names.
    let session = Internet::new(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            access,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    })?;
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    // SAFETY: an open session; the option's value is a live u32.
    unsafe {
        if WinHttpSetTimeouts(session.0, ms, ms, ms, ms) == 0
            || WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&raw const never).cast(),
                4,
            ) == 0
        {
            return Err(Error::last());
        }
    }

    for _ in 0..=MAX_REDIRECTS {
        // SAFETY: an open session; the host is NUL-terminated.
        let connection = Internet::new(unsafe {
            WinHttpConnect(session.0, target.host.as_ptr(), target.port, 0)
        })?;
        let flags = if target.https { WINHTTP_FLAG_SECURE } else { 0 };
        // SAFETY: an open connection; the strings are NUL-terminated; no referrer or types.
        let request = Internet::new(unsafe {
            WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                target.object.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
            )
        })?;
        let no_cookies: u32 = WINHTTP_DISABLE_COOKIES;
        // SAFETY: an open request; live values.
        unsafe {
            if WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const no_cookies).cast(),
                4,
            ) == 0
                || WinHttpSendRequest(request.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0)
                    == 0
                || WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0
            {
                return Err(Error::last());
            }
        }
        let status = query_number(&request, WINHTTP_QUERY_STATUS_CODE)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = query_text(&request, WINHTTP_QUERY_LOCATION)?;
            let next = if location.starts_with('/') {
                let scheme = if target.https { "https" } else { "http" };
                let host = String::from_utf16_lossy(&target.host[..target.host.len() - 1]);
                format!("{scheme}://{host}:{}{location}", target.port)
            } else {
                location
            };
            target = crack(&next, rules)?;
            if !target.loopback && access == WINHTTP_ACCESS_TYPE_NO_PROXY {
                // Left the loopback test server: only https gets here, which the next
                // round fetches through a session of its own.
                return fetch(&next, rules, max_bytes, timeout, sink);
            }
            continue;
        }
        if status != 200 {
            return Err(Error::Status(status));
        }
        if let Ok(length) = query_number64(&request, WINHTTP_QUERY_CONTENT_LENGTH)
            && length > max_bytes
        {
            return Err(Error::TooBig);
        }
        return read_body(&request, max_bytes, sink);
    }
    Err(Error::TooManyRedirects)
}

fn read_body(
    request: &Internet,
    max_bytes: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let mut available = 0u32;
        // SAFETY: an open request; `available` is live.
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut available) } == 0 {
            return Err(Error::last());
        }
        if available == 0 {
            return Ok(total);
        }
        let want = (available as usize).min(buf.len());
        let mut read = 0u32;
        // SAFETY: `buf` has room for `want` bytes.
        if unsafe { WinHttpReadData(request.0, buf.as_mut_ptr().cast(), want as u32, &mut read) }
            == 0
        {
            return Err(Error::last());
        }
        if read == 0 {
            return Ok(total);
        }
        total += u64::from(read);
        if total > max_bytes {
            return Err(Error::TooBig);
        }
        sink(&buf[..read as usize])?;
    }
}

fn query_number(request: &Internet, what: u32) -> Result<u32, Error> {
    let mut value = 0u32;
    let mut len = 4u32;
    // SAFETY: an open request; `value` holds 4 bytes.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            what | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&raw mut value).cast(),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(Error::last())
    } else {
        Ok(value)
    }
}

fn query_number64(request: &Internet, what: u32) -> Result<u64, Error> {
    let mut value = 0u64;
    let mut len = 8u32;
    // SAFETY: an open request; `value` holds 8 bytes.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            what | WINHTTP_QUERY_FLAG_NUMBER64,
            std::ptr::null(),
            (&raw mut value).cast(),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(Error::last())
    } else {
        Ok(value)
    }
}

/// A header's text. A long one (GitHub's signed download links run past 1,000 characters) is
/// read again into a buffer of the size WinHTTP asks for, up to 32 KiB.
fn query_text(request: &Internet, what: u32) -> Result<String, Error> {
    const MAX_BYTES: u32 = 32 * 1024;
    let mut len = 4096u32;
    loop {
        let mut buf = vec![0u16; len.div_ceil(2) as usize];
        // SAFETY: an open request; `buf` holds at least `len` bytes.
        let ok = unsafe {
            WinHttpQueryHeaders(
                request.0,
                what,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            return Ok(String::from_utf16_lossy(&buf[..len as usize / 2]));
        }
        let error = Error::last();
        // ERROR_INSUFFICIENT_BUFFER: `len` is now the size needed, in bytes.
        if error != Error::Win32(122) || len <= (buf.len() * 2) as u32 || len > MAX_BYTES {
            return Err(error);
        }
    }
}
