//! Path keys: spelled as given, compared the way NTFS compares names.

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

/// Upper-cases each character by simple case mapping: a character whose upper case is
/// exactly one character is replaced by it, and any other (such as `ß`) is kept as it is.
/// NTFS and .NET's `OrdinalIgnoreCase` compare names this way.
pub fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

pub fn same(a: &str, b: &str) -> bool {
    a.chars().map(fold_char).eq(b.chars().map(fold_char))
}

/// A path that keeps its original spelling but is equal to, and hashes like, any other
/// spelling that differs only in case.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PathKey(String);

impl PathKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PartialEq for PathKey {
    fn eq(&self, other: &Self) -> bool {
        same(&self.0, &other.0)
    }
}

impl Eq for PathKey {}

impl Hash for PathKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for c in self.0.chars() {
            fold_char(c).hash(state);
        }
    }
}

impl From<&str> for PathKey {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for PathKey {
    fn from(s: String) -> Self {
        Self(s)
    }
}

pub type PathMap<V> = IndexMap<PathKey, V>;
pub type PathSet = IndexSet<PathKey>;
