//! What a nook needs to know about its items: the names it shows, how it sorts them, the
//! grid they sit on, and which paths an elevated helper may be asked to change.

use crate::model::{IconSize, SortOrder};
use crate::paths::fold;
use std::cmp::Ordering;
use std::path::Path;
use std::time::SystemTime;

/// A nook never shrinks below this width (0.1.4's `Placements.MinWidth`; the placements
/// module owns it once it is ported).
pub const MIN_PLACEMENT_WIDTH: f64 = 180.0;
/// An open nook always shows its title and at least one row of the smallest icons
/// (0.1.4's `Placements.MinHeight`).
pub const MIN_PLACEMENT_HEIGHT: f64 = ItemMetrics::TITLE_HEIGHT + ItemMetrics::PADDING * 2.0 + 74.0;

const ALWAYS_HIDDEN: [&str; 5] = [".lnk", ".url", ".appref-ms", ".website", ".pif"];

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// The part of `path` after its last separator (`Path.GetFileName`).
fn file_name(path: &str) -> &str {
    path.rsplit(is_sep).next().unwrap_or(path)
}

/// `Path.GetExtension`: from the last dot, or empty when there is none or it ends the name.
fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// `Path.GetExtension` of a whole path: the extension of its file name.
pub fn path_extension(path: &str) -> &str {
    extension(file_name(path))
}

fn in_set_ignoring_case(set: &[&str], s: &str) -> bool {
    let f = fold(s);
    set.iter().any(|x| fold(x) == f)
}

/// The label Explorer would show: shortcuts never show their extension; other files only
/// when extensions are shown.
pub fn display_name(path: &str, is_directory: bool, hide_extensions: bool) -> String {
    let name = file_name(path.trim_end_matches(is_sep));
    if is_directory {
        return name.to_owned();
    }
    let ext = extension(name);
    if ext.is_empty() || ext.len() == name.len() {
        return name.to_owned(); // no extension, or a dot-file like ".gitignore"
    }
    if in_set_ignoring_case(&ALWAYS_HIDDEN, ext) || hide_extensions {
        name[..name.len() - ext.len()].to_owned()
    } else {
        name.to_owned()
    }
}

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "LPT1", "COM2", "LPT2", "COM3", "LPT3", "COM4", "LPT4",
    "COM5", "LPT5", "COM6", "LPT6", "COM7", "LPT7", "COM8", "LPT8", "COM9", "LPT9",
];

/// `Path.GetInvalidFileNameChars` on Windows.
fn is_invalid_file_name_char(c: char) -> bool {
    matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/') || (c as u32) < 32
}

fn ends_with_ignoring_case(s: &str, suffix: &str) -> bool {
    fold(s).ends_with(&fold(suffix))
}

/// The path a rename from the nook leads to: an extension the label didn't show is kept, so
/// "Steam" stays a shortcut. `None` when Windows wouldn't accept the name.
pub fn rename_target(
    path: &str,
    label: &str,
    is_directory: bool,
    hide_extensions: bool,
) -> Option<String> {
    let mut name = label.trim().to_owned();
    if name.is_empty() || name.ends_with('.') || name.chars().any(is_invalid_file_name_char) {
        return None;
    }
    let stem = &name[..name.len() - extension(&name).len()];
    if in_set_ignoring_case(&RESERVED, stem) {
        return None;
    }

    if !is_directory {
        let ext = path_extension(path);
        let shown = display_name(path, is_directory, hide_extensions);
        let extension_was_hidden = !ext.is_empty() && !ends_with_ignoring_case(&shown, ext);
        if extension_was_hidden && !ends_with_ignoring_case(&name, ext) {
            name.push_str(ext);
        }
    }

    // Path.Combine(Path.GetDirectoryName(path), name)
    let dir = match path.rfind(is_sep) {
        Some(i) => &path[..i],
        None => "",
    };
    Some(if dir.is_empty() {
        name
    } else {
        format!("{dir}\\{name}")
    })
}

/// What a nook needs to know about one item to sort and show it.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemInfo {
    pub path: String,
    pub name: String,
    pub is_directory: bool,
    pub modified: SystemTime,
}

