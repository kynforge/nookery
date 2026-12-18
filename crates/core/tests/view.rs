mod common;

use nookery_core::items::{ItemInfo, ItemMetrics};
use nookery_core::model::{Gradient, IconSize, Look, Nook, NookKind, NookTint, Rect};
use nookery_core::snapping::Edges;
use nookery_core::view::{
    Action, Argb, Hit, Key, NookView, Notice, PEEK_DELAY, Peek, ROLL_DURATION, ViewItem,
    roll_height, tints,
};
use std::time::{Duration, Instant, SystemTime};

// ---- helpers -----------------------------------------------------------------------------------

fn path(i: usize) -> String {
    format!(r"C:\D\item{i}.txt")
}

fn items(n: usize) -> Vec<ViewItem> {
    (0..n).map(|i| item(&path(i), false)).collect()
}

fn item(p: &str, still_on_desktop: bool) -> ViewItem {
    ViewItem {
        info: ItemInfo {
            path: p.into(),
            name: p.rsplit('\\').next().unwrap().into(),
            is_directory: false,
            modified: SystemTime::UNIX_EPOCH,
        },
        still_on_desktop,
    }
}

fn nook_of(size: IconSize, n: usize) -> Nook {
    let paths: Vec<String> = (0..n).map(path).collect();
    let refs: Vec<&str> = paths.iter().map(|s| s.as_str()).collect();
    Nook {
        icon_size: size,
        ..common::group("n", &refs)
    }
}

fn view(size: IconSize, n: usize, width: f64, height: f64) -> NookView {
    NookView::new(&nook_of(size, n), items(n), true, width, height)
}

