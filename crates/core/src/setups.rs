//! Layouts per monitor setup: where every nook sat on each arrangement of monitors seen, so a
//! change of monitors (a game switching to one screen, a laptop docking) puts the nooks back
//! where they were the last time the monitors were like this.
//!
//! Kept in `setups.json` beside the layout, so the layout stays as 0.1.4 reads it. A setup
//! seen for the first time changes nothing: the nooks follow their monitors as before.

use crate::model::{Display, Layout, Placement};
use serde::{Deserialize, Serialize};

/// The most setups remembered; the one used longest ago goes first.
pub const MAX_SETUPS: usize = 8;

/// One nook's place on one setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SetupPlacement {
    pub nook_id: String,
    pub placement: Placement,
}

/// Every nook's place on one arrangement of monitors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Setup {
    /// [`setup_key`] of the monitors.
    pub key: String,
    #[serde(default)]
    pub placements: Vec<SetupPlacement>,
}

/// The setups remembered, the one used last at the end.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Setups {
    /// The setup the layout was last on, so a start on other monitors switches too.
    #[serde(default)]
    pub last: String,
    #[serde(default)]
    pub setups: Vec<Setup>,
}

/// Names an arrangement of monitors by their sizes and places, in any order: the same
/// monitors in the same places give the same key, whatever ids Windows gave them.
pub fn setup_key(displays: &[Display]) -> String {
    let mut parts: Vec<String> = displays
        .iter()
        .map(|d| {
            let b = d.bounds;
            format!(
                "{}x{}@{},{}{}",
                b.width.round(),
                b.height.round(),
                b.x.round(),
                b.y.round(),
                if d.is_primary { "p" } else { "" }
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

impl Setups {
    /// Remembers where the layout's nooks are as the setup `key`, most recent last.
    pub fn remember(&mut self, key: &str, layout: &Layout) {
        if key.is_empty() {
            return;
        }
        self.setups.retain(|s| s.key != key);
        self.setups.push(Setup {
            key: key.to_owned(),
            placements: layout
                .nooks
                .iter()
                .map(|n| SetupPlacement {
                    nook_id: n.id.clone(),
                    placement: n.placement.clone(),
                })
                .collect(),
        });
        let over = self.setups.len().saturating_sub(MAX_SETUPS);
        self.setups.drain(..over);
    }

    /// The layout with each nook where it was on setup `key`, or `None` for a setup not seen
    /// before. Nooks made since keep their place.
    pub fn recall(&self, key: &str, layout: &Layout) -> Option<Layout> {
        let setup = self.setups.iter().find(|s| s.key == key)?;
        let mut next = layout.clone();
        for n in &mut next.nooks {
            if let Some(p) = setup.placements.iter().find(|p| p.nook_id == n.id) {
                n.placement = p.placement.clone();
            }
        }
        Some(next)
    }

    /// The monitors changed from setup `from` to `to`: remembers the layout as `from` and
    /// gives the layout for `to` (`None`: keep it as it is).
    pub fn switch(&mut self, from: &str, to: &str, layout: &Layout) -> Option<Layout> {
        self.last = to.to_owned();
        if from == to {
            return None;
        }
        self.remember(from, layout);
        self.recall(to, layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Nook, Rect};

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    fn display(id: &str, x: f64, primary: bool) -> Display {
        Display {
            id: id.into(),
            bounds: rect(x, 0.0, 1920.0, 1080.0),
            work_area: rect(x, 0.0, 1920.0, 1040.0),
            is_primary: primary,
        }
    }

    fn nook(id: &str, x: f64) -> Nook {
        let mut n: Nook = serde_json::from_value(serde_json::json!({
            "Id": id, "Title": id,
            "Placement": {"DisplayId": "d", "DisplayBounds": {"X":0,"Y":0,"Width":1920,"Height":1080},
                          "Rect": {"X":0,"Y":0,"Width":300,"Height":200}}
        }))
        .unwrap();
        n.placement.rect.x = x;
        n
    }

    #[test]
    fn the_key_ignores_order_and_ids() {
        let a = [display("1", 0.0, true), display("2", -1920.0, false)];
        let b = [display("x", -1920.0, false), display("y", 0.0, true)];
        assert_eq!(setup_key(&a), setup_key(&b));
        assert_ne!(setup_key(&a), setup_key(&a[..1]));
    }

    #[test]
    fn switching_back_puts_the_nooks_where_they_were() {
        let two = "two";
        let one = "one";
        let mut setups = Setups::default();
        let on_two = Layout {
            version: 1,
            nooks: vec![nook("a", -1500.0), nook("b", 100.0)],
        };
        // First time on one monitor: nothing to recall.
        assert_eq!(setups.switch(two, one, &on_two), None);
        // Moved about on one monitor, and a new nook made.
        let mut on_one = on_two.clone();
        on_one.nooks[0].placement.rect.x = 400.0;
        on_one.nooks.push(nook("c", 800.0));
        let back = setups.switch(one, two, &on_one).unwrap();
        assert_eq!(back.nooks[0].placement.rect.x, -1500.0);
        assert_eq!(back.nooks[1].placement.rect.x, 100.0);
        assert_eq!(back.nooks[2].placement.rect.x, 800.0, "new nook stays");
        let again = setups.switch(two, one, &back).unwrap();
        assert_eq!(again.nooks[0].placement.rect.x, 400.0);
        assert_eq!(setups.switch(one, one, &again), None);
    }

    #[test]
    fn only_the_latest_setups_are_kept() {
        let mut setups = Setups::default();
        let layout = Layout::default();
        for i in 0..MAX_SETUPS + 3 {
            setups.remember(&format!("s{i}"), &layout);
        }
        assert_eq!(setups.setups.len(), MAX_SETUPS);
        assert_eq!(setups.setups[0].key, "s3");
        setups.remember("s3", &layout);
        assert_eq!(setups.setups.last().unwrap().key, "s3");
    }
}
