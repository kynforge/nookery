//! What one nook window shows and where: the layout of its title, list and banner, hit
//! testing, scrolling, selection and the keyboard, the peek rules, the roll animation's
//! curve, and the tint colours. The window and the renderer both read one [`NookView`], so
//! what is drawn and what is clicked always agree. Everything is in device-independent
//! pixels (DIPs) from the window's top-left corner, and these are the window's own DIPs:
//! client pixels divided by the DPI scale of the monitor the window is on (96 DPI = 1.0).
//! They are not layout units, which use the system scale (see `displays` in the win crate).
//!
//! The layout mirrors 0.1.4's `NookWindow.xaml`: a 1 DIP frame, a 34 DIP title row, a
//! `ListBox` with `Padding` 4 holding a `WrapPanel` of `CellWidth` x `CellHeight` slots
//! (each item inset by its `Margin` 2), and a banner row of its own height at the bottom.
//! `WindowChrome` gives 6 DIP resize borders.
//!
//! 0.1.4 ran WPF's Fluent theme (`ThemeMode.System`, .NET 9+). Its `ListBox` template adds
//! no border or padding of its own (`Padding` 0 and `BorderThickness` 0 by default, with
//! `Padding` handed to the `ScrollViewer`), and its `ScrollViewer` puts the content grid
//! across both of its columns with the vertical bar on top in the second, so the bar
//! overlays the items and reserves no width when the list overflows. Sources: dotnet/wpf,
//! `src/Microsoft.DotNet.Wpf/src/Themes/PresentationFramework.Fluent/Styles/ListBox.xaml`
//! and `.../Styles/ScrollViewer.xaml`. So the columns never change with overflow.
//!
//! Mouse buttons by hit: a right-click on [`Hit::Title`], [`Hit::Empty`] or [`Hit::Banner`]
//! opens the nook's menu (0.1.4's `Root.MouseRightButtonUp`); a left-click on
//! [`Hit::Banner`] does nothing.
//!
//! A [`Notice`] ("Delete this nook?", a rename that failed) is drawn inside the nook, over
//! the list, and makes the nook modal until it is answered: only its buttons, Enter, Esc and
//! moving the nook by its title work. Resize borders are off while it shows (on purpose:
//! the notice is modal, and resizing isn't one of the ways out).

use crate::items::{ItemInfo, ItemMetrics};
use crate::model::{Nook, NookKind, Rect};
use crate::paths::{PathKey, PathSet, same};
use crate::snapping::Edges;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The frame's edge, inside the window.
pub const EDGE: f64 = 1.0;
pub const CORNER_RADIUS: f64 = 8.0;
/// `WindowChrome.ResizeBorderThickness`.
pub const RESIZE_BORDER: f64 = 6.0;
pub const TITLE_HEIGHT: f64 = ItemMetrics::TITLE_HEIGHT;
/// The title row's content margin (`Margin="12,0,8,0"`).
pub const TITLE_LEFT: f64 = 12.0;
pub const TITLE_RIGHT: f64 = 8.0;
/// The folder glyph (13 px Segoe Fluent Icons) and the space after it.
pub const FOLDER_GLYPH_WIDTH: f64 = 13.0;
pub const FOLDER_GLYPH_GAP: f64 = 8.0;
/// The chevron's clickable box: a 10 px glyph with `Padding="6,8"`, and `Margin` 4 before it.
pub const CHEVRON_WIDTH: f64 = 22.0;
pub const CHEVRON_HEIGHT: f64 = 28.0;
pub const CHEVRON_GAP: f64 = 4.0;
/// The `ListBox`'s padding and each item's margin.
pub const LIST_PADDING: f64 = 4.0;
pub const ITEM_MARGIN: f64 = 2.0;
/// The item template: its border, the gap above the icon, the gap above the label, and the
/// label's two 16 DIP lines.
pub const ITEM_BORDER: f64 = 1.0;
pub const ICON_TOP: f64 = 6.0;
pub const LABEL_GAP: f64 = 4.0;
pub const LABEL_LINE_HEIGHT: f64 = 16.0;
pub const LABEL_HEIGHT: f64 = 2.0 * LABEL_LINE_HEIGHT;
/// The amber "still on the desktop" badge, hanging off the icon's bottom-right corner.
pub const BADGE_SIZE: f64 = 14.0;
pub const BADGE_OVERHANG_X: f64 = 4.0;
pub const BADGE_OVERHANG_Y: f64 = 2.0;
/// The banner: `Padding="10,6"`, the "Hide them" button docked right with 8 before it.
pub const BANNER_PADDING_X: f64 = 10.0;
pub const BANNER_PADDING_Y: f64 = 6.0;
pub const BANNER_BUTTON_WIDTH: f64 = 76.0;
pub const BANNER_BUTTON_MIN_HEIGHT: f64 = 22.0;
pub const BANNER_BUTTON_GAP: f64 = 8.0;
pub const BANNER_BUTTON_TEXT: &str = "Hide them";
/// Banner text is 11.5 px Segoe UI. Until the renderer measures it, its height is estimated
/// from these.
pub const BANNER_LINE_HEIGHT: f64 = 15.0;
const BANNER_CHAR_WIDTH: f64 = 5.6;
/// The title editor: 13 px text with `Padding="4,2"` and a 1 DIP border, centred in the row.
pub const TITLE_EDIT_HEIGHT: f64 = 24.0;
/// A notice's buttons are drawn like the banner's: at least this wide, with this padding
/// around their text, and the banner's gap and height.
pub const NOTICE_BUTTON_MIN_WIDTH: f64 = BANNER_BUTTON_WIDTH;
const NOTICE_BUTTON_TEXT_PADDING: f64 = 20.0;
/// A notice's text sits this far inside its panel; its title is one line of 13 px
/// SemiBold, with a gap before the body (12 px, wrapped) and the body a gap above the buttons.
pub const NOTICE_PADDING: f64 = 12.0;
pub const NOTICE_TITLE_HEIGHT: f64 = 20.0;
pub const NOTICE_GAP: f64 = 4.0;
pub const NOTICE_BODY_GAP: f64 = 8.0;

/// The roll and peek animation: 170 ms, cubic ease-out.
pub const ROLL_DURATION: Duration = Duration::from_millis(170);
/// How long the pointer rests on (or stays off) a rolled-up nook before it peeks (or closes).
pub const PEEK_DELAY: Duration = Duration::from_millis(350);

/// One item as a nook shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewItem {
    pub info: ItemInfo,
    /// A shared shortcut Windows wouldn't let Nookery hide yet, so it also still shows on the
    /// desktop.
    pub still_on_desktop: bool,
}

