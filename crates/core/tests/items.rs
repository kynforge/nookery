mod common;

use nookery_core::items::{
    ItemInfo, ItemMetrics, display_name, elevated_allowed, rename_target, sort,
};
use nookery_core::model::{IconSize, SortOrder};
use nookery_core::placements::{MIN_HEIGHT, MIN_WIDTH};
use std::time::UNIX_EPOCH;

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

// ItemNamesTests

#[test]
fn names_read_like_explorer() {
    // (path, is_directory, hide_extensions, expected)
    let cases = [
        (r"C:\D\Steam.lnk", false, true, "Steam"),
        (r"C:\D\Steam.lnk", false, false, "Steam"), // shortcuts never show their extension, as in Explorer
        (r"C:\D\report.pdf", false, true, "report"),
        (r"C:\D\report.pdf", false, false, "report.pdf"),
        (r"C:\D\v1.2 notes", true, true, "v1.2 notes"), // folders keep their full name
        (r"C:\D\.gitignore", false, true, ".gitignore"),
    ];
    for (path, is_dir, hide, expected) in cases {
        assert_eq!(display_name(path, is_dir, hide), expected, "{path}");
    }
}

// ElevatedRequestTests

#[test]
fn only_files_directly_on_a_desktop_are_accepted() {
    let roots = s(&[r"C:\Users\Public\Desktop", r"C:\Users\pat\Desktop\"]);
    let asked = s(&[
        r"C:\Users\Public\Desktop\Steam.lnk",
        r"c:\users\pat\desktop\notes.txt",
        r"C:\Users\Public\Desktop\sub\deep.lnk",
        r"C:\Users\Public\Desktop\..\Documents\secret.txt",
        r"C:\Windows\System32\drivers\etc\hosts",
        "relative.lnk",
    ]);

    assert_eq!(
        elevated_allowed(&asked, &roots),
        s(&[
            r"C:\Users\Public\Desktop\Steam.lnk",
            r"c:\users\pat\desktop\notes.txt"
        ])
    );
}

// ItemMetricsTests

#[test]
fn a_nook_is_sized_to_fit_its_items_up_to_four_columns_and_rows() {
    let m = ItemMetrics::for_size(IconSize::Medium);

    let (w1, h1) = m.size_for(1);
    let (w9, h9) = m.size_for(9);
    let (w40, h40) = m.size_for(40);

    assert_eq!(
        m.size_for(3).0,
        ItemMetrics::PADDING * 2.0 + 3.0 * m.cell_width
    );
    assert!(w1 >= MIN_WIDTH && h1 >= MIN_HEIGHT);
    assert_eq!(w9, ItemMetrics::PADDING * 2.0 + 4.0 * m.cell_width);
    assert_eq!(
        h9,
        ItemMetrics::TITLE_HEIGHT + ItemMetrics::PADDING * 2.0 + 3.0 * m.cell_height
    );
    assert_eq!(
        (
            w9,
            ItemMetrics::TITLE_HEIGHT + ItemMetrics::PADDING * 2.0 + 4.0 * m.cell_height
        ),
        (w40, h40)
    );
}

// RenameTests

#[test]
fn a_new_label_becomes_a_new_path() {
    // (path, label, is_directory, hide_extensions, expected)
    let cases = [
        (r"C:\D\Steam.lnk", "Games", false, true, r"C:\D\Games.lnk"), // shortcuts keep their hidden extension
        (r"C:\D\report.pdf", "final", false, true, r"C:\D\final.pdf"), // extensions hidden: keep it
        (
            r"C:\D\report.pdf",
            "final.pdf",
            false,
            true,
            r"C:\D\final.pdf",
        ), // typed anyway: not doubled
        (
            r"C:\D\report.pdf",
            "final.txt",
            false,
            false,
            r"C:\D\final.txt",
        ), // extensions shown: what you type is what you get
        (r"C:\D\Old Stuff", "Archive", true, true, r"C:\D\Archive"),
        (r"C:\D\a.txt", "  b  ", false, false, r"C:\D\b"),
    ];
    for (path, label, is_dir, hide, expected) in cases {
        assert_eq!(
            rename_target(path, label, is_dir, hide).as_deref(),
            Some(expected),
            "{path} -> {label}"
        );
    }
}

#[test]
fn names_windows_wont_accept_are_refused() {
    for label in [
        "",
        "   ",
        "a/b",
        "what?",
        "CON",
        "dots.",
        "CON .txt",
        "nul..txt",
        "Com1 . .log",
    ] {
        assert_eq!(
            rename_target(r"C:\D\a.txt", label, false, false),
            None,
            "{label:?}"
        );
    }
}

// ItemSorting (0.1.4's Items.cs)

fn info(name: &str, is_directory: bool) -> ItemInfo {
    ItemInfo {
        path: format!(r"C:\{name}"),
        name: name.to_owned(),
        is_directory,
        modified: UNIX_EPOCH,
    }
}

fn sorted(items: &[(&str, bool)], order: SortOrder) -> Vec<String> {
    let items = items.iter().map(|&(n, d)| info(n, d)).collect();
    sort(items, order, &|a: &str, b: &str| {
        a.to_lowercase().cmp(&b.to_lowercase())
    })
    .into_iter()
    .map(|i| i.name)
    .collect()
}

#[test]
fn type_order_is_folders_first_then_extension_then_name_as_0_1_4() {
    let items = [
        ("File 00.mp3", false),
        ("File 01.md", false),
        ("File 02.json", false),
        ("File 03.csv", false),
        ("File 04.html", false),
        ("File 05.txt", false),
        ("File 06.pdf", false),
        ("File 07.docx", false),
        ("Sub", true),
    ];
    assert_eq!(
        sorted(&items, SortOrder::Type),
        s(&[
            "Sub",
            "File 03.csv",
            "File 07.docx",
            "File 04.html",
            "File 02.json",
            "File 01.md",
            "File 00.mp3",
            "File 06.pdf",
            "File 05.txt",
        ])
    );
    assert_eq!(
        sorted(&items, SortOrder::Name),
        s(&[
            "Sub",
            "File 00.mp3",
            "File 01.md",
            "File 02.json",
            "File 03.csv",
            "File 04.html",
            "File 05.txt",
            "File 06.pdf",
            "File 07.docx",
        ])
    );
}