fn r(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn selected(v: &NookView) -> Vec<usize> {
    (0..v.items().len()).filter(|&i| v.is_selected(i)).collect()
}

const SIZES: [IconSize; 3] = [IconSize::Small, IconSize::Medium, IconSize::Large];

// ---- layout ------------------------------------------------------------------------------------

/// The WPF layout, worked out by hand: a 1 DIP frame, the 34 DIP title row, then the list with
/// Padding 4, a WrapPanel of CellWidth x CellHeight slots and items with Margin 2.
fn expected_item(size: IconSize, width: f64, i: usize) -> Rect {
    let m = ItemMetrics::for_size(size);
    let columns = (((width - 2.0 - 8.0) / m.cell_width).floor() as usize).max(1);
    let (col, row) = (i % columns, i / columns);
    r(
        1.0 + 4.0 + col as f64 * m.cell_width + 2.0,
        1.0 + 34.0 + 4.0 + row as f64 * m.cell_height + 2.0,
        m.cell_width - 4.0,
        m.cell_height - 4.0,
    )
}

#[test]
fn columns_follow_the_width() {
    // (size, width, columns)
    let cases = [
        (IconSize::Small, 180.0, 2),
        (IconSize::Small, 368.0, 4),
        (IconSize::Small, 500.0, 6),
        (IconSize::Medium, 180.0, 1),
        (IconSize::Medium, 368.0, 4),
        (IconSize::Medium, 500.0, 5),
        (IconSize::Large, 180.0, 1),
        (IconSize::Large, 368.0, 3),
        (IconSize::Large, 500.0, 4),
    ];
    for (size, width, columns) in cases {
        assert_eq!(
            view(size, 5, width, 400.0).columns(),
            columns,
            "{size:?} at {width}"
        );
    }
}

#[test]
fn item_rectangles_sit_on_the_grid() {
    for size in SIZES {
        for n in [1, 4, 5, 40] {
            for width in [180.0, 368.0, 500.0] {
                let v = view(size, n, width, 2000.0);
                for i in 0..n {
                    assert_eq!(
                        v.item_rect(i),
                        expected_item(size, width, i),
                        "{size:?}, {n} items, width {width}, item {i}"
                    );
                }
            }
        }
    }
}

#[test]
fn item_rectangles_by_hand() {
    // Medium at 368: four columns of 88 x 98, starting at 1 + 4, inset by the item margin 2.
    let v = view(IconSize::Medium, 5, 368.0, 600.0);
    assert_eq!(v.item_rect(0), r(7.0, 41.0, 84.0, 94.0));
    assert_eq!(v.item_rect(3), r(7.0 + 3.0 * 88.0, 41.0, 84.0, 94.0));
    assert_eq!(v.item_rect(4), r(7.0, 41.0 + 98.0, 84.0, 94.0));
    // The icon is centred, 1 (item border) + 6 below the item's top; the label 4 below it.
    assert_eq!(v.icon_rect(0), r(7.0 + 18.0, 48.0, 48.0, 48.0));
    assert_eq!(v.label_rect(0), r(7.0 + 2.0, 100.0, 80.0, 32.0));
    // The badge hangs 4 past the icon's right and 2 below it.
    assert_eq!(
        v.badge_rect(0),
        r(25.0 + 48.0 - 10.0, 48.0 + 48.0 - 12.0, 14.0, 14.0)
    );
}

#[test]
fn a_nook_sized_for_its_items_needs_no_scrolling() {
    for size in SIZES {
        let m = ItemMetrics::for_size(size);
        for n in [1, 4, 5, 16] {
            let (w, h) = m.size_for(n);
            let v = view(size, n, w, h);
            assert_eq!(v.max_scroll(), 0.0, "{size:?}, {n} items");
            assert!(v.columns() >= n.clamp(1, 4), "{size:?}, {n} items");
        }
    }
}

#[test]
fn the_parts_of_the_window() {
    let v = view(IconSize::Medium, 4, 368.0, 300.0);
    assert_eq!(v.title_rect(), r(1.0, 1.0, 366.0, 34.0));
    assert_eq!(v.list_rect(), r(1.0, 35.0, 366.0, 264.0));
    assert_eq!(v.viewport(), r(5.0, 39.0, 358.0, 256.0));
    assert_eq!(v.banner_rect(), None);
    // The chevron: 8 from the right inside the frame, 22 wide.
    assert_eq!(
        v.chevron_rect(),
        r(368.0 - 1.0 - 8.0 - 22.0, 4.0, 22.0, 28.0)
    );
    assert_eq!(v.folder_glyph_rect(), None);
    assert_eq!(v.title_text_rect(), r(13.0, 1.0, 337.0 - 4.0 - 13.0, 34.0));
}

#[test]
fn a_folder_nook_shows_its_glyph_before_the_title() {
    let nook = Nook {
        kind: NookKind::Folder,
        folder_path: Some(r"C:\Stuff".into()),
        ..nook_of(IconSize::Medium, 0)
    };
    let v = NookView::new(&nook, vec![], true, 368.0, 300.0);
    assert_eq!(v.folder_glyph_rect(), Some(r(13.0, 1.0, 13.0, 34.0)));
    assert_eq!(v.title_text_rect().x, 13.0 + 13.0 + 8.0);
}

#[test]
fn a_zero_size_view_lays_out_without_panicking() {
    for (w, h) in [(0.0, 0.0), (1.0, 1.0), (-5.0, -5.0), (f64::NAN, 10.0)] {
        let mut v = view(IconSize::Medium, 5, w, h);
        let _ = v.item_rect(4);
        let _ = v.hit(0.0, 0.0);
        v.scroll_by(100.0);
        assert!(v.scroll() >= 0.0);
        assert!(v.columns() >= 1);
    }
}

// ---- hit testing -------------------------------------------------------------------------------

#[test]
fn hits_on_items_and_between_them() {
    for size in SIZES {
        let m = ItemMetrics::for_size(size);
        let v = view(size, 5, 368.0, 600.0);
        let first = v.item_rect(0);
        // Inside the item, at its edges.
        assert_eq!(v.hit(first.x, first.y), Hit::Item(0), "{size:?}");
        assert_eq!(
            v.hit(first.right() - 0.01, first.bottom() - 0.01),
            Hit::Item(0)
        );
        // In the margin between cells: no item, as the ListBox's empty space.
        assert_eq!(v.hit(first.x - 1.0, first.y + 10.0), Hit::Empty);
        assert_eq!(v.hit(first.right() + 1.0, first.y + 10.0), Hit::Empty);
        // The next cell along starts one cell width on.
        assert_eq!(v.hit(first.x + m.cell_width, first.y), Hit::Item(1));
        // The list's padding, and space after the last item.
        assert_eq!(v.hit(20.0, 37.0), Hit::Empty);
        assert_eq!(v.hit(300.0, 550.0), Hit::Empty);
    }
}

#[test]
fn hits_on_the_title_and_chevron() {
    let v = view(IconSize::Medium, 4, 368.0, 300.0);
    assert_eq!(v.hit(100.0, 20.0), Hit::Title);
    assert_eq!(v.hit(100.0, 34.5), Hit::Title);
    let c = v.chevron_rect();
    assert_eq!(v.hit(c.x + 1.0, 6.0), Hit::Chevron);
    // The chevron's top reaches into the resize border, which wins, as WindowChrome's does.
    assert_eq!(v.hit(c.x + 1.0, c.y + 1.0), Hit::Edge(Edges::TOP));
    assert_eq!(v.hit(c.right() - 1.0, c.bottom() - 1.0), Hit::Chevron);
    assert_eq!(v.hit(c.x - 1.0, 20.0), Hit::Title);
    assert_eq!(v.hit(100.0, 35.0), Hit::Empty);
}

#[test]
fn hits_on_each_resize_edge() {
    let v = view(IconSize::Medium, 4, 368.0, 300.0);
    let cases = [
        (0.0, 150.0, Edges::LEFT),
        (5.9, 150.0, Edges::LEFT),
        (367.9, 150.0, Edges::RIGHT),
        (362.0, 150.0, Edges::RIGHT),
        (100.0, 0.0, Edges::TOP),
        (100.0, 5.9, Edges::TOP),
        (100.0, 299.0, Edges::BOTTOM),
        (100.0, 294.0, Edges::BOTTOM),
        (2.0, 2.0, Edges::TOP | Edges::LEFT),
        (366.0, 2.0, Edges::TOP | Edges::RIGHT),
        (2.0, 298.0, Edges::BOTTOM | Edges::LEFT),
        (366.0, 298.0, Edges::BOTTOM | Edges::RIGHT),
    ];
    for (x, y, edges) in cases {
        assert_eq!(v.hit(x, y), Hit::Edge(edges), "({x}, {y})");
    }
    assert_eq!(v.hit(6.0, 150.0), Hit::Empty);
    assert_eq!(v.hit(100.0, 6.0), Hit::Title);
    assert_eq!(v.hit(-1.0, 150.0), Hit::None);
    assert_eq!(v.hit(368.0, 150.0), Hit::None);
    assert_eq!(v.hit(100.0, 300.0), Hit::None);
}

#[test]
fn a_rolled_up_nook_only_resizes_left_and_right() {
    let nook = Nook {
        rolled_up: true,
        ..nook_of(IconSize::Medium, 4)
    };
    let v = NookView::new(&nook, items(4), true, 368.0, 34.0);
    assert_eq!(v.hit(2.0, 17.0), Hit::Edge(Edges::LEFT));
    assert_eq!(v.hit(366.0, 17.0), Hit::Edge(Edges::RIGHT));
    assert_eq!(v.hit(2.0, 1.0), Hit::Edge(Edges::LEFT));
    assert_eq!(v.hit(366.0, 33.0), Hit::Edge(Edges::RIGHT));
    assert_eq!(v.hit(100.0, 1.0), Hit::Title);
    assert_eq!(v.hit(100.0, 33.0), Hit::Title);
    // Peeking (open to full height) it still only resizes sideways.
    let peeking = NookView::new(&nook, items(4), true, 368.0, 300.0);
    assert_eq!(peeking.hit(100.0, 299.0), Hit::Empty);
    assert_eq!(peeking.hit(2.0, 299.0), Hit::Edge(Edges::LEFT));
}

#[test]
fn hits_on_the_banner_and_its_button() {
    let mut list = items(3);
    list[1].still_on_desktop = true;
    let v = NookView::new(&nook_of(IconSize::Medium, 3), list, true, 368.0, 300.0);
    let banner = v.banner_rect().expect("a banner");
    assert_eq!(banner.bottom(), 299.0);
    assert_eq!(banner.x, 1.0);
    assert_eq!(v.list_rect().bottom(), banner.y);
    let button = v.banner_button_rect().unwrap();
    assert_eq!(button.right(), 368.0 - 1.0 - 10.0);
    assert_eq!(button.y, banner.y + 6.0);
    assert_eq!(button.bottom(), banner.bottom() - 6.0);
    assert_eq!(v.hit(button.x + 1.0, button.y + 1.0), Hit::BannerButton);
    assert_eq!(v.hit(button.x - 1.0, button.y + 1.0), Hit::Banner);
    assert_eq!(v.hit(button.x + 1.0, banner.y + 1.0), Hit::Banner);
}

#[test]
fn a_measured_banner_text_sets_the_banner_height() {
    let mut list = items(1);
    list[0].still_on_desktop = true;
    let mut v = NookView::new(&nook_of(IconSize::Medium, 1), list, true, 368.0, 300.0);
    v.set_banner_text_height(45.0);
    assert_eq!(v.banner_rect().unwrap().height, 45.0 + 12.0);
    v.set_banner_text_height(10.0); // the button's own height wins
    assert_eq!(v.banner_rect().unwrap().height, 22.0 + 12.0);
    assert!(v.banner_text_width() > 0.0);
}

// ---- scrolling ---------------------------------------------------------------------------------

#[test]
fn scrolling_clamps_to_the_list() {
    // 40 medium items in 4 columns: 10 rows of 98 in a 256 tall viewport.
    let mut v = view(IconSize::Medium, 40, 368.0, 300.0);
    assert_eq!(v.max_scroll(), 980.0 - 256.0);
    v.scroll_by(-50.0);
    assert_eq!(v.scroll(), 0.0);
    v.scroll_by(100.0);
    assert_eq!(v.scroll(), 100.0);
    assert_eq!(v.item_rect(0).y, 41.0 - 100.0);
    v.scroll_by(1e9);
    assert_eq!(v.scroll(), v.max_scroll());
    // A taller window clamps the offset again.
    v.set_size(368.0, 2000.0);
    assert_eq!(v.max_scroll(), 0.0);
    assert_eq!(v.scroll(), 0.0);
}

#[test]
fn items_scrolled_out_of_the_viewport_are_not_hit() {
    let mut v = view(IconSize::Medium, 40, 368.0, 300.0);
    v.scroll_by(60.0);
    // Item 0 now starts above the viewport; its visible part is still hit, the part under
    // the title is the title.
    assert_eq!(v.hit(20.0, 30.0), Hit::Title);
    assert_eq!(v.hit(20.0, 37.0), Hit::Empty); // the list's top padding
    assert_eq!(v.hit(20.0, 40.0), Hit::Item(0));
}

// ---- selection ---------------------------------------------------------------------------------

#[test]
fn click_selects_one() {
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(2), false, false);
    v.release();
    assert_eq!(selected(&v), [2]);
    assert_eq!(v.focused(), Some(2));
    v.click(Some(4), false, false);
    v.release();
    assert_eq!(selected(&v), [4]);
}

