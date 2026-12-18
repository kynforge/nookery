//! The renderer, offscreen: draws nooks into surfaces (no window) and checks their pixels.

use nookery_core::appearance::{self, Fill, NookStyle, Stroke};
use nookery_core::items::ItemInfo;
use nookery_core::model::{
    Gradient, IconSize, Look, Nook, NookKind, NookTint, Placement, Rect, SortOrder,
};
use nookery_core::placements::{MIN_HEIGHT, MIN_WIDTH};
use nookery_core::view::{Argb, NookView, Notice, ViewItem, tints};
use nookery_win::render::{IconPixels, Icons, Renderer, Surface};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

/// The flatness test measures the whole process, so the tests here run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const W: f64 = 300.0;
const H: f64 = 260.0;

fn path(i: usize) -> String {
    format!("C:\\Users\\Test\\Desktop\\Item number {i}.txt")
}

fn nook(kind: NookKind, tint: NookTint, n: usize) -> Nook {
    Nook {
        id: "n".into(),
        title: "Projects".into(),
        kind,
        folder_path: None,
        items: (0..n).map(path).collect(),
        placement: Placement {
            display_id: "DISPLAY1".into(),
            display_bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: W,
                height: H,
            },
        },
        rolled_up: false,
        tint,
        icon_size: IconSize::Medium,
        sort: SortOrder::Manual,
        collects: None,
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

fn items(n: usize, showing: &[usize]) -> Vec<ViewItem> {
    (0..n)
        .map(|i| ViewItem {
            info: ItemInfo {
                path: path(i),
                name: format!("Item number {i}"),
                is_directory: false,
                modified: SystemTime::UNIX_EPOCH,
            },
            still_on_desktop: showing.contains(&i),
        })
        .collect()
}

fn view(tint: NookTint, dark: bool, n: usize, showing: &[usize]) -> NookView {
    NookView::new(
        &nook(NookKind::Group, tint, n),
        items(n, showing),
        dark,
        W,
        H,
    )
}

fn surface(r: &Renderer, v: &NookView, dpi: u32) -> Surface {
    let scale = f64::from(dpi) / 96.0;
    r.surface(
        (v.width() * scale).ceil() as u32,
        (v.height() * scale).ceil() as u32,
        dpi,
    )
    .unwrap()
}

fn no_icons(_: &str, _: u32) -> Option<Arc<IconPixels>> {
    None
}

/// Draws `v` at `dpi` with no icons.
fn draw(r: &Renderer, v: &NookView, dpi: u32) -> Surface {
    let mut s = surface(r, v, dpi);
    paint(r, &mut s, v, &mut Icons::new(), &no_icons);
    s
}

/// Draws, and checks the result is valid premultiplied BGRA.
fn paint(
    r: &Renderer,
    s: &mut Surface,
    v: &NookView,
    icons: &mut Icons,
    source: &dyn Fn(&str, u32) -> Option<Arc<IconPixels>>,
) {
    r.draw(s, v, icons, source).unwrap();
    assert_premultiplied(s);
}

/// No colour channel is above its pixel's alpha.
fn assert_premultiplied(s: &Surface) {
    for (i, p) in s.pixels().as_chunks::<4>().0.iter().enumerate() {
        assert!(
            p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3],
            "pixel {i} BGRA {p:?} is not premultiplied"
        );
    }
}

/// The pixel (B, G, R, A) under a DIP point.
fn px(s: &Surface, x: f64, y: f64) -> [u8; 4] {
    let scale = f64::from(s.dpi()) / 96.0;
    let (x, y) = ((x * scale) as usize, (y * scale) as usize);
    let i = (y * s.width() as usize + x) * 4;
    s.pixels()[i..i + 4].try_into().unwrap()
}

/// Every pixel inside a DIP rectangle.
fn pixels_in(s: &Surface, r: Rect) -> Vec<[u8; 4]> {
    let scale = f64::from(s.dpi()) / 96.0;
    let (x0, y0) = ((r.x * scale).ceil() as usize, (r.y * scale).ceil() as usize);
    let (x1, y1) = (
        ((r.x + r.width) * scale).floor() as usize,
        ((r.y + r.height) * scale).floor() as usize,
    );
    let mut out = Vec::new();
    for y in y0..y1.min(s.height() as usize) {
        for x in x0..x1.min(s.width() as usize) {
            let i = (y * s.width() as usize + x) * 4;
            out.push(s.pixels()[i..i + 4].try_into().unwrap());
        }
    }
    out
}

/// A straight colour, premultiplied, as BGRA floats.
fn premul(c: Argb) -> [f64; 4] {
    let a = f64::from(c.a) / 255.0;
    [
        f64::from(c.b) * a,
        f64::from(c.g) * a,
        f64::from(c.r) * a,
        f64::from(c.a),
    ]
}

/// `top` over `bottom`, both premultiplied.
fn over(top: [f64; 4], bottom: [f64; 4]) -> [f64; 4] {
    let k = 1.0 - top[3] / 255.0;
    [0, 1, 2, 3].map(|i| top[i] + bottom[i] * k)
}

fn assert_near(got: [u8; 4], want: [f64; 4], tolerance: f64, what: &str) {
    let ok = (0..4).all(|i| (f64::from(got[i]) - want[i]).abs() <= tolerance);
    assert!(ok, "{what}: got BGRA {got:?}, want about {want:?}");
}

fn distance(a: [u8; 4], b: [f64; 4]) -> f64 {
    (0..4)
        .map(|i| (f64::from(a[i]) - b[i]).abs())
        .fold(0.0, f64::max)
}

const DPIS: [u32; 2] = [96, 144];
const THEMES: [(NookTint, bool); 4] = [
    (NookTint::None, true),
    (NookTint::None, false),
    (NookTint::Blue, true),
    (NookTint::Rose, false),
];

#[test]
fn the_body_and_title_strip_have_their_tints() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let v = view(tint, dark, 2, &[]);
            let s = draw(&r, &v, dpi);
            let body = premul(tints::body(tint, dark));
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            // Below the one row of items.
            assert_near(
                px(&s, W / 2.0, H - 20.0),
                body,
                2.0,
                &format!("body, {case}"),
            );
            // The title strip is drawn over the body, as WPF's title border sits on the frame.
            let title = over(premul(tints::title(tint, dark)), body);
            let x = v.chevron_rect().x - 2.0;
            assert_near(px(&s, x, 6.0), title, 2.0, &format!("title, {case}"));
            // Outside the frame's rounded corner, nothing.
            assert_eq!(px(&s, 0.0, 0.0), [0, 0, 0, 0], "corner, {case}");
        }
    }
}

#[test]
fn labels_title_and_chevron_are_drawn() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let v = view(tint, dark, 2, &[]);
            let s = draw(&r, &v, dpi);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let body = premul(tints::body(tint, dark));
            let title = over(premul(tints::title(tint, dark)), body);
            for i in 0..2 {
                let text = pixels_in(&s, v.label_rect(i))
                    .into_iter()
                    .filter(|p| f64::from(p[3]) > body[3] + 30.0)
                    .count();
                assert!(text > 20, "label {i} has text pixels ({text}), {case}");
            }
            let ink = |r: Rect| {
                pixels_in(&s, r)
                    .into_iter()
                    .filter(|p| distance(*p, title) > 30.0)
                    .count()
            };
            assert!(ink(v.chevron_rect()) > 4, "chevron drawn, {case}");
            assert!(ink(v.title_text_rect()) > 20, "title drawn, {case}");
        }
    }
}

#[test]
fn a_folder_nook_has_its_glyph_and_a_group_nook_none() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let mut n = nook(NookKind::Folder, NookTint::None, 2);
        n.title = String::new();
        let v = NookView::new(&n, items(2, &[]), true, W, H);
        let s = draw(&r, &v, dpi);
        let title = over(
            premul(tints::title(NookTint::None, true)),
            premul(tints::body(NookTint::None, true)),
        );
        let glyph = v.folder_glyph_rect().unwrap();
        let ink = pixels_in(&s, glyph)
            .into_iter()
            .filter(|p| distance(*p, title) > 30.0)
            .count();
        assert!(ink > 10, "folder glyph drawn at {dpi} DPI ({ink})");
    }
}