/// What is under a point of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// Click to roll up or open (as the chevron), drag to move, right-click for the nook's menu.
    Title,
    Chevron,
    Item(usize),
    /// The list where there is no item (between items, in its padding, below the last).
    Empty,
    /// The banner, outside its button. A right-click here opens the nook's menu.
    Banner,
    BannerButton,
    /// A resize border.
    Edge(Edges),
    /// A notice's button.
    NoticeButton(usize),
    /// Anywhere below the title while a notice shows, outside its buttons.
    Notice,
    /// Outside the window.
    None,
}

/// The keys a nook's list handles. The window maps virtual-key codes to these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Space,
    Enter,
    Escape,
    Tab,
    A,
    F2,
    Delete,
    /// The menu key, or Shift+F10.
    Menu,
}

/// Something a key or click asks the window to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open(Vec<String>),
    /// Tab moves the keyboard focus out of the list.
    TabOut {
        back: bool,
    },
    /// Rename this item in place (F2).
    Rename(String),
    /// Send these items to the Recycle Bin (Delete).
    Recycle(Vec<String>),
    /// Show the menu for these items (the menu key or Shift+F10).
    ItemMenu(Vec<String>),
    /// Enter or Esc answered the notice: the button pressed, or `None` when Esc dismissed a
    /// notice with no cancel button.
    NoticeAnswer(Option<usize>),
}

/// A question or a failure drawn inside the nook, with its buttons in order. It covers the
/// list, so a rolled-up nook must open to show one and stay open until it is answered;
/// the window does that (Task 5 of the shell features plan), not the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    /// The button Enter presses. For a question that destroys something it is the safe
    /// one (Cancel), as 0.1.4's dialogs had it.
    pub default: usize,
    /// The button drawn accented, the primary one (0.1.4's `AccentButtonStyle`), which
    /// needn't be the default.
    pub accent: Option<usize>,
    /// The button Esc presses; with none, Esc dismisses the notice.
    pub cancel: Option<usize>,
}

/// A drag-to-select box. It starts where the press was in the content (so it stays put
/// when the list scrolls) and ends at the pointer, in the window.
#[derive(Debug, Clone)]
struct Marquee {
    from: (f64, f64),
    to: Option<(f64, f64)>,
    /// The selection when the box started.
    base: Vec<bool>,
    /// Ctrl was held: touched items toggle instead of joining.
    toggle: bool,
}

/// One nook window's state, as both the renderer and the input code see it.
#[derive(Debug, Clone)]
pub struct NookView {
    nook: Nook,
    items: Vec<ViewItem>,
    dark: bool,
    width: f64,
    height: f64,
    scroll: f64,
    hover: Option<usize>,
    selected: Vec<bool>,
    /// The item with the keyboard focus (WPF's focused `ListBoxItem`).
    focus: Option<usize>,
    /// Where Shift ranges start.
    anchor: Option<usize>,
    /// A press on one of several selected items, which selects it alone on release.
    deferred: Option<usize>,
    /// The selection a deferred select replaced, with the item it kept: a double-click on
    /// that item opens all of them, as Explorer does.
    before_release: Option<(usize, Vec<bool>)>,
    /// A drag-to-select box from a press on empty space.
    marquee: Option<Marquee>,
    /// The renderer's measurement of the banner text: (text, width, height).
    banner_measured: Option<(String, f64, f64)>,
    /// Where the pointer was last seen over the window, so hover follows layout changes.
    pointer: Option<(f64, f64)>,
    notice: Option<Notice>,
}

impl NookView {
    pub fn new(nook: &Nook, items: Vec<ViewItem>, dark: bool, width: f64, height: f64) -> Self {
        let n = items.len();
        let mut v = NookView {
            nook: nook.clone(),
            items,
            dark,
            width,
            height,
            scroll: 0.0,
            hover: None,
            selected: vec![false; n],
            focus: None,
            anchor: None,
            deferred: None,
            before_release: None,
            marquee: None,
            banner_measured: None,
            pointer: None,
            notice: None,
        };
        v.clamp_scroll();
        v
    }

