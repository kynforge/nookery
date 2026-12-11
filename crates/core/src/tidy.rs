//! "Tidy my desktop": loose items go into one nook per category, laid out neatly from the
//! top-left.

use crate::items::{ItemMetrics, MIN_PLACEMENT_HEIGHT, MIN_PLACEMENT_WIDTH, path_extension};
use crate::model::{
    Category, Display, IconSize, Layout, Nook, NookKind, NookTint, Placement, Rect,
};
use crate::paths::fold;
use std::cmp::Ordering;

/// A loose item on the desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopEntry {
    pub path: String,
    pub is_directory: bool,
}

const APPS: [&str; 4] = [".lnk", ".url", ".appref-ms", ".website"];
const DOCUMENTS: [&str; 18] = [
    ".pdf", ".doc", ".docx", ".odt", ".rtf", ".txt", ".md", ".xls", ".xlsx", ".ods", ".csv",
    ".ppt", ".pptx", ".odp", ".pages", ".numbers", ".key", ".epub",
];
const PICTURES: [&str; 15] = [
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".heic", ".heif", ".tif", ".tiff", ".svg",
    ".ico", ".raw", ".psd", ".avif",
];
const MEDIA: [&str; 14] = [
    ".mp3", ".wav", ".flac", ".m4a", ".aac", ".ogg", ".wma", ".mp4", ".mkv", ".mov", ".avi",
    ".wmv", ".webm", ".m4v",
];
const INSTALLERS: [&str; 11] = [
    ".exe", ".msi", ".msix", ".appx", ".zip", ".7z", ".rar", ".iso", ".tar", ".gz", ".cab",
];

pub fn category_of(path: &str, is_directory: bool) -> Category {
    if is_directory {
        return Category::Folders;
    }
    // Every listed extension is ASCII, so an ASCII lower-casing compares them ignoring case.
    let ext = path_extension(path).to_ascii_lowercase();
    let has = |set: &[&str]| set.contains(&ext.as_str());
    if has(&APPS) {
        Category::Apps
    } else if has(&DOCUMENTS) {
        Category::Documents
    } else if has(&PICTURES) {
        Category::Pictures
    } else if has(&MEDIA) {
        Category::Media
    } else if has(&INSTALLERS) {
        Category::Installers
    } else {
        Category::Other
    }
}

pub fn title(c: Category) -> &'static str {
    match c {
        Category::Apps => "Apps & shortcuts",
        Category::Folders => "Folders",
        Category::Documents => "Documents",
        Category::Pictures => "Pictures",
        Category::Media => "Media",
        Category::Installers => "Installers & archives",
        Category::Other => "Other",
    }
}

pub fn tint(c: Category) -> NookTint {
    match c {
        Category::Apps => NookTint::Blue,
        Category::Folders => NookTint::Amber,
        Category::Documents => NookTint::Green,
        Category::Pictures => NookTint::Rose,
        Category::Media => NookTint::Violet,
        Category::Installers | Category::Other => NookTint::None,
    }
}

/// Declaration order of 0.1.4's `Category` enum, which orders the nooks.
fn rank(c: Category) -> u8 {
    match c {
        Category::Apps => 0,
        Category::Folders => 1,
        Category::Documents => 2,
        Category::Pictures => 3,
        Category::Media => 4,
        Category::Installers => 5,
        Category::Other => 6,
    }
}

const SPACING: f64 = 16.0;

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn digit_run(it: &mut Chars) -> String {
    let mut run = String::new();
    while let Some(ch) = it.next_if(char::is_ascii_digit) {
        run.push(ch);
    }
    run
}