#[test]
fn a_selected_item_has_its_highlight() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let mut v = view(tint, dark, 2, &[]);
            v.click(Some(1), false, false);
            let s = draw(&r, &v, dpi);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let body = premul(tints::body(tint, dark));
            // The 1 DIP border on the left side, halfway down.
            let at = |i: usize| {
                let it = v.item_rect(i);
                px(&s, it.x + 0.5, it.y + it.height / 2.0)
            };
            assert_near(at(0), body, 2.0, &format!("unselected item, {case}"));
            assert!(
                distance(at(1), body) >= 5.0,
                "selected item's border: {:?} vs body {body:?}, {case}",
                at(1)
            );
        }
    }
}

#[test]
fn a_still_showing_item_has_the_amber_badge_and_the_banner_shows() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let mut v = view(tint, dark, 2, &[1]);
            r.measure_banner(&mut v).unwrap();
            let s = draw(&r, &v, dpi);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let b = v.badge_rect(1);
            let point = px(&s, b.x + 3.0, b.y + b.height / 2.0);
            assert_near(point, premul(tints::BADGE), 2.0, &format!("badge, {case}"));
            let plain = v.badge_rect(0);
            let none = px(&s, plain.x + 3.0, plain.y + plain.height / 2.0);
            assert!(
                distance(none, premul(tints::BADGE)) > 50.0,
                "no badge on 0, {case}"
            );

            let banner = v.banner_rect().expect("a banner");
            let body = premul(tints::body(tint, dark));
            let wash = over(premul(tints::BANNER), body);
            assert_near(
                px(&s, banner.x + 4.0, banner.y + 3.0),
                wash,
                2.0,
                &format!("banner, {case}"),
            );
            let text = pixels_in(&s, v.banner_text_rect().unwrap())
                .into_iter()
                .filter(|p| distance(*p, wash) > 60.0)
                .count();
            assert!(text > 50, "banner note drawn ({text}), {case}");
            let button = v.banner_button_rect().unwrap();
            let label = pixels_in(&s, button)
                .into_iter()
                .filter(|p| distance(*p, wash) > 60.0)
                .count();
            assert!(label > 20, "button drawn ({label}), {case}");
        }
    }
}

#[test]
fn measuring_the_banner_wraps_its_note() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut v = view(NookTint::None, true, 2, &[0, 1]);
    r.measure_banner(&mut v).unwrap();
    let measured = v.banner_rect().unwrap().height;
    // Two or more lines of 11.5 px text at this width, inside the 6 DIP padding.
    assert!(
        measured > 2.0 * 6.0 + 2.0 * 14.0,
        "banner height {measured}"
    );
    assert!(
        measured < 2.0 * 6.0 + 6.0 * 16.0,
        "banner height {measured}"
    );
}

/// A solid square icon of `px` pixels, premultiplied BGRA.
fn solid(px: u32, bgra: [u8; 4]) -> Arc<IconPixels> {
    Arc::new(IconPixels {
        width: px,
        height: px,
        pixels: bgra.repeat((px * px) as usize),
    })
}

#[test]
fn icons_come_from_the_source_at_the_monitor_s_pixels_and_missing_ones_draw_nothing() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let v = view(NookTint::None, true, 2, &[]);
        let mut s = surface(&r, &v, dpi);
        let mut icons = Icons::new();
        let asked = std::cell::RefCell::new(Vec::new());
        let red = [0, 0, 255, 255];
        let source = |p: &str, px: u32| {
            asked.borrow_mut().push((p.to_owned(), px));
            (p == path(0)).then(|| solid(px, red))
        };
        paint(&r, &mut s, &v, &mut icons, &source);
        let want_px = 48 * dpi / 96;
        assert_eq!(
            *asked.borrow(),
            vec![(path(0), want_px), (path(1), want_px)],
            "{dpi} DPI"
        );
        let centre = |i: usize| {
            let r = v.icon_rect(i);
            px(&s, r.x + r.width / 2.0, r.y + r.height / 2.0)
        };
        assert_eq!(centre(0), red, "icon 0 at {dpi} DPI");
        assert_near(
            centre(1),
            premul(tints::body(NookTint::None, true)),
            2.0,
            &format!("missing icon 1 draws nothing at {dpi} DPI"),
        );
        // The whole icon covers its rectangle, 1:1.
        let covered = pixels_in(&s, v.icon_rect(0));
        assert!(
            covered.iter().all(|p| *p == red),
            "icon fills its square at {dpi} DPI"
        );
        assert_eq!(icons.len(), 1);

        // The bitmap is kept: the next draw doesn't ask for icon 0 again.
        asked.borrow_mut().clear();
        paint(&r, &mut s, &v, &mut icons, &source);
        assert_eq!(*asked.borrow(), vec![(path(1), want_px)]);

        // A new surface starts again.
        let mut s2 = surface(&r, &v, dpi);
        asked.borrow_mut().clear();
        paint(&r, &mut s2, &v, &mut icons, &source);
        assert_eq!(asked.borrow().len(), 2);

        // Malformed pixels are treated as missing.
        let short = |_: &str, _: u32| {
            Some(Arc::new(IconPixels {
                width: 48,
                height: 48,
                pixels: vec![255; 10],
            }))
        };
        let mut s3 = surface(&r, &v, dpi);
        paint(&r, &mut s3, &v, &mut Icons::new(), &short);
    }
}

#[test]
fn empty_nooks_show_their_text_and_rolled_up_nooks_only_the_title() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let v = view(NookTint::None, true, 0, &[]);
        let s = draw(&r, &v, dpi);
        let body = premul(tints::body(NookTint::None, true));
        let text = pixels_in(&s, v.list_rect())
            .into_iter()
            .filter(|p| distance(*p, body) > 30.0)
            .count();
        assert!(text > 30, "empty text drawn ({text}) at {dpi} DPI");

        let mut n = nook(NookKind::Group, NookTint::None, 2);
        n.rolled_up = true;
        let mut v = NookView::new(&n, items(2, &[]), true, W, H);
        let mut s = surface(&r, &v, dpi); // the full height, as during the roll
        v.set_size(W, 34.0);
        paint(&r, &mut s, &v, &mut Icons::new(), &no_icons);
        assert_ne!(px(&s, W / 2.0, 20.0)[3], 0, "title shows at {dpi} DPI");
        assert_eq!(
            px(&s, W / 2.0, 40.0),
            [0, 0, 0, 0],
            "nothing below at {dpi} DPI"
        );
    }
}

#[test]
fn a_list_taller_than_the_nook_shows_a_scrollbar() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let v = view(NookTint::None, true, 40, &[]);
    assert!(v.max_scroll() > 0.0);
    let s = draw(&r, &v, 96);
    let list = v.list_rect();
    let x = list.x + list.width - 5.0;
    let thumb = px(&s, x, list.y + 10.0);
    let body = premul(tints::body(NookTint::None, true));
    assert!(distance(thumb, body) > 20.0, "thumb at the top: {thumb:?}");
    let short = view(NookTint::None, true, 2, &[]);
    let s = draw(&r, &short, 96);
    assert_near(
        px(&s, x, list.y + 10.0),
        body,
        2.0,
        "no thumb without overflow",
    );
}

#[test]
fn tiny_and_empty_surfaces_draw_without_error() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let v = view(NookTint::None, true, 2, &[1]);
    for (w, h) in [(0, 0), (1, 1), (0, 10), (10, 0), (1, 300)] {
        let mut s = r.surface(w, h, 144).unwrap();
        paint(&r, &mut s, &v, &mut Icons::new(), &no_icons);
        assert_eq!(s.pixels().len(), (w * h * 4) as usize);
        assert!(!s.hdc().is_null());
    }
    // A zero-size view on a normal surface.
    let mut zero = view(NookTint::None, true, 2, &[]);
    zero.set_size(0.0, 0.0);
    let mut s = r.surface(100, 100, 96).unwrap();
    paint(&r, &mut s, &zero, &mut Icons::new(), &no_icons);
    assert!(s.pixels().iter().all(|b| *b == 0));
}

