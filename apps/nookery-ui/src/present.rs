//! What the Settings window shows, from a `Status`: plain values here, turned into the
//! `.slint` models by `windows.rs`.

use crate::words;
use nookery_core::appearance::{Fill, Stroke, gradient_name, gradient_vivid, look_name, style_for};
use nookery_core::model::{Category, Gradient, IconSize, Look, NookKind, NookTint, SortOrder};
use nookery_core::view::{Argb, tints};
use nookery_ipc::{NookColour, NookSummary, Status, UpdateState};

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
    /// `None` (guard mode): the switch is hidden.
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

/// About's update rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateView {
    /// The status line (always shown).
    pub line: String,
    /// The switch "Check for updates automatically" and "Check now" show.
    pub controls: bool,
    pub auto: bool,
    /// "Check now" can be pressed (not while checking).
    pub can_check: bool,
    /// "Restart now" shows: an update waits.
    pub restart: bool,
    /// Up to three lines of the waiting update's notes.
    pub notes: Vec<String>,
}

/// About's update rows from `s`, at `now` (seconds since 1970, UTC); `local` turns such a
/// time into local time.
pub fn update_view(s: &Status, now: u64, local: impl Fn(u64) -> words::LocalTime) -> UpdateView {
    let Some(update) = &s.update else {
        return UpdateView {
            line: words::UPDATES_OFF.to_owned(),
            controls: false,
            auto: false,
            can_check: false,
            restart: false,
            notes: Vec::new(),
        };
    };
    let checked = update
        .checked_at
        .map(|t| words::checked_when(local(t), local(now)));
    let (restart, notes) = match &update.state {
        UpdateState::Ready { notes, .. } => (
            true,
            notes
                .iter()
                .take(nookery_core::release::MAX_NOTES)
                .cloned()
                .collect(),
        ),
        _ => (false, Vec::new()),
    };
    UpdateView {
        line: words::update_line(&update.state, checked.as_deref(), &s.version),
        controls: update.state != UpdateState::NotInstalled,
        auto: s.settings.check_for_updates,
        can_check: update.state != UpdateState::Checking,
        restart,
        notes,
    }
}

