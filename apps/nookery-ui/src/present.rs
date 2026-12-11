//! What the Settings window shows, from a `Status`: plain values here, turned into the
//! `.slint` models by `windows.rs`.

use crate::words;
use nookery_core::appearance::{Fill, Stroke, gradient_vivid, look_name, style_for};
use nookery_core::model::{Look, NookTint};
use nookery_core::view::{Argb, tints};
use nookery_ipc::{NookColour, Status};

/// A nook's colour as a swatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swatch {
    /// No colour: drawn as an outline.
    Plain,
    Solid(Argb),
    /// Top-left to bottom-right.
    Linear(Argb, Argb),
}

pub fn swatch(colour: &NookColour) -> Swatch {
    match *colour {
        NookColour::Solid(NookTint::None) => Swatch::Plain,
        NookColour::Solid(tint) => Swatch::Solid(tints::base(tint)),
        NookColour::Gradient(g) => {
            let (from, to) = gradient_vivid(g);
            Swatch::Linear(from, to)
        }
    }
}

/// One nook's row (and its entry in the page list, and its page).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub swatch: Swatch,
    pub delete_title: String,
    pub delete_body: String,
}

/// The nooks' rows, in layout order.
pub fn nook_rows(s: &Status) -> Vec<Row> {
    s.nooks
        .iter()
        .map(|n| Row {
            id: n.id.clone(),
            title: n.title.clone(),
            detail: words::nook_detail(n),
            swatch: swatch(&n.colour),
            delete_title: nookery_core::words::delete_title(&n.title),
            delete_body: nookery_core::words::delete_body(n.kind, n.items),
        })
        .collect()
}

/// General's switches and notes, and About's line.
#[derive(Debug, Clone, PartialEq)]
pub struct General {
    pub summary: String,
    pub keep_tidy: bool,
    pub quick_hide: bool,
    /// `None`: the switch is hidden.
    pub start_with_windows: Option<bool>,
    pub hidden_note: bool,
    /// Empty for none.
    pub stuck_note: String,
    pub default_look: Look,
    pub about: String,
}

pub fn general(s: &Status) -> General {
    General {
        summary: words::nooks_summary(s),
        keep_tidy: s.settings.keep_tidy,
        quick_hide: s.settings.quick_hide,
        start_with_windows: s.start_with_windows,
        hidden_note: s.shows_hidden_files,
        stuck_note: words::stuck_note(s.stuck).unwrap_or_default(),
        default_look: s.settings.default_look,
        about: words::about(&s.version),
    }
}

/// A look's preview: a small nook with no colour, drawn as the look draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct LookCard {
    pub look: Look,
    pub name: &'static str,
    pub radius: f32,
    pub body: Fill,
    pub title: Option<Fill>,
    pub rule: Option<(Fill, f32)>,
    pub edge: Stroke,
    pub edge_width: f32,
    pub text: Argb,
}

/// The four looks' previews, in order, for the dark or light theme.
pub fn look_cards(dark: bool) -> Vec<LookCard> {
    Look::ALL
        .into_iter()
        .map(|look| {
            let s = style_for(look, NookTint::None, None, 0, dark);
            LookCard {
                look,
                name: look_name(look),
                radius: s.radius,
                body: s.body,
                title: s.title,
                rule: s.title_rule.map(|r| (r.fill, r.thickness)),
                edge: s.edge,
                edge_width: s.edge_width,
                text: s.text,
            }
        })
        .collect()
}

/// A look's index in the `.slint` files (its place in `Look::ALL`).
pub fn look_index(look: Look) -> i32 {
    Look::ALL.iter().position(|l| *l == look).unwrap_or(0) as i32
}

pub fn look_from_index(i: i32) -> Option<Look> {
    usize::try_from(i)
        .ok()
        .and_then(|i| Look::ALL.get(i).copied())
}

// ---- into the `.slint` models -------------------------------------------------------------------
//
// Slint's Rust API has no gradient brushes, so a paint goes over as its two stops (equal for a
// solid colour) and the `.slint` files draw the gradient.