#[test]
fn a_hovered_item_has_the_hover_fill() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let mut v = view(tint, dark, 2, &[]);
            v.set_hover(Some(0));
            let s = draw(&r, &v, dpi);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let body = premul(tints::body(tint, dark));
            let hover = if dark { 0x0FFF_FFFF } else { 0x0900_0000u32 };
            let hover = Argb {
                a: (hover >> 24) as u8,
                r: (hover >> 16) as u8,
                g: (hover >> 8) as u8,
                b: hover as u8,
            };
            let at = |i: usize| {
                let it = v.item_rect(i);
                px(&s, it.x + 4.0, it.y + it.height / 2.0)
            };
            assert_near(
                at(0),
                over(premul(hover), body),
                1.5,
                &format!("hovered, {case}"),
            );
            assert!(distance(at(0), body) >= 3.0, "hover shows, {case}");
            assert_near(at(1), body, 2.0, &format!("not hovered, {case}"));
        }
    }
}

#[test]
fn the_focus_ring_shows_only_while_asked_to() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let mut v = view(tint, dark, 2, &[]);
            // Ctrl+click twice: item 0 has the focus and isn't selected.
            v.click(Some(0), true, false);
            v.click(Some(0), true, false);
            assert_eq!((v.focused(), v.is_selected(0)), (Some(0), false));
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let body = premul(tints::body(tint, dark));
            let it = v.item_rect(0);
            let (x, y) = (it.x + 1.0, it.y + it.height / 2.0);

            let off = draw(&r, &v, dpi);
            assert_near(px(&off, x, y), body, 2.0, &format!("no ring, {case}"));

            let mut on = surface(&r, &v, dpi);
            on.set_focus_visible(true);
            paint(&r, &mut on, &v, &mut Icons::new(), &no_icons);
            assert!(distance(px(&on, x, y), body) > 50.0, "ring, {case}");
        }
    }
}

#[test]
fn the_chevron_points_down_when_rolled_up_and_up_when_open() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let open = view(NookTint::None, true, 2, &[]);
        let mut n = nook(NookKind::Group, NookTint::None, 2);
        n.rolled_up = true;
        let rolled = NookView::new(&n, items(2, &[]), true, W, H);
        let title = over(
            premul(tints::title(NookTint::None, true)),
            premul(tints::body(NookTint::None, true)),
        );
        let a = pixels_in(&draw(&r, &open, dpi), open.chevron_rect());
        let b = pixels_in(&draw(&r, &rolled, dpi), rolled.chevron_rect());
        for (name, p) in [("open", &a), ("rolled up", &b)] {
            let ink = p.iter().filter(|p| distance(**p, title) > 30.0).count();
            assert!(ink > 4, "chevron drawn {name} at {dpi} DPI ({ink})");
        }
        assert_ne!(a, b, "the two chevrons differ at {dpi} DPI");
    }
}

#[test]
fn a_long_label_stops_after_two_lines() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let n = nook(NookKind::Group, NookTint::None, 1);
        let mut it = items(1, &[]);
        it[0].info.name = "A very long file name that goes on and on and on.txt".into();
        let v = NookView::new(&n, it, true, W, H);
        let s = draw(&r, &v, dpi);
        let body = premul(tints::body(NookTint::None, true));
        let label = v.label_rect(0);
        let text = pixels_in(&s, label)
            .into_iter()
            .filter(|p| distance(*p, body) > 30.0)
            .count();
        assert!(text > 40, "two lines of text at {dpi} DPI");
        let below = Rect {
            x: label.x,
            y: label.y + label.height + 0.7,
            width: label.width,
            height: 20.0,
        };
        let stray = pixels_in(&s, below)
            .into_iter()
            .filter(|p| distance(*p, body) > 2.0)
            .count();
        assert_eq!(stray, 0, "nothing past two lines at {dpi} DPI");
    }
}

#[test]
fn a_view_with_no_real_size_draws_safely() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for (w, h) in [
        (f64::NAN, f64::NAN),
        (f64::NAN, 100.0),
        (100.0, f64::INFINITY),
        (-5.0, 10.0),
    ] {
        let mut v = view(NookTint::None, true, 2, &[1]);
        v.set_size(w, h);
        let mut s = r.surface(200, 200, 96).unwrap();
        paint(&r, &mut s, &v, &mut Icons::new(), &no_icons);
        if w.is_nan() || h.is_nan() || w <= 0.0 {
            assert!(s.pixels().iter().all(|b| *b == 0), "{w} x {h}");
        }
    }
}

#[test]
fn one_icons_cache_follows_a_dpi_change() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let v = view(NookTint::None, true, 1, &[]);
    let red = [0, 0, 255, 255];
    let asked = std::cell::RefCell::new(Vec::new());
    let source = |_: &str, px: u32| {
        asked.borrow_mut().push(px);
        Some(solid(px, red))
    };
    let mut icons = Icons::new();
    let mut s = surface(&r, &v, 96);
    paint(&r, &mut s, &v, &mut icons, &source);
    s = surface(&r, &v, 144);
    paint(&r, &mut s, &v, &mut icons, &source);
    assert_eq!(*asked.borrow(), vec![48, 72]);
    assert_eq!(icons.len(), 1);
    let ir = v.icon_rect(0);
    assert!(
        pixels_in(&s, ir).iter().all(|p| *p == red),
        "72 px icon fills its square"
    );
}

fn gdi_objects() -> u32 {
    use windows_sys::Win32::System::Threading::{
        GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
    };
    unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
}

fn private_bytes() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            c.cb,
        )
    };
    assert_ne!(ok, 0);
    c.PrivateUsage
}

#[test]
fn drawing_a_thousand_times_leaks_nothing() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut v = view(NookTint::Blue, true, 12, &[3]);
    r.measure_banner(&mut v).unwrap();
    let source = |p: &str, px: u32| (p != path(5)).then(|| solid(px, [0, 128, 0, 255]));
    let mut icons = Icons::new();
    let mut s = surface(&r, &v, 144);
    let mut round = |k: usize, s: &mut Surface, icons: &mut Icons| {
        v.set_hover(Some(k % 12));
        v.click(Some(k % 12), k.is_multiple_of(3), false);
        v.scroll_by(if k.is_multiple_of(2) { 40.0 } else { -40.0 });
        if k.is_multiple_of(50) {
            icons.forget(&path(k % 12));
        }
        r.draw(s, &v, icons, &source).unwrap();
        // Checking every pixel of 2,000 frames is slow in a debug build; every 100th will do.
        if k.is_multiple_of(100) {
            assert_premultiplied(s);
        }
    };
    // Warm up over one whole cycle; the heap settles to a level that wobbles by about a
    // megabyte, so "flat" is measured from the warm-up's peak.
    let mut private = 0;
    for k in 0..1000 {
        round(k, &mut s, &mut icons);
        if k % 50 == 49 {
            private = private.max(private_bytes());
        }
    }
    let gdi = gdi_objects();
    for k in 0..1000 {
        round(k, &mut s, &mut icons);
    }
    let (gdi_after, private_after) = (gdi_objects(), private_bytes());
    assert_eq!(gdi_after, gdi, "GDI objects");
    assert!(
        private_after <= private + 1024 * 1024,
        "private bytes grew from {private} to {private_after}"
    );
    assert!(icons.len() <= 12);
}