#[test]
fn ctrl_click_toggles() {
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(Some(3), true, false);
    v.click(Some(5), true, false);
    assert_eq!(selected(&v), [1, 3, 5]);
    v.click(Some(3), true, false);
    assert_eq!(selected(&v), [1, 5]);
    v.release();
    assert_eq!(selected(&v), [1, 5]);
}

#[test]
fn shift_click_selects_a_range_from_the_anchor() {
    let mut v = view(IconSize::Medium, 8, 368.0, 400.0);
    v.click(Some(2), false, false);
    v.click(Some(5), false, true);
    assert_eq!(selected(&v), [2, 3, 4, 5]);
    // The anchor stays: a second shift-click replaces the range.
    v.click(Some(0), false, true);
    assert_eq!(selected(&v), [0, 1, 2]);
    // Ctrl+Shift adds a range to what is selected.
    v.click(Some(6), true, false);
    v.click(Some(7), true, true);
    assert_eq!(selected(&v), [0, 1, 2, 6, 7]);
}

#[test]
fn clicking_empty_space_clears_the_selection_unless_ctrl_or_shift_is_held() {
    let mut v = view(IconSize::Medium, 4, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(None, true, false);
    v.release();
    assert_eq!(selected(&v), [1]);
    v.click(None, false, true);
    v.release();
    assert_eq!(selected(&v), [1]);
    v.click(None, false, false);
    v.release();
    assert_eq!(selected(&v), Vec::<usize>::new());
}

/// The middle of item `i`.
fn centre(v: &NookView, i: usize) -> (f64, f64) {
    let r = v.item_rect(i);
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

#[test]
fn dragging_a_box_on_empty_space_selects_what_it_touches() {
    // Medium at 368 wide: 4 columns; 6 items leave empty space on the second row.
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(5), false, false);
    v.release();
    let (ex, ey) = centre(&v, 5);
    let ex = ex + 2.0 * v.metrics().cell_width; // item 7's slot, which is empty
    assert_eq!(v.hit(ex, ey), Hit::Empty);
    v.marquee_start(ex, ey, false, false);
    assert_eq!(selected(&v), Vec::<usize>::new(), "the press clears");
    assert_eq!(v.marquee_rect(), None, "no box until it moves");
    // Up and left to the middle of item 1: items 1, 2, 3, 5 are touched, not 0 or 4.
    let (tx, ty) = centre(&v, 1);
    v.marquee_to(tx, ty);
    assert_eq!(selected(&v), [1, 2, 3, 5]);
    let b = v.marquee_rect().unwrap();
    assert_eq!((b.x, b.y), (tx, ty));
    // Shrinking the box lets items go again.
    let (tx, ty) = centre(&v, 3);
    v.marquee_to(tx, ty);
    assert_eq!(selected(&v), [3]);
    v.release();
    assert_eq!(v.marquee_rect(), None);
    assert_eq!(selected(&v), [3], "the release keeps what the box selected");
}

#[test]
fn a_box_with_ctrl_toggles_and_with_shift_adds() {
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(0), false, false);
    v.click(Some(1), true, false);
    v.release();
    let (ex, ey) = centre(&v, 3);
    let (ex, ey) = (ex, ey + 200.0); // below the rows
    assert_eq!(v.hit(ex, ey), Hit::Empty);
    v.marquee_start(ex, ey, true, false);
    let (tx, ty) = centre(&v, 1);
    v.marquee_to(tx, ty);
    assert_eq!(selected(&v), [0, 2, 3, 5], "1 was selected and toggles off");
    v.release();

    v.marquee_start(ex, ey, false, true);
    let (tx, ty) = centre(&v, 4);
    v.marquee_to(tx, ty);
    assert_eq!(selected(&v), [0, 2, 3, 4, 5]);
    v.release();
}

#[test]
fn the_box_stays_put_in_the_list_as_it_scrolls() {
    // 40 items, 4 columns, 10 rows: more than fits.
    let mut v = view(IconSize::Medium, 40, 368.0, 300.0);
    assert!(v.max_scroll() > 0.0);
    let (x, y) = centre(&v, 0);
    let vp = v.viewport();
    // A press in the margin between items 0 and 1, near the top.
    let gx = v.item_rect(0).right() + 1.0;
    assert_eq!(v.hit(gx, vp.y + 1.0), Hit::Empty);
    v.marquee_start(gx, vp.y + 1.0, false, false);
    v.marquee_to(x, y);
    assert_eq!(selected(&v), [0]);
    let rows = v.metrics().cell_height;
    v.scroll_by(rows);
    // The pointer stays put, now over the second row: the box reaches back up to where it
    // started, out of sight, so both rows are in it.
    assert_eq!(selected(&v), [0, 4]);
    v.release();
}

#[test]
fn double_clicking_one_of_several_selected_items_opens_them_all() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(Some(3), true, false);
    v.release();
    // The first click of the double-click narrows the selection on its release...
    v.click(Some(3), false, false);
    v.release();
    assert_eq!(selected(&v), [3]);
    // ...and the second brings it back and opens it all.
    assert_eq!(
        v.double_click(3),
        Some(Action::Open(vec![path(1), path(3)]))
    );
    assert_eq!(selected(&v), [1, 3]);
    // A double-click on an item that wasn't the one kept opens only that item.
    v.click(Some(1), false, false);
    v.release();
    assert_eq!(v.double_click(4), Some(Action::Open(vec![path(4)])));
}

#[test]
fn pressing_one_of_several_selected_items_defers_the_select_to_release() {
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(Some(2), true, false);
    v.click(Some(3), true, false);
    v.release();
    v.click(Some(2), false, false);
    assert_eq!(
        selected(&v),
        [1, 2, 3],
        "kept while pressed, so they can be dragged together"
    );
    v.release();
    assert_eq!(selected(&v), [2]);
    // With a modifier there's no deferring.
    v.click(Some(4), true, false);
    v.click(Some(2), true, false);
    assert_eq!(selected(&v), [4]);
}

#[test]
fn double_click_opens_the_item() {
    let mut v = view(IconSize::Medium, 3, 368.0, 400.0);
    v.click(Some(1), false, false);
    assert_eq!(v.double_click(1), Some(Action::Open(vec![path(1)])));
    assert_eq!(v.double_click(9), None);
}

#[test]
fn ctrl_a_selects_all_and_escape_clears() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    assert_eq!(v.key(Key::A, true, false), None);
    assert_eq!(selected(&v), [0, 1, 2, 3, 4]);
    assert_eq!(v.key(Key::A, false, false), None);
    assert_eq!(selected(&v), [0, 1, 2, 3, 4], "A alone does nothing");
    assert_eq!(v.key(Key::Escape, false, false), None);
    assert_eq!(selected(&v), Vec::<usize>::new());
}