    /// Takes a fresh nook and item list. Items are matched by path, as 0.1.4's
    /// `CollectionSync`, so selection, focus and hover stay with their items; items that left
    /// drop out.
    pub fn update(&mut self, nook: &Nook, items: Vec<ViewItem>) {
        let index: HashMap<&str, usize> = items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.info.path.as_str(), i))
            .collect();
        let remap = |i: Option<usize>| -> Option<usize> {
            i.and_then(|i| self.items.get(i))
                .and_then(|it| index.get(it.info.path.as_str()).copied())
        };
        let (hover, focus, anchor, deferred) = (
            remap(self.hover),
            remap(self.focus),
            remap(self.anchor),
            remap(self.deferred),
        );
        let mut selected = vec![false; items.len()];
        for (old, it) in self.items.iter().enumerate() {
            if self.selected[old]
                && let Some(&new) = index.get(it.info.path.as_str())
            {
                selected[new] = true;
            }
        }
        self.nook = nook.clone();
        self.items = items;
        self.selected = selected;
        self.hover = hover;
        self.focus = focus;
        self.anchor = anchor;
        self.deferred = deferred;
        self.before_release = None;
        self.marquee = None;
        self.layout_changed();
    }

    pub fn nook(&self) -> &Nook {
        &self.nook
    }

    pub fn items(&self) -> &[ViewItem] {
        &self.items
    }

    pub fn dark(&self) -> bool {
        self.dark
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    pub fn width(&self) -> f64 {
        self.width
    }

    pub fn height(&self) -> f64 {
        self.height
    }

    /// The window's size changed (a resize, or a frame of the roll animation).
    pub fn set_size(&mut self, width: f64, height: f64) {
        self.width = width;
        self.height = height;
        self.layout_changed();
    }

    /// After anything that moves items: keep the scroll in range and, if the pointer is
    /// over the window, hover whatever is now under it.
    fn layout_changed(&mut self) {
        self.clamp_scroll();
        if let Some((x, y)) = self.pointer {
            self.hover = self.item_under(x, y);
        }
        self.marquee_select();
    }

    pub fn metrics(&self) -> ItemMetrics {
        ItemMetrics::for_size(self.nook.icon_size)
    }

    // ---- layout --------------------------------------------------------------------------------

    fn inner_width(&self) -> f64 {
        nonneg(self.width - 2.0 * EDGE)
    }

    pub fn title_rect(&self) -> Rect {
        rect(EDGE, EDGE, self.inner_width(), TITLE_HEIGHT)
    }

    pub fn chevron_rect(&self) -> Rect {
        rect(
            self.width - EDGE - TITLE_RIGHT - CHEVRON_WIDTH,
            EDGE + (TITLE_HEIGHT - CHEVRON_HEIGHT) / 2.0,
            CHEVRON_WIDTH,
            CHEVRON_HEIGHT,
        )
    }

    /// The folder glyph before a folder nook's title.
    pub fn folder_glyph_rect(&self) -> Option<Rect> {
        (self.nook.kind == NookKind::Folder)
            .then(|| rect(EDGE + TITLE_LEFT, EDGE, FOLDER_GLYPH_WIDTH, TITLE_HEIGHT))
    }

    /// Where the title text goes (it ends in an ellipsis if it doesn't fit).
    pub fn title_text_rect(&self) -> Rect {
        let left = match self.folder_glyph_rect() {
            Some(g) => g.right() + FOLDER_GLYPH_GAP,
            None => EDGE + TITLE_LEFT,
        };
        let right = self.chevron_rect().x - CHEVRON_GAP;
        rect(left, EDGE, nonneg(right - left), TITLE_HEIGHT)
    }

    fn banner_height(&self) -> f64 {
        if self.banner().is_none() {
            return 0.0;
        }
        let text = self
            .measured_banner_text_height()
            .unwrap_or_else(|| self.estimated_banner_text_height());
        2.0 * BANNER_PADDING_Y + text.max(BANNER_BUTTON_MIN_HEIGHT)
    }

    fn estimated_banner_text_height(&self) -> f64 {
        let chars = self.banner().map_or(0, |b| b.chars().count()) as f64;
        let per_line = (self.banner_text_width() / BANNER_CHAR_WIDTH)
            .floor()
            .max(1.0);
        (chars / per_line).ceil().max(1.0) * BANNER_LINE_HEIGHT
    }

    /// The width the banner's text wraps in, for the renderer to measure it.
    pub fn banner_text_width(&self) -> f64 {
        nonneg(
            self.inner_width() - 2.0 * BANNER_PADDING_X - BANNER_BUTTON_WIDTH - BANNER_BUTTON_GAP,
        )
    }

    /// The renderer's measurement of the banner text at [`banner_text_width`](Self::banner_text_width),
    /// which replaces the estimate for as long as the text and that width stay the same.
    pub fn set_banner_text_height(&mut self, height: f64) {
        self.banner_measured = match self.banner() {
            Some(text) if height.is_finite() => {
                Some((text, self.banner_text_width(), nonneg(height)))
            }
            _ => None,
        };
        self.layout_changed();
    }

    fn measured_banner_text_height(&self) -> Option<f64> {
        let (text, width, height) = self.banner_measured.as_ref()?;
        let current = self.banner()?;
        (*text == current && *width == self.banner_text_width()).then_some(*height)
    }

    /// The row between the title and the banner that holds the list.
    pub fn list_rect(&self) -> Rect {
        let top = EDGE + TITLE_HEIGHT;
        let height = nonneg(self.height - 2.0 * EDGE - TITLE_HEIGHT - self.banner_height());
        rect(EDGE, top, self.inner_width(), height)
    }

    /// The banner across the bottom, when there is one. Like WPF's `Auto` row it keeps its
    /// height while the nook rolls up, so it slides out of sight below the frame.
    pub fn banner_rect(&self) -> Option<Rect> {
        self.banner()?;
        Some(rect(
            EDGE,
            self.list_rect().bottom(),
            self.inner_width(),
            self.banner_height(),
        ))
    }

    pub fn banner_button_rect(&self) -> Option<Rect> {
        let b = self.banner_rect()?;
        Some(rect(
            b.right() - BANNER_PADDING_X - BANNER_BUTTON_WIDTH,
            b.y + BANNER_PADDING_Y,
            BANNER_BUTTON_WIDTH,
            nonneg(b.height - 2.0 * BANNER_PADDING_Y),
        ))
    }

    /// Where the banner's text goes.
    pub fn banner_text_rect(&self) -> Option<Rect> {
        let b = self.banner_rect()?;
        Some(rect(
            b.x + BANNER_PADDING_X,
            b.y + BANNER_PADDING_Y,
            self.banner_text_width(),
            nonneg(b.height - 2.0 * BANNER_PADDING_Y),
        ))
    }

    /// The list's scrolling area: items are drawn clipped to it and hit only inside it.
    pub fn viewport(&self) -> Rect {
        let l = self.list_rect();
        rect(
            l.x + LIST_PADDING,
            l.y + LIST_PADDING,
            nonneg(l.width - 2.0 * LIST_PADDING),
            nonneg(l.height - 2.0 * LIST_PADDING),
        )
    }

    /// How many cells fit across (at least one, as a `WrapPanel`). The Fluent scrollbar
    /// overlays the items, so overflowing doesn't take a column away (see the module doc).
    pub fn columns(&self) -> usize {
        let fit = (self.viewport().width / self.metrics().cell_width + 1e-9).floor();
        if fit >= 1.0 { fit as usize } else { 1 }
    }

    fn rows(&self) -> usize {
        self.items.len().div_ceil(self.columns())
    }

    /// The height of all the rows.
    pub fn content_height(&self) -> f64 {
        self.rows() as f64 * self.metrics().cell_height
    }

    /// Item `i`'s cell, after scrolling, inset by the item margin: the part that highlights
    /// and is hit.
    pub fn item_rect(&self, i: usize) -> Rect {
        let m = self.metrics();
        let columns = self.columns();
        let (col, row) = (i % columns, i / columns);
        let v = self.viewport();
        rect(
            v.x + col as f64 * m.cell_width + ITEM_MARGIN,
            v.y + row as f64 * m.cell_height - self.scroll + ITEM_MARGIN,
            m.cell_width - 2.0 * ITEM_MARGIN,
            m.cell_height - 2.0 * ITEM_MARGIN,
        )
    }

    /// Item `i`'s icon, centred at the top of its item.
    pub fn icon_rect(&self, i: usize) -> Rect {
        let item = self.item_rect(i);
        let px = self.metrics().icon_pixels as f64;
        rect(
            item.x + (item.width - px) / 2.0,
            item.y + ITEM_BORDER + ICON_TOP,
            px,
            px,
        )
    }

    /// Item `i`'s label: two lines, centred, `CellWidth - 8` wide.
    pub fn label_rect(&self, i: usize) -> Rect {
        let item = self.item_rect(i);
        let icon = self.icon_rect(i);
        let width = self.metrics().cell_width - 8.0;
        rect(
            item.x + (item.width - width) / 2.0,
            icon.bottom() + LABEL_GAP,
            width,
            LABEL_HEIGHT,
        )
    }

    /// Item `i`'s "still on the desktop" badge.
    pub fn badge_rect(&self, i: usize) -> Rect {
        let icon = self.icon_rect(i);
        rect(
            icon.right() - BADGE_SIZE + BADGE_OVERHANG_X,
            icon.bottom() - BADGE_SIZE + BADGE_OVERHANG_Y,
            BADGE_SIZE,
            BADGE_SIZE,
        )
    }

    // ---- hit testing ---------------------------------------------------------------------------

    /// What is at (`x`, `y`). Resize borders come first; a rolled-up nook (peeking or not)
    /// only resizes left and right, as 0.1.4's `SnapRect`.
    pub fn hit(&self, x: f64, y: f64) -> Hit {
        if !(x >= 0.0 && y >= 0.0 && x < self.width && y < self.height) {
            return Hit::None;
        }
        if self.notice.is_some() {
            return self.notice_hit(x, y);
        }
        let mut edges = Edges::NONE;
        if x < RESIZE_BORDER {
            edges = edges | Edges::LEFT;
        } else if x >= self.width - RESIZE_BORDER {
            edges = edges | Edges::RIGHT;
        }
        if !self.nook.rolled_up {
            if y < RESIZE_BORDER {
                edges = edges | Edges::TOP;
            } else if y >= self.height - RESIZE_BORDER {
                edges = edges | Edges::BOTTOM;
            }
        }
        if edges != Edges::NONE {
            return Hit::Edge(edges);
        }

        if y < self.title_rect().bottom() {
            return if contains(self.chevron_rect(), x, y) {
                Hit::Chevron
            } else {
                Hit::Title
            };
        }
        if self.banner_rect().is_some_and(|b| contains(b, x, y)) {
            let on_button = self.banner_button_rect().is_some_and(|b| contains(b, x, y));
            return if on_button {
                Hit::BannerButton
            } else {
                Hit::Banner
            };
        }
        match self.item_at(x, y) {
            Some(i) => Hit::Item(i),
            None => Hit::Empty,
        }
    }

    /// The item at (`x`, `y`), if the point is inside the viewport and on an item.
    pub fn item_at(&self, x: f64, y: f64) -> Option<usize> {
        let v = self.viewport();
        if !contains(v, x, y) {
            return None;
        }
        let m = self.metrics();
        let col = ((x - v.x) / m.cell_width).floor();
        let row = ((y - v.y + self.scroll) / m.cell_height).floor();
        if col < 0.0 || row < 0.0 || col as usize >= self.columns() {
            return None;
        }
        let i = row as usize * self.columns() + col as usize;
        (i < self.items.len() && contains(self.item_rect(i), x, y)).then_some(i)
    }

    // ---- scrolling -----------------------------------------------------------------------------

    pub fn scroll(&self) -> f64 {
        self.scroll
    }

    pub fn max_scroll(&self) -> f64 {
        nonneg(self.content_height() - self.viewport().height)
    }

    /// Scrolls by `dips` (positive is down), within `[0, max_scroll]`.
    pub fn scroll_by(&mut self, dips: f64) {
        if dips.is_finite() {
            self.scroll += dips;
        }
        self.layout_changed();
    }

    fn clamp_scroll(&mut self) {
        self.scroll = nonneg(self.scroll.min(self.max_scroll()));
    }

    /// Scrolls just enough to show item `i` whole, as WPF's `BringIntoView`.
    pub fn scroll_into_view(&mut self, i: usize) {
        if i >= self.items.len() {
            return;
        }
        let (item, v) = (self.item_rect(i), self.viewport());
        if item.y < v.y {
            self.scroll -= v.y - item.y;
        } else if item.bottom() > v.bottom() {
            self.scroll += (item.bottom() - v.bottom()).min(item.y - v.y);
        }
        self.layout_changed();
    }

    // ---- hover ---------------------------------------------------------------------------------

    pub fn hovered(&self) -> Option<usize> {
        self.hover
    }

    pub fn set_hover(&mut self, i: Option<usize>) {
        self.hover = i.filter(|&i| i < self.items.len());
    }

    fn item_under(&self, x: f64, y: f64) -> Option<usize> {
        match self.hit(x, y) {
            Hit::Item(i) => Some(i),
            _ => None,
        }
    }

    /// The pointer moved to (`x`, `y`); true when the hovered item changed. The position is
    /// kept, so the hover follows updates, scrolling and resizing until
    /// [`pointer_left`](Self::pointer_left).
    pub fn hover_at(&mut self, x: f64, y: f64) -> bool {
        self.pointer = Some((x, y));
        let now = self.item_under(x, y);
        let changed = now != self.hover;
        self.hover = now;
        changed
    }

    /// The pointer left the window; true when an item was hovered.
    pub fn pointer_left(&mut self) -> bool {
        self.pointer = None;
        self.hover.take().is_some()
    }

    // ---- selection -----------------------------------------------------------------------------

    pub fn is_selected(&self, i: usize) -> bool {
        self.selected.get(i).copied().unwrap_or(false)
    }

    pub fn focused(&self) -> Option<usize> {
        self.focus
    }

    /// The selected items' paths, in the nook's order.
    pub fn selected_paths(&self) -> Vec<String> {
        self.items
            .iter()
            .zip(&self.selected)
            .filter(|(_, s)| **s)
            .map(|(it, _)| it.info.path.clone())
            .collect()
    }

    fn select_only(&mut self, i: usize) {
        self.selected.iter_mut().for_each(|s| *s = false);
        self.selected[i] = true;
    }

    /// Where a Shift range starts: the anchor, else (as WPF's `ListBox.MakeAnchorSelection`)
    /// the last selected item, else the first item. Without a record of the order items
    /// were selected in, "last" is the last in the nook's order.
    fn range_anchor(&self) -> usize {
        self.anchor
            .filter(|&a| a < self.items.len())
            .or_else(|| self.selected.iter().rposition(|s| *s))
            .unwrap_or(0)
    }

    fn select_range(&mut self, from: usize, to: usize, keep: bool) {
        if !keep {
            self.selected.iter_mut().for_each(|s| *s = false);
        }
        let (a, b) = (from.min(to), from.max(to));
        for s in &mut self.selected[a..=b] {
            *s = true;
        }
    }

    /// The left button went down on item `i` (or on no item), as a `ListBox` with
    /// `SelectionMode="Extended"`: a click selects one, Ctrl toggles, Shift selects from the
    /// anchor. Pressing one of several selected items without a modifier keeps the selection
    /// (so they can be dragged together) and selects it alone on [`release`](Self::release).
    /// A press on no item clears the selection unless Ctrl or Shift is held, as on the
    /// desktop.
    pub fn click(&mut self, i: Option<usize>, ctrl: bool, shift: bool) {
        self.deferred = None;
        self.before_release = None;
        if self.notice.is_some() {
            return;
        }
        let Some(i) = i.filter(|&i| i < self.items.len()) else {
            if !ctrl && !shift {
                self.selected.iter_mut().for_each(|s| *s = false);
            }
            return;
        };
        let count = self.selected.iter().filter(|s| **s).count();
        if !ctrl && !shift && self.selected[i] && count > 1 {
            self.deferred = Some(i);
            return;
        }
        if shift {
            let anchor = self.range_anchor();
            self.anchor = Some(anchor);
            self.select_range(anchor, i, ctrl);
        } else if ctrl {
            self.selected[i] = !self.selected[i];
            self.anchor = Some(i);
        } else {
            self.select_only(i);
            self.anchor = Some(i);
        }
        self.focus = Some(i);
    }

    /// The left button came up: finishes a deferred select.
    pub fn release(&mut self) {
        self.marquee = None;
        if let Some(i) = self.deferred.take().filter(|&i| i < self.items.len()) {
            self.before_release = Some((i, self.selected.clone()));
            self.select_only(i);
            self.focus = Some(i);
            self.anchor = Some(i);
        }
    }

    /// A drag of the pressed item started (0.1.4's `OnListMouseMove`): there's no deferred
    /// select to finish.
    pub fn drag_started(&mut self) {
        self.deferred = None;
    }

    /// A right-click on item `i` (0.1.4's `OnListRightClick`): it becomes the selection
    /// unless it is already part of it. The anchor stays where it was.
    pub fn context_select(&mut self, i: usize) {
        self.deferred = None;
        if self.notice.is_none() && i < self.items.len() && !self.selected[i] {
            self.select_only(i);
        }
    }

    /// A double-click on item `i` opens it. If its first click narrowed a selection down to
    /// it (see [`release`](Self::release)), that selection comes back and all of it opens, as
    /// a double-click on one of several selected files does in Explorer.
    pub fn double_click(&mut self, i: usize) -> Option<Action> {
        self.deferred = None;
        let before = self.before_release.take();
        if self.notice.is_some() {
            return None;
        }
        let item = self.items.get(i)?;
        if let Some((kept, selected)) = before
            && kept == i
            && selected.len() == self.items.len()
            && selected[i]
        {
            self.selected = selected;
            return Some(Action::Open(self.selected_paths()));
        }
        Some(Action::Open(vec![item.info.path.clone()]))
    }

    // ---- drag-to-select ------------------------------------------------------------------------

    /// The left button went down on empty space at (`x`, `y`): as on the desktop, the
    /// selection clears (unless Ctrl or Shift is held) and dragging from here draws a box
    /// that selects every item it touches. With Ctrl the box toggles items; with Shift it
    /// adds them. The box shows once [`marquee_to`](Self::marquee_to) moves it.
    pub fn marquee_start(&mut self, x: f64, y: f64, ctrl: bool, shift: bool) {
        self.click(None, ctrl, shift);
        if self.notice.is_some() {
            return;
        }
        self.marquee = Some(Marquee {
            from: (x, y + self.scroll),
            to: None,
            base: self.selected.clone(),
            toggle: ctrl,
        });
    }

    /// The pointer moved to (`x`, `y`) while drawing the box.
    pub fn marquee_to(&mut self, x: f64, y: f64) {
        if let Some(m) = &mut self.marquee {
            m.to = Some((x, y));
            self.marquee_select();
        }
    }

    /// The box, in the window's DIPs, while one shows. It may reach past the viewport; the
    /// renderer clips it.
    pub fn marquee_rect(&self) -> Option<Rect> {
        let m = self.marquee.as_ref()?;
        let (tx, ty) = m.to?;
        let (fx, fy) = (m.from.0, m.from.1 - self.scroll);
        Some(rect(
            fx.min(tx),
            fy.min(ty),
            (tx - fx).abs(),
            (ty - fy).abs(),
        ))
    }

    /// Ends the box (the button came up, or the window lost the mouse), keeping what it
    /// selected.
    pub fn marquee_end(&mut self) {
        self.marquee = None;
    }

    /// Selects what the box touches, over the selection it started from.
    fn marquee_select(&mut self) {
        let Some(r) = self.marquee_rect() else {
            return;
        };
        let Some(m) = &self.marquee else {
            return;
        };
        if m.base.len() != self.items.len() {
            return;
        }
        let (base, toggle) = (m.base.clone(), m.toggle);
        let mut last = None;
        for (i, was) in base.into_iter().enumerate() {
            // Items scrolled out of sight count too: the box reaches them in the list.
            let touched = r.intersects(&self.item_rect(i));
            self.selected[i] = if toggle {
                was != touched
            } else {
                was || touched
            };
            if touched {
                last = Some(i);
            }
        }
        if let Some(i) = last {
            self.focus = Some(i);
            self.anchor = Some(i);
        }
    }

    // ---- keyboard ------------------------------------------------------------------------------

    /// A key pressed while the list has the keyboard focus. Arrows move by one item or one
    /// row and stop at the ends. Left and Right stay within a row, as WPF's directional
    /// navigation in a `WrapPanel` does (it never wraps to the next row); Down from an item
    /// with nothing below goes to the last item when that is on a later row. Shift extends from the anchor, Ctrl moves the focus only.
    /// Home and End go to the ends. Space selects the focused item (Ctrl+Space toggles it),
    /// Ctrl+A selects all, Esc clears, Enter opens the selection, Tab leaves the list.
    ///
    /// F2 renames the focused item if it is selected, else the first selected one; Delete
    /// recycles the selection and the menu key opens its menu. While a notice shows, only
    /// Enter (its default button) and Esc (its cancel button) do anything.
    pub fn key(&mut self, key: Key, ctrl: bool, shift: bool) -> Option<Action> {
        if let Some(notice) = &self.notice {
            return match key {
                Key::Enter => Some(Action::NoticeAnswer(Some(notice.default))),
                Key::Escape => Some(Action::NoticeAnswer(notice.cancel)),
                _ => None,
            };
        }
        let n = self.items.len();
        let target = |focus: Option<usize>| -> Option<usize> {
            if n == 0 {
                return None;
            }
            let columns = self.columns();
            let Some(f) = focus.filter(|&f| f < n) else {
                return Some(if matches!(key, Key::End) { n - 1 } else { 0 });
            };
            Some(match key {
                Key::Left if f % columns > 0 => f - 1,
                Key::Right if f % columns + 1 < columns && f + 1 < n => f + 1,
                Key::Left | Key::Right => f,
                Key::Up => f.checked_sub(columns).unwrap_or(f),
                Key::Down if f + columns < n => f + columns,
                // Nothing directly below: the last item, if it's on a later row.
                Key::Down if f / columns < (n - 1) / columns => n - 1,
                Key::Down => f,
                Key::Home => 0,
                Key::End => n - 1,
                _ => f,
            })
        };
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End => {
                let to = target(self.focus)?;
                if shift {
                    let anchor = self.range_anchor();
                    self.anchor = Some(anchor);
                    self.select_range(anchor, to, ctrl);
                } else if !ctrl {
                    self.select_only(to);
                    self.anchor = Some(to);
                }
                self.focus = Some(to);
                self.scroll_into_view(to);
                None
            }
            Key::Space => {
                let f = self.focus.filter(|&f| f < n)?;
                if ctrl {
                    self.selected[f] = !self.selected[f];
                } else {
                    self.select_only(f);
                }
                self.anchor = Some(f);
                None
            }
            Key::A => {
                if ctrl {
                    self.selected.iter_mut().for_each(|s| *s = true);
                }
                None
            }
            Key::Escape => {
                self.selected.iter_mut().for_each(|s| *s = false);
                None
            }
            Key::Enter => {
                let paths = self.selected_paths();
                (!paths.is_empty()).then_some(Action::Open(paths))
            }
            Key::Tab => Some(Action::TabOut { back: shift }),
            Key::F2 => {
                let i = self
                    .focus
                    .filter(|&f| self.is_selected(f))
                    .or_else(|| self.selected.iter().position(|s| *s))?;
                Some(Action::Rename(self.items[i].info.path.clone()))
            }
            Key::Delete => {
                let paths = self.selected_paths();
                (!paths.is_empty()).then_some(Action::Recycle(paths))
            }
            Key::Menu => {
                let paths = self.selected_paths();
                (!paths.is_empty()).then_some(Action::ItemMenu(paths))
            }
        }
    }

    // ---- drops and editors -----------------------------------------------------------------------

    /// Where a drop at (`x`, `y`) goes in the nook's order (0.1.4's `DropIndex`): past the
    /// middle of an item means after it. `None` off the items (empty space, the title).
    pub fn drop_index(&self, x: f64, y: f64) -> Option<usize> {
        let i = match self.hit(x, y) {
            Hit::Item(i) => i,
            _ => return None,
        };
        let r = self.item_rect(i);
        Some(if x - r.x > r.width / 2.0 { i + 1 } else { i })
    }

    /// The index of the item at `path`, compared ignoring case.
    pub fn index_of(&self, path: &str) -> Option<usize> {
        self.items.iter().position(|it| same(&it.info.path, path))
    }

    /// Where item `i`'s rename editor goes, after scrolling: over its label, as 0.1.4's
    /// `TextBox` took the label's place in the item template.
    pub fn label_edit_rect(&self, i: usize) -> Rect {
        self.label_rect(i)
    }

    /// Where the title's rename editor goes: across the title text, centred in the row.
    pub fn title_edit_rect(&self) -> Rect {
        let text = self.title_text_rect();
        let height = TITLE_EDIT_HEIGHT.min(TITLE_HEIGHT);
        rect(
            text.x,
            EDGE + (TITLE_HEIGHT - height) / 2.0,
            text.width,
            height,
        )
    }

    // ---- notices -------------------------------------------------------------------------------

    /// Shows a notice (or, with `None`, takes it away). The window clears it once answered.
    pub fn set_notice(&mut self, notice: Option<Notice>) {
        self.notice = notice;
        self.deferred = None;
        if self.notice.is_some() {
            self.hover = None;
        }
        self.layout_changed();
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// The notice's panel: everything below the title, over the list and the banner.
    pub fn notice_rect(&self) -> Option<Rect> {
        self.notice.as_ref()?;
        let top = EDGE + TITLE_HEIGHT;
        Some(rect(
            EDGE,
            top,
            self.inner_width(),
            nonneg(self.height - EDGE - top),
        ))
    }

    /// Notice button `i`. The buttons sit in a row at the bottom right of the panel, in
    /// order, with the banner's padding and gap; when the nook is too narrow they share the
    /// width evenly.
    pub fn notice_button_rect(&self, i: usize) -> Option<Rect> {
        let notice = self.notice.as_ref()?;
        let panel = self.notice_rect()?;
        let n = notice.buttons.len();
        if i >= n {
            return None;
        }
        let natural: Vec<f64> = notice
            .buttons
            .iter()
            .map(|b| {
                (b.chars().count() as f64 * BANNER_CHAR_WIDTH + NOTICE_BUTTON_TEXT_PADDING)
                    .max(NOTICE_BUTTON_MIN_WIDTH)
            })
            .collect();
        let gaps = BANNER_BUTTON_GAP * (n - 1) as f64;
        let room = nonneg(panel.width - 2.0 * BANNER_PADDING_X);
        let widths: Vec<f64> = if natural.iter().sum::<f64>() + gaps > room {
            vec![nonneg(room - gaps) / n as f64; n]
        } else {
            natural
        };
        let total: f64 = widths.iter().sum::<f64>() + gaps;
        let height = BANNER_BUTTON_MIN_HEIGHT.min(nonneg(panel.height - 2.0 * BANNER_PADDING_Y));
        let left = panel.right() - BANNER_PADDING_X - total;
        let x = left + widths[..i].iter().sum::<f64>() + BANNER_BUTTON_GAP * i as f64;
        Some(rect(
            x.max(panel.x),
            nonneg(panel.bottom() - BANNER_PADDING_Y - height).max(panel.y),
            widths[i],
            height,
        ))
    }

    /// The notice's title line, at the top of its panel.
    pub fn notice_title_rect(&self) -> Option<Rect> {
        let panel = self.notice_rect()?;
        Some(rect(
            panel.x + NOTICE_PADDING,
            panel.y + NOTICE_PADDING,
            nonneg(panel.width - 2.0 * NOTICE_PADDING),
            NOTICE_TITLE_HEIGHT.min(nonneg(panel.height - NOTICE_PADDING)),
        ))
    }

    /// The notice's body: below its title, down to a little above the buttons (or the
    /// panel's padding when it has none). Empty when the nook is too short for it.
    pub fn notice_body_rect(&self) -> Option<Rect> {
        let title = self.notice_title_rect()?;
        let panel = self.notice_rect()?;
        let top = title.bottom() + NOTICE_GAP;
        let bottom = match self.notice_button_rect(0) {
            Some(b) => b.y - NOTICE_BODY_GAP,
            None => panel.bottom() - NOTICE_PADDING,
        };
        Some(rect(title.x, top, title.width, nonneg(bottom - top)))
    }

    /// `hit` while a notice shows: the title still moves the nook (its chevron doesn't roll
    /// it), and everything below it is the notice or one of its buttons. There are no resize
    /// borders, on purpose.
    fn notice_hit(&self, x: f64, y: f64) -> Hit {
        if y < self.title_rect().bottom() {
            return Hit::Title;
        }
        let buttons = self.notice.as_ref().map_or(0, |n| n.buttons.len());
        (0..buttons)
            .find(|&i| {
                self.notice_button_rect(i)
                    .is_some_and(|b| contains(b, x, y))
            })
            .map_or(Hit::Notice, Hit::NoticeButton)
    }

    // ---- texts ---------------------------------------------------------------------------------

    /// The note across the bottom when some of the nook's shared shortcuts still show on the
    /// desktop (`NookManager.SyncWindows`). Counts the nook's own items that are marked.
    pub fn banner(&self) -> Option<String> {
        let own: PathSet = self
            .nook
            .items
            .iter()
            .map(|p| PathKey::from(p.as_str()))
            .collect();
        let showing = self
            .items
            .iter()
            .filter(|it| it.still_on_desktop && own.contains(&PathKey::from(it.info.path.as_str())))
            .count();
        match showing {
            0 => None,
            1 => Some(
                "1 shared shortcut is also still on the desktop. Windows needs your OK to hide it."
                    .to_owned(),
            ),
            n => Some(format!(
                "{n} shared shortcuts are also still on the desktop. Windows needs your OK to hide them."
            )),
        }
    }

    /// The text in the middle of an empty nook.
    pub fn empty_text(&self) -> Option<&'static str> {
        if !self.items.is_empty() {
            return None;
        }
        Some(match self.nook.kind {
            NookKind::Folder => "This folder is empty",
            NookKind::Group => "Drag desktop items here",
        })
    }

    /// Segoe Fluent Icons: a down chevron when rolled up (click to open), else up.
    pub fn chevron_glyph(&self) -> char {
        if self.nook.rolled_up {
            '\u{E70D}'
        } else {
            '\u{E70E}'
        }
    }

    /// The chevron's tooltip: what clicking it does.
    pub fn roll_tip(&self) -> &'static str {
        if self.nook.rolled_up {
            "Keep open"
        } else {
            "Roll up"
        }
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// `v`, or 0 when it is negative or not a number.
fn nonneg(v: f64) -> f64 {
    if v > 0.0 { v } else { 0.0 }
}

