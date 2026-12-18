//! The data Nookery keeps: nooks, where they sit, and settings. Field names follow 0.1.4's JSON.

use serde::de::DeserializeOwned;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

/// A nook's whole look: its corners, edge, title strip and highlights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Look {
    /// 0.1.4's frosted panel.
    #[default]
    Fluent,
    /// Clearer, lighter glass with a lit top edge.
    Glass,
    /// Dark and sharp, with a gradient edge that glows.
    Neon,
    /// Nothing but the glass and the icons.
    Minimal,
}

impl Look {
    pub const ALL: [Look; 4] = [Look::Fluent, Look::Glass, Look::Neon, Look::Minimal];
}

/// A gradient colour theme, kept apart from [`NookTint`] so 0.1.4 can still read the file.
///
/// Rollback: 0.1.4's `JsonFile` options leave `UnmappedMemberHandling` at its default (skip),
/// so 0.1.4 reads a layout with `Look`, `Gradient` and `Transparency` (and settings with
/// `DefaultLook`) and ignores them; saving from 0.1.4 then drops them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Gradient {
    Aurora,
    Cyber,
    Ember,
    DeepSpace,
    Matrix,
    Frostfire,
    Blaze,
    Citrus,
    Twilight,
    Tide,
    Graphite,
    /// Two colors picked from the desktop's wallpaper (see [`crate::wallpaper`]).
    Wallpaper,
}

impl Gradient {
    pub const ALL: [Gradient; 12] = [
        Gradient::Aurora,
        Gradient::Cyber,
        Gradient::Ember,
        Gradient::DeepSpace,
        Gradient::Matrix,
        Gradient::Frostfire,
        Gradient::Blaze,
        Gradient::Citrus,
        Gradient::Twilight,
        Gradient::Tide,
        Gradient::Graphite,
        Gradient::Wallpaper,
    ];
}

impl NookTint {
    pub const ALL: [NookTint; 6] = [
        NookTint::None,
        NookTint::Blue,
        NookTint::Green,
        NookTint::Amber,
        NookTint::Rose,
        NookTint::Violet,
    ];
}

/// The most see-through a nook can be, in percent.
pub const TRANSPARENCY_MAX: u8 = 90;
/// Transparency moves in steps of this many percent.
pub const TRANSPARENCY_STEP: u8 = 5;

/// Brings any number to a transparency this build draws: clamped to 0..=90 and rounded to
/// the nearest step of 5 (halves round up).
pub fn normalize_transparency(v: f64) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let step = f64::from(TRANSPARENCY_STEP);
    let rounded = ((v / step).round() * step).min(f64::from(TRANSPARENCY_MAX));
    rounded as u8
}

// ---- lenient reads: appearance must never make the layout unreadable ---------------------------

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Anything at all, so an unexpected shape never fails the whole file.
#[derive(Deserialize)]
#[serde(untagged)]
enum Loose {
    Text(String),
    Whole(u64),
    Signed(i64),
    Real(f64),
    #[allow(dead_code)]
    Other(serde::de::IgnoredAny),
}

fn is_opaque(t: &u8) -> bool {
    normalize_transparency(f64::from(*t)) == 0
}

fn write_transparency<S: Serializer>(t: &u8, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u8(normalize_transparency(f64::from(*t)))
}

/// A value of the right shape gives `Some`; anything else gives `None`.
fn lenient_struct<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

/// A known name gives its value; anything else gives the default.
fn lenient_enum<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(lenient_option(d)?.unwrap_or_default())
}

/// A known name gives `Some`; anything else (null, an unknown name, a number) gives `None`.
fn lenient_option<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(match Loose::deserialize(d)? {
        Loose::Text(s) => serde_json::from_value(serde_json::Value::String(s)).ok(),
        _ => None,
    })
}

/// A whole number that fits; anything else gives 0.
fn lenient_count<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(match Loose::deserialize(d)? {
        Loose::Whole(v) => u32::try_from(v).unwrap_or(0),
        _ => 0,
    })
}

/// A list of rules, normalised; anything else gives none.
fn lenient_rules<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let texts: Vec<&str> = v
        .as_array()
        .map(|a| a.iter().filter_map(|r| r.as_str()).collect())
        .unwrap_or_default();
    Ok(crate::rules::normalize_rules(texts))
}