#[test]
fn enter_opens_the_selection() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    assert_eq!(v.key(Key::Enter, false, false), None);
    v.click(Some(3), false, false);
    v.click(Some(1), true, false);
    assert_eq!(
        v.key(Key::Enter, false, false),
        Some(Action::Open(vec![path(1), path(3)]))
    );
}

#[test]
fn tab_leaves_the_list() {
    let mut v = view(IconSize::Medium, 2, 368.0, 400.0);
    assert_eq!(
        v.key(Key::Tab, false, false),
        Some(Action::TabOut { back: false })
    );
    assert_eq!(
        v.key(Key::Tab, false, true),
        Some(Action::TabOut { back: true })
    );
}

#[test]
fn arrows_move_by_one_and_by_a_row_and_stop_at_the_ends() {
    // 10 medium items in 4 columns: rows 0-3, 4-7, 8-9.
    let mut v = view(IconSize::Medium, 10, 368.0, 400.0);
    v.key(Key::Right, false, false);
    assert_eq!(
        v.focused(),
        Some(0),
        "the first arrow lands on the first item"
    );
    assert_eq!(selected(&v), [0]);
    v.key(Key::Left, false, false);
    assert_eq!(v.focused(), Some(0));
    v.key(Key::Up, false, false);
    assert_eq!(v.focused(), Some(0));
    v.key(Key::Right, false, false);
    assert_eq!(v.focused(), Some(1));
    v.key(Key::Down, false, false);
    assert_eq!(v.focused(), Some(5));
    v.key(Key::Right, false, false);
    v.key(Key::Right, false, false);
    assert_eq!(v.focused(), Some(7));
    v.key(Key::Down, false, false);
    assert_eq!(
        v.focused(),
        Some(9),
        "nothing below: the last item of the next row"
    );
    v.key(Key::Down, false, false);
    assert_eq!(v.focused(), Some(9));
    v.key(Key::Right, false, false);
    assert_eq!(v.focused(), Some(9));
    v.key(Key::Up, false, false);
    assert_eq!(v.focused(), Some(5));
    v.key(Key::Home, false, false);
    assert_eq!(v.focused(), Some(0));
    v.key(Key::End, false, false);
    assert_eq!(v.focused(), Some(9));
    assert_eq!(selected(&v), [9]);
}

#[test]
fn shift_and_ctrl_arrows() {
    let mut v = view(IconSize::Medium, 10, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.key(Key::Right, false, true);
    v.key(Key::Right, false, true);
    assert_eq!(selected(&v), [1, 2, 3]);
    // Ctrl moves the focus only; Ctrl+Space toggles it.
    v.key(Key::Down, true, false);
    assert_eq!(v.focused(), Some(7));
    assert_eq!(selected(&v), [1, 2, 3]);
    v.key(Key::Space, true, false);
    assert_eq!(selected(&v), [1, 2, 3, 7]);
    v.key(Key::Space, false, false);
    assert_eq!(selected(&v), [7]);
}

#[test]
fn keys_on_an_empty_nook_do_nothing() {
    let mut v = view(IconSize::Medium, 0, 368.0, 400.0);
    for key in [
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::Home,
        Key::End,
        Key::Space,
        Key::Enter,
    ] {
        assert_eq!(v.key(key, false, false), None);
        assert_eq!(v.focused(), None);
    }
    v.key(Key::A, true, false);
    assert_eq!(selected(&v), Vec::<usize>::new());
}

#[test]
fn moving_the_focus_scrolls_it_into_view() {
    let mut v = view(IconSize::Medium, 40, 368.0, 300.0);
    v.key(Key::End, false, false);
    // Brought into view as WPF does: the item itself (not its margin) at the bottom.
    assert_eq!(v.item_rect(39).bottom(), v.viewport().bottom());
    assert_eq!(v.scroll(), 41.0 + 9.0 * 98.0 + 94.0 - 295.0);
    v.key(Key::Home, false, false);
    assert_eq!(v.item_rect(0).y, v.viewport().y);
    assert_eq!(v.scroll(), 2.0, "the item, not its margin");
}

#[test]
fn selection_survives_an_update_by_path() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(Some(3), true, false);
    v.click(Some(4), true, false);
    v.set_hover(Some(4));
    // Item 3 leaves; the others come back in another order, with a newcomer.
    let next = vec![
        item(&path(4), false),
        item(&path(0), false),
        item(r"C:\D\new.txt", false),
        item(&path(1), false),
        item(&path(2), false),
    ];
    v.update(&nook_of(IconSize::Medium, 5), next);
    assert_eq!(selected(&v), [0, 3]);
    assert_eq!(v.focused(), Some(0), "the focused item moved with its path");
    assert_eq!(v.hovered(), Some(0));
    assert_eq!(v.selected_paths(), [path(4), path(1)]);
}

#[test]
fn an_update_drops_the_focus_on_an_item_that_left() {
    let mut v = view(IconSize::Medium, 3, 368.0, 400.0);
    v.click(Some(2), false, false);
    v.update(&nook_of(IconSize::Medium, 2), items(2));
    assert_eq!(v.focused(), None);
    assert_eq!(selected(&v), Vec::<usize>::new());
    // A pending deferred select of a gone item does nothing on release.
    v.release();
    assert_eq!(selected(&v), Vec::<usize>::new());
}

#[test]
fn hover_follows_the_pointer() {
    let mut v = view(IconSize::Medium, 3, 368.0, 400.0);
    let first = v.item_rect(0);
    assert!(v.hover_at(first.x + 5.0, first.y + 5.0));
    assert_eq!(v.hovered(), Some(0));
    assert!(!v.hover_at(first.x + 6.0, first.y + 6.0), "no change");
    assert!(v.hover_at(200.0, 20.0));
    assert_eq!(v.hovered(), None);
}

// ---- texts -------------------------------------------------------------------------------------

#[test]
fn banner_text_for_one_and_three_still_showing() {
    let mut list = items(4);
    list[2].still_on_desktop = true;
    let v = NookView::new(
        &nook_of(IconSize::Medium, 4),
        list.clone(),
        true,
        368.0,
        300.0,
    );
    assert_eq!(
        v.banner().as_deref(),
        Some("1 shared shortcut is also still on the desktop. Windows needs your OK to hide it.")
    );
    list[0].still_on_desktop = true;
    list[3].still_on_desktop = true;
    let v = NookView::new(&nook_of(IconSize::Medium, 4), list, true, 368.0, 300.0);
    assert_eq!(
        v.banner().as_deref(),
        Some(
            "3 shared shortcuts are also still on the desktop. Windows needs your OK to hide them."
        )
    );
    assert_eq!(view(IconSize::Medium, 4, 368.0, 300.0).banner(), None);
}

#[test]
fn empty_text_for_groups_and_folders() {
    assert_eq!(
        view(IconSize::Medium, 0, 368.0, 300.0).empty_text(),
        Some("Drag desktop items here")
    );
    assert_eq!(view(IconSize::Medium, 1, 368.0, 300.0).empty_text(), None);
    let folder = Nook {
        kind: NookKind::Folder,
        ..nook_of(IconSize::Medium, 0)
    };
    let v = NookView::new(&folder, vec![], true, 368.0, 300.0);
    assert_eq!(v.empty_text(), Some("This folder is empty"));
}

