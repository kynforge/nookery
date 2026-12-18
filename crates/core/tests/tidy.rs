mod common;

use common::{at, at_on, natural, primary};
use nookery_core::model::{Category, Layout, Nook};
use nookery_core::tidy::{DesktopEntry, category_of, summary, tidy};

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

fn file(name: &str) -> DesktopEntry {
    DesktopEntry {
        path: format!(r"C:\Desk\{name}"),
        is_directory: false,
    }
}

fn id_maker() -> impl FnMut() -> String {
    let mut ids = 0;
    move || {
        ids += 1;
        format!("n{ids}")
    }
}

// CategoriesTests

#[test]
fn files_sort_into_plain_categories() {
    let cases = [
        (r"C:\D\Steam.lnk", false, Category::Apps),
        (r"C:\D\Site.url", false, Category::Apps),
        (r"C:\D\Projects", true, Category::Folders),
        (r"C:\D\report.PDF", false, Category::Documents),
        (r"C:\D\budget.xlsx", false, Category::Documents),
        (r"C:\D\holiday.jpeg", false, Category::Pictures),
        (r"C:\D\clip.mp4", false, Category::Media),
        (r"C:\D\setup.exe", false, Category::Installers),
        (r"C:\D\backup.zip", false, Category::Installers),
        (r"C:\D\notes", false, Category::Other),
        (r"C:\D\data.xyz", false, Category::Other),
    ];
    for (path, is_dir, expected) in cases {
        assert_eq!(category_of(path, is_dir), expected, "{path}");
    }
}

// TidyPlannerTests

#[test]
fn tidy_makes_one_nook_per_category_in_a_sensible_order() {
    let loose = vec![
        file("b.png"),
        file("Steam.lnk"),
        file("a.png"),
        DesktopEntry {
            path: r"C:\Desk\Work".into(),
            is_directory: true,
        },
        file("cv.docx"),
    ];

    let layout = tidy(
        &Layout::default(),
        &loose,
        &primary(),
        &natural,
        &mut id_maker(),
    );

    let titles: Vec<&str> = layout.nooks.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Apps & shortcuts", "Folders", "Documents", "Pictures"]
    );
    let pictures = layout
        .nooks
        .iter()
        .find(|n| n.collects == Some(Category::Pictures))
        .unwrap();
    assert_eq!(pictures.items, s(&[r"C:\Desk\a.png", r"C:\Desk\b.png"])); // sorted by name
}

#[test]
fn tidy_adds_to_a_nook_that_already_collects_that_category() {
    let existing = Nook {
        title: "My pictures".into(),
        collects: Some(Category::Pictures),
        sort_rules: Vec::new(),
        items: s(&[r"C:\Desk\old.png"]),
        placement: at(500.0, 500.0),
        ..common::group("pics", &[])
    };
    let layout = Layout {
        nooks: vec![existing],
        ..Layout::default()
    };

    let next = tidy(
        &layout,
        &[file("new.png")],
        &primary(),
        &natural,
        &mut id_maker(),
    );

    assert_eq!(next.nooks.len(), 1);
    assert_eq!(
        next.nooks[0].items,
        s(&[r"C:\Desk\old.png", r"C:\Desk\new.png"])
    );
}

#[test]
fn tidied_nooks_sit_inside_the_work_area_without_overlapping_anything() {
    let blocker = Nook {
        title: "Mine".into(),
        placement: at_on(16.0, 16.0, 400.0, 300.0, &primary()),
        ..common::group("x", &[])
    };
    let loose: Vec<DesktopEntry> = (0..60)
        .map(|i| {
            let ext = ["lnk", "png", "pdf", "mp3", "zip", "xyz"][i % 6];
            file(&format!("f{i}.{ext}"))
        })
        .collect();
    let layout = Layout {
        nooks: vec![blocker],
        ..Layout::default()
    };

    let next = tidy(&layout, &loose, &primary(), &natural, &mut id_maker());

    let boxes: Vec<_> = next.nooks.iter().map(|n| n.placement.rect).collect();
    assert_eq!(boxes.len(), 7);
    for b in &boxes {
        assert!(
            b.x >= 0.0 && b.y >= 0.0 && b.right() <= 1920.0 && b.bottom() <= 1040.0,
            "{b:?}"
        );
    }
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            assert!(
                !boxes[i].intersects(&boxes[j]),
                "{:?} overlaps {:?}",
                boxes[i],
                boxes[j]
            );
        }
    }
}

#[test]
fn nothing_loose_means_nothing_changes() {
    let layout = Layout::default();

    assert_eq!(
        tidy(&layout, &[], &primary(), &natural, &mut id_maker()),
        layout
    );
}

// TidyWindow.ShowPlan's rows

#[test]
fn summary_counts_each_category_in_category_order() {
    let loose = vec![
        file("a.zip"),
        file("b.pdf"),
        file("c.lnk"),
        file("d.txt"),
        file("e.url"),
        DesktopEntry {
            path: r"C:\Desk\Stuff".into(),
            is_directory: true,
        },
        file("f.xyz"),
    ];

    assert_eq!(
        summary(&loose),
        vec![
            (Category::Apps, 2),
            (Category::Folders, 1),
            (Category::Documents, 2),
            (Category::Installers, 1),
            (Category::Other, 1),
        ]
    );
    assert_eq!(summary(&[]), vec![]);
}