#[test]
fn making_surfaces_again_and_again_leaks_nothing() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let v = view(NookTint::None, false, 6, &[]);
    let source = |_: &str, px: u32| Some(solid(px, [0, 128, 0, 255]));
    let mut icons = Icons::new();
    let mut cycle = |k: usize| {
        let mut s = surface(&r, &v, if k.is_multiple_of(2) { 144 } else { 96 });
        paint(&r, &mut s, &v, &mut icons, &source);
    };
    let mut private = 0;
    for k in 0..100 {
        cycle(k);
        if k % 10 == 9 {
            private = private.max(private_bytes());
        }
    }
    let gdi = gdi_objects();
    for k in 0..300 {
        cycle(k);
    }
    let (gdi_after, private_after) = (gdi_objects(), private_bytes());
    assert_eq!(gdi_after, gdi, "GDI objects");
    assert!(
        private_after <= private + 1024 * 1024,
        "private bytes grew from {private} to {private_after}"
    );
}

// ---- pictures ----------------------------------------------------------------------------------

// ---- notices -----------------------------------------------------------------------------------

fn delete_notice() -> Notice {
    Notice {
        title: "Delete \u{201C}Projects\u{201D}?".into(),
        body: "Its 2 items go back on your desktop.".into(),
        buttons: vec!["Delete nook".into(), "Cancel".into()],
        // As "Delete nook…": Enter cancels, the delete button is the accented one.
        default: 1,
        cancel: Some(1),
        accent: Some(0),
    }
}

#[test]
fn a_notice_draws_its_panel_text_and_buttons_with_the_primary_accented() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let mut v = view(tint, dark, 2, &[]);
            v.set_notice(Some(delete_notice()));
            let s = draw(&r, &v, dpi);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            let body = premul(tints::body(tint, dark));
            let panel_colour = over(premul(tints::notice(tint, dark)), body);
            assert_eq!(panel_colour[3], 255.0, "opaque");
            let panel = v.notice_rect().unwrap();
            let ok = v.notice_button_rect(0).unwrap();
            let cancel = v.notice_button_rect(1).unwrap();
            // In the panel's padding, left of the text and above the buttons.
            assert_near(
                px(&s, panel.x + 4.0, ok.y - 4.0),
                panel_colour,
                2.0,
                &format!("panel, {case}"),
            );
            let ink = |r: Rect, from: [f64; 4]| {
                pixels_in(&s, r)
                    .into_iter()
                    .filter(|p| distance(*p, from) > 60.0)
                    .count()
            };
            let title = ink(v.notice_title_rect().unwrap(), panel_colour);
            assert!(title > 20, "title drawn ({title}), {case}");
            let text = ink(v.notice_body_rect().unwrap(), panel_colour);
            assert!(text > 20, "body drawn ({text}), {case}");
            // The primary button is accented, though it isn't the default; the other one is a
            // plain button.
            let accent = over(premul(tints::accent(dark)), panel_colour);
            assert_near(
                px(&s, ok.x + 3.0, ok.y + ok.height / 2.0),
                accent,
                3.0,
                &format!("primary button, {case}"),
            );
            let plain = px(&s, cancel.x + 3.0, cancel.y + cancel.height / 2.0);
            assert!(
                distance(plain, accent) > 50.0,
                "cancel is not accented ({plain:?}), {case}"
            );
            for (i, b) in [ok, cancel].into_iter().enumerate() {
                let fill = px(&s, b.x + 3.0, b.y + b.height / 2.0).map(f64::from);
                let label = ink(b, fill);
                assert!(label > 20, "button {i} label drawn ({label}), {case}");
            }
        }
    }
}

#[test]
fn a_notice_covers_the_items_behind_it() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut v = view(NookTint::None, true, 6, &[]);
    let icon = |_: &str, px: u32| Some(solid(px, [0, 0, 0xFF, 0xFF]));
    v.set_notice(Some(delete_notice()));
    let mut s = surface(&r, &v, 96);
    paint(&r, &mut s, &v, &mut Icons::new(), &icon);
    // The panel is opaque: where the items are (clear of the notice's text), nothing of
    // them shows.
    let panel = premul(tints::notice(NookTint::None, true));
    assert_eq!(panel[3], 255.0);
    for i in [4, 5] {
        for p in pixels_in(&s, v.icon_rect(i)) {
            assert_near(p, panel, 1.0, &format!("item {i} hidden"));
        }
    }
}

#[test]
fn a_long_notice_body_is_trimmed_above_the_buttons() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let mut v = view(NookTint::Blue, false, 2, &[]);
        v.set_notice(Some(Notice {
            body: "Windows needs your OK to put shortcuts that are shared with everyone on \
                   this PC back on the desktop, so they're staying in their nook for now. "
                .repeat(8),
            ..delete_notice()
        }));
        let s = draw(&r, &v, dpi);
        let panel = premul(tints::notice(NookTint::Blue, false));
        let body = v.notice_body_rect().unwrap();
        let ok = v.notice_button_rect(0).unwrap();
        // The body fills its room down to its last line...
        let lower = Rect {
            y: body.bottom() - 18.0,
            height: 18.0,
            ..body
        };
        let ink = pixels_in(&s, lower)
            .into_iter()
            .filter(|p| distance(*p, panel) > 60.0)
            .count();
        assert!(
            ink > 20,
            "the body reaches its last line ({ink}), {dpi} DPI"
        );
        // ...and nothing of it spills between it and the buttons, nor beside the buttons.
        let gap = Rect {
            y: body.bottom() + 1.0,
            height: ok.y - body.bottom() - 2.0,
            ..body
        };
        let beside = Rect {
            y: ok.y,
            height: ok.height,
            width: ok.x - body.x - 2.0,
            ..body
        };
        for (what, r) in [("below the body", gap), ("beside the buttons", beside)] {
            for p in pixels_in(&s, r) {
                assert_near(p, panel, 1.0, &format!("{what}, {dpi} DPI"));
            }
        }
    }
}

#[test]
fn a_notice_on_the_smallest_nook_draws_without_error() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let mut v = NookView::new(
            &nook(NookKind::Group, NookTint::Rose, 3),
            items(3, &[0]),
            true,
            MIN_WIDTH,
            MIN_HEIGHT,
        );
        v.set_notice(Some(Notice {
            title: "Delete \u{201C}A nook with a title far too long to fit\u{201D}?".into(),
            body: "The folder itself and everything in it stay exactly where they are. ".repeat(4),
            ..delete_notice()
        }));
        r.measure_banner(&mut v).unwrap();
        let s = draw(&r, &v, dpi);
        let ok = v.notice_button_rect(0).unwrap();
        assert!(ok.x >= v.notice_rect().unwrap().x);
        assert_ne!(px(&s, ok.x + 3.0, ok.y + ok.height / 2.0), [0, 0, 0, 0]);
    }
}

/// With `NOOKERY_RENDER_PNG_DIR` set, writes a dark and a light nook as PNGs there, to look at.
#[test]
fn pictures_of_a_dark_and_a_light_nook() {
    let Some(dir) = std::env::var_os("NOOKERY_RENDER_PNG_DIR") else {
        return;
    };
    let _g = serial();
    let r = Renderer::new().unwrap();
    let colours: [[u8; 4]; 4] = [
        [0xF6, 0x82, 0x3B, 255],
        [0x81, 0xB9, 0x10, 255],
        [0x0B, 0x9E, 0xF5, 255],
        [0xF6, 0x5C, 0x8B, 255],
    ];
    let source = |p: &str, px: u32| {
        let i = p.bytes().fold(0usize, |a, b| a + usize::from(b)) % colours.len();
        (!p.ends_with("7.txt")).then(|| rounded_icon(px, colours[i]))
    };
    for (name, dark, tint) in [
        ("dark", true, NookTint::None),
        ("light", false, NookTint::None),
    ] {
        let n = nook(NookKind::Folder, tint, 8);
        let mut v = NookView::new(&n, items(8, &[2]), dark, 380.0, 330.0);
        v.set_size(380.0, 330.0);
        v.click(Some(1), false, false);
        v.set_hover(Some(4));
        r.measure_banner(&mut v).unwrap();
        let mut s = surface(&r, &v, 144);
        paint(&r, &mut s, &v, &mut Icons::new(), &source);
        let file = std::path::Path::new(&dir).join(format!("nook-{name}.png"));
        std::fs::write(&file, png(&s)).unwrap();

        v.set_notice(Some(Notice {
            title: "Delete \u{201C}Projects\u{201D}?".into(),
            body: "Its 8 items go back on your desktop.".into(),
            ..delete_notice()
        }));
        let mut s = surface(&r, &v, 144);
        paint(&r, &mut s, &v, &mut Icons::new(), &source);
        let file = std::path::Path::new(&dir).join(format!("nook-{name}-notice.png"));
        std::fs::write(&file, png(&s)).unwrap();
    }
}