#[test]
fn the_chevron_points_the_way_it_will_go() {
    let open = view(IconSize::Medium, 1, 368.0, 300.0);
    assert_eq!(open.chevron_glyph(), '\u{E70E}');
    assert_eq!(open.roll_tip(), "Roll up");
    let rolled = Nook {
        rolled_up: true,
        ..nook_of(IconSize::Medium, 1)
    };
    let v = NookView::new(&rolled, items(1), true, 368.0, 34.0);
    assert_eq!(v.chevron_glyph(), '\u{E70D}');
    assert_eq!(v.roll_tip(), "Keep open");
}

// ---- peek --------------------------------------------------------------------------------------

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

#[test]
fn hovering_350_ms_opens_a_peek_and_leaving_350_ms_closes_it() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    assert_eq!(p.deadline(), None);
    p.enter(t0);
    assert_eq!(p.deadline(), Some(t0 + PEEK_DELAY));
    assert_eq!(p.poll(ms(t0, 349), false), None);
    assert_eq!(p.poll(ms(t0, 350), false), Some(true));
    assert!(p.peeking());
    assert_eq!(p.deadline(), None);
    p.leave(ms(t0, 1000));
    assert_eq!(p.poll(ms(t0, 1349), false), None);
    assert_eq!(p.poll(ms(t0, 1350), false), Some(false));
    assert!(!p.peeking());
}

#[test]
fn coming_back_before_the_close_keeps_the_peek_open() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.poll(ms(t0, 350), false);
    p.leave(ms(t0, 500));
    p.enter(ms(t0, 600)); // peeking already: entering doesn't restart the timer
    assert_eq!(
        p.poll(ms(t0, 850), false),
        None,
        "the pointer is over it: stays open"
    );
    assert!(p.peeking());
}

#[test]
fn leaving_before_the_peek_opens_cancels_it() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.leave(ms(t0, 100));
    assert_eq!(p.deadline(), None);
    assert_eq!(p.poll(ms(t0, 500), false), None);
}

#[test]
fn an_open_nook_never_peeks() {
    let t0 = Instant::now();
    let mut p = Peek::new(false);
    p.enter(t0);
    assert_eq!(p.deadline(), None);
    assert_eq!(p.poll(ms(t0, 400), false), None);
}

#[test]
fn never_while_moving_or_sizing() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.enter_size_move();
    assert_eq!(p.deadline(), None);
    p.enter(ms(t0, 10)); // the pointer re-enters during the drag
    assert_eq!(p.poll(ms(t0, 400), false), None);
    p.exit_size_move(ms(t0, 500));
    assert_eq!(
        p.poll(ms(t0, 850), false),
        Some(true),
        "peeks once the drag is over"
    );
}

#[test]
fn never_while_the_button_is_down() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    assert_eq!(p.poll(ms(t0, 350), true), None);
    assert_eq!(p.deadline(), None);
}

#[test]
fn never_closes_while_a_menu_is_open() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.poll(ms(t0, 350), false);
    p.menu_opened();
    p.leave(ms(t0, 400));
    assert_eq!(p.poll(ms(t0, 750), false), None);
    assert!(p.peeking());
    p.menu_closed(ms(t0, 800));
    assert_eq!(p.poll(ms(t0, 1150), false), Some(false));
}

#[test]
fn the_chevron_and_a_title_press_cancel_the_timer() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.chevron_clicked();
    assert_eq!(p.deadline(), None);
    assert_eq!(p.poll(ms(t0, 400), false), None);
    p.leave(ms(t0, 500));
    p.enter(ms(t0, 600));
    p.title_pressed();
    assert_eq!(p.deadline(), None);
}

#[test]
fn rolling_ends_a_peek() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.enter(t0);
    p.poll(ms(t0, 350), false);
    assert_eq!(p.height(300.0), 300.0);
    p.rolled(false);
    assert!(!p.peeking());
    assert_eq!(p.height(300.0), 300.0);
    p.rolled(true);
    assert_eq!(p.height(300.0), ItemMetrics::TITLE_HEIGHT);
}

#[test]
fn roll_height_eases_out_and_hits_its_ends_exactly() {
    assert_eq!(roll_height(Duration::ZERO, 34.0, 300.0), 34.0);
    assert_eq!(roll_height(ROLL_DURATION, 34.0, 300.0), 300.0);
    assert_eq!(roll_height(ROLL_DURATION * 2, 300.0, 34.0), 34.0);
    // Cubic ease-out: half way through it has gone 7/8 of the way.
    let half = roll_height(ROLL_DURATION / 2, 0.0, 800.0);
    assert!((half - 700.0).abs() < 1e-9, "{half}");
    // Less than a pixel to go: no animation.
    assert_eq!(roll_height(Duration::ZERO, 100.0, 100.5), 100.5);
}

// ---- tints -------------------------------------------------------------------------------------

/// 0.1.4's `Tints.Mix`, written out again: C#'s byte arithmetic, integer division for the
/// alpha and truncating casts for the colour.
fn mix(tint: NookTint, dark: bool, base_alpha: u8, wash_alpha: u8) -> Argb {
    let b: (u8, u8, u8) = if dark {
        (0x1C, 0x1C, 0x1E)
    } else {
        (0xF6, 0xF6, 0xF8)
    };
    let w: (u8, u8, u8) = match tint {
        NookTint::Blue => (0x3B, 0x82, 0xF6),
        NookTint::Green => (0x10, 0xB9, 0x81),
        NookTint::Amber => (0xF5, 0x9E, 0x0B),
        NookTint::Rose => (0xF4, 0x3F, 0x5E),
        NookTint::Violet => (0x8B, 0x5C, 0xF6),
        NookTint::None => (0x80, 0x80, 0x80),
    };
    let t = wash_alpha as f64 / 255.0;
    let ch = |b: u8, w: u8| (b as i32 as f64 + (w as i32 - b as i32) as f64 * t) as u8;
    Argb {
        a: 255.min(base_alpha as i32 + wash_alpha as i32 / 3) as u8,
        r: ch(b.0, w.0),
        g: ch(b.1, w.1),
        b: ch(b.2, w.2),
    }
}

const TINTS: [NookTint; 6] = [
    NookTint::None,
    NookTint::Blue,
    NookTint::Green,
    NookTint::Amber,
    NookTint::Rose,
    NookTint::Violet,
];

#[test]
fn tints_mix_byte_for_byte_as_0_1_4() {
    for tint in TINTS {
        for dark in [true, false] {
            let none = tint == NookTint::None;
            assert_eq!(
                tints::body(tint, dark),
                mix(tint, dark, 0x9C, if none { 0 } else { 0x30 }),
                "body {tint:?} dark {dark}"
            );
            assert_eq!(
                tints::title(tint, dark),
                mix(tint, dark, 0x40, if none { 0x18 } else { 0x70 }),
                "title {tint:?} dark {dark}"
            );
        }
    }
}

#[test]
fn tints_by_hand() {
    // Dark, no tint: the base alone at 0x9C.
    assert_eq!(
        tints::body(NookTint::None, true),
        Argb {
            a: 0x9C,
            r: 0x1C,
            g: 0x1C,
            b: 0x1E
        }
    );
    // Dark blue title: alpha 0x40 + 0x70 / 3 = 0x65; red 28 + (59 - 28) * 112/255 = 41.6 -> 41.
    let t = tints::title(NookTint::Blue, true);
    assert_eq!((t.a, t.r), (0x65, 41));
    // Light rose body: green 246 + (63 - 246) * 48/255 = 211.55 -> 211 (truncated, not rounded).
    assert_eq!(tints::body(NookTint::Rose, false).g, 211);
}