fn contains(r: Rect, x: f64, y: f64) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

// ---- peek ----------------------------------------------------------------------------------------

/// A rolled-up nook opens while the pointer rests on it ("peeks") and closes again once the
/// pointer has left: 0.1.4's `NookWindow` rules as a state machine. The window owns the
/// actual timer: after each call it arms one for [`deadline`](Self::deadline) (or none), and
/// calls [`poll`](Self::poll) when it fires.
#[derive(Debug, Clone)]
pub struct Peek {
    rolled_up: bool,
    peeking: bool,
    over: bool,
    in_size_move: bool,
    menu_open: bool,
    /// A notice shows: the nook stays open until it is answered.
    notice: bool,
    deadline: Option<Instant>,
}

impl Peek {
    pub fn new(rolled_up: bool) -> Self {
        Peek {
            rolled_up,
            peeking: false,
            over: false,
            in_size_move: false,
            menu_open: false,
            notice: false,
            deadline: None,
        }
    }

    /// Open while rolled up.
    pub fn peeking(&self) -> bool {
        self.peeking
    }

    /// When the timer fires, if it runs.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// The height the window should have: the title alone when rolled up and not peeking.
    pub fn height(&self, open_height: f64) -> f64 {
        if self.rolled_up && !self.peeking {
            TITLE_HEIGHT
        } else {
            open_height
        }
    }