fn rounded_icon(px: u32, bgra: [u8; 4]) -> Arc<IconPixels> {
    let mut pixels = Vec::with_capacity((px * px * 4) as usize);
    let (c, rad) = (px as f64 / 2.0, px as f64 * 0.42);
    for y in 0..px {
        for x in 0..px {
            let d = ((x as f64 + 0.5 - c).powi(2) + (y as f64 + 0.5 - c).powi(2)).sqrt();
            let a = (rad - d + 0.5).clamp(0.0, 1.0);
            pixels.extend(bgra.map(|ch| (f64::from(ch) * a).round() as u8));
        }
    }
    Arc::new(IconPixels {
        width: px,
        height: px,
        pixels,
    })
}

/// A straight-alpha RGBA PNG of the surface, uncompressed (stored deflate blocks).
fn png(s: &Surface) -> Vec<u8> {
    let (w, h) = (s.width() as usize, s.height() as usize);
    let mut rgba = Vec::with_capacity(h * w * 4);
    for p in s.pixels().chunks(4) {
        let a = p[3];
        let un = |c: u8| {
            if a == 0 {
                0
            } else {
                ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8
            }
        };
        rgba.extend([un(p[2]), un(p[1]), un(p[0]), a]);
    }
    png_rgba(w, h, &rgba)
}

/// A PNG of straight RGBA rows, `w * 4` bytes each.
fn png_rgba(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(h * (w * 4 + 1));
    for row in rgba.chunks(w * 4) {
        raw.push(0);
        raw.extend(row);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(u8::from(i + 1 == chunks.len()));
        let len = c.len() as u16;
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend(*c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend(((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend((w as u32).to_be_bytes());
    ihdr.extend((h as u32).to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    for (kind, data) in [(&b"IHDR"[..], ihdr), (b"IDAT", z), (b"IEND", Vec::new())] {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(&data);
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

// ---- looks -------------------------------------------------------------------------------------

/// FNV-1a over a surface's pixels.
fn fingerprint(s: &Surface) -> u64 {
    s.pixels().iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    })
}

fn icon_colours(p: &str, px: u32) -> Option<Arc<IconPixels>> {
    let colours: [[u8; 4]; 4] = [
        [0xF6, 0x82, 0x3B, 255],
        [0x81, 0xB9, 0x10, 255],
        [0x0B, 0x9E, 0xF5, 255],
        [0xF6, 0x5C, 0x8B, 255],
    ];
    let i = p.bytes().fold(0usize, |a, b| a + usize::from(b)) % colours.len();
    (!p.ends_with("7.txt")).then(|| rounded_icon(px, colours[i]))
}

/// The busy nook the Fluent reference fingerprints were taken from: a folder nook with icons,
/// a selection, a hover, a badge and the banner; then the same with a notice.
fn reference_scenes(r: &Renderer, n: &Nook, dark: bool, dpi: u32) -> [Surface; 2] {
    let mut v = NookView::new(n, items(8, &[2]), dark, 380.0, 330.0);
    v.set_size(380.0, 330.0);
    v.click(Some(1), false, false);
    v.set_hover(Some(4));
    r.measure_banner(&mut v).unwrap();
    let mut first = surface(r, &v, dpi);
    paint(r, &mut first, &v, &mut Icons::new(), &icon_colours);
    v.set_notice(Some(delete_notice()));
    let mut second = surface(r, &v, dpi);
    paint(r, &mut second, &v, &mut Icons::new(), &icon_colours);
    [first, second]
}

/// Fingerprints of the Fluent nook as drawn before looks existed (taken from `bca22c5` on the
/// development PC: they depend on its fonts, so the test is ignored elsewhere). By (tint,
/// dark, DPI), then the plain scene and the notice.
const FLUENT_REFERENCE: &[(NookTint, bool, u32, [u64; 2])] = &[
    (
        NookTint::None,
        true,
        96,
        [0x0FD4315742E51E3F, 0xB2B47F34ECEAA813],
    ),
    (
        NookTint::None,
        false,
        96,
        [0x59F849EFA3C5415F, 0xC68CE622FF32DE4E],
    ),
    (
        NookTint::Blue,
        true,
        96,
        [0xE39E5C113F41BD0A, 0x9FB41658D6CF2FFB],
    ),
    (
        NookTint::Rose,
        false,
        96,
        [0x3CF0A767F54979E2, 0x05D46C2BEC3D3879],
    ),
    (
        NookTint::None,
        true,
        144,
        [0x3B1A15B5BCFAF867, 0xA015D744569A5D44],
    ),
    (
        NookTint::None,
        false,
        144,
        [0x06F11D25767B5A88, 0xEC648A0D69D0D7D2],
    ),
    (
        NookTint::Blue,
        true,
        144,
        [0xD25D8F4488240AAD, 0xEA8BC0F7599B3F84],
    ),
    (
        NookTint::Rose,
        false,
        144,
        [0x3325595CA5A86AA0, 0xBBA814F5A32E164D],
    ),
];

#[test]
#[ignore = "the development PC's fonts only: run with --ignored there"]
fn fluent_at_defaults_draws_exactly_as_before_words_and_all() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut got = Vec::new();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let n = nook(NookKind::Folder, tint, 8);
            let [a, b] = reference_scenes(&r, &n, dark, dpi);
            got.push((tint, dark, dpi, [fingerprint(&a), fingerprint(&b)]));
        }
    }
    let table: String = got
        .iter()
        .map(|(t, d, p, [a, b])| {
            format!("    (NookTint::{t:?}, {d}, {p}, [0x{a:016X}, 0x{b:016X}]),\n")
        })
        .collect();
    assert_eq!(got, FLUENT_REFERENCE, "fingerprints now:\n{table}");
}

fn styled(
    look: Look,
    tint: NookTint,
    gradient: Option<Gradient>,
    transparency: u8,
    n: usize,
) -> Nook {
    Nook {
        look,
        gradient,
        transparency,
        ..nook(NookKind::Group, tint, n)
    }
}

fn style_of(v: &NookView) -> NookStyle {
    appearance::style(v.nook(), v.dark())
}

/// The colours of every look, solid and gradient: (tint, gradient).
const COLOURS: [(NookTint, Option<Gradient>); 3] = [
    (NookTint::None, None),
    (NookTint::Blue, None),
    (NookTint::None, Some(Gradient::Aurora)),
];

#[test]
fn every_look_colour_theme_dpi_and_transparency_draws() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for look in Look::ALL {
        for (tint, gradient) in COLOURS {
            for dark in [true, false] {
                for dpi in DPIS {
                    for transparency in [0, 50] {
                        let case = format!(
                            "{look:?}, {tint:?}, {gradient:?}, dark {dark}, {dpi} DPI, {transparency}%"
                        );
                        let n = styled(look, tint, gradient, transparency, 3);
                        // With the banner, a selection and a hover.
                        let mut v = NookView::new(&n, items(3, &[1]), dark, W, H);
                        v.click(Some(0), false, false);
                        v.set_hover(Some(2));
                        r.measure_banner(&mut v).unwrap();
                        let s = draw(&r, &v, dpi);
                        assert_ne!(px(&s, W / 2.0, H / 2.0)[3], 0, "body, {case}");
                        assert_ne!(px(&s, W / 2.0, 17.0)[3], 0, "title, {case}");

                        // The smallest nook.
                        let mut v = NookView::new(&n, items(3, &[]), dark, MIN_WIDTH, MIN_HEIGHT);
                        r.measure_banner(&mut v).unwrap();
                        draw(&r, &v, dpi);

                        // Rolled up, on the full-height surface as during the roll.
                        let rolled = Nook {
                            rolled_up: true,
                            ..n.clone()
                        };
                        let mut v = NookView::new(&rolled, items(3, &[]), dark, W, H);
                        let mut s = surface(&r, &v, dpi);
                        v.set_size(W, 34.0);
                        paint(&r, &mut s, &v, &mut Icons::new(), &no_icons);
                        assert_eq!(px(&s, W / 2.0, 40.0), [0, 0, 0, 0], "rolled, {case}");

                        // A notice.
                        let mut v = NookView::new(&n, items(3, &[]), dark, W, H);
                        v.set_notice(Some(delete_notice()));
                        draw(&r, &v, dpi);
                    }
                }
            }
        }
    }
}

/// A straight colour between `from` and `to` at `t`, premultiplied.
fn blend(from: Argb, to: Argb, t: f64) -> [f64; 4] {
    let mix = |a: u8, b: u8| f64::from(a) + (f64::from(b) - f64::from(a)) * t;
    let a = mix(from.a, to.a) / 255.0;
    [
        mix(from.b, to.b) * a,
        mix(from.g, to.g) * a,
        mix(from.r, to.r) * a,
        a * 255.0,
    ]
}

/// Where a pixel's centre falls along a gradient from `start` to `end` (DIPs), 0 to 1.
fn along(s: &Surface, x: f64, y: f64, start: (f64, f64), end: (f64, f64)) -> f64 {
    let scale = f64::from(s.dpi()) / 96.0;
    let cx = (((x * scale) as usize) as f64 + 0.5) / scale;
    let cy = (((y * scale) as usize) as f64 + 0.5) / scale;
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    (((cx - start.0) * dx + (cy - start.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0)
}

#[test]
fn a_gradient_body_blends_from_the_top_left_to_the_bottom_right() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        let n = styled(Look::Fluent, NookTint::None, Some(Gradient::Aurora), 0, 0);
        let v = NookView::new(&n, items(0, &[]), true, W, H);
        let s = draw(&r, &v, dpi);
        let Fill::Linear { from, to } = style_of(&v).body else {
            panic!("Aurora's body is a gradient");
        };
        let (start, end) = ((1.0, 1.0), (W - 1.0, H - 1.0));
        let list = v.list_rect();
        let (tl, br) = ((8.0, list.y + 6.0), (W - 12.0, H - 12.0));
        let a = px(&s, tl.0, tl.1);
        let b = px(&s, br.0, br.1);
        let case = format!("{dpi} DPI");
        let want_a = blend(from, to, along(&s, tl.0, tl.1, start, end));
        let want_b = blend(from, to, along(&s, br.0, br.1, start, end));
        assert_near(a, want_a, 3.0, &format!("top-left, {case}"));
        assert_near(b, want_b, 3.0, &format!("bottom-right, {case}"));
        // Teal at the top-left, violet at the bottom-right.
        assert!(a[1] > a[2] && b[2] > b[1], "hues {a:?} {b:?}, {case}");
    }
}

#[test]
fn transparency_fades_the_body_but_not_the_icons() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let icon = |_: &str, px: u32| Some(solid(px, [0x20, 0x40, 0xC0, 0xFF]));
    for look in Look::ALL {
        for (tint, gradient) in COLOURS {
            for dpi in DPIS {
                let at = |t: u8| {
                    let n = styled(look, tint, gradient, t, 2);
                    let v = NookView::new(&n, items(2, &[]), true, W, H);
                    let mut s = surface(&r, &v, dpi);
                    paint(&r, &mut s, &v, &mut Icons::new(), &icon);
                    let i = v.icon_rect(0);
                    let icon = px(&s, i.x + i.width / 2.0, i.y + i.height / 2.0);
                    (px(&s, W / 2.0, H - 20.0), icon)
                };
                let case = format!("{look:?}, {tint:?}, {gradient:?}, {dpi} DPI");
                let (body0, icon0) = at(0);
                let (body50, icon50) = at(50);
                let half = f64::from(body0[3]) / 2.0;
                assert!(
                    (f64::from(body50[3]) - half).abs() <= 2.0,
                    "body alpha {} at 0%, {} at 50%: {case}",
                    body0[3],
                    body50[3]
                );
                assert_eq!(icon0, icon50, "icon, {case}");
            }
        }
    }
}

/// Which of two straight colours a pixel is nearer.
fn nearer(p: [u8; 4], a: Argb, b: Argb) -> bool {
    distance(p, premul(a)) < distance(p, premul(b))
}

#[test]
fn neons_edge_runs_from_cyan_on_the_left_to_violet_on_the_right() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dark in [true, false] {
        for dpi in DPIS {
            let n = styled(Look::Neon, NookTint::None, None, 0, 0);
            let v = NookView::new(&n, items(0, &[]), dark, W, H);
            let s = draw(&r, &v, dpi);
            let Stroke::Linear { from, to } = style_of(&v).edge else {
                panic!("Neon's edge is a gradient");
            };
            let case = format!("dark {dark}, {dpi} DPI");
            let left = px(&s, 0.0, H / 2.0);
            let right = px(&s, W - 0.1, H / 2.0);
            assert!(nearer(left, from, to), "left {left:?}, {case}");
            assert!(nearer(right, to, from), "right {right:?}, {case}");
        }
    }
}