#[test]
fn edges_by_theme() {
    assert_eq!(
        tints::edge(true),
        Argb {
            a: 0x50,
            r: 0xFF,
            g: 0xFF,
            b: 0xFF
        }
    );
    assert_eq!(
        tints::edge(false),
        Argb {
            a: 0x30,
            r: 0,
            g: 0,
            b: 0
        }
    );
}

#[test]
fn a_view_carries_its_theme() {
    let mut v = view(IconSize::Medium, 1, 368.0, 300.0);
    assert!(v.dark());
    v.set_dark(false);
    assert!(!v.dark());
}

// ---- review fixes ------------------------------------------------------------------------------

#[test]
fn dragging_over_a_rolled_up_nook_opens_it_at_once() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    assert!(p.drag_enter(t0));
    assert!(p.peeking());
    assert_eq!(p.deadline(), None);
    assert!(!p.drag_enter(ms(t0, 10)), "already open");
    p.drag_leave(ms(t0, 100));
    assert_eq!(p.deadline(), Some(ms(t0, 100) + PEEK_DELAY));
    assert_eq!(p.poll(ms(t0, 450), false), Some(false));
    // An open nook has nothing to open.
    let mut open = Peek::new(false);
    assert!(!open.drag_enter(t0));
    open.drag_leave(t0);
    assert_eq!(open.deadline(), None);
}

#[test]
fn a_drop_inside_leaves_the_peek_open() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    p.drag_enter(t0);
    // The drop ends the drag without a leave; the pointer is over the nook.
    assert_eq!(p.poll(ms(t0, 1000), false), None);
    assert!(p.peeking());
    p.leave(ms(t0, 1000));
    assert_eq!(p.poll(ms(t0, 1350), false), Some(false));
}

#[test]
fn a_drag_cancels_the_deferred_select() {
    let mut v = view(IconSize::Medium, 4, 368.0, 400.0);
    v.click(Some(0), false, false);
    v.click(Some(1), true, false);
    v.click(Some(1), false, false);
    v.drag_started();
    v.release();
    assert_eq!(selected(&v), [0, 1]);
}

#[test]
fn right_click_selects_the_item_unless_it_is_already_selected() {
    let mut v = view(IconSize::Medium, 6, 368.0, 400.0);
    v.click(Some(1), false, false);
    v.click(Some(2), true, false);
    v.context_select(2);
    assert_eq!(selected(&v), [1, 2], "part of the selection: kept");
    v.context_select(4);
    assert_eq!(selected(&v), [4]);
    // The anchor stayed on 2: Shift+click ranges from there.
    v.click(Some(5), false, true);
    assert_eq!(selected(&v), [2, 3, 4, 5]);
}

#[test]
fn shift_click_without_an_anchor_starts_at_the_last_selected_or_the_first() {
    let mut v = view(IconSize::Medium, 8, 368.0, 400.0);
    v.click(Some(3), false, true);
    assert_eq!(
        selected(&v),
        [0, 1, 2, 3],
        "nothing selected: from the first item"
    );
    let mut v = view(IconSize::Medium, 8, 368.0, 400.0);
    v.key(Key::A, true, false); // Ctrl+A sets no anchor
    v.click(Some(5), false, true);
    assert_eq!(selected(&v), [5, 6, 7], "from the last selected item");
}

#[test]
fn left_and_right_stay_within_a_row() {
    // 10 medium items in 4 columns: rows 0-3, 4-7, 8-9.
    let mut v = view(IconSize::Medium, 10, 368.0, 400.0);
    v.click(Some(3), false, false);
    v.key(Key::Right, false, false);
    assert_eq!(v.focused(), Some(3), "no wrap to the next row");
    v.click(Some(4), false, false);
    v.key(Key::Left, false, false);
    assert_eq!(v.focused(), Some(4), "no wrap to the row before");
    v.key(Key::Right, false, false);
    assert_eq!(v.focused(), Some(5));
}

#[test]
fn an_overflowing_list_keeps_its_columns() {
    // The Fluent scrollbar overlays the items: no width is reserved for it.
    let short = view(IconSize::Medium, 40, 368.0, 300.0);
    let tall = view(IconSize::Medium, 40, 368.0, 5000.0);
    assert!(short.max_scroll() > 0.0);
    assert_eq!(tall.max_scroll(), 0.0);
    assert_eq!(short.columns(), 4);
    assert_eq!(short.columns(), tall.columns());
    assert_eq!(short.item_rect(3).x, tall.item_rect(3).x);
}

#[test]
fn a_banner_measurement_holds_only_for_its_text_and_width() {
    let mut list = items(3);
    list[0].still_on_desktop = true;
    let nook = nook_of(IconSize::Medium, 3);
    let mut v = NookView::new(&nook, list.clone(), true, 368.0, 300.0);
    let estimated = v.banner_rect().unwrap().height;
    v.set_banner_text_height(60.0);
    assert_eq!(v.banner_rect().unwrap().height, 72.0);
    // Another width: back to the estimate until measured again.
    v.set_size(500.0, 300.0);
    assert_ne!(v.banner_rect().unwrap().height, 72.0);
    v.set_size(368.0, 300.0);
    assert_eq!(v.banner_rect().unwrap().height, 72.0);
    // Another text: the estimate.
    list[1].still_on_desktop = true;
    v.update(&nook, list);
    assert_ne!(v.banner_rect().unwrap().height, 72.0);
    assert!(v.banner_rect().unwrap().height >= estimated);
}

#[test]
fn hover_follows_updates_scrolling_and_resizing() {
    let mut v = view(IconSize::Medium, 40, 368.0, 300.0);
    let first = v.item_rect(0);
    let (x, y) = (first.x + 5.0, first.y + 5.0);
    v.hover_at(x, y);
    assert_eq!(v.hovered(), Some(0));
    // One row down: the item under the pointer is now the one below.
    v.scroll_by(98.0);
    assert_eq!(v.hovered(), Some(4));
    // An update that puts another item first.
    let mut next = items(40);
    next.swap(4, 7);
    v.update(&nook_of(IconSize::Medium, 40), next);
    assert_eq!(v.hovered(), Some(4), "by position, not by path");
    // A width with fewer columns: the cell under the pointer is another item.
    v.set_size(180.0, 300.0);
    assert_eq!(v.hovered(), v.item_at(x, y));
    assert!(v.pointer_left());
    assert_eq!(v.hovered(), None);
    v.scroll_by(98.0);
    assert_eq!(v.hovered(), None);
}

#[test]
fn the_banner_counts_its_own_items_ignoring_case() {
    let mut list = items(2);
    list[0].info.path = path(0).to_uppercase();
    list[0].still_on_desktop = true;
    let v = NookView::new(&nook_of(IconSize::Medium, 2), list, true, 368.0, 300.0);
    assert!(v.banner().unwrap().starts_with("1 shared shortcut is"));
}

// ---- drops, rename, delete and the item menu ---------------------------------------------------

