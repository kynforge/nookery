//! The hidden-items journal: which nook hid which desktop item, so releasing a nook shows
//! its items again. Written as `{"Entries": path -> nook, "Ids": path -> file identity}`;
//! 0.1.4's first format (a plain path -> nook map) still loads.

use crate::paths::{PathKey, PathMap};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct HiddenJournal {
    pub entries: PathMap<String>,
    pub ids: PathMap<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Current {
        #[serde(rename = "Entries")]
        entries: PathMap<String>,
        #[serde(rename = "Ids", default)]
        ids: PathMap<String>,
    },
    FirstFormat(PathMap<String>),
}

impl<'de> Deserialize<'de> for HiddenJournal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Current { entries, ids } => Self { entries, ids },
            Stored::FirstFormat(entries) => Self {
                entries,
                ids: PathMap::new(),
            },
        })
    }
}

impl HiddenJournal {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn id_of(&self, path: &str) -> Option<&str> {
        self.ids.get(&PathKey::from(path)).map(String::as_str)
    }

    pub fn with(&self, path: &str, nook_id: &str, id: Option<&str>) -> Self {
        let mut next = self.clone();
        next.entries.insert(path.into(), nook_id.to_owned());
        if let Some(id) = id {
            next.ids.insert(path.into(), id.to_owned());
        }
        next
    }

    pub fn without(&self, path: &str) -> Self {
        let mut next = self.clone();
        next.remove(path);
        next
    }

    /// A hidden item was renamed: its entry and identity follow it. Items Nookery never
    /// hid stay out of the journal.
    pub fn moved(&self, old: &str, new: &str) -> Self {
        match self.entries.get(&PathKey::from(old)) {
            None => self.clone(),
            Some(nook) => self.without(old).with(new, nook, self.id_of(old)),
        }
    }

    /// Records what was just hidden (with identities from `id_of`) and un-hidden, and
    /// follows items between nooks.
    pub fn apply(
        &self,
        desired: &PathMap<String>,
        hidden: &[String],
        unhidden: &[String],
        id_of: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let mut next = self.clone();
        for p in unhidden {
            next.remove(p);
        }
        for p in hidden {
            let key = PathKey::from(p.as_str());
            let Some(nook) = desired.get(&key) else {
                continue;
            };
            next.entries.insert(key.clone(), nook.clone());
            if let Some(id) = id_of(p) {
                next.ids.insert(key, id);
            }
        }
        for (key, nook) in next.entries.iter_mut() {
            if let Some(d) = desired.get(key) {
                nook.clone_from(d);
            }
        }
        next
    }

    fn remove(&mut self, path: &str) {
        let key = PathKey::from(path);
        self.entries.shift_remove(&key);
        self.ids.shift_remove(&key);
    }
}