#[test]
fn minimals_edge_band_is_the_body() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for (tint, dark) in THEMES {
        for dpi in DPIS {
            let n = styled(Look::Minimal, tint, None, 0, 0);
            let v = NookView::new(&n, items(0, &[]), dark, W, H);
            let s = draw(&r, &v, dpi);
            let Fill::Solid(body) = style_of(&v).body else {
                panic!("a solid body");
            };
            let body = premul(body);
            let radius = f64::from(style_of(&v).radius) + 1.0;
            let bands = [
                r_(0.0, radius, 1.0, H - 2.0 * radius),
                r_(W - 1.0, radius, 1.0, H - 2.0 * radius),
                r_(radius, 0.0, W - 2.0 * radius, 1.0),
                r_(radius, H - 1.0, W - 2.0 * radius, 1.0),
            ];
            for band in bands {
                for p in pixels_in(&s, band) {
                    assert_near(
                        p,
                        body,
                        1.0,
                        &format!("{band:?}, {tint:?}, {dark}, {dpi} DPI"),
                    );
                }
            }
        }
    }
}

#[test]
fn a_text_halo_draws_behind_the_title_and_labels_only_when_the_style_asks() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut haloed = false;
    for dark in [true, false] {
        for dpi in DPIS {
            // Under white text a black halo adds cover without adding light; under dark text a
            // white one adds light. Text alone does neither.
            // `strip`: the area is in the title strip, which lies over the body.
            let beyond = |v: &NookView, s: &Surface, area: Rect, strip: bool| {
                let Fill::Solid(body) = style_of(v).body else {
                    panic!("a solid body");
                };
                let body = match style_of(v).title {
                    Some(Fill::Solid(t)) if strip => over(premul(t), premul(body)),
                    _ => premul(body),
                };
                pixels_in(s, area)
                    .into_iter()
                    .filter(|p| {
                        let luma = f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2]);
                        let base = body[0] + body[1] + body[2];
                        if dark {
                            f64::from(p[3]) > body[3] + 20.0 && luma <= base + 10.0
                        } else {
                            luma > base + 30.0
                        }
                    })
                    .count()
            };
            let case = format!("dark {dark}, {dpi} DPI");
            for look in Look::ALL {
                let n = styled(look, NookTint::None, None, 0, 2);
                let v = NookView::new(&n, items(2, &[]), dark, W, H);
                let halo = style_of(&v).text_halo.is_some();
                haloed |= halo;
                if look == Look::Fluent {
                    assert!(!halo, "Fluent's own colours need no halo, {case}");
                }
                if matches!(style_of(&v).body, Fill::Linear { .. })
                    || matches!(style_of(&v).title, Some(Fill::Linear { .. }))
                {
                    continue;
                }
                let s = draw(&r, &v, dpi);
                for (what, area, strip) in [
                    ("title", v.title_text_rect(), true),
                    ("label", v.label_rect(0), false),
                ] {
                    let n = beyond(&v, &s, area, strip);
                    assert_eq!(n > 10, halo, "{what} halo ({n}), {look:?}, {case}");
                }
            }
        }
    }
    assert!(haloed, "some look needs a halo");
}