#[test]
fn drop_index_gives_the_side_of_the_item_under_the_pointer() {
    for size in SIZES {
        let v = view(size, 5, 368.0, 600.0);
        let r1 = v.item_rect(1);
        let middle = r1.x + r1.width / 2.0;
        assert_eq!(v.drop_index(r1.x + 1.0, r1.y + 5.0), Some(1), "{size:?}");
        assert_eq!(v.drop_index(middle - 0.5, r1.y + 5.0), Some(1), "{size:?}");
        assert_eq!(v.drop_index(middle + 0.5, r1.y + 5.0), Some(2), "{size:?}");
        assert_eq!(
            v.drop_index(r1.right() - 1.0, r1.bottom() - 1.0),
            Some(2),
            "{size:?}"
        );
        // The last item's right half: after it.
        let r4 = v.item_rect(4);
        assert_eq!(
            v.drop_index(r4.right() - 1.0, r4.y + 5.0),
            Some(5),
            "{size:?}"
        );
        // Empty space and the title.
        assert_eq!(v.drop_index(300.0, 550.0), None, "{size:?}");
        assert_eq!(v.drop_index(r1.x - 1.0, r1.y + 5.0), None, "{size:?}");
        assert_eq!(v.drop_index(50.0, 10.0), None, "{size:?}");
    }
}

#[test]
fn index_of_finds_a_path_in_any_case() {
    let v = view(IconSize::Medium, 3, 368.0, 400.0);
    assert_eq!(v.index_of(r"c:\d\ITEM2.TXT"), Some(2));
    assert_eq!(v.index_of(r"C:\D\item9.txt"), None);
}

#[test]
fn f2_renames_the_focused_item_if_selected_else_the_first_selected() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(3), false, false);
    v.click(Some(1), true, false);
    assert_eq!(v.focused(), Some(1));
    assert_eq!(v.key(Key::F2, false, false), Some(Action::Rename(path(1))));
    // Ctrl+click 1 again: deselected but still focused, so the first selected one is renamed.
    v.click(Some(1), true, false);
    assert_eq!(v.focused(), Some(1));
    assert!(!v.is_selected(1));
    assert_eq!(v.key(Key::F2, false, false), Some(Action::Rename(path(3))));
}

#[test]
fn delete_recycles_and_the_menu_key_opens_the_item_menu() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(4), false, false);
    v.click(Some(0), true, false);
    assert_eq!(
        v.key(Key::Delete, false, false),
        Some(Action::Recycle(vec![path(0), path(4)]))
    );
    assert_eq!(
        v.key(Key::Menu, false, false),
        Some(Action::ItemMenu(vec![path(0), path(4)]))
    );
    assert_eq!(selected(&v), [0, 4], "the selection stays");
}

#[test]
fn rename_delete_and_menu_do_nothing_with_no_selection() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(2), true, false);
    v.click(Some(2), true, false); // focused, not selected
    for key in [Key::F2, Key::Delete, Key::Menu] {
        assert_eq!(v.key(key, false, false), None, "{key:?}");
    }
    let mut empty = view(IconSize::Medium, 0, 368.0, 400.0);
    for key in [Key::F2, Key::Delete, Key::Menu] {
        assert_eq!(empty.key(key, false, false), None, "{key:?}");
    }
}

#[test]
fn label_edit_rect_covers_the_label_and_follows_scrolling() {
    for size in SIZES {
        let m = ItemMetrics::for_size(size);
        let icon = f64::from(m.icon_pixels);
        let mut v = view(size, 40, 368.0, 300.0);
        // By hand: the label is CellWidth - 8 wide, centred in the item, two 16 DIP lines,
        // below the item's 1 DIP border, the 6 DIP gap, the icon and a 4 DIP gap.
        let expected = |i: usize, scroll: f64| {
            let item = expected_item(size, 368.0, i);
            r(
                item.x + 2.0,
                item.y + 1.0 + 6.0 + icon + 4.0 - scroll,
                m.cell_width - 8.0,
                32.0,
            )
        };
        for i in [0, 1, 5] {
            assert_eq!(v.label_edit_rect(i), expected(i, 0.0), "{size:?} {i}");
        }
        v.scroll_by(40.0);
        assert_eq!(v.scroll(), 40.0, "{size:?}");
        for i in [0, 1, 5] {
            assert_eq!(v.label_edit_rect(i), expected(i, 40.0), "{size:?} {i}");
        }
    }
}

#[test]
fn title_edit_rect_sits_in_the_title_row_between_the_glyph_and_the_chevron() {
    let group = view(IconSize::Medium, 2, 368.0, 300.0);
    let folder = NookView::new(
        &Nook {
            kind: NookKind::Folder,
            ..nook_of(IconSize::Medium, 2)
        },
        items(2),
        true,
        368.0,
        300.0,
    );
    for v in [&group, &folder] {
        let edit = v.title_edit_rect();
        let text = v.title_text_rect();
        let title = v.title_rect();
        assert_eq!((edit.x, edit.width), (text.x, text.width));
        assert!(edit.y >= title.y && edit.bottom() <= title.bottom());
        assert!(edit.right() <= v.chevron_rect().x);
        assert!(edit.height >= 20.0);
    }
    assert!(folder.title_edit_rect().x > folder.folder_glyph_rect().unwrap().right());
}

// ---- notices -----------------------------------------------------------------------------------

fn delete_notice() -> Notice {
    Notice {
        title: "Delete \u{201C}n\u{201D}?".into(),
        body: "Its 3 items go back on your desktop.".into(),
        buttons: vec!["Delete nook".into(), "Cancel".into()],
        default: 0,
        cancel: Some(1),
        accent: Some(0),
    }
}

#[test]
fn a_notice_is_set_and_cleared() {
    let mut v = view(IconSize::Medium, 3, 368.0, 400.0);
    assert_eq!(v.notice(), None);
    assert_eq!(v.notice_rect(), None);
    assert_eq!(v.notice_button_rect(0), None);
    v.set_notice(Some(delete_notice()));
    assert_eq!(v.notice(), Some(&delete_notice()));
    // It survives an update.
    v.update(&nook_of(IconSize::Medium, 3), items(3));
    assert_eq!(v.notice(), Some(&delete_notice()));
    v.set_notice(None);
    assert_eq!(v.notice(), None);
}

#[test]
fn a_notice_covers_the_list_and_its_buttons_sit_inside_it() {
    // 124 DIPs is the narrowest a nook gets.
    for width in [124.0, 368.0] {
        let mut v = view(IconSize::Medium, 3, width, 300.0);
        v.set_notice(Some(delete_notice()));
        let panel = v.notice_rect().unwrap();
        let list = v.list_rect();
        assert!(
            panel.x <= list.x && panel.right() >= list.right(),
            "{width}"
        );
        assert!(
            panel.y <= list.y + 1e-9 && panel.bottom() >= list.bottom(),
            "{width}"
        );
        assert!(panel.y >= v.title_rect().bottom() - 1e-9, "{width}");
        let b0 = v.notice_button_rect(0).unwrap();
        let b1 = v.notice_button_rect(1).unwrap();
        assert_eq!(v.notice_button_rect(2), None);
        for b in [b0, b1] {
            assert!(b.width > 0.0 && b.height > 0.0, "{width} {b:?}");
            assert!(
                b.x >= panel.x && b.right() <= panel.right(),
                "{width} {b:?}"
            );
            assert!(
                b.y >= panel.y && b.bottom() <= panel.bottom(),
                "{width} {b:?}"
            );
        }
        assert!(!b0.intersects(&b1), "{width}");
        assert!(b0.x < b1.x, "buttons run in order");
    }
}

