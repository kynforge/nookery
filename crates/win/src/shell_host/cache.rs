//! Icons the helper made, kept by path, size and last change. 0.1.4's `IconCache.cs` cleared
//! itself at 600 entries; this one is bounded by entries and by bytes, and drops the oldest
//! first.

use crate::render::IconPixels;
use nookery_core::paths::fold;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// 0.1.4's `MaxEntries`.
pub const MAX_ENTRIES: usize = 600;
/// About 32 icons of 256 px, or 2,000 of 32 px.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// (path folded as NTFS compares names, px, stamp).
type Key = (String, u32, u64);

pub struct IconCache {
    icons: HashMap<Key, Arc<IconPixels>>,
    /// Keys from oldest to newest. Every key in `icons` is here once.
    order: VecDeque<Key>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl IconCache {
    /// At most [`MAX_ENTRIES`] icons and [`MAX_BYTES`] of pixels.
    pub fn new() -> IconCache {
        Self::with_limits(MAX_ENTRIES, MAX_BYTES)
    }

    pub fn with_limits(max_entries: usize, max_bytes: usize) -> IconCache {
        IconCache {
            icons: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    /// The item's last-write time, as the cache's `stamp`: a changed file gets a new icon.
    /// 0 when it can't be read. Reads the file system, so call it when asking for an icon,
    /// not on every draw.
    pub fn stamp(path: &str) -> u64 {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64)
    }

    pub fn get(&self, path: &str, px: u32, stamp: u64) -> Option<Arc<IconPixels>> {
        self.icons.get(&(fold(path), px, stamp)).cloned()
    }

    /// Keeps `icon` as the newest entry, replacing one with the same key, and drops the oldest
    /// until both limits hold. An icon larger than the byte limit isn't kept. Returns it,
    /// shared.
    pub fn insert(&mut self, path: &str, px: u32, stamp: u64, icon: IconPixels) -> Arc<IconPixels> {
        let icon = Arc::new(icon);
        let key = (fold(path), px, stamp);
        if let Some(old) = self.icons.remove(&key) {
            self.bytes -= old.pixels.len();
            self.order.retain(|k| *k != key);
        }
        let size = icon.pixels.len();
        if size > self.max_bytes || self.max_entries == 0 {
            return icon;
        }
        while self.icons.len() >= self.max_entries || self.bytes + size > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(gone) = self.icons.remove(&oldest) {
                self.bytes -= gone.pixels.len();
            }
        }
        self.bytes += size;
        self.order.push_back(key.clone());
        self.icons.insert(key, icon.clone());
        icon
    }

    pub fn len(&self) -> usize {
        self.icons.len()
    }

    pub fn is_empty(&self) -> bool {
        self.icons.is_empty()
    }

    /// Bytes of pixels held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn clear(&mut self) {
        self.icons.clear();
        self.order.clear();
        self.bytes = 0;
    }
}