/// Names in number order ("file2" before "file10"), ignoring case. Core makes no Windows
/// call, so this stands in for Explorer's comparison (which only the Windows layer has)
/// when ordering the items of a new nook.
fn natural(a: &str, b: &str) -> Ordering {
    let (fa, fb) = (fold(a), fold(b));
    let (mut x, mut y) = (fa.chars().peekable(), fb.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (rx, ry) = (digit_run(&mut x), digit_run(&mut y));
                let (rx, ry) = (rx.trim_start_matches('0'), ry.trim_start_matches('0'));
                let ord = rx.len().cmp(&ry.len()).then_with(|| rx.cmp(ry));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn tidy(
    layout: &Layout,
    loose: &[DesktopEntry],
    display: &Display,
    new_id: &mut dyn FnMut() -> String,
) -> Layout {
    // Group by category, then order the groups by category.
    let mut groups: Vec<(Category, Vec<&DesktopEntry>)> = Vec::new();
    for e in loose {
        let c = category_of(&e.path, e.is_directory);
        match groups.iter_mut().find(|(k, _)| *k == c) {
            Some((_, v)) => v.push(e),
            None => groups.push((c, vec![e])),
        }
    }
    groups.sort_by_key(|(k, _)| rank(*k));
    if groups.is_empty() {
        return layout.clone();
    }

    let mut result = layout.clone();
    let mut placed: Vec<Rect> = layout.nooks.iter().map(|n| n.placement.rect).collect();
    let metrics = ItemMetrics::for_size(IconSize::Medium);
    let area = display.work_area;
    let mut cursor_x = area.x + SPACING;
    let mut cursor_y = area.y + SPACING;
    let mut column_width = 0.0;

    for (category, entries) in groups {
        let mut items: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
        items.sort_by(|a, b| natural(file_name(a), file_name(b)));
        let existing = result
            .nooks
            .iter()
            .find(|n| n.collects == Some(category) && n.kind == NookKind::Group)
            .map(|n| n.id.clone());
        if let Some(id) = existing {
            result = result.add_items(&id, &items, None);
            continue;
        }

        let (w, h) = metrics.size_for(items.len());
        let wanted = Rect {
            x: cursor_x,
            y: cursor_y,
            width: w,
            height: h,
        };
        let rect = find_spot(
            wanted,
            &placed,
            &area,
            &mut cursor_x,
            &mut cursor_y,
            &mut column_width,
        );
        placed.push(rect);
        result = result.add(Nook {
            id: new_id(),
            title: title(category).to_owned(),
            kind: NookKind::Group,
            folder_path: None,
            items,
            placement: Placement {
                display_id: display.id.clone(),
                display_bounds: display.bounds,
                rect,
            },
            rolled_up: false,
            tint: tint(category),
            icon_size: IconSize::Medium,
            sort: Default::default(),
            collects: Some(category),
        });
    }
    result
}

/// Shrinks a box to fit the area (never below the minimum size), then slides it inside
/// (0.1.4's `Placements.ClampInto`; the placements module owns it once it is ported).
fn clamp_into(b: Rect, area: &Rect) -> Rect {
    let w = b
        .width
        .clamp(MIN_PLACEMENT_WIDTH, MIN_PLACEMENT_WIDTH.max(area.width));
    let h = b
        .height
        .clamp(MIN_PLACEMENT_HEIGHT, MIN_PLACEMENT_HEIGHT.max(area.height));
    let x = b.x.clamp(area.x, area.x.max(area.right() - w));
    let y = b.y.clamp(area.y, area.y.max(area.bottom() - h));
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

/// Walks down the current column (then on to the next) until the box fits without touching
/// anything.
fn find_spot(
    wanted: Rect,
    placed: &[Rect],
    area: &Rect,
    x: &mut f64,
    y: &mut f64,
    column_width: &mut f64,
) -> Rect {
    for _ in 0..500 {
        if *y + wanted.height > area.bottom() - SPACING && *y > area.y + SPACING {
            *x += *column_width + SPACING;
            *y = area.y + SPACING;
            *column_width = 0.0;
        }

        let candidate = clamp_into(
            Rect {
                x: *x,
                y: *y,
                ..wanted
            },
            area,
        );
        let padded = Rect {
            x: candidate.x - SPACING / 2.0,
            y: candidate.y - SPACING / 2.0,
            width: candidate.width + SPACING,
            height: candidate.height + SPACING,
        };
        // An empty (zero-width) box that happens to intersect is not a hit, as in 0.1.4.
        if let Some(hit) = placed
            .iter()
            .find(|p| p.intersects(&padded))
            .filter(|h| h.width > 0.0)
        {
            *y = hit.bottom() + SPACING;
            *column_width = column_width.max(candidate.width.max(hit.right() - *x));
            continue;
        }

        *y = candidate.bottom() + SPACING;
        *column_width = column_width.max(candidate.width);
        return candidate;
    }
    clamp_into(wanted, area) // a crowded screen: overlap rather than fail
}