    fn restart(&mut self, now: Instant) {
        self.deadline = Some(now + PEEK_DELAY);
    }

    fn stop(&mut self) {
        self.deadline = None;
    }

    /// The nook rolled up or down (`AnimateRoll`): any peek is over.
    pub fn rolled(&mut self, rolled_up: bool) {
        self.rolled_up = rolled_up;
        // A notice keeps even a nook that just rolled up open.
        self.peeking = rolled_up && self.notice;
        self.stop();
    }

    /// A notice shows: a rolled-up nook opens at once and stays open until it is answered,
    /// as for a menu. True when it opened.
    pub fn notice_shown(&mut self) -> bool {
        self.notice = true;
        self.stop();
        if self.rolled_up && !self.peeking {
            self.peeking = true;
            return true;
        }
        false
    }

    /// The notice was answered: the peek closes after the usual delay once the pointer is
    /// away.
    pub fn notice_answered(&mut self, now: Instant) {
        self.notice = false;
        if self.peeking && !self.over && !self.menu_open {
            self.restart(now);
        }
    }

    pub fn enter(&mut self, now: Instant) {
        self.over = true;
        if self.rolled_up && !self.peeking {
            self.restart(now);
        }
    }

    pub fn leave(&mut self, now: Instant) {
        self.over = false;
        if self.peeking && !self.notice {
            self.restart(now);
        } else {
            self.stop();
        }
    }

