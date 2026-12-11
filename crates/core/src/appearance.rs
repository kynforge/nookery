//! What a nook's look, colour, transparency and theme draw: its colours, gradients, radii and
//! lines. Pure: the renderer in `crates/win` paints from a [`NookStyle`], and nothing here
//! changes where anything sits (hit testing stays in `view`).
//!
//! Fluent is 0.1.4's nook and draws exactly as before. The other looks' numbers are defaults
//! until Matt picks from screenshots.

use crate::model::{Gradient, Look, Nook, NookTint};
use crate::view::{Argb, tints};

pub use crate::model::{TRANSPARENCY_MAX, TRANSPARENCY_STEP};

/// A fill: one colour, or a gradient from the top-left corner to the bottom-right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Solid(Argb),
    Linear { from: Argb, to: Argb },
}

/// A line's paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    None,
    Solid(Argb),
    /// Top to bottom.
    Vertical {
        top: Argb,
        bottom: Argb,
    },
    /// Top-left to bottom-right.
    Linear {
        from: Argb,
        to: Argb,
    },
}

/// How DWM blurs what is behind the nook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentMode {
    /// `ACCENT_ENABLE_ACRYLICBLURBEHIND`: blur with acrylic's noise.
    Acrylic,
    /// `ACCENT_ENABLE_BLURBEHIND`: plain blur.
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleFont {
    /// Segoe UI 13 SemiBold.
    SegoeSemiBold13,
    /// Cascadia Mono 12.5 SemiBold, or Segoe UI where Cascadia isn't installed.
    MonoSemiBold12_5,
    /// Segoe UI 12 SemiBold.
    SegoeSemiBold12,
}

/// A line under the title strip, inset from the nook's sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    pub fill: Fill,
    /// In DIPs.
    pub thickness: f32,
    /// From each side, in DIPs.
    pub inset: f32,
}

/// A second, softer stroke inside the edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glow {
    pub stroke: Stroke,
    /// In DIPs.
    pub width: f32,
    /// From the nook's outside, in DIPs.
    pub inset: f32,
}

/// Everything a nook draws with. Lengths are in DIPs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NookStyle {
    pub radius: f32,
    pub body: Fill,
    /// `None`: the title sits on the body.
    pub title: Option<Fill>,
    pub title_rule: Option<Rule>,
    pub edge: Stroke,
    /// 0 exactly when `edge` is [`Stroke::None`].
    pub edge_width: f32,
    pub glow: Option<Glow>,
    pub text: Argb,
    pub title_opacity: f32,
    pub chevron_opacity: f32,
    pub title_font: TitleFont,
    pub hover: Argb,
    pub selected: Argb,
    pub selected_border: Option<Argb>,
    pub focus_outer: Argb,
    pub focus_inner: Argb,
    /// The banner's and notices' buttons, and the scrollbar thumb: Fluent's in every look.
    pub button: Argb,
    pub button_border: Argb,
    pub thumb: Argb,
    pub item_radius: f32,
    pub accent: AccentMode,
}

