mod common;

use nookery_core::appearance::{
    AccentMode, Fill, Glow, MIN_CONTRAST, NookStyle, Rule, Stroke, TRANSPARENCY_MAX, TitleFont,
    gradient_name, gradient_stops, gradient_vivid, look_name, style, style_for, worst_contrast,
};
use nookery_core::model::{Gradient, Look, Nook, NookTint};
use nookery_core::view::{Argb, tints};

const fn argb(v: u32) -> Argb {
    Argb {
        a: (v >> 24) as u8,
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

fn nook(look: Look, tint: NookTint, gradient: Option<Gradient>, transparency: u8) -> Nook {
    Nook {
        look,
        tint,
        gradient,
        transparency,
        ..common::group("n", &[])
    }
}

/// Every colour choice: none, each tint, each gradient.
fn colours() -> Vec<(NookTint, Option<Gradient>)> {
    NookTint::ALL
        .into_iter()
        .map(|t| (t, None))
        .chain(Gradient::ALL.into_iter().map(|g| (NookTint::Rose, Some(g))))
        .collect()
}

fn fill_colours(f: &Fill) -> Vec<Argb> {
    match *f {
        Fill::Solid(c) => vec![c],
        Fill::Linear { from, to } => vec![from, to],
    }
}

fn stroke_colours(s: &Stroke) -> Vec<Argb> {
    match *s {
        Stroke::None => vec![],
        Stroke::Solid(c) => vec![c],
        Stroke::Vertical { top, bottom } => vec![top, bottom],
        Stroke::Linear { from, to } => vec![from, to],
    }
}

// ---- WCAG contrast, composited over mid-grey -------------------------------------------------

fn over(top: Argb, under: (f64, f64, f64)) -> (f64, f64, f64) {
    let a = f64::from(top.a) / 255.0;
    (
        f64::from(top.r) * a + under.0 * (1.0 - a),
        f64::from(top.g) * a + under.1 * (1.0 - a),
        f64::from(top.b) * a + under.2 * (1.0 - a),
    )
}

fn luminance((r, g, b): (f64, f64, f64)) -> f64 {
    let lin = |c: f64| {
        let c = c / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn contrast(a: (f64, f64, f64), b: (f64, f64, f64)) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

const GREY: (f64, f64, f64) = (128.0, 128.0, 128.0);

// ---- Fluent is today's nook -------------------------------------------------------------------

/// render.rs's `LIGHT` and `DARK` (WPF Fluent's theme colours).
struct Fluent {
    text: u32,
    hover: u32,
    selected: u32,
    selected_border: u32,
    button: u32,
    button_border: u32,
    thumb: u32,
    focus_outer: u32,
    focus_inner: u32,
}

const LIGHT: Fluent = Fluent {
    text: 0xE400_0000,
    hover: 0x0900_0000,
    selected: 0x0600_0000,
    selected_border: 0x2900_0000,
    button: 0xB3FF_FFFF,
    button_border: 0x0F00_0000,
    thumb: 0x7200_0000,
    focus_outer: 0xE400_0000,
    focus_inner: 0xB3FF_FFFF,
};

const DARK: Fluent = Fluent {
    text: 0xFFFF_FFFF,
    hover: 0x0FFF_FFFF,
    selected: 0x0AFF_FFFF,
    selected_border: 0x18FF_FFFF,
    button: 0x0FFF_FFFF,
    button_border: 0x12FF_FFFF,
    thumb: 0x8BFF_FFFF,
    focus_outer: 0xFFFF_FFFF,
    focus_inner: 0xB300_0000,
};

#[test]
fn fluent_with_no_gradient_and_no_transparency_is_exactly_todays_nook() {
    for dark in [false, true] {
        let t = if dark { &DARK } else { &LIGHT };
        for tint in NookTint::ALL {
            let s = style(&nook(Look::Fluent, tint, None, 0), dark);
            assert_eq!(
                s,
                NookStyle {
                    radius: 8.0,
                    item_radius: 6.0,
                    body: Fill::Solid(tints::body(tint, dark)),
                    title: Some(Fill::Solid(tints::title(tint, dark))),
                    title_rule: None,
                    edge: Stroke::Solid(tints::edge(dark)),
                    edge_width: 1.0,
                    glow: None,
                    text: argb(t.text),
                    title_opacity: 1.0,
                    chevron_opacity: 0.6,
                    title_font: TitleFont::SegoeSemiBold13,
                    hover: argb(t.hover),
                    selected: argb(t.selected),
                    selected_border: Some(argb(t.selected_border)),
                    focus_outer: argb(t.focus_outer),
                    focus_inner: argb(t.focus_inner),
                    button: argb(t.button),
                    button_border: argb(t.button_border),
                    thumb: argb(t.thumb),
                    accent: AccentMode::Acrylic,
                    // 0.1.4's Amber in the dark reads 4.46:1 over a white wallpaper.
                    text_halo: (dark && tint == NookTint::Amber).then_some(argb(0xB300_0000)),
                },
                "{tint:?} dark={dark}"
            );
        }
    }
}

#[test]
fn style_for_matches_style() {
    let n = nook(Look::Neon, NookTint::Green, Some(Gradient::Ember), 35);
    assert_eq!(
        style(&n, true),
        style_for(Look::Neon, NookTint::Green, Some(Gradient::Ember), 35, true)
    );
}

// ---- every combination ------------------------------------------------------------------------

/// The worst contrast of the body text and the title as drawn (the title at its opacity over
/// the title strip, both over the halo when there is one), over mid-grey and over the worst
/// wallpaper: white under a dark nook, black under a light one.
fn as_drawn(s: &NookStyle, dark: bool, halo: Option<Argb>) -> f64 {
    let pair = |f: &Fill| match *f {
        Fill::Solid(c) => [c, c],
        Fill::Linear { from, to } => [from, to],
    };
    let worst_wallpaper = if dark {
        (255.0, 255.0, 255.0)
    } else {
        (0.0, 0.0, 0.0)
    };
    let title_text = Argb {
        a: (f64::from(s.text.a) * f64::from(s.title_opacity)).round() as u8,
        ..s.text
    };
    let with_halo = |c| halo.map_or(c, |h| over(h, c));
    let mut worst = f64::MAX;
    for wallpaper in [GREY, worst_wallpaper] {
        for i in 0..2 {
            let body = over(pair(&s.body)[i], wallpaper);
            let under = with_halo(body);
            worst = worst.min(contrast(over(s.text, under), under));
            let strip = s.title.as_ref().map_or(body, |t| over(pair(t)[i], body));
            let under = with_halo(strip);
            worst = worst.min(contrast(over(title_text, under), under));
        }
    }
    worst
}

#[test]
fn text_as_drawn_reads_on_any_wallpaper_at_every_transparency() {
    for look in Look::ALL {
        for (tint, gradient) in colours() {
            for dark in [false, true] {
                for transparency in [0, 25, 45, 70, 90] {
                    let s = style(&nook(look, tint, gradient, transparency), dark);
                    let ratio = as_drawn(&s, dark, s.text_halo);
                    assert!(
                        ratio >= MIN_CONTRAST,
                        "{look:?} {tint:?} {gradient:?} dark={dark} t={transparency}: {ratio:.2}:1"
                    );
                    // The halo is there exactly when the text alone wouldn't read.
                    assert_eq!(
                        s.text_halo.is_some(),
                        as_drawn(&s, dark, None) < MIN_CONTRAST,
                        "{look:?} {tint:?} {gradient:?} dark={dark} t={transparency}"
                    );
                    assert!(
                        (worst_contrast(&s, dark, s.text_halo) - ratio).abs() < 1e-9,
                        "core and the test disagree"
                    );
                }
            }
        }
    }
}

#[test]
fn fluent_and_neon_read_without_a_halo_when_opaque() {
    for look in [Look::Fluent, Look::Neon] {
        for (tint, gradient) in colours() {
            for dark in [false, true] {
                let s = style(&nook(look, tint, gradient, 0), dark);
                let todays_amber = look == Look::Fluent && dark && tint == NookTint::Amber;
                assert_eq!(
                    s.text_halo.is_some(),
                    todays_amber,
                    "{look:?} {tint:?} {gradient:?} dark={dark}"
                );
            }
        }
    }
}

#[test]
fn the_clear_looks_take_a_halo_on_the_worst_wallpaper() {
    for look in [Look::Glass, Look::Minimal] {
        let s = style(&nook(look, NookTint::None, None, 0), true);
        assert_eq!(s.text_halo, Some(argb(0xB300_0000)), "{look:?}");
    }
    // Light, their frost carries dark text alone; faded, the white halo takes over.
    for look in [Look::Glass, Look::Minimal] {
        for (tint, gradient) in colours() {
            let s = style(&nook(look, tint, gradient, 0), false);
            assert_eq!(s.text_halo, None, "{look:?} {tint:?} {gradient:?}");
        }
        let s = style(&nook(look, NookTint::None, None, 45), false);
        assert_eq!(s.text_halo, Some(argb(0xB3FF_FFFF)), "{look:?}");
    }
}

#[test]
fn a_stray_transparency_draws_as_its_nearest_step() {
    let n = nook(Look::Glass, NookTint::None, None, 33);
    assert_eq!(
        style(&n, true),
        style(&nook(Look::Glass, NookTint::None, None, 35), true)
    );
}

#[test]
fn every_combination_has_sane_alphas_and_sizes() {
    for look in Look::ALL {
        for (tint, gradient) in colours() {
            for dark in [false, true] {
                for transparency in (0..=TRANSPARENCY_MAX).step_by(5) {
                    let s = style(&nook(look, tint, gradient, transparency), dark);
                    let what = format!("{look:?} {tint:?} {gradient:?} {transparency} {dark}");
                    // The text, icons' highlights and the edge are always visible.
                    assert!(s.text.a >= 0xE0, "{what}");
                    assert!(s.hover.a > 0 && s.selected.a > 0, "{what}");
                    assert!(s.focus_outer.a > 0 && s.focus_inner.a > 0, "{what}");
                    for c in stroke_colours(&s.edge) {
                        assert!(c.a > 0, "{what}");
                    }
                    assert_eq!(s.edge == Stroke::None, s.edge_width == 0.0, "{what}");
                    assert!(s.radius >= s.item_radius && s.item_radius > 0.0, "{what}");
                    assert!((0.0..=1.0).contains(&s.title_opacity), "{what}");
                    assert!((0.0..=1.0).contains(&s.chevron_opacity), "{what}");
                    if transparency == 0 {
                        for c in fill_colours(&s.body) {
                            assert!(c.a >= 0x59, "{what}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn transparency_out_of_range_draws_as_the_most() {
    let n = nook(Look::Glass, NookTint::None, None, 200);
    assert_eq!(
        style(&n, true),
        style(&nook(Look::Glass, NookTint::None, None, 90), true)
    );
}

// ---- transparency ------------------------------------------------------------------------------

fn halved(a: u8) -> u8 {
    u32::from(a).div_ceil(2) as u8
}

fn faded_fill(f: &Fill) -> Fill {
    let h = |c: Argb| Argb {
        a: halved(c.a),
        ..c
    };
    match *f {
        Fill::Solid(c) => Fill::Solid(h(c)),
        Fill::Linear { from, to } => Fill::Linear {
            from: h(from),
            to: h(to),
        },
    }
}

#[test]
fn transparency_fades_the_body_title_and_rule_and_nothing_else() {
    for look in Look::ALL {
        for (tint, gradient) in colours() {
            for dark in [false, true] {
                let solid = style(&nook(look, tint, gradient, 0), dark);
                let half = style(&nook(look, tint, gradient, 50), dark);
                let what = format!("{look:?} {tint:?} {gradient:?} {dark}");

                assert_eq!(half.body, faded_fill(&solid.body), "{what}");
                assert_eq!(half.title, solid.title.as_ref().map(faded_fill), "{what}");
                assert_eq!(
                    half.title_rule,
                    solid.title_rule.as_ref().map(|r| Rule {
                        fill: faded_fill(&r.fill),
                        ..*r
                    }),
                    "{what}"
                );
                assert_eq!(
                    NookStyle {
                        body: solid.body,
                        title: solid.title,
                        title_rule: solid.title_rule,
                        text_halo: solid.text_halo,
                        ..half
                    },
                    solid,
                    "{what}: transparency changed more than the body, title and rule"
                );
            }
        }
    }
}

// ---- colours -----------------------------------------------------------------------------------

#[test]
fn a_gradient_overrides_the_tint() {
    for look in Look::ALL {
        for g in Gradient::ALL {
            for dark in [false, true] {
                let rose = style(&nook(look, NookTint::Rose, Some(g), 0), dark);
                let none = style(&nook(look, NookTint::None, Some(g), 0), dark);
                assert_eq!(rose, none, "{look:?} {g:?}");
                let (from, to) = gradient_stops(g, dark);
                let Fill::Linear { from: f, to: t } = rose.body else {
                    panic!("{look:?} {g:?}: the body isn't a gradient");
                };
                assert_eq!(
                    ((f.r, f.g, f.b), (t.r, t.g, t.b)),
                    ((from.r, from.g, from.b), (to.r, to.g, to.b))
                );
                assert_eq!(f.a, t.a);
            }
        }
    }
}

#[test]
fn fluent_gradients_use_cc_and_a_title_0x26_more_opaque() {
    for g in Gradient::ALL {
        for dark in [false, true] {
            let s = style(&nook(Look::Fluent, NookTint::None, Some(g), 0), dark);
            let Fill::Linear { from, .. } = s.body else {
                panic!()
            };
            assert_eq!(from.a, 0xCC);
            let Some(Fill::Linear { from: tf, to: tt }) = s.title else {
                panic!("{g:?}: Fluent's title strip isn't a gradient")
            };
            assert_eq!((tf.a, tt.a), (0xCC + 0x26, 0xCC + 0x26));
        }
    }
}

#[test]
fn neons_edge_takes_the_gradients_vivid_stops() {
    for g in Gradient::ALL {
        for dark in [false, true] {
            let s = style(&nook(Look::Neon, NookTint::Blue, Some(g), 0), dark);
            let (from, to) = gradient_vivid(g);
            assert_eq!(s.edge, Stroke::Linear { from, to });
            assert_eq!(s.edge_width, 1.5);
            let rule = s.title_rule.expect("Neon has a line under the title");
            assert_eq!(rule.fill, Fill::Linear { from, to });
            assert_eq!((rule.thickness, rule.inset), (2.0, 8.0));
            let glow = s.glow.expect("Neon glows");
            assert_eq!(
                glow,
                Glow {
                    stroke: Stroke::Linear {
                        from: Argb { a: 0x40, ..from },
                        to: Argb { a: 0x40, ..to },
                    },
                    width: 3.0,
                    inset: 2.0,
                }
            );
            assert_eq!(s.focus_outer, from);
        }
    }
}

#[test]
fn neon_without_a_gradient_runs_cyan_to_violet() {
    let dark = style(&nook(Look::Neon, NookTint::None, None, 0), true);
    assert_eq!(
        dark.edge,
        Stroke::Linear {
            from: argb(0xFF22_D3EE),
            to: argb(0xFFA8_55F7)
        }
    );
    assert_eq!(dark.body, Fill::Solid(argb(0xD90B_0F17)));
    assert_eq!(dark.title, Some(Fill::Solid(argb(0xCC11_1827))));
    assert_eq!(dark.title_font, TitleFont::MonoSemiBold12_5);
    let light = style(&nook(Look::Neon, NookTint::None, None, 0), false);
    assert_eq!(
        light.edge,
        Stroke::Linear {
            from: argb(0xFF08_91B2),
            to: argb(0xFF7C_3AED)
        }
    );
    assert_eq!(light.body, Fill::Solid(argb(0xE6F4_F7FB)));
}

#[test]
fn each_look_has_its_own_shape() {
    let s = |look| style(&nook(look, NookTint::None, None, 0), true);
    let glass = s(Look::Glass);
    assert_eq!((glass.radius, glass.item_radius), (12.0, 10.0));
    assert_eq!(glass.title, None);
    assert_eq!(glass.accent, AccentMode::Blur);
    assert_eq!(
        glass.edge,
        Stroke::Vertical {
            top: argb(0x73FF_FFFF),
            bottom: argb(0x1AFF_FFFF)
        }
    );
    assert_eq!(glass.selected_border, None);
    let neon = s(Look::Neon);
    assert_eq!((neon.radius, neon.item_radius), (4.0, 3.0));
    let minimal = s(Look::Minimal);
    assert_eq!((minimal.radius, minimal.item_radius), (6.0, 6.0));
    assert_eq!((minimal.edge, minimal.edge_width), (Stroke::None, 0.0));
    assert_eq!((minimal.title, minimal.title_rule), (None, None));
    assert_eq!(minimal.title_font, TitleFont::SegoeSemiBold12);
    assert_eq!((minimal.title_opacity, minimal.chevron_opacity), (0.9, 0.5));
    let light = |look| style(&nook(look, NookTint::None, None, 0), false);
    assert_eq!(light(Look::Minimal).text, argb(0xFF00_0000));
    let glass = light(Look::Glass);
    assert_eq!(
        (glass.hover, glass.selected),
        (argb(0x40FF_FFFF), argb(0x66FF_FFFF))
    );
}

#[test]
fn names_read_as_the_settings_page_shows_them() {
    assert_eq!(
        Look::ALL.map(look_name),
        ["Fluent", "Glass", "Neon", "Minimal"]
    );
    assert_eq!(
        Gradient::ALL.map(gradient_name),
        [
            "Aurora",
            "Cyber",
            "Ember",
            "Deep space",
            "Matrix",
            "Frostfire",
            "Blaze",
            "Citrus",
            "Twilight",
            "Tide",
            "Graphite",
            "Wallpaper"
        ]
    );
}