    /// Something is dragged over the nook (0.1.4's `OnDragEnter`): a rolled-up nook opens at
    /// once. True when it opened.
    pub fn drag_enter(&mut self, _now: Instant) -> bool {
        self.over = true;
        if self.rolled_up && !self.peeking {
            self.peeking = true;
            self.stop();
            return true;
        }
        false
    }

    /// The drag left the nook (`OnDragLeave`): a peek closes after the usual delay.
    pub fn drag_leave(&mut self, now: Instant) {
        self.over = false;
        if self.peeking {
            self.restart(now);
        }
    }

    /// The title was pressed: that's for dragging or double-clicking, not hovering.
    pub fn title_pressed(&mut self) {
        self.stop();
    }

    pub fn chevron_clicked(&mut self) {
        self.stop();
    }

    pub fn enter_size_move(&mut self) {
        self.in_size_move = true;
        self.stop();
    }

    /// A move or resize finished: peek, or stop peeking, now.
    pub fn exit_size_move(&mut self, now: Instant) {
        self.in_size_move = false;
        if self.rolled_up && (self.peeking || self.over) {
            self.restart(now);
        }
    }

    pub fn menu_opened(&mut self) {
        self.menu_open = true;
    }

    pub fn menu_closed(&mut self, now: Instant) {
        self.menu_open = false;
        if self.peeking && !self.over && !self.notice {
            self.restart(now);
        }
    }

