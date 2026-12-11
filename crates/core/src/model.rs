//! The data Nookery keeps: nooks, where they sit, and settings. Field names follow 0.1.4's JSON.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

/// A rectangle in device-independent pixels on the virtual screen.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }

    pub fn overlap_area(&self, o: &Rect) -> f64 {
        let w = self.right().min(o.right()) - self.x.max(o.x);
        let h = self.bottom().min(o.bottom()) - self.y.max(o.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }
}

/// 0.1.4 writes `Right` and `Bottom` too (they are computed, and ignored on reading), and
/// writes whole numbers without a decimal point.
impl Serialize for Rect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Rect", 6)?;
        s.serialize_field("X", &Number(self.x))?;
        s.serialize_field("Y", &Number(self.y))?;
        s.serialize_field("Width", &Number(self.width))?;
        s.serialize_field("Height", &Number(self.height))?;
        s.serialize_field("Right", &Number(self.right()))?;
        s.serialize_field("Bottom", &Number(self.bottom()))?;
        s.end()
    }
}

struct Number(f64);

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = self.0;
        if v.fract() == 0.0 && v.abs() < 1e15 {
            serializer.serialize_i64(v as i64)
        } else {
            serializer.serialize_f64(v)
        }
    }
}

/// One monitor, as Windows reports it, in device-independent pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Display {
    pub id: String,
    pub bounds: Rect,
    pub work_area: Rect,
    pub is_primary: bool,
}

/// Where a nook sits: its rectangle, plus the monitor it was on (and that monitor's size
/// then) so it can follow resolution changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Placement {
    pub display_id: String,
    pub display_bounds: Rect,
    pub rect: Rect,
}

/// A group nook holds desktop items; a folder nook shows a live folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NookKind {
    #[default]
    Group,
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum IconSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    #[default]
    Manual,
    Name,
    Type,
    DateModified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NookTint {
    #[default]
    None,
    Blue,
    Green,
    Amber,
    Rose,
    Violet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    Apps,
    Folders,
    Documents,
    Pictures,
    Media,
    Installers,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Nook {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: NookKind,
    /// The folder a folder nook shows.
    #[serde(default)]
    pub folder_path: Option<String>,
    /// A group nook's items (full paths of desktop files and folders), in its manual order.
    #[serde(default)]
    pub items: Vec<String>,
    pub placement: Placement,
    #[serde(default)]
    pub rolled_up: bool,
    // TODO(appearance): Matt's wish list (not built yet): a per-nook transparency slider, a
    // few gradient colour themes, and a choice of whole nook "looks". They would sit beside
    // `tint` here, and `render.rs` would draw them where it paints the body and title.
    #[serde(default)]
    pub tint: NookTint,
    #[serde(default)]
    pub icon_size: IconSize,
    #[serde(default)]
    pub sort: SortOrder,
    /// "Keep tidy": new desktop files of this category go into this nook automatically.
    #[serde(default)]
    pub collects: Option<Category>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Layout {
    #[serde(default = "one")]
    pub version: i32,
    #[serde(default)]
    pub nooks: Vec<Nook>,
}

fn one() -> i32 {
    1
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            version: 1,
            nooks: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Settings {
    /// Double-click empty desktop to hide or show nooks and icons.
    #[serde(default = "yes")]
    pub quick_hide: bool,
    /// Sort new desktop files into nooks that collect their category.
    #[serde(default = "yes")]
    pub keep_tidy: bool,
    #[serde(default)]
    pub has_welcomed: bool,
    /// Start with Windows has been set (turned on with the first nook, or chosen in
    /// Settings): Nookery won't change it again.
    #[serde(default)]
    pub auto_start_decided: bool,
    #[serde(default = "yes")]
    pub check_for_updates: bool,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quick_hide: true,
            keep_tidy: true,
            has_welcomed: false,
            auto_start_decided: false,
            check_for_updates: true,
        }
    }
}