#[test]
fn while_a_notice_shows_only_the_notice_and_its_buttons_are_hit() {
    let mut v = view(IconSize::Medium, 3, 368.0, 400.0);
    v.set_notice(Some(delete_notice()));
    let item = v.item_rect(0);
    assert_eq!(v.hit(item.x + 5.0, item.y + 5.0), Hit::Notice);
    assert_eq!(v.hit(300.0, 350.0), Hit::Notice);
    assert_eq!(v.hit(2.0, 200.0), Hit::Notice, "no resizing");
    assert_eq!(v.hit(200.0, 398.0), Hit::Notice, "no resizing");
    for i in 0..2 {
        let b = v.notice_button_rect(i).unwrap();
        assert_eq!(v.hit(b.x + 1.0, b.y + 1.0), Hit::NoticeButton(i));
    }
    // The title still moves the nook, but its chevron doesn't roll it.
    let chevron = v.chevron_rect();
    assert_eq!(v.hit(50.0, 10.0), Hit::Title);
    assert_eq!(v.hit(chevron.x + 5.0, chevron.y + 5.0), Hit::Title);
    assert_eq!(v.hit(-1.0, 10.0), Hit::None);
    assert_eq!(v.drop_index(item.x + 5.0, item.y + 5.0), None);
}

#[test]
fn enter_and_esc_answer_a_notice_and_other_keys_do_nothing() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(2), false, false);
    v.set_notice(Some(delete_notice()));
    assert_eq!(
        v.key(Key::Enter, false, false),
        Some(Action::NoticeAnswer(Some(0)))
    );
    assert_eq!(
        v.key(Key::Escape, false, false),
        Some(Action::NoticeAnswer(Some(1)))
    );
    for key in [
        Key::Right,
        Key::Down,
        Key::End,
        Key::Space,
        Key::A,
        Key::F2,
        Key::Delete,
        Key::Menu,
        Key::Tab,
    ] {
        assert_eq!(v.key(key, true, false), None, "{key:?}");
    }
    assert_eq!(selected(&v), [2]);
    assert_eq!(v.focused(), Some(2));

    v.set_notice(Some(Notice {
        cancel: None,
        ..delete_notice()
    }));
    assert_eq!(
        v.key(Key::Escape, false, false),
        Some(Action::NoticeAnswer(None))
    );
}

#[test]
fn clicks_on_the_list_do_nothing_while_a_notice_shows() {
    let mut v = view(IconSize::Medium, 5, 368.0, 400.0);
    v.click(Some(2), false, false);
    v.set_notice(Some(delete_notice()));
    v.click(Some(4), false, false);
    v.release();
    v.click(Some(0), true, false);
    v.context_select(3);
    assert_eq!(v.double_click(1), None);
    assert_eq!(selected(&v), [2]);
    assert_eq!(v.focused(), Some(2));
}

// ---- a notice holds a rolled-up nook open --------------------------------------------------------

#[test]
fn a_notice_opens_a_rolled_up_nook_at_once_and_holds_it_open() {
    let t0 = Instant::now();
    let mut p = Peek::new(true);
    assert!(p.notice_shown(), "opened");
    assert!(p.peeking());
    assert_eq!(p.height(300.0), 300.0);
    // The pointer comes and goes: still open while the notice shows.
    p.enter(ms(t0, 10));
    p.leave(ms(t0, 20));
    assert_eq!(p.poll(ms(t0, 400), false), None);
    assert!(p.peeking());
    // Answered with the pointer away: the peek closes after the usual delay.
    p.notice_answered(ms(t0, 500));
    assert_eq!(p.deadline(), Some(ms(t0, 500) + PEEK_DELAY));
    assert_eq!(p.poll(ms(t0, 850), false), Some(false));
    assert!(!p.peeking());
}

#[test]
fn a_notice_on_an_open_nook_changes_nothing_and_on_a_peek_keeps_it() {
    let t0 = Instant::now();
    let mut open = Peek::new(false);
    assert!(!open.notice_shown());
    assert!(!open.peeking());
    open.notice_answered(t0);
    assert_eq!(open.deadline(), None);

    let mut p = Peek::new(true);
    p.enter(t0);
    p.poll(ms(t0, 350), false);
    assert!(!p.notice_shown(), "already open");
    p.notice_answered(ms(t0, 400));
    // The pointer is still over it: it stays open.
    assert_eq!(p.poll(ms(t0, 800), false), None);
    assert!(p.peeking());
}

#[test]
fn a_notices_title_and_body_sit_inside_its_panel_above_the_buttons() {
    let mut v = view(IconSize::Medium, 4, 300.0, 260.0);
    assert_eq!(v.notice_title_rect(), None);
    assert_eq!(v.notice_body_rect(), None);
    v.set_notice(Some(delete_notice()));
    let panel = v.notice_rect().unwrap();
    let title = v.notice_title_rect().unwrap();
    let body = v.notice_body_rect().unwrap();
    let button = v.notice_button_rect(0).unwrap();
    assert_eq!(title.x, panel.x + 12.0);
    assert_eq!(title.y, panel.y + 12.0);
    assert_eq!(title.width, panel.width - 24.0);
    assert!(body.y >= title.bottom());
    assert!(body.bottom() <= button.y);
    assert!(body.height > 20.0);
}

// ---- looks change drawing, never where anything sits -------------------------------------------

#[test]
fn every_look_keeps_the_title_strip_list_and_items_where_they_were() {
    for size in SIZES {
        for kind in [NookKind::Group, NookKind::Folder] {
            let plain = Nook {
                kind,
                ..nook_of(size, 12)
            };
            let base = NookView::new(&plain, items(12), true, 320.0, 240.0);
            for look in Look::ALL {
                for gradient in Gradient::ALL.into_iter().map(Some).chain([None]) {
                    for transparency in [0, 45, 90] {
                        let styled = Nook {
                            look,
                            gradient,
                            transparency,
                            ..plain.clone()
                        };
                        let v = NookView::new(&styled, items(12), true, 320.0, 240.0);
                        let what =
                            format!("{size:?} {kind:?} {look:?} {gradient:?} {transparency}");
                        assert_eq!(v.title_rect(), base.title_rect(), "{what}");
                        assert_eq!(v.title_text_rect(), base.title_text_rect(), "{what}");
                        assert_eq!(v.chevron_rect(), base.chevron_rect(), "{what}");
                        assert_eq!(v.folder_glyph_rect(), base.folder_glyph_rect(), "{what}");
                        assert_eq!(v.list_rect(), base.list_rect(), "{what}");
                        assert_eq!(v.viewport(), base.viewport(), "{what}");
                        assert_eq!(v.columns(), base.columns(), "{what}");
                        for i in 0..12 {
                            assert_eq!(v.item_rect(i), base.item_rect(i), "{what} item {i}");
                            assert_eq!(v.icon_rect(i), base.icon_rect(i), "{what} item {i}");
                            assert_eq!(v.label_rect(i), base.label_rect(i), "{what} item {i}");
                        }
                        for (x, y) in [
                            (2.0, 2.0),
                            (20.0, 15.0),
                            (300.0, 15.0),
                            (60.0, 80.0),
                            (318.0, 238.0),
                        ] {
                            assert_eq!(v.hit(x, y), base.hit(x, y), "{what} at ({x}, {y})");
                        }
                    }
                }
            }
        }
    }
}