    /// The timer fired (or may have): `Some(true)` opens the peek, `Some(false)` closes it.
    /// Never while moving or sizing, or while the left button is down.
    pub fn poll(&mut self, now: Instant, left_button_down: bool) -> Option<bool> {
        match self.deadline {
            Some(d) if now >= d => self.stop(),
            _ => return None,
        }
        if !self.rolled_up || self.in_size_move || left_button_down {
            return None;
        }
        if self.over && !self.peeking {
            self.peeking = true;
            Some(true)
        } else if !self.over && self.peeking && !self.menu_open && !self.notice {
            self.peeking = false;
            Some(false)
        } else {
            None
        }
    }
}

/// The height `elapsed` into a roll from `from` to `to`: 170 ms with a cubic ease-out, ending
/// exactly at `to`. Less than a pixel apart, it is `to` at once.
pub fn roll_height(elapsed: Duration, from: f64, to: f64) -> f64 {
    if (from - to).abs() < 1.0 || elapsed >= ROLL_DURATION {
        return to;
    }
    let t = elapsed.as_secs_f64() / ROLL_DURATION.as_secs_f64();
    let eased = 1.0 - (1.0 - t).powi(3);
    from + (to - from) * eased
}

/// True once a roll started `elapsed` ago has finished.
pub fn roll_done(elapsed: Duration, from: f64, to: f64) -> bool {
    (from - to).abs() < 1.0 || elapsed >= ROLL_DURATION
}