fn r_(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// With `NOOKERY_RENDER_PNG_DIR` set, writes every look in a solid tint and a gradient, dark
/// and light, and one look at 0, 45 and 90% transparency, as PNGs there; and a contact sheet
/// of them all over a busy backdrop (`looks-sheet.png`), so transparency shows.
#[test]
fn pictures_of_the_looks() {
    let Some(dir) = std::env::var_os("NOOKERY_RENDER_PNG_DIR") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    let _g = serial();
    let r = Renderer::new().unwrap();
    let shot = |look: Look, tint, gradient, transparency, dark| {
        let n = Nook {
            title: format!("{} nook", appearance::look_name(look)),
            ..styled(look, tint, gradient, transparency, 8)
        };
        let mut v = NookView::new(&n, items(8, &[2]), dark, 300.0, 300.0);
        v.click(Some(1), false, false);
        v.set_hover(Some(4));
        r.measure_banner(&mut v).unwrap();
        let mut s = surface(&r, &v, 144);
        paint(&r, &mut s, &v, &mut Icons::new(), &icon_colours);
        s
    };
    let mut rows: Vec<Vec<Surface>> = Vec::new();
    for look in Look::ALL {
        let mut row = Vec::new();
        for dark in [true, false] {
            for (tint, gradient) in [
                (NookTint::Blue, None),
                (NookTint::None, Some(Gradient::Aurora)),
            ] {
                let s = shot(look, tint, gradient, 0, dark);
                let colour = gradient.map_or("blue", |_| "aurora");
                let theme = if dark { "dark" } else { "light" };
                let name = format!(
                    "look-{}-{colour}-{theme}.png",
                    appearance::look_name(look).to_lowercase()
                );
                std::fs::write(dir.join(name), png(&s)).unwrap();
                row.push(s);
            }
        }
        rows.push(row);
    }
    let mut row = Vec::new();
    for t in [0, 45, 90] {
        let s = shot(Look::Glass, NookTint::None, Some(Gradient::Aurora), t, true);
        std::fs::write(
            dir.join(format!("transparency-glass-aurora-dark-{t}.png")),
            png(&s),
        )
        .unwrap();
        row.push(s);
    }
    rows.push(row);

    // The sheet: each picture over a diagonal, striped backdrop.
    let gap = 24usize;
    let cell_w = rows
        .iter()
        .flatten()
        .map(|s| s.width() as usize)
        .max()
        .unwrap();
    let cell_h = rows
        .iter()
        .flatten()
        .map(|s| s.height() as usize)
        .max()
        .unwrap();
    let cols = rows.iter().map(Vec::len).max().unwrap();
    let (w, h) = (
        gap + cols * (cell_w + gap),
        gap + rows.len() * (cell_h + gap),
    );
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f64 / (w + h) as f64;
            let stripe = if ((x / 40) + (y / 40)) % 2 == 0 {
                1.0
            } else {
                0.8
            };
            let c = [
                (40.0 + 200.0 * t) * stripe,
                (90.0 + 60.0 * (1.0 - t)) * stripe,
                (160.0 - 100.0 * t) * stripe,
            ];
            let i = (y * w + x) * 4;
            rgba[i..i + 3].copy_from_slice(&c.map(|v| v as u8));
            rgba[i + 3] = 255;
        }
    }
    for (ri, row) in rows.iter().enumerate() {
        for (ci, s) in row.iter().enumerate() {
            let (ox, oy) = (gap + ci * (cell_w + gap), gap + ri * (cell_h + gap));
            let sw = s.width() as usize;
            for (y, line) in s.pixels().chunks(sw * 4).enumerate() {
                for (x, p) in line.chunks(4).enumerate() {
                    let i = ((oy + y) * w + ox + x) * 4;
                    let k = 1.0 - f64::from(p[3]) / 255.0;
                    for (c, from) in [(0, 2), (1, 1), (2, 0)] {
                        let under = f64::from(rgba[i + c]);
                        rgba[i + c] = (f64::from(p[from]) + under * k).round().min(255.0) as u8;
                    }
                }
            }
        }
    }
    std::fs::write(dir.join("looks-sheet.png"), png_rgba(w, h, &rgba)).unwrap();
}

/// Items with no names, so nothing in them is text.
fn blank_items(n: usize) -> Vec<ViewItem> {
    items(n, &[])
        .into_iter()
        .map(|mut i| {
            i.info.name = String::new();
            i
        })
        .collect()
}

/// A nook with no words: no title, nameless items with icons, a selection, a hover and a
/// scrollbar. The chevron (a glyph) is masked out of its fingerprint, so it depends on no font.
fn wordless_scene(r: &Renderer, tint: NookTint, dark: bool, dpi: u32) -> (Surface, Rect) {
    let n = Nook {
        title: String::new(),
        ..nook(NookKind::Group, tint, 40)
    };
    let mut v = NookView::new(&n, blank_items(40), dark, 380.0, 330.0);
    v.set_size(380.0, 330.0);
    v.click(Some(1), false, false);
    v.set_hover(Some(4));
    let mut s = surface(r, &v, dpi);
    paint(r, &mut s, &v, &mut Icons::new(), &icon_colours);
    (s, v.chevron_rect())
}

/// FNV-1a over a surface's pixels, those inside `mask` (DIPs, widened a pixel) left out.
fn masked_fingerprint(s: &Surface, mask: Rect) -> u64 {
    let scale = f64::from(s.dpi()) / 96.0;
    let (x0, y0) = (
        (mask.x * scale).floor() - 1.0,
        (mask.y * scale).floor() - 1.0,
    );
    let (x1, y1) = (
        ((mask.x + mask.width) * scale).ceil() + 1.0,
        ((mask.y + mask.height) * scale).ceil() + 1.0,
    );
    let w = s.width() as usize;
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for (i, p) in s.pixels().chunks(4).enumerate() {
        let (x, y) = ((i % w) as f64, (i / w) as f64);
        if x >= x0 && x < x1 && y >= y0 && y < y1 {
            continue;
        }
        for &b in p {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3);
        }
    }
    h
}

/// [`wordless_scene`]'s masked fingerprints, drawn by `bca22c5` (before looks existed). They
/// hold no text, so no font: only Direct2D's software rasterizer.
const WORDLESS_REFERENCE: &[(NookTint, bool, u32, u64)] = &[
    (NookTint::None, true, 96, 0xA13577540BCBA295),
    (NookTint::None, false, 96, 0xC54520CBCC966BED),
    (NookTint::Blue, true, 96, 0x706B29DCC99437FF),
    (NookTint::Rose, false, 96, 0xAAECF1D8C5B7C268),
    (NookTint::None, true, 144, 0x036AE7D6CCB4AAAF),
    (NookTint::None, false, 144, 0xC8A64C0BF69E1538),
    (NookTint::Blue, true, 144, 0x0E4C9C6660C3C2A0),
    (NookTint::Rose, false, 144, 0x6DA7F2386F70CD92),
];

#[test]
fn fluent_at_defaults_draws_exactly_as_before() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let mut got = Vec::new();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let (s, mask) = wordless_scene(&r, tint, dark, dpi);
            got.push((tint, dark, dpi, masked_fingerprint(&s, mask)));
        }
    }
    assert_eq!(got, WORDLESS_REFERENCE);
}

