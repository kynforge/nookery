//! Changes to a layout. Each returns a new layout; paths compare without case, as Windows does.

use crate::model::{Layout, Nook, NookKind};
use crate::paths::{PathKey, PathMap, PathSet, same};

impl Layout {
    pub fn find(&self, nook_id: &str) -> Option<&Nook> {
        self.nooks.iter().find(|n| n.id == nook_id)
    }

    pub fn add(&self, nook: Nook) -> Layout {
        let mut next = self.clone();
        next.nooks.push(nook);
        next
    }

    pub fn update(&self, nook_id: &str, change: impl FnOnce(&Nook) -> Nook) -> Layout {
        let mut change = Some(change);
        let mut next = self.clone();
        for n in next.nooks.iter_mut().filter(|n| n.id == nook_id) {
            // C# applies `change` to every nook with the id; ids are unique, so only the first is changed here.
            if let Some(change) = change.take() {
                *n = change(n);
            }
        }
        next
    }

    /// Puts items into a group nook (at `index`, or the end), taking them out of any other nook.
    pub fn add_items(&self, nook_id: &str, paths: &[String], index: Option<usize>) -> Layout {
        if !matches!(self.find(nook_id), Some(n) if n.kind == NookKind::Group) {
            return self.clone();
        }
        let mut set = PathSet::new();
        let mut adding: Vec<String> = Vec::new();
        for p in paths {
            if set.insert(p.as_str().into()) {
                adding.push(p.clone());
            }
        }

        let nooks = self
            .nooks
            .iter()
            .map(|n| {
                let mut kept: Vec<String> = n
                    .items
                    .iter()
                    .filter(|p| !set.contains(&PathKey::from(p.as_str())))
                    .cloned()
                    .collect();
                if n.id == nook_id {
                    let mut at = index.unwrap_or(kept.len()).min(kept.len());
                    // The drop position counts items as they were shown, including any being moved within this nook.
                    if let Some(i) = index {
                        let moved_before = n
                            .items
                            .iter()
                            .take(i)
                            .filter(|p| set.contains(&PathKey::from(p.as_str())))
                            .count();
                        at = (i - moved_before).min(kept.len());
                    }
                    kept.splice(at..at, adding.iter().cloned());
                }
                if kept.len() == n.items.len() && n.id != nook_id {
                    n.clone()
                } else {
                    Nook {
                        items: kept,
                        ..n.clone()
                    }
                }
            })
            .collect();
        Layout {
            nooks,
            ..self.clone()
        }
    }

    pub fn remove_items(&self, paths: &[String]) -> Layout {
        let set: PathSet = paths.iter().map(|p| p.as_str().into()).collect();
        let nooks = self
            .nooks
            .iter()
            .map(|n| {
                if n.items
                    .iter()
                    .any(|p| set.contains(&PathKey::from(p.as_str())))
                {
                    Nook {
                        items: n
                            .items
                            .iter()
                            .filter(|p| !set.contains(&PathKey::from(p.as_str())))
                            .cloned()
                            .collect(),
                        ..n.clone()
                    }
                } else {
                    n.clone()
                }
            })
            .collect();
        Layout {
            nooks,
            ..self.clone()
        }
    }

    pub fn rename_item(&self, old: &str, new: &str) -> Layout {
        let nooks = self
            .nooks
            .iter()
            .map(|n| {
                if n.items.iter().any(|p| same(p, old)) {
                    let items = n
                        .items
                        .iter()
                        .map(|p| {
                            if same(p, old) {
                                new.to_owned()
                            } else {
                                p.clone()
                            }
                        })
                        .collect();
                    Nook { items, ..n.clone() }
                } else {
                    n.clone()
                }
            })
            .collect();
        Layout {
            nooks,
            ..self.clone()
        }
    }

    /// Returns the layout without the nook, and the items it held (they go back on the desktop).
    pub fn delete(&self, nook_id: &str) -> (Layout, Vec<String>) {
        let released = self
            .find(nook_id)
            .map(|n| n.items.clone())
            .unwrap_or_default();
        let nooks = self
            .nooks
            .iter()
            .filter(|n| n.id != nook_id)
            .cloned()
            .collect();
        (
            Layout {
                nooks,
                ..self.clone()
            },
            released,
        )
    }

    /// Every item held by a group nook, mapped to that nook's id.
    pub fn claimed(&self) -> PathMap<String> {
        let mut map = PathMap::new();
        for n in self.nooks.iter().filter(|n| n.kind == NookKind::Group) {
            for p in &n.items {
                map.entry(p.as_str().into()).or_insert_with(|| n.id.clone());
            }
        }
        map
    }
}