/// Now, in seconds since 1970 (UTC).
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `t` (seconds since 1970, UTC) in this PC's time zone, daylight saving included.
pub fn local_time(t: u64) -> words::LocalTime {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = (t + 11_644_473_600) * 10_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: plain calls with live pointers; a null zone means the current one.
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local = utc;
    let ok = unsafe {
        FileTimeToSystemTime(&ft, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
    };
    let st = if ok { local } else { utc };
    words::LocalTime {
        year: i32::from(st.wYear),
        month: u32::from(st.wMonth),
        day: u32::from(st.wDay),
        hour: u32::from(st.wHour),
        minute: u32::from(st.wMinute),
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

/// The four looks' previews, in order, for the dark or light theme: nooks with no colour
/// (General's "Look for new nooks").
pub fn look_cards(dark: bool) -> Vec<LookCard> {
    looks_in(NookColour::default(), 0, dark)
}

/// The four looks' previews in a nook's colour and transparency (its page's "Look").
pub fn looks_in(colour: NookColour, transparency: u8, dark: bool) -> Vec<LookCard> {
    let (tint, gradient) = match colour {
        NookColour::Solid(t) => (t, None),
        NookColour::Gradient(g) => (NookTint::None, Some(g)),
    };
    Look::ALL
        .into_iter()
        .map(|look| {
            let s = style_for(look, tint, gradient, transparency, dark);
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

// ---- a nook's page -----------------------------------------------------------------------------

/// The colours a nook can take, in the page's order: None and the five tints, then the five
/// gradients. A swatch's index is its place here.
pub fn colours() -> Vec<NookColour> {
    NookTint::ALL
        .into_iter()
        .map(NookColour::Solid)
        .chain(Gradient::ALL.into_iter().map(NookColour::Gradient))
        .collect()
}

/// A colour's name, as the nook's menu says it.
pub fn colour_name(c: NookColour) -> &'static str {
    match c {
        NookColour::Solid(t) => match t {
            NookTint::None => "None",
            NookTint::Blue => "Blue",
            NookTint::Green => "Green",
            NookTint::Amber => "Amber",
            NookTint::Rose => "Rose",
            NookTint::Violet => "Violet",
        },
        NookColour::Gradient(g) => gradient_name(g),
    }
}

/// A swatch's name, which a screen reader reads and the page shows under the swatches: a
/// gradient says it is one.
pub fn swatch_name(c: NookColour) -> String {
    match c {
        NookColour::Gradient(g) => format!("{} gradient", gradient_name(g)),
        solid => colour_name(solid).to_owned(),
    }
}

pub fn colour_index(c: NookColour) -> i32 {
    colours().iter().position(|x| *x == c).unwrap_or(0) as i32
}

pub fn colour_from_index(i: i32) -> Option<NookColour> {
    usize::try_from(i)
        .ok()
        .and_then(|i| colours().get(i).copied())
}

pub const ICON_SIZES: [(IconSize, &str); 3] = [
    (IconSize::Small, "Small"),
    (IconSize::Medium, "Medium"),
    (IconSize::Large, "Large"),
];

/// "Sort by"'s choices: "My own order" only for a group nook (a folder view has no order of
/// its own).
pub fn sorts(group: bool) -> Vec<(SortOrder, &'static str)> {
    let mut v = Vec::new();
    if group {
        v.push((SortOrder::Manual, "My own order"));
    }
    v.extend([
        (SortOrder::Name, "Name"),
        (SortOrder::Type, "Type"),
        (SortOrder::DateModified, "Date modified"),
    ]);
    v
}

/// "Keep tidy"'s choices, with the menu's words: Off, then "New documents" and the rest, in
/// 0.1.4's order.
pub fn collects() -> Vec<(Option<Category>, String)> {
    const CATEGORIES: [Category; 7] = [
        Category::Apps,
        Category::Folders,
        Category::Documents,
        Category::Pictures,
        Category::Media,
        Category::Installers,
        Category::Other,
    ];
    std::iter::once((None, "Off".to_owned()))
        .chain(CATEGORIES.into_iter().map(|c| {
            (
                Some(c),
                format!("New {}", nookery_core::tidy::title(c).to_lowercase()),
            )
        }))
        .collect()
}

/// "Find in nooks": the places in `items` whose names hold `query` (ignoring case), names
/// that start with it first, then those whose nook's title holds it; each group in the
/// order sent. An empty query gives them all. At most [`FIND_MAX`].
pub fn find(items: &[nookery_ipc::FindItem], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    let mut starts = Vec::new();
    let mut holds = Vec::new();
    let mut in_nook = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let name = item.name.to_lowercase();
        if name.starts_with(&q) {
            starts.push(i);
        } else if name.contains(&q) {
            holds.push(i);
        } else if item.nook.to_lowercase().contains(&q) {
            in_nook.push(i);
        }
    }
    starts.extend(holds);
    starts.extend(in_nook);
    starts.truncate(FIND_MAX);
    starts
}

/// The most items "Find in nooks" lists.
pub const FIND_MAX: usize = 200;

/// What "Find in nooks" says when nothing is listed.
pub fn find_empty_text(items: usize, query: &str) -> String {
    if items == 0 {
        "Your nooks are empty.".to_owned()
    } else if query.trim().is_empty() {
        String::new()
    } else {
        "No item in your nooks has that in its name.".to_owned()
    }
}

/// What a nook's page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct NookPage {
    pub id: String,
    pub title: String,
    pub group: bool,
    /// A folder view's folder ("" for a group nook).
    pub folder: String,
    pub look: Look,
    pub colour: NookColour,
    pub transparency: u8,
    /// Index into [`ICON_SIZES`].
    pub icon_size: usize,
    /// Index into [`sorts`] for this nook.
    pub sort: usize,
    /// Index into [`collects`].
    pub collects: usize,
    /// Auto-sort rules as the page shows them ("" for a folder view).
    pub rules: String,
    pub rolled_up: bool,
    pub delete_title: String,
    pub delete_body: String,
}

pub fn nook_page(n: &NookSummary) -> NookPage {
    let group = n.kind == NookKind::Group;
    // A folder view saved with "My own order" sorts by name, as its menu shows.
    let sort = if !group && n.sort == SortOrder::Manual {
        SortOrder::Name
    } else {
        n.sort
    };
    NookPage {
        id: n.id.clone(),
        title: n.title.clone(),
        group,
        folder: if group {
            String::new()
        } else {
            n.folder.clone().unwrap_or_default()
        },
        look: n.look,
        colour: n.colour,
        transparency: n.transparency,
        icon_size: ICON_SIZES
            .iter()
            .position(|(s, _)| *s == n.icon_size)
            .unwrap_or(1),
        sort: sorts(group)
            .iter()
            .position(|(s, _)| *s == sort)
            .unwrap_or(0),
        collects: if group {
            collects()
                .iter()
                .position(|(c, _)| *c == n.collects)
                .unwrap_or(0)
        } else {
            0
        },
        rules: if group {
            nookery_core::rules::rules_text(&n.sort_rules)
        } else {
            String::new()
        },
        rolled_up: n.rolled_up,
        delete_title: nookery_core::words::delete_title(&n.title),
        delete_body: nookery_core::words::delete_body(n.kind, n.items),
    }
}

pub fn nook_pages(s: &Status) -> Vec<NookPage> {
    s.nooks.iter().map(nook_page).collect()
}

/// The transparency slider's value as words: "45% see-through".
pub fn transparency_words(percent: u8) -> String {
    format!("{percent}% see-through")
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

fn strings<'a>(items: impl IntoIterator<Item = &'a str>) -> slint::ModelRc<slint::SharedString> {
    let v: Vec<slint::SharedString> = items.into_iter().map(Into::into).collect();
    slint::ModelRc::new(VecModel::from(v))
}

fn cards(v: &[LookCard]) -> slint::ModelRc<ui::LookCard> {
    let v: Vec<ui::LookCard> = v.iter().map(ui::LookCard::from).collect();
    slint::ModelRc::new(VecModel::from(v))
}

/// The colours' swatches for the page, with their names.
pub fn colour_swatches() -> Vec<ui::ColourSwatch> {
    colours()
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let sw = swatch(&c);
            let (from, to) = swatch_stops(sw);
            ui::ColourSwatch {
                index: i as i32,
                name: swatch_name(c).into(),
                from: color(from),
                to: color(to),
                plain: sw == Swatch::Plain,
            }
        })
        .collect()
}

impl From<&NookPage> for ui::NookDetail {
    fn from(p: &NookPage) -> ui::NookDetail {
        ui::NookDetail {
            id: p.id.as_str().into(),
            title: p.title.as_str().into(),
            group: p.group,
            folder: p.folder.as_str().into(),
            look: look_index(p.look),
            colour: colour_index(p.colour),
            transparency: i32::from(p.transparency),
            icon_size: p.icon_size as i32,
            sorts: strings(sorts(p.group).into_iter().map(|(_, l)| l)),
            sort: p.sort as i32,
            collects: p.collects as i32,
            rules: p.rules.as_str().into(),
            rolled_up: p.rolled_up,
            delete_title: p.delete_title.as_str().into(),
            delete_body: p.delete_body.as_str().into(),
            looks_dark: cards(&looks_in(p.colour, p.transparency, true)),
            looks_light: cards(&looks_in(p.colour, p.transparency, false)),
        }
    }
}

/// The page's fixed choices: icon sizes and Keep tidy's.
pub fn icon_size_names() -> slint::ModelRc<slint::SharedString> {
    strings(ICON_SIZES.iter().map(|(_, l)| *l))
}

pub fn collects_names() -> slint::ModelRc<slint::SharedString> {
    let names = collects();
    strings(names.iter().map(|(_, l)| l.as_str()))
}

/// Brings `model` to `pages`, replacing only the pages that changed (`last` is what the model
/// holds), so the page on show keeps its controls and their state.
pub fn sync_pages(
    model: &VecModel<ui::NookDetail>,
    last: &mut Vec<NookPage>,
    pages: Vec<NookPage>,
) {
    let same_ids = last.len() == pages.len() && last.iter().zip(&pages).all(|(a, b)| a.id == b.id);
    if !same_ids {
        model.set_vec(pages.iter().map(ui::NookDetail::from).collect::<Vec<_>>());
    } else {
        for (i, (old, new)) in last.iter().zip(&pages).enumerate() {
            if old != new {
                model.set_row_data(i, ui::NookDetail::from(new));
            }
        }
    }
    *last = pages;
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
    page == GENERAL || page == ABOUT || page == LICENCES || rows.iter().any(|r| r.id == page)
}

/// The pages that aren't a nook's.
pub const GENERAL: &str = "general";
pub const ABOUT: &str = "about";

/// The longest title the main process keeps.
pub const MAX_TITLE: usize = 256;

/// A title as the main process keeps it (its `clean_title`): one line, trimmed, at most
/// [`MAX_TITLE`] characters. Asking for anything else would only be changed there.
pub fn clean_title(title: &str) -> String {
    let one_line: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line
        .trim()
        .chars()
        .take(MAX_TITLE)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// What a title box may hold while it's typed in: at most [`MAX_TITLE`] characters. `None`
/// if `text` is within it.
pub fn limit_title(text: &str) -> Option<String> {
    (text.chars().count() > MAX_TITLE).then(|| text.chars().take(MAX_TITLE).collect())
}

/// A nook's looks as the page last asked for them, shown until a `Status` says the same, so
/// a `Status` that answers an earlier step (a slider's, say) doesn't move the control back.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Ahead {
    pub look: Option<Look>,
    pub colour: Option<NookColour>,
    pub transparency: Option<u8>,
}

impl Ahead {
    fn is_empty(&self) -> bool {
        *self == Ahead::default()
    }
}

/// Puts what's asked ahead into `pages`; what a page already shows is no longer held, and
/// nor is anything for a nook that is gone.
pub fn hold_ahead(ahead: &mut std::collections::HashMap<String, Ahead>, pages: &mut [NookPage]) {
    fn hold<T: PartialEq + Copy>(asked: &mut Option<T>, shown: &mut T) {
        if let Some(v) = *asked {
            if *shown == v {
                *asked = None;
            } else {
                *shown = v;
            }
        }
    }
    ahead.retain(|id, a| {
        let Some(page) = pages.iter_mut().find(|p| p.id == *id) else {
            return false;
        };
        hold(&mut a.look, &mut page.look);
        hold(&mut a.colour, &mut page.colour);
        hold(&mut a.transparency, &mut page.transparency);
        !a.is_empty()
    });
}

/// Which of the Tidy window's states it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TidyState {
    /// What Tidy will do: there is something loose.
    Plan,
    /// Nothing is loose.
    AlreadyTidy,
    /// "All tidy", after Tidy ran.
    Done,
    /// Clearpane Nooks 0.1.4 is installed: Welcome says so, with the import offer.
    Guard,
    /// No `Status` yet: nothing is said until the main process has said how things stand.
    Waiting,
}