use crate::ui;
use slint::{Color, Model, VecModel};

fn color(c: Argb) -> Color {
    Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

const CLEAR: Argb = Argb {
    a: 0,
    r: 0,
    g: 0,
    b: 0,
};

/// A swatch's stops.
pub fn swatch_stops(s: Swatch) -> (Argb, Argb) {
    match s {
        Swatch::Plain => (CLEAR, CLEAR),
        Swatch::Solid(c) => (c, c),
        Swatch::Linear(from, to) => (from, to),
    }
}

/// A fill's stops (top-left to bottom-right).
pub fn fill_stops(f: Fill) -> (Argb, Argb) {
    match f {
        Fill::Solid(c) => (c, c),
        Fill::Linear { from, to } => (from, to),
    }
}

/// A stroke's stops, and whether they run top to bottom (else top-left to bottom-right).
pub fn stroke_stops(s: Stroke) -> (Argb, Argb, bool) {
    match s {
        Stroke::None => (CLEAR, CLEAR, false),
        Stroke::Solid(c) => (c, c, false),
        Stroke::Vertical { top, bottom } => (top, bottom, true),
        Stroke::Linear { from, to } => (from, to, false),
    }
}

impl From<&Row> for ui::NookRow {
    fn from(r: &Row) -> ui::NookRow {
        let (from, to) = swatch_stops(r.swatch);
        ui::NookRow {
            id: r.id.as_str().into(),
            title: r.title.as_str().into(),
            detail: r.detail.as_str().into(),
            swatch_from: color(from),
            swatch_to: color(to),
            plain: r.swatch == Swatch::Plain,
            delete_title: r.delete_title.as_str().into(),
            delete_body: r.delete_body.as_str().into(),
        }
    }
}

impl From<&LookCard> for ui::LookCard {
    fn from(c: &LookCard) -> ui::LookCard {
        let (body_from, body_to) = fill_stops(c.body);
        let (title_from, title_to) = c.title.map(fill_stops).unwrap_or((CLEAR, CLEAR));
        let (rule_from, rule_to) = c.rule.map(|(f, _)| fill_stops(f)).unwrap_or((CLEAR, CLEAR));
        let (edge_from, edge_to, edge_vertical) = stroke_stops(c.edge);
        ui::LookCard {
            look: look_index(c.look),
            name: c.name.into(),
            radius: c.radius,
            body_from: color(body_from),
            body_to: color(body_to),
            title_from: color(title_from),
            title_to: color(title_to),
            has_title: c.title.is_some(),
            rule_from: color(rule_from),
            rule_to: color(rule_to),
            rule_thickness: c.rule.map_or(0.0, |(_, t)| t),
            edge_from: color(edge_from),
            edge_to: color(edge_to),
            edge_vertical,
            edge_width: c.edge_width,
            text: color(c.text),
        }
    }
}

/// Brings `model` to `rows`. With the same nooks in the same order, only the rows that
/// changed are replaced, in place, so the list keeps its scroll position and a rename in
/// progress keeps what was typed; otherwise the list is rebuilt.
pub fn sync_rows(model: &VecModel<ui::NookRow>, rows: &[Row]) {
    let same_ids = model.row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(i, r)| model.row_data(i).is_some_and(|m| m.id == r.id.as_str()));
    if !same_ids {
        model.set_vec(rows.iter().map(ui::NookRow::from).collect::<Vec<_>>());
        return;
    }
    for (i, r) in rows.iter().enumerate() {
        let new = ui::NookRow::from(r);
        if model.row_data(i).as_ref() != Some(&new) {
            model.set_row_data(i, new);
        }
    }
}

/// Whether `page` (a page name or a nook's id) still exists among `rows`.
pub fn page_exists(page: &str, rows: &[Row]) -> bool {
    page == GENERAL || page == ABOUT || rows.iter().any(|r| r.id == page)
}

/// The pages that aren't a nook's.
pub const GENERAL: &str = "general";
pub const ABOUT: &str = "about";