/// How far `p` is from the line of blends between `bg` and `fg` (premultiplied), and where on
/// it (0 at `bg`, 1 at `fg`) it lies nearest.
fn off_blend(p: [u8; 4], bg: [f64; 4], fg: [f64; 4]) -> (f64, f64) {
    let d: Vec<f64> = (0..4).map(|i| fg[i] - bg[i]).collect();
    let len: f64 = d.iter().map(|v| v * v).sum();
    let t = ((0..4)
        .map(|i| (f64::from(p[i]) - bg[i]) * d[i])
        .sum::<f64>()
        / len)
        .clamp(0.0, 1.0);
    let off = (0..4)
        .map(|i| (f64::from(p[i]) - (bg[i] + d[i] * t)).abs())
        .fold(0.0, f64::max);
    (off, t)
}

#[test]
fn fluent_at_defaults_draws_its_words_in_fluents_colours() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    for dpi in DPIS {
        for (tint, dark) in THEMES {
            let n = nook(NookKind::Group, tint, 8);
            let mut v = NookView::new(&n, items(8, &[]), dark, 380.0, 330.0);
            v.set_size(380.0, 330.0);
            let s = draw(&r, &v, dpi);
            let body = premul(tints::body(tint, dark));
            let ink = appearance::style(&n, dark).text;
            let strip = over(premul(tints::title(tint, dark)), body);
            let case = format!("{tint:?}, dark {dark}, {dpi} DPI");
            for (what, area, bg) in [
                ("title", v.title_text_rect(), strip),
                ("label 0", v.label_rect(0), body),
                ("label 3", v.label_rect(3), body),
            ] {
                let fg = over(premul(ink), bg);
                let mut deepest: f64 = 0.0;
                for p in pixels_in(&s, area) {
                    let (off, t) = off_blend(p, bg, fg);
                    assert!(off <= 3.0, "{what}: {p:?} is no blend of the text, {case}");
                    deepest = deepest.max(t);
                }
                assert!(deepest > 0.7, "{what} drawn ({deepest}), {case}");
            }
        }
    }
}

#[test]
fn cycling_looks_and_gradients_leaks_nothing() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let source = |_: &str, px: u32| Some(solid(px, [0, 128, 0, 255]));
    let colours = [
        None,
        Some(Gradient::Aurora),
        Some(Gradient::Cyber),
        Some(Gradient::Matrix),
    ];
    let looks = [Look::Fluent, Look::Neon, Look::Glass, Look::Minimal];
    let view_for = |k: usize| {
        let n = styled(
            looks[k % looks.len()],
            NookTint::Blue,
            colours[(k / looks.len()) % colours.len()],
            ((k % 3) * 45) as u8,
            12,
        );
        let mut v = NookView::new(&n, items(12, &[3]), k.is_multiple_of(2), W, H);
        v.set_hover(Some(k % 12));
        r.measure_banner(&mut v).unwrap();
        v
    };
    let mut icons = Icons::new();
    let mut s = surface(&r, &view_for(0), 144);
    let round = |k: usize, s: &mut Surface, icons: &mut Icons| {
        // Now and then a fresh surface, as an idle nook makes one for each draw.
        if k.is_multiple_of(7) {
            *s = surface(&r, &view_for(k), 144);
        }
        r.draw(s, &view_for(k), icons, &source).unwrap();
        assert!(
            s.gradients_held() <= 4,
            "gradients kept: {}",
            s.gradients_held()
        );
        if k.is_multiple_of(100) {
            assert_premultiplied(s);
        }
    };
    // A warm-up pass fills the caches (every look, colour and word). After it the heap
    // wanders: one sample to the next by a megabyte or two, and even the lowest sample of
    // 1,000 rounds by up to 2 MB over 20,000 rounds with no trend. So two windows of 2,000
    // rounds are each judged by their lowest sample, and a leak shows as the second floor
    // standing above the first by more than that wander: 2.5 MiB in 2,000 rounds, about
    // 1.3 KB a round (the old check allowed 1 KB a round, which the wander alone could pass).
    for k in 0..1000 {
        round(k, &mut s, &mut icons);
    }
    let gdi = gdi_objects();
    let floor = |s: &mut Surface, icons: &mut Icons| {
        let mut low = usize::MAX;
        for k in 0..2000 {
            round(k, s, icons);
            if k % 50 == 49 {
                low = low.min(private_bytes());
            }
        }
        low
    };
    let first = floor(&mut s, &mut icons);
    let second = floor(&mut s, &mut icons);
    assert_eq!(gdi_objects(), gdi, "GDI objects");
    assert!(
        second <= first + 5 * 512 * 1024,
        "private bytes grew: the first window's floor was {first}, the second's {second}"
    );
}

#[test]
fn neons_title_falls_back_to_segoe_without_cascadia() {
    let _g = serial();
    let missing = Renderer::with_mono_family("No Such Family Nookery").unwrap();
    assert_eq!(missing.mono_family(), "Segoe UI");
    let n = Nook {
        title: "Two words".into(),
        ..styled(Look::Neon, NookTint::None, None, 0, 2)
    };
    let v = NookView::new(&n, items(2, &[]), true, W, H);
    let s = draw(&missing, &v, 96);
    let Some(Fill::Solid(strip)) = style_of(&v).title else {
        panic!("Neon's title strip");
    };
    let Fill::Solid(body) = style_of(&v).body else {
        panic!("Neon's body");
    };
    let bg = over(premul(strip), premul(body));
    let words = pixels_in(&s, v.title_text_rect())
        .into_iter()
        .filter(|p| distance(*p, bg) > 60.0)
        .count();
    assert!(words > 30, "the title is drawn ({words})");
    let r = Renderer::new().unwrap();
    assert_eq!(
        r.mono_family(),
        "Cascadia Mono",
        "this PC has Cascadia Mono"
    );
}

/// With `--ignored` in a release build: how long a draw takes, at the 95th percentile, for a
/// busy Fluent nook and for a haloed Minimal one at 50% (each 36 items, 144 DPI).
#[test]
#[ignore = "a timing, not a check: run by hand in release"]
fn draw_times() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let source = |p: &str, px: u32| icon_colours(p, px);
    for (name, look, t) in [
        ("Fluent", Look::Fluent, 0),
        ("Minimal 50%", Look::Minimal, 50),
    ] {
        let n = styled(look, NookTint::None, None, t, 36);
        let mut v = NookView::new(&n, items(36, &[]), true, 380.0, 520.0);
        v.set_size(380.0, 520.0);
        assert_eq!(style_of(&v).text_halo.is_some(), look == Look::Minimal);
        let mut s = surface(&r, &v, 144);
        let mut icons = Icons::new();
        let mut times = Vec::new();
        for k in 0..400 {
            v.set_hover(Some(k % 36));
            let at = std::time::Instant::now();
            r.draw(&mut s, &v, &mut icons, &source).unwrap();
            if k >= 50 {
                times.push(at.elapsed().as_secs_f64() * 1000.0);
            }
        }
        times.sort_by(f64::total_cmp);
        let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        println!("{name}: p50 {:.2} ms, p95 {:.2} ms", p(0.5), p(0.95));
    }
}

#[test]
fn words_drawn_again_and_again_keep_no_cache_once_the_surfaces_go() {
    let _g = serial();
    let r = Renderer::new().unwrap();
    let n = styled(
        Look::Minimal,
        NookTint::None,
        Some(Gradient::Aurora),
        50,
        32,
    );
    let mut v = NookView::new(&n, items(32, &[]), true, 420.0, 560.0);
    let mut frames = |count: usize| {
        let mut s = r.surface(630, 840, 144).unwrap();
        let mut icons = Icons::new();
        for f in 0..count {
            v.set_size(420.0, 34.0 + 526.0 * (f % 40) as f64 / 39.0);
            v.set_hover(Some(f % 32));
            r.draw(&mut s, &v, &mut icons, &icon_colours).unwrap();
        }
        // Each label and the title became one bitmap, kept while shown.
        assert!(s.texts_held() <= 33, "texts held: {}", s.texts_held());
    };
    frames(3);
    let before = private_bytes();
    for _ in 0..30 {
        frames(40);
    }
    let after = private_bytes();
    assert!(
        after <= before + 3 * 1024 * 1024,
        "private bytes grew from {before} to {after}"
    );
}