impl TidyState {
    pub fn name(self) -> &'static str {
        match self {
            TidyState::Plan => "plan",
            TidyState::AlreadyTidy => "tidy",
            TidyState::Done => "done",
            TidyState::Guard => "guard",
            TidyState::Waiting => "wait",
        }
    }
}

/// What Tidy (or Welcome) shows for `status`: `done` once its Tidy has run.
#[derive(Debug, Clone, PartialEq)]
pub struct TidyView {
    pub state: TidyState,
    pub body: String,
    /// Each category: its title, its count and its tint.
    pub rows: Vec<(String, usize, Argb)>,
    pub note: String,
    pub can_undo: bool,
    /// Guard mode's sections: each one's words, or empty when it isn't shown.
    pub import: String,
    pub copy_taken: String,
    pub leftovers: String,
    /// Guard mode's About line (Settings, with its About page, can't open meanwhile), or
    /// empty.
    pub about: String,
}

/// What Tidy (or Welcome) shows: `status` is the latest, `None` before the first.
pub fn tidy_view(status: Option<&Status>, welcome: bool, done: bool) -> TidyView {
    let empty = TidyView {
        state: TidyState::Plan,
        body: String::new(),
        rows: Vec::new(),
        note: String::new(),
        can_undo: false,
        import: String::new(),
        copy_taken: String::new(),
        leftovers: String::new(),
        about: String::new(),
    };
    let Some(status) = status else {
        return TidyView {
            state: TidyState::Waiting,
            ..empty
        };
    };
    let plan = &status.tidy;
    if let Some(old) = status.old_nooks {
        return TidyView {
            state: TidyState::Guard,
            body: words::GUARD_BODY.to_owned(),
            import: if old.import_available && !old.copy_taken {
                words::IMPORT_EXPLANATION.to_owned()
            } else {
                String::new()
            },
            // Copying again is part of the import: offered only while it's available.
            copy_taken: if old.import_available && old.copy_taken {
                words::COPY_TAKEN.to_owned()
            } else {
                String::new()
            },
            leftovers: if old.leftovers > 0 {
                words::leftovers(old.leftovers)
            } else {
                String::new()
            },
            about: words::about(&status.version),
            ..empty
        };
    }
    if done {
        return TidyView {
            state: TidyState::Done,
            body: words::tidy_done_body(status.claimed, status.nooks.len()),
            rows: Vec::new(),
            note: words::tidy_tips(status.start_with_windows),
            can_undo: status.can_undo,
            ..empty
        };
    }
    if plan.loose == 0 {
        return TidyView {
            state: TidyState::AlreadyTidy,
            body: words::already_tidy_body(welcome),
            rows: Vec::new(),
            note: String::new(),
            can_undo: false,
            ..empty
        };
    }
    TidyView {
        state: TidyState::Plan,
        body: words::tidy_plan_body(plan.loose, welcome),
        rows: plan
            .rows
            .iter()
            .map(|&(c, n)| {
                (
                    nookery_core::tidy::title(c).to_owned(),
                    n,
                    tints::base(nookery_core::tidy::tint(c)),
                )
            })
            .collect(),
        note: words::tidy_note(plan.shared),
        can_undo: false,
        ..empty
    }
}