fn ordinal_ignore_case(a: &str, b: &str) -> Ordering {
    fold(a).encode_utf16().cmp(fold(b).encode_utf16())
}

/// Sorts items for a nook. `names` compares two names the way Explorer does (the Windows
/// layer supplies it; core makes no Windows call). The sort is stable.
pub fn sort(
    mut items: Vec<ItemInfo>,
    order: SortOrder,
    names: &dyn Fn(&str, &str) -> Ordering,
) -> Vec<ItemInfo> {
    // Folders first.
    let folders_first = |a: &ItemInfo, b: &ItemInfo| b.is_directory.cmp(&a.is_directory);
    match order {
        SortOrder::Name => {
            items.sort_by(|a, b| folders_first(a, b).then_with(|| names(&a.name, &b.name)))
        }
        SortOrder::Type => items.sort_by(|a, b| {
            folders_first(a, b)
                .then_with(|| ordinal_ignore_case(path_extension(&a.path), path_extension(&b.path)))
                .then_with(|| names(&a.name, &b.name))
        }),
        SortOrder::DateModified => items.sort_by_key(|i| std::cmp::Reverse(i.modified)),
        SortOrder::Manual => {}
    }
    items
}

/// The grid an icon size uses, shared by the nook view and the tidy planner so their sums agree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemMetrics {
    pub cell_width: f64,
    pub cell_height: f64,
    pub icon_pixels: i32,
}

impl ItemMetrics {
    pub const TITLE_HEIGHT: f64 = 34.0;
    pub const PADDING: f64 = 8.0;
    pub const MAX_COLUMNS: usize = 4;
    pub const MAX_ROWS: usize = 4;

    /// 0.1.4's `ItemMetrics.For` (`for` is a Rust keyword).
    pub fn for_size(size: IconSize) -> ItemMetrics {
        let (cell_width, cell_height, icon_pixels) = match size {
            IconSize::Small => (72.0, 74.0, 32),
            IconSize::Large => (108.0, 122.0, 64),
            IconSize::Medium => (88.0, 98.0, 48),
        };
        ItemMetrics {
            cell_width,
            cell_height,
            icon_pixels,
        }
    }

    /// A size that fits `count` items, up to four columns and four rows (more scroll).
    pub fn size_for(&self, count: usize) -> (f64, f64) {
        let columns = count.clamp(1, Self::MAX_COLUMNS);
        let rows = count.div_ceil(Self::MAX_COLUMNS).clamp(1, Self::MAX_ROWS);
        (
            MIN_PLACEMENT_WIDTH.max(Self::PADDING * 2.0 + columns as f64 * self.cell_width),
            Self::TITLE_HEIGHT + Self::PADDING * 2.0 + rows as f64 * self.cell_height,
        )
    }
}

fn trim_ending_separator(s: &str) -> &str {
    // Path.TrimEndingDirectorySeparator keeps a root such as "C:\".
    if s.len() > 3 && s.ends_with(is_sep) {
        &s[..s.len() - 1]
    } else {
        s
    }
}

fn full_path(p: &str) -> Option<String> {
    std::path::absolute(Path::new(p))
        .ok()
        .map(|f| f.to_string_lossy().into_owned())
}

/// Checks the list an elevated helper is asked to change: only files directly on a desktop
/// are allowed.
pub fn elevated_allowed(paths: &[String], roots: &[String]) -> Vec<String> {
    let allowed_roots: Vec<String> = roots
        .iter()
        .filter_map(|r| full_path(r))
        .map(|r| fold(trim_ending_separator(&r)))
        .collect();
    let mut ok = Vec::new();
    for p in paths {
        if !Path::new(p).is_absolute() {
            continue; // not fully qualified
        }
        let Some(full) = full_path(p) else { continue };
        if fold(&full) != fold(p) {
            continue; // no ".." or other tricks
        }
        let Some(parent) = Path::new(&full).parent() else {
            continue;
        };
        let parent = parent.to_string_lossy();
        if allowed_roots.contains(&fold(trim_ending_separator(&parent))) {
            ok.push(p.clone());
        }
    }
    ok
}