// ---- tints ---------------------------------------------------------------------------------------

/// A straight (not premultiplied) colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argb {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// The glass: a translucent base (dark or light, so text stays readable on any wallpaper)
/// with the nook's colour washed over it (0.1.4's `Tints`).
pub mod tints {
    use super::Argb;
    use crate::model::NookTint;

    /// The "still on the desktop" badge (`#F59E0B`) and the banner behind its note (`#33F59E0B`).
    pub const BADGE: Argb = Argb {
        a: 0xFF,
        r: 0xF5,
        g: 0x9E,
        b: 0x0B,
    };
    pub const BANNER: Argb = Argb {
        a: 0x33,
        r: 0xF5,
        g: 0x9E,
        b: 0x0B,
    };

    /// A tint's own colour.
    pub fn base(tint: NookTint) -> Argb {
        let (r, g, b) = match tint {
            NookTint::Blue => (0x3B, 0x82, 0xF6),
            NookTint::Green => (0x10, 0xB9, 0x81),
            NookTint::Amber => (0xF5, 0x9E, 0x0B),
            NookTint::Rose => (0xF4, 0x3F, 0x5E),
            NookTint::Violet => (0x8B, 0x5C, 0xF6),
            NookTint::None => (0x80, 0x80, 0x80),
        };
        Argb { a: 0xFF, r, g, b }
    }

    pub fn body(tint: NookTint, dark: bool) -> Argb {
        mix(
            tint,
            dark,
            0x9C,
            if tint == NookTint::None { 0 } else { 0x30 },
        )
    }

    /// A notice's panel, over the list: the body's colour, opaque, so nothing behind it
    /// shows (0.1.4 asked in an opaque window).
    pub fn notice(tint: NookTint, dark: bool) -> Argb {
        mix(
            tint,
            dark,
            0xFF,
            if tint == NookTint::None { 0 } else { 0x30 },
        )
    }

    /// The accented (default) button of a notice, and its text: WPF Fluent's
    /// `AccentFillColorDefault` and `TextOnAccentFillColorPrimary` for Windows' default
    /// accent.
    pub fn accent(dark: bool) -> Argb {
        if dark {
            Argb {
                a: 0xFF,
                r: 0x60,
                g: 0xCD,
                b: 0xFF,
            }
        } else {
            Argb {
                a: 0xFF,
                r: 0x00,
                g: 0x5F,
                b: 0xB8,
            }
        }
    }

    pub fn on_accent(dark: bool) -> Argb {
        if dark {
            Argb {
                a: 0xFF,
                r: 0x00,
                g: 0x00,
                b: 0x00,
            }
        } else {
            Argb {
                a: 0xFF,
                r: 0xFF,
                g: 0xFF,
                b: 0xFF,
            }
        }
    }

    pub fn title(tint: NookTint, dark: bool) -> Argb {
        mix(
            tint,
            dark,
            0x40,
            if tint == NookTint::None { 0x18 } else { 0x70 },
        )
    }

    pub fn edge(dark: bool) -> Argb {
        if dark {
            Argb {
                a: 0x50,
                r: 0xFF,
                g: 0xFF,
                b: 0xFF,
            }
        } else {
            Argb {
                a: 0x30,
                r: 0x00,
                g: 0x00,
                b: 0x00,
            }
        }
    }

    /// The base blended with the wash, as C# did it: integer division for the alpha, and
    /// colour channels truncated by the `(byte)` cast. `appearance` uses it with each look's
    /// own base alpha.
    pub(crate) fn mix(tint: NookTint, dark: bool, base_alpha: u8, wash_alpha: u8) -> Argb {
        let b = if dark {
            Argb {
                a: 0xFF,
                r: 0x1C,
                g: 0x1C,
                b: 0x1E,
            }
        } else {
            Argb {
                a: 0xFF,
                r: 0xF6,
                g: 0xF6,
                b: 0xF8,
            }
        };
        let w = base(tint);
        let t = f64::from(wash_alpha) / 255.0;
        let channel =
            |b: u8, w: u8| (f64::from(b) + f64::from(i32::from(w) - i32::from(b)) * t) as u8;
        Argb {
            a: (i32::from(base_alpha) + i32::from(wash_alpha) / 3).min(255) as u8,
            r: channel(b.r, w.r),
            g: channel(b.g, w.g),
            b: channel(b.b, w.b),
        }
    }
}