const fn argb(v: u32) -> Argb {
    Argb {
        a: (v >> 24) as u8,
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

const fn with_alpha(c: Argb, a: u8) -> Argb {
    Argb {
        a,
        r: c.r,
        g: c.g,
        b: c.b,
    }
}

/// WPF Fluent's theme colours, which 0.1.4 ran (render.rs's `LIGHT` and `DARK`).
struct Theme {
    text: Argb,
    hover: Argb,
    selected: Argb,
    selected_border: Argb,
    button: Argb,
    button_border: Argb,
    thumb: Argb,
    focus_outer: Argb,
    focus_inner: Argb,
}

const LIGHT: Theme = Theme {
    text: argb(0xE400_0000),
    hover: argb(0x0900_0000),
    selected: argb(0x0600_0000),
    selected_border: argb(0x2900_0000),
    button: argb(0xB3FF_FFFF),
    button_border: argb(0x0F00_0000),
    thumb: argb(0x7200_0000),
    focus_outer: argb(0xE400_0000),
    focus_inner: argb(0xB3FF_FFFF),
};

const DARK: Theme = Theme {
    text: argb(0xFFFF_FFFF),
    hover: argb(0x0FFF_FFFF),
    selected: argb(0x0AFF_FFFF),
    selected_border: argb(0x18FF_FFFF),
    button: argb(0x0FFF_FFFF),
    button_border: argb(0x12FF_FFFF),
    thumb: argb(0x8BFF_FFFF),
    focus_outer: argb(0xFFFF_FFFF),
    focus_inner: argb(0xB300_0000),
};

/// Fluent's gradient body alpha; its title strip is `TITLE_EXTRA` more opaque.
const FLUENT_GRADIENT_ALPHA: u8 = 0xB3;
const TITLE_EXTRA: u8 = 0x26;
/// Neon's glow: the edge's stops at 25%.
const GLOW_ALPHA: u8 = 0x40;

/// A nook's style, from its look, colour and transparency, in the dark or light theme.
pub fn style(nook: &Nook, dark: bool) -> NookStyle {
    style_for(nook.look, nook.tint, nook.gradient, nook.transparency, dark)
}

/// [`style`] from the parts, for previews of choices not yet saved.
pub fn style_for(
    look: Look,
    tint: NookTint,
    gradient: Option<Gradient>,
    transparency: u8,
    dark: bool,
) -> NookStyle {
    let theme = if dark { &DARK } else { &LIGHT };
    let fluent = NookStyle {
        radius: 8.0,
        body: Fill::Solid(tints::body(tint, dark)),
        title: Some(Fill::Solid(tints::title(tint, dark))),
        title_rule: None,
        edge: Stroke::Solid(tints::edge(dark)),
        edge_width: 1.0,
        glow: None,
        text: theme.text,
        title_opacity: 1.0,
        chevron_opacity: 0.6,
        title_font: TitleFont::SegoeSemiBold13,
        hover: theme.hover,
        selected: theme.selected,
        selected_border: Some(theme.selected_border),
        focus_outer: theme.focus_outer,
        focus_inner: theme.focus_inner,
        button: theme.button,
        button_border: theme.button_border,
        thumb: theme.thumb,
        item_radius: 6.0,
        accent: AccentMode::Acrylic,
    };
    let pick = |d: u32, l: u32| argb(if dark { d } else { l });
    // The body at a look's alpha: the gradient's stops, else the tint mixed as 0.1.4 mixed it.
    let body = |alpha: u8, plain: Option<Argb>| match gradient {
        Some(g) => {
            let (from, to) = gradient_stops(g, dark);
            Fill::Linear {
                from: with_alpha(from, alpha),
                to: with_alpha(to, alpha),
            }
        }
        None => match plain {
            Some(c) if tint == NookTint::None => Fill::Solid(c),
            _ => Fill::Solid(tints::mix(tint, dark, alpha, wash(tint))),
        },
    };

    let s = match look {
        Look::Fluent => match gradient {
            None => fluent,
            Some(g) => {
                let (from, to) = gradient_stops(g, dark);
                let title = FLUENT_GRADIENT_ALPHA + TITLE_EXTRA;
                NookStyle {
                    body: body(FLUENT_GRADIENT_ALPHA, None),
                    title: Some(Fill::Linear {
                        from: with_alpha(from, title),
                        to: with_alpha(to, title),
                    }),
                    ..fluent
                }
            }
        },
        Look::Glass => NookStyle {
            radius: 12.0,
            item_radius: 10.0,
            body: body(if dark { 0x66 } else { 0x80 }, None),
            title: None,
            title_rule: Some(Rule {
                fill: Fill::Solid(pick(0x26FF_FFFF, 0x1A00_0000)),
                thickness: 1.0,
                inset: 10.0,
            }),
            edge: if dark {
                Stroke::Vertical {
                    top: argb(0x73FF_FFFF),
                    bottom: argb(0x1AFF_FFFF),
                }
            } else {
                Stroke::Vertical {
                    top: argb(0xE6FF_FFFF),
                    bottom: argb(0x2600_0000),
                }
            },
            hover: pick(0x14FF_FFFF, 0x66FF_FFFF),
            selected: pick(0x24FF_FFFF, 0x99FF_FFFF),
            selected_border: None,
            accent: AccentMode::Blur,
            ..fluent
        },
        Look::Neon => {
            let (from, to) = match gradient {
                Some(g) => gradient_vivid(g),
                None => (
                    pick(0xFF22_D3EE, 0xFF08_91B2),
                    pick(0xFFA8_55F7, 0xFF7C_3AED),
                ),
            };
            let alpha = if dark { 0xD9 } else { 0xE6 };
            NookStyle {
                radius: 4.0,
                item_radius: 3.0,
                body: body(alpha, Some(pick(0xD90B_0F17, 0xE6F4_F7FB))),
                title: Some(Fill::Solid(pick(0xCC11_1827, 0xE6FF_FFFF))),
                title_rule: Some(Rule {
                    fill: Fill::Linear { from, to },
                    thickness: 2.0,
                    inset: 8.0,
                }),
                edge: Stroke::Linear { from, to },
                edge_width: 1.5,
                glow: Some(Glow {
                    stroke: Stroke::Linear {
                        from: with_alpha(from, GLOW_ALPHA),
                        to: with_alpha(to, GLOW_ALPHA),
                    },
                    width: 3.0,
                    inset: 2.0,
                }),
                // The plan's #E6EDF3, a shade lighter: it read 4.49:1 on Aurora's teal over mid-grey.
                text: pick(0xFFE8_EFF5, 0xFF0B_1220),
                chevron_opacity: 0.7,
                title_font: TitleFont::MonoSemiBold12_5,
                hover: pick(0x1A22_D3EE, 0x1408_91B2),
                selected: pick(0x2E22_D3EE, 0x1F08_91B2),
                selected_border: Some(pick(0x9922_D3EE, 0x9908_91B2)),
                focus_outer: from,
                ..fluent
            }
        }
        Look::Minimal => NookStyle {
            radius: 6.0,
            item_radius: 6.0,
            body: body(if dark { 0x59 } else { 0x66 }, None),
            title: None,
            edge: Stroke::None,
            edge_width: 0.0,
            title_opacity: 0.75,
            chevron_opacity: 0.35,
            title_font: TitleFont::SegoeSemiBold12,
            hover: pick(0x0FFF_FFFF, 0x0D00_0000),
            selected: pick(0x1AFF_FFFF, 0x1400_0000),
            selected_border: None,
            ..fluent
        },
    };
    faded(s, transparency)
}

/// 0.1.4's wash: none for no colour, `0x30` for a tint.
fn wash(tint: NookTint) -> u8 {
    if tint == NookTint::None { 0 } else { 0x30 }
}

/// Transparency multiplies the alpha of the body, the title strip and the line under it by
/// `1 - t/100`. The edge, text, icons and highlights stay as they are.
fn faded(s: NookStyle, transparency: u8) -> NookStyle {
    let t = u32::from(transparency.min(TRANSPARENCY_MAX));
    if t == 0 {
        return s;
    }
    let alpha = |c: Argb| with_alpha(c, ((u32::from(c.a) * (100 - t) + 50) / 100) as u8);
    let fill = |f: Fill| match f {
        Fill::Solid(c) => Fill::Solid(alpha(c)),
        Fill::Linear { from, to } => Fill::Linear {
            from: alpha(from),
            to: alpha(to),
        },
    };
    NookStyle {
        body: fill(s.body),
        title: s.title.map(fill),
        title_rule: s.title_rule.map(|r| Rule {
            fill: fill(r.fill),
            ..r
        }),
        ..s
    }
}

/// A gradient's body stops (opaque; the look sets the alpha).
pub fn gradient_stops(g: Gradient, dark: bool) -> (Argb, Argb) {
    let (from, to) = match (g, dark) {
        (Gradient::Aurora, true) => (0x0F766E, 0x5B21B6),
        (Gradient::Aurora, false) => (0xCCFBF1, 0xEDE9FE),
        (Gradient::Cyber, true) => (0x155E75, 0x9D174D),
        (Gradient::Cyber, false) => (0xCFFAFE, 0xFCE7F3),
        (Gradient::Ember, true) => (0x92400E, 0x9F1239),
        (Gradient::Ember, false) => (0xFEF3C7, 0xFFE4E6),
        (Gradient::DeepSpace, true) => (0x1E1B4B, 0x0C4A6E),
        (Gradient::DeepSpace, false) => (0xE0E7FF, 0xE0F2FE),
        (Gradient::Matrix, true) => (0x052E16, 0x134E4A),
        (Gradient::Matrix, false) => (0xDCFCE7, 0xCCFBF1),
    };
    (argb(0xFF00_0000 | from), argb(0xFF00_0000 | to))
}

/// A gradient's vivid stops (opaque): its swatch, and Neon's edge.
pub fn gradient_vivid(g: Gradient) -> (Argb, Argb) {
    let (from, to) = match g {
        Gradient::Aurora => (0x2DD4BF, 0x8B5CF6),
        Gradient::Cyber => (0x22D3EE, 0xEC4899),
        Gradient::Ember => (0xF59E0B, 0xF43F5E),
        Gradient::DeepSpace => (0x6366F1, 0x0EA5E9),
        Gradient::Matrix => (0x22C55E, 0x14B8A6),
    };
    (argb(0xFF00_0000 | from), argb(0xFF00_0000 | to))
}

pub fn look_name(l: Look) -> &'static str {
    match l {
        Look::Fluent => "Fluent",
        Look::Glass => "Glass",
        Look::Neon => "Neon",
        Look::Minimal => "Minimal",
    }
}

pub fn gradient_name(g: Gradient) -> &'static str {
    match g {
        Gradient::Aurora => "Aurora",
        Gradient::Cyber => "Cyber",
        Gradient::Ember => "Ember",
        Gradient::DeepSpace => "Deep space",
        Gradient::Matrix => "Matrix",
    }
}
