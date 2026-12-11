//! The installer's registry values, behind a trait: the real `HKCU`, or under the development
//! rules a JSON file standing in for it (`<sandbox>\install\registry.json`), so no test writes
//! the real registry. Keys are paths under `HKCU`, such as
//! `Software\Microsoft\Windows\CurrentVersion\Uninstall\Nookery`. Key and value names ignore
//! case, as the registry's do.

use nookery_core::json_file;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

/// A value: a string (`REG_SZ`), a DWORD, or bytes (`REG_BINARY`, such as Task Manager's
/// `StartupApproved` switches).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Dword(u32),
    String(String),
    Binary(Vec<u8>),
}

pub trait Registry {
    /// The value, or None if it or its key isn't there.
    fn get(&self, key: &str, name: &str) -> io::Result<Option<Value>>;
    /// Sets the value, making its key if need be.
    fn set(&self, key: &str, name: &str, value: &Value) -> io::Result<()>;
    /// Deletes the value; one that isn't there is fine.
    fn delete_value(&self, key: &str, name: &str) -> io::Result<()>;
    /// Deletes the key, its values and its subkeys; one that isn't there is fine.
    fn delete_key(&self, key: &str) -> io::Result<()>;
}

// ---- the stand-in ------------------------------------------------------------------------------

/// A JSON file of keys, each a map of value names to values.
pub struct FileRegistry {
    path: PathBuf,
}

type Hive = BTreeMap<String, BTreeMap<String, Value>>;

impl FileRegistry {
    pub fn new(path: PathBuf) -> FileRegistry {
        FileRegistry { path }
    }

    fn load(&self) -> io::Result<Hive> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Hive::new()),
            Err(e) => Err(e),
        }
    }

    fn save(&self, hive: &Hive) -> io::Result<()> {
        json_file::save(&self.path, hive)
    }
}

/// The name in `names` that is `name`, ignoring case.
fn find<'a, V>(map: &'a BTreeMap<String, V>, name: &str) -> Option<&'a String> {
    map.keys().find(|k| k.eq_ignore_ascii_case(name))
}

impl Registry for FileRegistry {
    fn get(&self, key: &str, name: &str) -> io::Result<Option<Value>> {
        let hive = self.load()?;
        Ok(find(&hive, key)
            .and_then(|k| hive.get(k))
            .and_then(|values| find(values, name).and_then(|n| values.get(n)))
            .cloned())
    }

    fn set(&self, key: &str, name: &str, value: &Value) -> io::Result<()> {
        let mut hive = self.load()?;
        let key = find(&hive, key).cloned().unwrap_or_else(|| key.to_owned());
        let values = hive.entry(key).or_default();
        let name = find(values, name)
            .cloned()
            .unwrap_or_else(|| name.to_owned());
        values.insert(name, value.clone());
        self.save(&hive)
    }

    fn delete_value(&self, key: &str, name: &str) -> io::Result<()> {
        let mut hive = self.load()?;
        let Some(key) = find(&hive, key).cloned() else {
            return Ok(());
        };
        let values = hive.get_mut(&key).expect("found above");
        let Some(name) = find(values, name).cloned() else {
            return Ok(());
        };
        values.remove(&name);
        self.save(&hive)
    }

    fn delete_key(&self, key: &str) -> io::Result<()> {
        let mut hive = self.load()?;
        let prefix = format!("{}\\", key.to_ascii_lowercase());
        let before = hive.len();
        hive.retain(|k, _| {
            let lower = k.to_ascii_lowercase();
            !(lower.eq_ignore_ascii_case(key) || lower.starts_with(&prefix))
        });
        if hive.len() == before {
            return Ok(());
        }
        self.save(&hive)
    }
}

// ---- the real HKCU -----------------------------------------------------------------------------

/// How many times this process has opened a real `HKCU` key through [`CurrentUser`]. Tests
/// check it stays 0.
static REAL_OPENS: AtomicUsize = AtomicUsize::new(0);

pub fn real_opens() -> usize {
    REAL_OPENS.load(Ordering::SeqCst)
}

/// The real `HKCU`.
pub struct CurrentUser;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// An open key, closed when dropped.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is open and ours.
        unsafe { RegCloseKey(self.0) };
    }
}

impl CurrentUser {
    /// Opens `key` for `access`: None if it isn't there.
    fn open(key: &str, access: u32) -> io::Result<Option<Key>> {
        REAL_OPENS.fetch_add(1, Ordering::SeqCst);
        let name = wide(key);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: `name` is NUL-terminated and `hkey` is live.
        let code = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, access, &mut hkey) };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        Ok(Some(Key(hkey)))
    }

    fn create(key: &str) -> io::Result<Key> {
        REAL_OPENS.fetch_add(1, Ordering::SeqCst);
        let name = wide(key);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: `name` is NUL-terminated, `hkey` is live; no class, security or disposition.
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        })?;
        Ok(Key(hkey))
    }
}

impl Registry for CurrentUser {
    fn get(&self, key: &str, name: &str) -> io::Result<Option<Value>> {
        let Some(key) = Self::open(key, KEY_QUERY_VALUE)? else {
            return Ok(None);
        };
        let name = wide(name);
        let mut buffer = vec![0u8; 512];
        loop {
            let mut kind = 0u32;
            let mut size = buffer.len() as u32;
            // SAFETY: the key is open; `name`, `kind`, `buffer` and `size` are live, and
            // `size` is the buffer's length.
            let code = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    buffer.as_mut_ptr(),
                    &mut size,
                )
            };
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if code == ERROR_MORE_DATA {
                buffer.resize(size as usize + 2, 0);
                continue;
            }
            check(code)?;
            let data = &buffer[..size as usize];
            return Ok(match kind {
                REG_DWORD if data.len() == 4 => Some(Value::Dword(u32::from_le_bytes(
                    data.try_into().expect("four bytes"),
                ))),
                REG_BINARY => Some(Value::Binary(data.to_vec())),
                REG_SZ | REG_EXPAND_SZ => {
                    let units: Vec<u16> = data
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&c| u16::from_le_bytes(c))
                        .take_while(|&u| u != 0)
                        .collect();
                    Some(Value::String(String::from_utf16_lossy(&units)))
                }
                _ => None,
            });
        }
    }

    fn set(&self, key: &str, name: &str, value: &Value) -> io::Result<()> {
        let key = Self::create(key)?;
        let name = wide(name);
        let (kind, bytes): (u32, Vec<u8>) = match value {
            Value::Dword(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
            Value::Binary(bytes) => (REG_BINARY, bytes.clone()),
            Value::String(s) => (
                REG_SZ,
                wide(s).iter().flat_map(|u| u.to_le_bytes()).collect(),
            ),
        };
        // SAFETY: the key is open; `name` and `bytes` are live and `bytes`' length is given.
        check(unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                kind,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        })
    }

    fn delete_value(&self, key: &str, name: &str) -> io::Result<()> {
        let Some(key) = Self::open(key, KEY_SET_VALUE)? else {
            return Ok(());
        };
        let name = wide(name);
        // SAFETY: the key is open and `name` is NUL-terminated.
        let code = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(code)
    }

    fn delete_key(&self, key: &str) -> io::Result<()> {
        REAL_OPENS.fetch_add(1, Ordering::SeqCst);
        let name = wide(key);
        // SAFETY: `name` is NUL-terminated.
        let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, name.as_ptr()) };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        // Given a subkey, RegDeleteTreeW deletes it too, not just what's in it.
        check(code)
    }
}
