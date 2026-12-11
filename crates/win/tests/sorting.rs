use nookery_core::items::{ItemInfo, sort};
use nookery_core::model::SortOrder;
use nookery_win::collate::natural_names;
use std::time::{Duration, SystemTime};

fn day() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000)
}

fn i(name: &str, dir: bool, days: u64) -> ItemInfo {
    ItemInfo {
        path: format!(r"C:\D\{name}"),
        name: name.into(),
        is_directory: dir,
        modified: day() + Duration::from_secs(days * 86_400),
    }
}

fn names(items: &[ItemInfo]) -> Vec<&str> {
    items.iter().map(|x| x.name.as_str()).collect()
}

#[test]
fn manual_keeps_the_nooks_own_order() {
    let sorted = sort(
        vec![i("b", false, 0), i("a", false, 0)],
        SortOrder::Manual,
        &natural_names,
    );

    assert_eq!(names(&sorted), ["b", "a"]);
}

#[test]
fn name_puts_folders_first_and_numbers_in_number_order() {
    let sorted = sort(
        vec![
            i("file10.txt", false, 0),
            i("file2.txt", false, 0),
            i("Zed", true, 0),
            i("alpha.txt", false, 0),
        ],
        SortOrder::Name,
        &natural_names,
    );

    assert_eq!(
        names(&sorted),
        ["Zed", "alpha.txt", "file2.txt", "file10.txt"]
    );
}

#[test]
fn type_groups_by_extension() {
    let sorted = sort(
        vec![
            i("b.png", false, 0),
            i("a.txt", false, 0),
            i("c.png", false, 0),
        ],
        SortOrder::Type,
        &natural_names,
    );

    assert_eq!(names(&sorted), ["b.png", "c.png", "a.txt"]);
}

#[test]
fn date_modified_shows_the_newest_first() {
    let sorted = sort(
        vec![i("old", false, 0), i("new", false, 5), i("mid", false, 2)],
        SortOrder::DateModified,
        &natural_names,
    );

    assert_eq!(names(&sorted), ["new", "mid", "old"]);
}

#[test]
fn tidy_orders_items_inside_a_nook_like_explorer() {
    use nookery_core::model::{Display, Layout, Rect};
    use nookery_core::tidy::{DesktopEntry, tidy};
    let area = Rect {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1040.0,
    };
    let display = Display {
        id: "D1".into(),
        bounds: area,
        work_area: area,
        is_primary: true,
    };
    let loose: Vec<DesktopEntry> = ["file10.txt", "File2.txt", "file1.txt"]
        .iter()
        .map(|n| DesktopEntry {
            path: format!(r"C:\Desk\{n}"),
            is_directory: false,
        })
        .collect();

    let layout = tidy(
        &Layout::default(),
        &loose,
        &display,
        &natural_names,
        &mut || "n1".to_string(),
    );

    assert_eq!(
        layout.nooks[0].items,
        [
            r"C:\Desk\file1.txt",
            r"C:\Desk\File2.txt",
            r"C:\Desk\file10.txt"
        ]
    );
}
