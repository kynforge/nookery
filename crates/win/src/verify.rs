//! Checking a setup file: its SHA-256 (BCrypt) and its Authenticode signer (`WinVerifyTrust`).
//! Apart from [`crate::fetch`] so the main process can check a waiting update before running
//! it without linking WinHTTP.
//!
//! - [`signer`] and [`verify_signature`]: `WinVerifyTrust` with revocation checked along the
//!   whole chain ([`Revocation::Online`]), then the signing certificate's SHA-256 thumbprint
//!   against [`SIGNER_SHA256`].

use crate::fetch::Error;
use std::fs::File;
use std::path::Path;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_REVOKE_WHOLECHAIN,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};

/// SHA-256 of `bytes`.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new().expect("SHA-256 is always there");
    h.update(bytes).expect("hashing in memory");
    h.finish().expect("hashing in memory")
}

/// SHA-256 of a file, read in chunks.
pub fn sha256_file(path: &Path) -> Result<[u8; 32], Error> {
    use std::io::Read;
    let mut file = File::open(path).map_err(|e| Error::io(&e))?;
    let mut h = Sha256::new()?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| Error::io(&e))?;
        if n == 0 {
            return h.finish();
        }
        h.update(&buf[..n])?;
    }
}

// ---- SHA-256 --------------------------------------------------------------------------------

pub(crate) struct Sha256(BCRYPT_HASH_HANDLE);

impl Sha256 {
    pub(crate) fn new() -> Result<Sha256, Error> {
        let mut h: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        // SAFETY: the SHA-256 pseudo-handle; BCrypt allocates the hash object itself.
        let status = unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &mut h,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                0,
            )
        };
        if status < 0 {
            Err(Error::Win32(status as u32))
        } else {
            Ok(Sha256(h))
        }
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) -> Result<(), Error> {
        for chunk in bytes.chunks(u32::MAX as usize) {
            // SAFETY: an open hash; `chunk` is live.
            let status = unsafe { BCryptHashData(self.0, chunk.as_ptr(), chunk.len() as u32, 0) };
            if status < 0 {
                return Err(Error::Win32(status as u32));
            }
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<[u8; 32], Error> {
        let mut out = [0u8; 32];
        // SAFETY: an open hash; `out` holds 32 bytes.
        let status = unsafe { BCryptFinishHash(self.0, out.as_mut_ptr(), 32, 0) };
        if status < 0 {
            Err(Error::Win32(status as u32))
        } else {
            Ok(out)
        }
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        // SAFETY: an open hash, destroyed once.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

// ---- signatures -----------------------------------------------------------------------------

const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;
const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003_u32 as i32;
const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001_u32 as i32;

/// The SHA-256 thumbprint (of the DER encoding) of the certificate that must sign a
/// downloaded setup file. `None` while Nookery's releases are unsigned: then no signature is
/// checked at all (see [`verify_signature`]). When signing is added, set this to the signing
/// certificate's thumbprint, and every update must be signed by exactly that certificate.
pub const SIGNER_SHA256: Option<[u8; 32]> = None;

/// The SHA-256 thumbprint of the certificate that signed `path` (an embedded Authenticode
/// signature that Windows trusts, revocation checked along the whole chain), None for an
/// unsigned file, or an error for a signature that doesn't verify.
pub fn signer(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    signer_with(path, Revocation::Online)
}

/// How revocation is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    /// Along the whole chain, fetching lists and certificates as needed: the real check.
    Online,
    /// Not checked, and nothing fetched from the network (cached URLs only): for tests, which
    /// make no network call, and for the main process's second look at a waiting file whose
    /// signer the fetch process already checked online.
    Offline,
}

/// As [`signer`], with revocation checked as `revocation` says.
pub fn signer_with(path: &Path, revocation: Revocation) -> Result<Option<[u8; 32]>, Error> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: match revocation {
            Revocation::Online => WTD_REVOKE_WHOLECHAIN,
            Revocation::Offline => WTD_REVOKE_NONE,
        },
        dwProvFlags: match revocation {
            Revocation::Online => 0,
            Revocation::Offline => WTD_CACHE_ONLY_URL_RETRIEVAL,
        },
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `file` are live; no window.
    let result = unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE as _,
            &mut action,
            (&raw mut data).cast(),
        )
    };
    let thumbprint = if result == 0 {
        // SAFETY: verified, so the state data holds the signer's chain.
        unsafe {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            let signer = if provider.is_null() {
                std::ptr::null_mut()
            } else {
                WTHelperGetProvSignerFromChain(provider, 0, 0, 0)
            };
            if signer.is_null() || (*signer).csCertChain == 0 {
                None
            } else {
                // The chain's first element is the signing (leaf) certificate.
                let cert = (*(*signer).pasCertChain).pCert;
                if cert.is_null() || (*cert).pbCertEncoded.is_null() {
                    None
                } else {
                    let der = std::slice::from_raw_parts(
                        (*cert).pbCertEncoded,
                        (*cert).cbCertEncoded as usize,
                    );
                    Some(sha256(der))
                }
            }
        }
    } else {
        None
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: closes the state the verify opened.
    unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE as _,
            &mut action,
            (&raw mut data).cast(),
        )
    };
    match result {
        // Verified, but no certificate could be read: never treated as unsigned.
        0 => thumbprint.map(Some).ok_or(Error::WrongSigner),
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => Ok(None),
        other => Err(Error::Win32(other as u32)),
    }
}

/// Checks `path`'s signature against `expected`, a certificate's SHA-256 thumbprint
/// (normally [`SIGNER_SHA256`]).
///
/// - With one, it fails closed: an unsigned file, a signature that doesn't verify (revoked
///   included), or any other certificate is an error.
/// - With none (today: releases are unsigned), no signature is checked at all; the file passes.
///
/// Either way this is on top of, never instead of, the size and SHA-256 from the feed that
/// [`download`] always checks: a file reaches here only after those matched.
pub fn verify_signature(path: &Path, expected: Option<&[u8; 32]>) -> Result<(), Error> {
    verify_signature_with(path, expected, Revocation::Online)
}

/// As [`verify_signature`], with revocation checked as `revocation` says.
pub fn verify_signature_with(
    path: &Path,
    expected: Option<&[u8; 32]>,
    revocation: Revocation,
) -> Result<(), Error> {
    let Some(want) = expected else {
        return Ok(());
    };
    match signer_with(path, revocation)? {
        Some(got) if got == *want => Ok(()),
        _ => Err(Error::WrongSigner),
    }
}