/// A plan row, for the `.slint` model.
pub fn tidy_row((title, count, tint): &(String, usize, Argb)) -> ui::TidyRow {
    ui::TidyRow {
        title: title.as_str().into(),
        count: i32::try_from(*count).unwrap_or(i32::MAX),
        swatch: color(*tint),
    }
}

// ---- third-party licences ----------------------------------------------------------------------

/// `THIRD-PARTY-NOTICES.txt` (written by `tools/notices`), built in.
pub const NOTICES: &str = include_str!("../../../THIRD-PARTY-NOTICES.txt");

/// Settings' third-party licences page (About's "Third-party licenses").
pub const LICENCES: &str = "licences";

/// One package in the notices: its name, version and licence, and the section with its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub name: String,
    pub version: String,
    pub licence: String,
    pub section: usize,
}

/// The notices file read back: every package, in name order, and each section's text. Each
/// section starts with a line of `=`, then `Licence: …`, `Packages: name version, …`, a line
/// of `-`, and the text.
pub fn notices(file: &str) -> (Vec<Notice>, Vec<String>) {
    let file = file.replace("\r\n", "\n");
    let is_rule = |line: &str, c: char| line.len() >= 70 && line.chars().all(|x| x == c);
    let mut packages = Vec::new();
    let mut texts = Vec::new();
    let mut lines = file.lines().peekable();
    while let Some(line) = lines.next() {
        if !is_rule(line, '=') {
            continue;
        }
        let licence = lines.next().and_then(|l| l.strip_prefix("License: "));
        let names = lines.next().and_then(|l| l.strip_prefix("Packages: "));
        let (Some(licence), Some(names)) = (licence, names) else {
            continue;
        };
        if !lines.next().is_some_and(|l| is_rule(l, '-')) {
            continue;
        }
        let mut text = Vec::new();
        while let Some(next) = lines.peek() {
            if is_rule(next, '=') {
                break;
            }
            text.push(lines.next().unwrap_or_default());
        }
        let section = texts.len();
        texts.push(text.join("\n").trim_matches('\n').to_owned());
        for package in names.split(", ") {
            let (name, version) = package.rsplit_once(' ').unwrap_or((package, ""));
            packages.push(Notice {
                name: name.to_owned(),
                version: version.to_owned(),
                licence: licence.to_owned(),
                section,
            });
        }
    }
    packages.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    (packages, texts)
}

/// A package's row, for the `.slint` model.
pub fn licence_row(n: &Notice) -> ui::LicenceRow {
    ui::LicenceRow {
        name: n.name.as_str().into(),
        version: n.version.as_str().into(),
        licence: n.licence.as_str().into(),
        section: i32::try_from(n.section).unwrap_or(i32::MAX),
    }
}

/// Setup's "License and notices" view: Nookery's own licence, then each package and its
/// licence by name. The texts themselves are in `THIRD-PARTY-NOTICES.txt` in the install
/// folder (one long text is slow in the software renderer).
pub fn setup_licence_text() -> String {
    let (packages, _) = notices(NOTICES);
    let mut out = String::from(
        "Nookery is free software under the MIT license.\n\n\
         It is built from these open-source packages, each under its own license. Their full \
         license texts are in THIRD-PARTY-NOTICES.txt in Nookery's folder, and in Settings › \
         About.\n\n",
    );
    for p in &packages {
        out += &format!("{} {} ({})\n", p.name, p.version, p.licence);
    }
    out
}