/// A number is clamped and rounded to a step; anything else gives 0.
fn lenient_transparency<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(match Loose::deserialize(d)? {
        Loose::Whole(v) => normalize_transparency(v as f64),
        Loose::Signed(v) => normalize_transparency(v as f64),
        Loose::Real(v) => normalize_transparency(v),
        _ => 0,
    })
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
    #[serde(default)]
    pub tint: NookTint,
    /// The nook's whole look. Fluent (0.1.4's) is the default and isn't written.
    #[serde(
        default,
        deserialize_with = "lenient_enum",
        skip_serializing_if = "is_default"
    )]
    pub look: Look,
    /// A gradient colour theme. When set it overrides `tint` for the fills; `tint` keeps
    /// only 0.1.4's values so 0.1.4 can still read the file.
    #[serde(
        default,
        deserialize_with = "lenient_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub gradient: Option<Gradient>,
    /// How see-through the body and title are, in percent: 0 to
    /// [`TRANSPARENCY_MAX`], in steps of [`TRANSPARENCY_STEP`]. Set it with
    /// [`Nook::set_transparency`], which normalises; any value that comes from outside (the UI
    /// process's messages included) must go through it. Reading and writing the file, and
    /// drawing, normalise as well, so a stray value can't reach the screen or the disk.
    #[serde(
        default,
        deserialize_with = "lenient_transparency",
        serialize_with = "write_transparency",
        skip_serializing_if = "is_opaque"
    )]
    pub transparency: u8,
    #[serde(default)]
    pub icon_size: IconSize,
    #[serde(default)]
    pub sort: SortOrder,
    /// "Keep tidy": new desktop files of this category go into this nook automatically.
    #[serde(default)]
    pub collects: Option<Category>,
    /// Auto-sort rules (see [`crate::rules`]): new desktop files whose names match go into
    /// this nook, ahead of Keep tidy's kinds. Not written while empty, so 0.1.4 can still
    /// read the file.
    #[serde(
        default,
        deserialize_with = "lenient_rules",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sort_rules: Vec<String>,
}

impl Nook {
    /// Sets the transparency from any number: clamped to 0..=[`TRANSPARENCY_MAX`] and rounded
    /// to the nearest step of [`TRANSPARENCY_STEP`] (see [`normalize_transparency`]).
    pub fn set_transparency(&mut self, percent: f64) {
        self.transparency = normalize_transparency(percent);
    }

    /// This nook with its transparency set as [`Nook::set_transparency`] sets it.
    pub fn with_transparency(mut self, percent: f64) -> Self {
        self.set_transparency(percent);
        self
    }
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
    /// The look new nooks (Tidy's included) take. Not written while it is Fluent.
    #[serde(
        default,
        deserialize_with = "lenient_enum",
        skip_serializing_if = "is_default"
    )]
    pub default_look: Look,
    /// The last update the tray announced, so a restart doesn't announce it again.
    #[serde(
        default,
        deserialize_with = "lenient_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub announced_update: Option<String>,
    /// Tries at installing the waiting update that failed. After two it is deleted.
    #[serde(
        default,
        deserialize_with = "lenient_count",
        skip_serializing_if = "is_default"
    )]
    pub update_failures: u32,
    /// The update waiting in `pending\`, as the fetch that left it there checked it. A waiting
    /// file is run only if it still matches, and one with no record here is deleted.
    #[serde(
        default,
        deserialize_with = "lenient_struct",
        skip_serializing_if = "Option::is_none"
    )]
    /// (Boxed: the settings travel in every `Status`.)
    pub pending_update: Option<Box<PendingUpdate>>,
    /// The version whose setup file was last started to install. A start still below it
    /// counts as a failed try.
    #[serde(
        default,
        deserialize_with = "lenient_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub tried_update: Option<String>,
    /// The Wallpaper gradient's two colours (`0xRRGGBB`), as last picked from the wallpaper.
    #[serde(
        default,
        deserialize_with = "lenient_struct",
        skip_serializing_if = "Option::is_none"
    )]
    pub wallpaper_colors: Option<(u32, u32)>,
}

/// A waiting update's setup file: its version, SHA-256 (64 hex digits) and size in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PendingUpdate {
    pub version: String,
    pub sha256: String,
    pub size: u64,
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
            default_look: Look::Fluent,
            announced_update: None,
            update_failures: 0,
            pending_update: None,
            tried_update: None,
            wallpaper_colors: None,
        }
    }
}
