//! The windows: at most one of each kind. A request for a kind that is open brings it
//! forward; closing the last one calls `on_empty` (which ends the event loop).
//!
//! A window opens centred on the monitor under the pointer. Its title bar follows the Fluent
//! style's light or dark colours (`DWMWA_USE_IMMERSIVE_DARK_MODE`). No Mica: the software
//! renderer presents opaque pixels, so windows get the style's solid background.

use crate::present::{self, GENERAL};
use crate::ui::{
    self, FindModel, FindWindow, SettingsModel, SettingsWindow, Shell, Theme, TidyModel,
    TidyWindow, WelcomeWindow,
};
use nookery_ipc::{Command, NookChange, Outcome, SettingChange, Status};
use nookery_ipc::{FindItem, WindowRequest};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PhysicalPosition, PhysicalSize,
    PlatformError, SharedString, VecModel,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

/// A kind of window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Settings,
    Welcome,
    Tidy,
    Find,
}

/// How many kinds of window there are.
const KINDS: usize = 4;

impl Kind {
    pub const ALL: [Kind; KINDS] = [Kind::Settings, Kind::Welcome, Kind::Tidy, Kind::Find];

    fn index(self) -> usize {
        self as usize
    }

    /// The kind a request opens, with the nook Settings opens at. `None` for a window this
    /// build doesn't know.
    pub fn of(request: &WindowRequest) -> Option<(Kind, Option<String>)> {
        match request {
            WindowRequest::Settings { nook } => Some((Kind::Settings, nook.clone())),
            WindowRequest::Welcome => Some((Kind::Welcome, None)),
            WindowRequest::Tidy => Some((Kind::Tidy, None)),
            WindowRequest::Find { .. } => Some((Kind::Find, None)),
            WindowRequest::Unknown => None,
        }
    }
}

enum Slot {
    Settings(SettingsWindow),
    Welcome(WelcomeWindow),
    Tidy(TidyWindow),
    Find(FindWindow),
}

impl Slot {
    fn window(&self) -> &slint::Window {
        match self {
            Slot::Settings(w) => w.window(),
            Slot::Welcome(w) => w.window(),
            Slot::Tidy(w) => w.window(),
            Slot::Find(w) => w.window(),
        }
    }

    fn hide(&self) -> Result<(), PlatformError> {
        match self {
            Slot::Settings(w) => w.hide(),
            Slot::Welcome(w) => w.hide(),
            Slot::Tidy(w) => w.hide(),
            Slot::Find(w) => w.hide(),
        }
    }

    fn show(&self) -> Result<(), PlatformError> {
        match self {
            Slot::Settings(w) => w.show(),
            Slot::Welcome(w) => w.show(),
            Slot::Tidy(w) => w.show(),
            Slot::Find(w) => w.show(),
        }
    }

    /// Runs `f` with the window's own `Shell` global.
    fn shell<R>(&self, f: impl FnOnce(&Shell<'_>) -> R) -> R {
        match self {
            Slot::Settings(w) => f(&w.global::<Shell>()),
            Slot::Welcome(w) => f(&w.global::<Shell>()),
            Slot::Tidy(w) => f(&w.global::<Shell>()),
            Slot::Find(w) => f(&w.global::<Shell>()),
        }
    }

    /// The window's natural size, in logical pixels, for placing it before it is shown.
    fn natural_size(&self) -> (f32, f32) {
        self.shell(|s| (s.get_natural_width(), s.get_natural_height()))
    }

    fn dark(&self) -> bool {
        self.shell(|s| s.get_dark())
    }

    fn set_font_family(&self, family: &str) {
        match self {
            Slot::Settings(w) => w.global::<Theme>().set_font_family(family.into()),
            Slot::Welcome(w) => w.global::<Theme>().set_font_family(family.into()),
            Slot::Tidy(w) => w.global::<Theme>().set_font_family(family.into()),
            Slot::Find(w) => w.global::<Theme>().set_font_family(family.into()),
        }
    }

    fn font_family(&self) -> String {
        match self {
            Slot::Settings(w) => w.global::<Theme>().get_font_family().into(),
            Slot::Welcome(w) => w.global::<Theme>().get_font_family().into(),
            Slot::Tidy(w) => w.global::<Theme>().get_font_family().into(),
            Slot::Find(w) => w.global::<Theme>().get_font_family().into(),
        }
    }
}

/// The process's windows. Lives on the Slint thread.
pub struct Windows {
    sandbox: bool,
    /// Each kind's component, once made. A closed window is hidden and kept, and shown again
    /// by the next request for its kind.
    slots: RefCell<[Option<Slot>; KINDS]>,
    open: Cell<[bool; KINDS]>,
    made: Cell<[u32; KINDS]>,
    /// Each kind has been shown once: later opens keep the size the user left it at.
    shown: Cell<[bool; KINDS]>,
    on_empty: Box<dyn Fn()>,
    /// Sends a command to the main process.
    send: Box<dyn Fn(Command)>,
    /// The latest `Status`, for windows made later.
    status: RefCell<Option<Status>>,
    /// Settings' list of nooks, replaced in place on each `Status`.
    nook_rows: Rc<VecModel<ui::NookRow>>,
    /// The nooks' pages, and what the model holds of them.
    nook_pages: Rc<VecModel<ui::NookDetail>>,
    last_pages: RefCell<Vec<present::NookPage>>,
    /// The transparency slider's changes, at most ~30 a second.
    slider: Rc<Throttle<u8>>,
    /// The Look and Colour rows' arrow keys, coalesced the same way.
    look_keys: Rc<Throttle<i32>>,
    colour_keys: Rc<Throttle<i32>>,
    /// Looks asked for and not yet in a `Status`, by nook id.
    ahead: RefCell<HashMap<String, present::Ahead>>,
    /// Commands sent and not yet answered by an `Outcome`, in order (the main process
    /// answers them in order): the Tidy or Welcome window that sent a `Tidy`, else `None`.
    unanswered: Rc<RefCell<VecDeque<Option<Kind>>>>,
    /// Tidy and Welcome show "All tidy": their Tidy ran.
    tidy_done: Cell<[bool; KINDS]>,
    /// Tidy and Welcome wait for their Tidy's outcome: no second Tidy meanwhile.
    tidy_busy: Cell<[bool; KINDS]>,
    /// The main process refused their Tidy because the desktop changed: they say so above
    /// the new plan.
    tidy_replanned: Cell<[bool; KINDS]>,
    /// A title typed and not saved yet: (nook id, text).
    title_draft: RefCell<Option<(String, String)>>,
    /// A page asked for that Settings can't show yet (it isn't made, or the nook isn't in a
    /// `Status` yet): shown as soon as it can be.
    pending_page: RefCell<Option<String>>,
    /// What "Find in nooks" searches: every nook's items, as the main process last sent them.
    found: RefCell<Vec<FindItem>>,
    me: Weak<Windows>,
}

impl Windows {
    /// `on_empty` runs when the last open window closes, and on [`Windows::close_all`];
    /// `send` sends a command to the main process.
    pub fn new(
        sandbox: bool,
        on_empty: impl Fn() + 'static,
        send: impl Fn(Command) + 'static,
    ) -> Rc<Windows> {
        let unanswered: Rc<RefCell<VecDeque<Option<Kind>>>> = Rc::default();
        let counted = unanswered.clone();
        Rc::new_cyclic(|me| Windows {
            sandbox,
            slots: RefCell::new([None, None, None, None]),
            open: Cell::new([false; KINDS]),
            made: Cell::new([0; KINDS]),
            shown: Cell::new([false; KINDS]),
            on_empty: Box::new(on_empty),
            send: Box::new(move |command| {
                counted.borrow_mut().push_back(None);
                send(command);
            }),
            status: RefCell::new(None),
            nook_rows: Rc::new(VecModel::default()),
            nook_pages: Rc::new(VecModel::default()),
            last_pages: RefCell::new(Vec::new()),
            slider: Rc::new(Throttle::default()),
            look_keys: Rc::new(Throttle::default()),
            colour_keys: Rc::new(Throttle::default()),
            ahead: RefCell::new(HashMap::new()),
            unanswered,
            tidy_done: Cell::new([false; KINDS]),
            tidy_busy: Cell::new([false; KINDS]),
            tidy_replanned: Cell::new([false; KINDS]),
            title_draft: RefCell::new(None),
            pending_page: RefCell::new(None),
            found: RefCell::new(Vec::new()),
            me: me.clone(),
        })
    }

    /// Shows a new `Status` in every window made (and keeps it for those made later).
    pub fn show_status(&self, status: Status) {
        // The Wallpaper gradient's colours, as the main process picked them.
        let colors = status
            .settings
            .wallpaper_colors
            .unwrap_or(nookery_core::wallpaper::DEFAULT_COLORS);
        let repaint = nookery_core::wallpaper::colors() != colors;
        nookery_core::wallpaper::set_colors(colors);
        *self.status.borrow_mut() = Some(status);
        if let Some(Slot::Settings(w)) = &self.slots.borrow()[Kind::Settings.index()] {
            if repaint {
                set_swatches(&w.global::<SettingsModel>());
            }
            self.fill_settings(w);
        }
        self.fill_tidy(Kind::Tidy);
        self.fill_tidy(Kind::Welcome);
    }

    /// The main process answered a command. With none left unanswered, the last `Status`
    /// says how everything stands (a `Status` always comes before its `Outcome`): nothing is
    /// held ahead any more, so a refused change goes back.
    /// A `Tidy` that worked turns the window that asked into "All tidy", read from that
    /// `Status`.
    pub fn answered(&self, outcome: &Outcome) {
        let asked = self.unanswered.borrow_mut().pop_front().flatten();
        if let Some(kind) = asked {
            set(&self.tidy_busy, kind, false);
            set(&self.tidy_done, kind, *outcome == Outcome::Done);
            set(
                &self.tidy_replanned,
                kind,
                matches!(outcome, Outcome::Refused(why) if why == DESKTOP_CHANGED),
            );
            self.fill_tidy(kind);
        }
        let left = self.unanswered.borrow().len();
        if left == 0 && !self.ahead.borrow().is_empty() {
            self.ahead.borrow_mut().clear();
            if let Some(Slot::Settings(w)) = &self.slots.borrow()[Kind::Settings.index()] {
                self.fill_settings(w);
            }
        }
    }

    /// The page Settings shows: [`GENERAL`], [`present::ABOUT`] or a nook's id. A nook not
    /// yet known is shown once a `Status` has it; until then the page stays as it is.
    pub fn set_settings_page(&self, page: &str) {
        *self.pending_page.borrow_mut() = Some(page.into());
        if let Some(Slot::Settings(w)) = &self.slots.borrow()[Kind::Settings.index()] {
            self.show_pending_page(w, &self.rows());
        }
    }

    fn show_pending_page(&self, w: &SettingsWindow, rows: &[present::Row]) {
        let mut pending = self.pending_page.borrow_mut();
        if let Some(page) = pending.as_deref()
            && present::page_exists(page, rows)
        {
            w.global::<SettingsModel>().set_page(page.into());
            *pending = None;
        }
    }

    /// The Settings window, once made (for tests).
    pub fn settings(&self) -> Option<SettingsWindow> {
        match &self.slots.borrow()[Kind::Settings.index()] {
            Some(Slot::Settings(w)) => Some(w.clone_strong()),
            _ => None,
        }
    }

    /// The Tidy window, if made.
    pub fn tidy(&self) -> Option<TidyWindow> {
        match &self.slots.borrow()[Kind::Tidy.index()] {
            Some(Slot::Tidy(w)) => Some(w.clone_strong()),
            _ => None,
        }
    }

    /// The Welcome window, if made.
    pub fn welcome(&self) -> Option<WelcomeWindow> {
        match &self.slots.borrow()[Kind::Welcome.index()] {
            Some(Slot::Welcome(w)) => Some(w.clone_strong()),
            _ => None,
        }
    }

    fn rows(&self) -> Vec<present::Row> {
        self.status
            .borrow()
            .as_ref()
            .map(present::nook_rows)
            .unwrap_or_default()
    }

    fn send(&self, command: Command) {
        (self.send)(command);
    }

    /// Puts the latest `Status` into Settings: rows in place, the switches and notes; a page,
    /// rename or confirmation about a nook that is gone ends.
    fn fill_settings(&self, w: &SettingsWindow) {
        let status = self.status.borrow();
        let Some(status) = status.as_ref() else {
            return;
        };
        let rows = present::nook_rows(status);
        present::sync_rows(&self.nook_rows, &rows);
        let mut pages = present::nook_pages(status);
        present::hold_ahead(&mut self.ahead.borrow_mut(), &mut pages);
        present::sync_pages(&self.nook_pages, &mut self.last_pages.borrow_mut(), pages);
        let g = present::general(status);
        let m = w.global::<SettingsModel>();
        m.set_summary(g.summary.into());
        m.set_keep_tidy(g.keep_tidy);
        m.set_quick_hide(g.quick_hide);
        m.set_start_shown(g.start_with_windows.is_some());
        m.set_start_with_windows(g.start_with_windows.unwrap_or(false));
        m.set_hidden_note(g.hidden_note);
        m.set_stuck_note(g.stuck_note.into());
        m.set_default_look(present::look_index(g.default_look));
        m.set_about(g.about.into());
        let u = present::update_view(status, present::now(), present::local_time);
        m.set_update_line(u.line.into());
        m.set_update_controls(u.controls);
        m.set_update_auto(u.auto);
        m.set_update_can_check(u.can_check);
        m.set_update_restart(u.restart);
        let notes: Vec<SharedString> = u.notes.into_iter().map(SharedString::from).collect();
        m.set_update_notes(ModelRc::new(VecModel::from(notes)));
        let gone = |id: &str| !id.is_empty() && !rows.iter().any(|r| r.id == id);
        if !present::page_exists(&m.get_page(), &rows) {
            m.set_page(GENERAL.into());
        }
        self.show_pending_page(w, &rows);
        if gone(&m.get_renaming()) {
            m.set_renaming("".into());
            m.set_rename_draft("".into());
        }
        if m.get_confirm() == "delete" && gone(&m.get_confirm_id()) {
            m.set_confirm("".into());
        }
    }

    /// Runs `f` with the Tidy or Welcome window's model, if that window is made.
    fn with_tidy_model(&self, kind: Kind, f: impl FnOnce(&TidyModel<'_>)) {
        match &self.slots.borrow()[kind.index()] {
            Some(Slot::Tidy(w)) => f(&w.global::<TidyModel>()),
            Some(Slot::Welcome(w)) => f(&w.global::<TidyModel>()),
            _ => {}
        }
    }

    /// Puts the latest `Status` into Tidy or Welcome: the plan follows it live.
    fn fill_tidy(&self, kind: Kind) {
        let status = self.status.borrow();
        let view = present::tidy_view(
            status.as_ref(),
            kind == Kind::Welcome,
            self.tidy_done.get()[kind.index()],
        );
        drop(status);
        self.with_tidy_model(kind, |m| {
            m.set_welcome(kind == Kind::Welcome);
            m.set_state(view.state.name().into());
            m.set_body(view.body.as_str().into());
            m.set_rows(ModelRc::new(VecModel::from(
                view.rows.iter().map(present::tidy_row).collect::<Vec<_>>(),
            )));
            m.set_note(view.note.as_str().into());
            m.set_can_undo(view.can_undo);
            m.set_import(view.import.as_str().into());
            m.set_copy_taken(view.copy_taken.as_str().into());
            m.set_leftovers(view.leftovers.as_str().into());
            m.set_about(view.about.as_str().into());
            m.set_busy(self.tidy_busy.get()[kind.index()]);
            m.set_notice(
                if self.tidy_replanned.get()[kind.index()] && view.state != present::TidyState::Done
                {
                    crate::words::DESKTOP_CHANGED_NOTICE
                } else {
                    ""
                }
                .into(),
            );
        });
    }

    /// Tidy's and Welcome's buttons.
    fn setup_tidy(&self, kind: Kind, m: &TidyModel<'_>) {
        let me = self.me.clone();
        m.on_tidy(move || {
            if let Some(w) = me.upgrade() {
                // One Tidy at a time: the next waits for this one's outcome.
                if w.tidy_busy.get()[kind.index()] {
                    return;
                }
                set(&w.tidy_busy, kind, true);
                set(&w.tidy_replanned, kind, false);
                // The plan it shows, by the main process's own id: it refuses if the desktop's
                // plan differs now.
                let plan = w.status.borrow().as_ref().map_or(0, |s| s.tidy.id);
                w.send(Command::Tidy { plan });
                if let Some(last) = w.unanswered.borrow_mut().back_mut() {
                    *last = Some(kind);
                }
                w.fill_tidy(kind);
            }
        });
        let me = self.me.clone();
        m.on_new_nook(move || {
            if let Some(w) = me.upgrade() {
                w.send(Command::NewNook);
                w.close(kind);
            }
        });
        let me = self.me.clone();
        m.on_undo(move || {
            if let Some(w) = me.upgrade() {
                w.send(Command::UndoTidy);
                w.close(kind);
            }
        });
        // Guard mode's offer: the main process answers (refused until the ship plan).
        let me = self.me.clone();
        m.on_bring_nooks_over(move || {
            if let Some(w) = me.upgrade() {
                w.send(Command::BringNooksOver);
            }
        });
        let me = self.me.clone();
        m.on_show_leftovers(move || {
            if let Some(w) = me.upgrade() {
                w.send(Command::ShowLeftovers);
            }
        });
        let me = self.me.clone();
        m.on_close(move || {
            if let Some(w) = me.upgrade() {
                w.close(kind);
            }
        });
    }

    /// Sets up a new Settings window: its models, its callbacks, the latest `Status`.
    fn setup_settings(&self, w: &SettingsWindow) {
        let m = w.global::<SettingsModel>();
        m.set_nooks(ModelRc::from(self.nook_rows.clone()));
        m.set_nook_pages(ModelRc::from(self.nook_pages.clone()));
        set_swatches(&m);
        m.set_icon_sizes(present::icon_size_names());
        m.set_collects_names(present::collects_names());
        let cards = |dark| {
            let cards: Vec<ui::LookCard> = present::look_cards(dark)
                .iter()
                .map(ui::LookCard::from)
                .collect();
            ModelRc::new(VecModel::from(cards))
        };
        m.set_looks_dark(cards(true));
        m.set_looks_light(cards(false));

        let me = self.me.clone();
        let send = move |command: Command| {
            if let Some(windows) = me.upgrade() {
                windows.send(command);
            }
        };
        let s = send.clone();
        m.on_new_nook(move || s(Command::NewNook));
        let s = send.clone();
        m.on_new_folder_view(move || s(Command::NewFolderView));
        let s = send.clone();
        m.on_tidy(move || s(Command::OpenTidy));
        let s = send.clone();
        m.on_set_keep_tidy(move |on| s(Command::SetSetting(SettingChange::KeepTidy(on))));
        let s = send.clone();
        m.on_set_quick_hide(move |on| s(Command::SetSetting(SettingChange::QuickHide(on))));
        let s = send.clone();
        m.on_set_start_with_windows(move |on| s(Command::SetStartWithWindows(on)));
        let s = send.clone();
        m.on_set_check_for_updates(move |on| {
            s(Command::SetSetting(SettingChange::CheckForUpdates(on)));
        });
        let s = send.clone();
        m.on_check_for_updates_now(move || s(Command::CheckForUpdatesNow));
        let s = send.clone();
        m.on_restart_to_update(move || s(Command::RestartToUpdate));
        let s = send.clone();
        m.on_set_default_look(move |i| {
            if let Some(look) = present::look_from_index(i) {
                s(Command::SetSetting(SettingChange::DefaultLook(look)));
            }
        });
        // The look Settings shows as chosen: it may be ahead of the main process's.
        let s = send.clone();
        let model = w.as_weak();
        m.on_apply_look_to_all(move || {
            let look = model.upgrade().and_then(|w| {
                present::look_from_index(w.global::<SettingsModel>().get_default_look())
            });
            if let Some(look) = look {
                s(Command::ApplyLookToAll(look));
            }
        });
        m.on_apply_look_title(|look, nooks| {
            crate::words::apply_look_title(&look, usize::try_from(nooks).unwrap_or(0)).into()
        });
        let me = self.me.clone();
        m.on_close_window(move || {
            if let Some(windows) = me.upgrade() {
                windows.close(Kind::Settings);
            }
        });
        let s = send.clone();
        m.on_release_everything(move || s(Command::ReleaseEverything));
        let s = send.clone();
        m.on_delete_nook(move |id| s(Command::DeleteNookNow { id: id.into() }));
        let s = send.clone();
        let me = self.me.clone();
        m.on_rename_nook(move |id, title| {
            let title = present::clean_title(&title);
            let title = title.as_str();
            let current = me.upgrade().and_then(|w| {
                w.status.borrow().as_ref().and_then(|st| {
                    st.nooks
                        .iter()
                        .find(|n| n.id == id.as_str())
                        .map(|n| n.title.clone())
                })
            });
            // Nothing typed, or nothing changed: nothing to ask for.
            if title.is_empty() || current.as_deref() == Some(title) {
                return;
            }
            s(Command::SetNook {
                id: id.into(),
                change: NookChange::Title(title.into()),
            });
        });
        self.setup_nook_pages(&m, send.clone());
        let s = send.clone();
        m.on_open_data_folder(move || s(Command::OpenDataFolder));
        m.on_open_log_folder(move || send(Command::OpenLogFolder));

        // About's third-party licences: the rows once, each section's text when its row opens.
        let (packages, texts) = present::notices(present::NOTICES);
        m.set_licences(
            Rc::new(VecModel::from(
                packages
                    .iter()
                    .map(present::licence_row)
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        m.on_licence_text(move |section| {
            usize::try_from(section)
                .ok()
                .and_then(|i| texts.get(i))
                .map_or_else(Default::default, |t| t.as_str().into())
        });

        self.fill_settings(w);
        self.show_pending_page(w, &self.rows());
    }

    /// A nook page's controls: each sends its `SetNook` at once, but the slider's go through
    /// the throttle.
    fn setup_nook_pages(&self, m: &SettingsModel<'_>, send: impl Fn(Command) + Clone + 'static) {
        let me = self.me.clone();
        let set = move |id: &str, change: NookChange| {
            if let Some(w) = me.upgrade() {
                w.show_ahead(id, &change);
            }
            send(Command::SetNook {
                id: id.into(),
                change,
            })
        };
        let s = set.clone();
        self.slider
            .connect(move |id, t| s(id, NookChange::Transparency(t)));
        let s = set.clone();
        self.look_keys.connect(move |id, i| {
            if let Some(look) = present::look_from_index(i) {
                s(id, NookChange::Look(look));
            }
        });
        let s = set.clone();
        self.colour_keys.connect(move |id, i| {
            if let Some(colour) = present::colour_from_index(i) {
                s(id, NookChange::Colour(colour));
            }
        });

        let me = self.me.clone();
        m.on_save_title(move |id, text| {
            me.upgrade()
                .map(|w| w.save_title(&id, &text))
                .unwrap_or_default()
                .into()
        });
        let me = self.me.clone();
        m.on_title_edited(move |id, text| {
            let allowed = present::limit_title(&text).unwrap_or_else(|| text.to_string());
            if let Some(w) = me.upgrade() {
                *w.title_draft.borrow_mut() = Some((id.into(), allowed.clone()));
            }
            allowed.into()
        });
        let me = self.me.clone();
        m.on_commit_title_draft(move || {
            if let Some(w) = me.upgrade() {
                w.commit_title_draft();
            }
        });
        // A click is asked for at once; an arrow key shows at once and is asked for as the
        // slider's steps are.
        let me = self.me.clone();
        m.on_set_nook_look(move |id, i| {
            if let Some(w) = me.upgrade() {
                w.step_look(&id, i);
                w.look_keys.released(id.into(), i);
            }
        });
        let me = self.me.clone();
        m.on_step_nook_look(move |id, i| {
            if let Some(w) = me.upgrade() {
                w.step_look(&id, i);
                w.look_keys.moved(id.into(), i);
            }
        });
        let me = self.me.clone();
        m.on_set_nook_colour(move |id, i| {
            if let Some(w) = me.upgrade() {
                w.step_colour(&id, i);
                w.colour_keys.released(id.into(), i);
            }
        });
        let me = self.me.clone();
        m.on_step_nook_colour(move |id, i| {
            if let Some(w) = me.upgrade() {
                w.step_colour(&id, i);
                w.colour_keys.moved(id.into(), i);
            }
        });
        let slider = self.slider.clone();
        m.on_nook_transparency_moved(move |id, t| slider.moved(id.into(), percent(t)));
        let slider = self.slider.clone();
        m.on_nook_transparency_released(move |id, t| slider.released(id.into(), percent(t)));
        let s = set.clone();
        m.on_set_nook_icon_size(move |id, i| {
            if let Some((size, _)) = usize::try_from(i)
                .ok()
                .and_then(|i| present::ICON_SIZES.get(i))
            {
                s(&id, NookChange::IconSize(*size));
            }
        });
        let s = set.clone();
        let me = self.me.clone();
        m.on_set_nook_sort(move |id, i| {
            let group = me.upgrade().and_then(|w| {
                w.last_pages
                    .borrow()
                    .iter()
                    .find(|p| p.id == id.as_str())
                    .map(|p| p.group)
            });
            let sort = group.and_then(|g| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| present::sorts(g).get(i).map(|(s, _)| *s))
            });
            if let Some(sort) = sort {
                s(&id, NookChange::Sort(sort));
            }
        });
        let s = set.clone();
        m.on_set_nook_collects(move |id, i| {
            if let Some((c, _)) = usize::try_from(i)
                .ok()
                .and_then(|i| present::collects().into_iter().nth(i))
            {
                s(&id, NookChange::Collects(c));
            }
        });
        let me = self.me.clone();
        m.on_save_nook_rules(move |id, text| {
            me.upgrade()
                .map(|w| w.save_rules(&id, &text))
                .unwrap_or_default()
                .into()
        });
        let s = set.clone();
        m.on_set_nook_rolled_up(move |id, on| s(&id, NookChange::RolledUp(on)));
        let me = self.me.clone();
        m.on_open_nook_folder(move |id| {
            if let Some(w) = me.upgrade() {
                w.send(Command::OpenNookFolder { id: id.into() });
            }
        });
    }

    /// The look a row's click or arrow chose, shown at once.
    fn step_look(&self, id: &str, i: i32) {
        if let Some(look) = present::look_from_index(i) {
            self.show_ahead(id, &NookChange::Look(look));
        }
    }

    fn step_colour(&self, id: &str, i: i32) {
        if let Some(colour) = present::colour_from_index(i) {
            self.show_ahead(id, &NookChange::Colour(colour));
        }
    }

    /// Saves a nook's title as typed, kept as the main process keeps it: asked for only if
    /// it changed. Returns what the title box shows (the old title, for an empty one).
    fn save_title(&self, id: &str, text: &str) -> String {
        {
            let mut draft = self.title_draft.borrow_mut();
            if draft.as_ref().is_some_and(|(d, _)| d == id) {
                *draft = None;
            }
        }
        let current = self
            .last_pages
            .borrow()
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.title.clone())
            .unwrap_or_default();
        let title = present::clean_title(text);
        if title.is_empty() {
            return current;
        }
        if title != current {
            self.show_ahead(id, &NookChange::Title(title.clone()));
            self.send(Command::SetNook {
                id: id.into(),
                change: NookChange::Title(title.clone()),
            });
        }
        title
    }

    /// Saves a nook's auto-sort rules as typed, asked for only if they changed. Returns what
    /// the rules box shows: the rules tidied.
    fn save_rules(&self, id: &str, text: &str) -> String {
        let rules = nookery_core::rules::parse_rules(text);
        let shown = nookery_core::rules::rules_text(&rules);
        let current = self
            .last_pages
            .borrow()
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.rules.clone());
        if current.is_some_and(|c| c != shown) {
            let change = NookChange::SortRules(rules);
            self.show_ahead(id, &change);
            self.send(Command::SetNook {
                id: id.into(),
                change,
            });
        }
        shown
    }

    /// A title typed and not saved (its page went, or the window is closing): saved now.
    fn commit_title_draft(&self) {
        let draft = self.title_draft.borrow_mut().take();
        if let Some((id, text)) = draft {
            self.save_title(&id, &text);
        }
    }

    /// Settings is closing: what's typed or still waiting in a throttle is asked for now.
    fn settle_settings(&self) {
        self.commit_title_draft();
        self.slider.flush();
        self.look_keys.flush();
        self.colour_keys.flush();
    }

    /// Shows a nook's change on its page before the main process confirms it. The next
    /// `Status` replaces it, so a change that was refused goes back.
    fn show_ahead(&self, id: &str, change: &NookChange) {
        let mut last = self.last_pages.borrow_mut();
        let Some(i) = last.iter().position(|p| p.id == id) else {
            return;
        };
        let page = &mut last[i];
        let mut ahead = self.ahead.borrow_mut();
        match change {
            NookChange::Title(title) => page.title = title.clone(),
            NookChange::Look(look) => {
                page.look = *look;
                ahead.entry(id.into()).or_default().look = Some(*look);
            }
            NookChange::Colour(colour) => {
                page.colour = *colour;
                ahead.entry(id.into()).or_default().colour = Some(*colour);
            }
            // The slider shows its own value: held, so a `Status` for an earlier step
            // doesn't move it back once it's let go.
            NookChange::Transparency(t) => {
                page.transparency = *t;
                ahead.entry(id.into()).or_default().transparency = Some(*t);
            }
            NookChange::IconSize(size) => {
                page.icon_size = present::ICON_SIZES
                    .iter()
                    .position(|(s, _)| s == size)
                    .unwrap_or(page.icon_size)
            }
            NookChange::Sort(sort) => {
                page.sort = present::sorts(page.group)
                    .iter()
                    .position(|(s, _)| s == sort)
                    .unwrap_or(page.sort)
            }
            NookChange::Collects(c) => {
                page.collects = present::collects()
                    .iter()
                    .position(|(x, _)| x == c)
                    .unwrap_or(page.collects)
            }
            NookChange::SortRules(rules) => page.rules = nookery_core::rules::rules_text(rules),
            NookChange::RolledUp(on) => page.rolled_up = *on,
            _ => return,
        }
        self.nook_pages
            .set_row_data(i, ui::NookDetail::from(&*page));
    }

    /// Opens a window of `kind`, or brings the open one forward.
    pub fn open(&self, kind: Kind) -> Result<(), PlatformError> {
        let i = kind.index();
        if self.open.get()[i] {
            if let Some(slot) = &self.slots.borrow()[i] {
                bring_forward(slot.window());
            }
            return Ok(());
        }
        if self.slots.borrow()[i].is_none() {
            let slot = self.make(kind)?;
            self.slots.borrow_mut()[i] = Some(slot);
            let mut made = self.made.get();
            made[i] += 1;
            self.made.set(made);
        }
        // Each time it opens, Tidy (and Welcome) starts at its plan; asked for again while
        // open, it stays as it is ("All tidy" keeps its Undo).
        if kind == Kind::Find {
            if let Some(Slot::Find(w)) = &self.slots.borrow()[i] {
                w.invoke_focus_content();
            }
        } else if kind != Kind::Settings {
            if !self.is_open(kind) {
                set(&self.tidy_done, kind, false);
                set(&self.tidy_replanned, kind, false);
            }
            self.fill_tidy(kind);
            match &self.slots.borrow()[i] {
                Some(Slot::Tidy(w)) => w.invoke_focus_content(),
                Some(Slot::Welcome(w)) => w.invoke_focus_content(),
                _ => {}
            }
        }
        let first = self.made.get()[i] == 1 && !self.shown.get()[i];
        let slots = self.slots.borrow();
        let slot = slots[i].as_ref().expect("made above");
        place_under_pointer(slot.window(), slot.natural_size(), first);
        let mut shown = self.shown.get();
        shown[i] = true;
        self.shown.set(shown);
        slot.show()?;
        let mut open = self.open.get();
        open[i] = true;
        self.open.set(open);
        bring_forward(slot.window());
        drop(slots);
        self.match_title_bar(kind, 0);
        Ok(())
    }

    /// Darkens the window's title bar when its Fluent colours are dark, or lightens it. Until
    /// winit has made the window there is no HWND: it tries again shortly, a few times.
    fn match_title_bar(&self, kind: Kind, tries: u32) {
        const RETRIES: u32 = 20;
        let done = self.slots.borrow()[kind.index()]
            .as_ref()
            .is_none_or(|slot| match hwnd(slot.window()) {
                Some(hwnd) => {
                    use_dark_title_bar(hwnd, slot.dark());
                    use_big_icon(hwnd);
                    true
                }
                None => false,
            });
        if !done && tries < RETRIES {
            let me = self.me.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(25), move || {
                if let Some(windows) = me.upgrade() {
                    windows.match_title_bar(kind, tries + 1);
                }
            });
        }
    }

    fn make(&self, kind: Kind) -> Result<Slot, PlatformError> {
        let slot = match kind {
            Kind::Settings => {
                let w = SettingsWindow::new()?;
                self.setup_settings(&w);
                Slot::Settings(w)
            }
            Kind::Welcome => {
                let w = WelcomeWindow::new()?;
                self.setup_tidy(kind, &w.global::<TidyModel>());
                Slot::Welcome(w)
            }
            Kind::Tidy => {
                let w = TidyWindow::new()?;
                self.setup_tidy(kind, &w.global::<TidyModel>());
                Slot::Tidy(w)
            }
            Kind::Find => {
                let w = FindWindow::new()?;
                self.setup_find(&w.global::<FindModel>());
                Slot::Find(w)
            }
        };
        slot.shell(|s| {
            s.set_sandbox(self.sandbox);
            s.set_scheme_override(scheme_override(self.sandbox));
        });
        slot.set_font_family(font_family());
        let me = self.me.clone();
        slot.shell(|s| {
            s.on_dark_changed(move |_| {
                if let Some(windows) = me.upgrade() {
                    windows.match_title_bar(kind, 0);
                }
            })
        });
        let me = self.me.clone();
        slot.window().on_close_requested(move || {
            if let Some(windows) = me.upgrade() {
                windows.closed(kind);
            }
            CloseRequestResponse::HideWindow
        });
        Ok(slot)
    }

    /// The items "Find in nooks" searches, from the main process's request to open it.
    /// An open Find window (opened from the command line, before the items came) starts
    /// again with them.
    pub fn set_found(&self, items: Vec<FindItem>) {
        *self.found.borrow_mut() = items;
        if self.is_open(Kind::Find)
            && let Some(Slot::Find(w)) = &self.slots.borrow()[Kind::Find.index()]
        {
            w.invoke_focus_content();
        }
    }

    fn setup_find(&self, m: &FindModel<'_>) {
        let me = self.me.clone();
        m.on_search(move |text| {
            let Some(w) = me.upgrade() else {
                return;
            };
            let found = w.found.borrow();
            let rows: Vec<ui::FoundRow> = present::find(&found, &text)
                .into_iter()
                .map(|i| ui::FoundRow {
                    name: found[i].name.as_str().into(),
                    nook: found[i].nook.as_str().into(),
                    index: i as i32,
                })
                .collect();
            let empty = present::find_empty_text(found.len(), &text);
            drop(found);
            if let Some(Slot::Find(win)) = &w.slots.borrow()[Kind::Find.index()] {
                let m = win.global::<FindModel>();
                m.set_rows(ModelRc::new(VecModel::from(rows)));
                m.set_empty_text(empty.into());
            }
        });
        let me = self.me.clone();
        m.on_open(move |index| {
            if let Some(w) = me.upgrade()
                && let Ok(index) = u32::try_from(index)
            {
                w.send(Command::OpenFound { index });
                w.close(Kind::Find);
            }
        });
        let me = self.me.clone();
        m.on_close(move || {
            if let Some(w) = me.upgrade() {
                w.close(Kind::Find);
            }
        });
    }

    /// Closes the window of `kind`, as its close button would.
    pub fn close(&self, kind: Kind) {
        if !self.is_open(kind) {
            return;
        }
        if let Some(slot) = &self.slots.borrow()[kind.index()] {
            let _ = slot.hide();
        }
        self.closed(kind);
    }

    /// The user closed a window.
    fn closed(&self, kind: Kind) {
        if !self.is_open(kind) {
            return;
        }
        if kind == Kind::Settings {
            self.settle_settings();
        }
        // However Welcome closes, it has welcomed.
        if kind == Kind::Welcome {
            self.send(Command::Welcomed);
        }
        let mut open = self.open.get();
        open[kind.index()] = false;
        self.open.set(open);
        if !open.contains(&true) {
            (self.on_empty)();
        }
    }

    /// Closes every window (the main process said `Close`, or went away), then `on_empty`.
    pub fn close_all(&self) {
        if self.is_open(Kind::Settings) {
            self.settle_settings();
        }
        if self.is_open(Kind::Welcome) {
            self.send(Command::Welcomed);
        }
        for slot in self.slots.borrow().iter().flatten() {
            let _ = slot.hide();
        }
        self.open.set([false; KINDS]);
        (self.on_empty)();
    }

    pub fn is_open(&self, kind: Kind) -> bool {
        self.open.get()[kind.index()]
    }

    /// How many open windows there are.
    pub fn open_count(&self) -> usize {
        self.open.get().iter().filter(|o| **o).count()
    }

    /// How many components of `kind` were ever made (at most one).
    pub fn made(&self, kind: Kind) -> u32 {
        self.made.get()[kind.index()]
    }

    /// The font family the window of `kind` draws in, if one was made.
    pub fn font_family(&self, kind: Kind) -> Option<String> {
        self.slots.borrow()[kind.index()]
            .as_ref()
            .map(|s| s.font_family())
    }

    /// Runs `f` with the window of `kind`, if one was made.
    pub fn with_window<R>(&self, kind: Kind, f: impl FnOnce(&slint::Window) -> R) -> Option<R> {
        self.slots.borrow()[kind.index()]
            .as_ref()
            .map(|s| f(s.window()))
    }
}

/// The colour swatches: the tints, then the gradients.
fn set_swatches(m: &SettingsModel<'_>) {
    let swatches = present::colour_swatches();
    let (tints, gradients) = swatches.split_at(nookery_core::model::NookTint::ALL.len());
    m.set_swatch_tints(ModelRc::new(VecModel::from(tints.to_vec())));
    m.set_swatch_gradients(ModelRc::new(VecModel::from(gradients.to_vec())));
}

/// Sets `kind`'s flag in `flags`.
fn set(flags: &Cell<[bool; KINDS]>, kind: Kind, value: bool) {
    let mut all = flags.get();
    all[kind.index()] = value;
    flags.set(all);
}

/// The main process's `Refused` text when the desktop changed since the plan Tidy showed
/// (its `app::DESKTOP_CHANGED`).
pub const DESKTOP_CHANGED: &str = "the desktop changed";

/// A slider's percent, as the main process takes it (it clamps and rounds again).
fn percent(t: i32) -> u8 {
    u8::try_from((t.clamp(0, 90) + 2) / 5 * 5).unwrap_or(0)
}

/// How often a dragged slider tells the main process: ~30 times a second, so the nook on the
/// desktop redraws smoothly and the main process isn't flooded.
pub const SLIDER_EVERY: std::time::Duration = std::time::Duration::from_millis(33);

/// Passes on the newest of a slider's values at most every [`SLIDER_EVERY`], and the value it
/// is let go at at once. Its timer runs only while the slider moves.
pub struct Throttle<T> {
    pending: RefCell<Option<(String, T)>>,
    sent: RefCell<Option<(String, T)>>,
    timer: slint::Timer,
    send: RefCell<Option<PassOn<T>>>,
}

/// What a [`Throttle`] does with a value it passes on.
type PassOn<T> = Rc<dyn Fn(&str, T)>;

impl<T> Default for Throttle<T> {
    fn default() -> Self {
        Throttle {
            pending: RefCell::new(None),
            sent: RefCell::new(None),
            timer: slint::Timer::default(),
            send: RefCell::new(None),
        }
    }
}

impl<T: Clone + PartialEq + 'static> Throttle<T> {
    /// What passing a value on does.
    pub fn connect(&self, send: impl Fn(&str, T) + 'static) {
        *self.send.borrow_mut() = Some(Rc::new(send));
    }

    fn pass_on(&self, (id, value): (String, T)) {
        let send = self.send.borrow().clone();
        if let Some(send) = send {
            send(&id, value);
        }
    }

    /// The slider moved to `value`: sent within [`SLIDER_EVERY`], unless a newer one comes.
    pub fn moved(self: &Rc<Self>, id: String, value: T) {
        *self.pending.borrow_mut() = Some((id, value));
        if self.timer.running() {
            return;
        }
        let me = Rc::downgrade(self);
        self.timer
            .start(slint::TimerMode::Repeated, SLIDER_EVERY, move || {
                let Some(me) = me.upgrade() else {
                    return;
                };
                let newest = me.pending.borrow_mut().take();
                match newest {
                    Some(newest) => {
                        if me.sent.borrow().as_ref() != Some(&newest) {
                            *me.sent.borrow_mut() = Some(newest.clone());
                            me.pass_on(newest);
                        }
                    }
                    // Still: the timer stops until the slider moves again.
                    None => me.timer.stop(),
                }
            });
    }

    /// The slider was let go at `value` (or moved by a key): sent now, if it isn't what was
    /// sent last.
    pub fn released(&self, id: String, value: T) {
        self.timer.stop();
        self.pending.borrow_mut().take();
        let last = self.sent.borrow_mut().take();
        let now = (id, value);
        if last.as_ref() != Some(&now) {
            self.pass_on(now);
        }
    }

    /// Sends what still waits (the window is closing).
    pub fn flush(&self) {
        self.timer.stop();
        let waiting = self.pending.borrow_mut().take();
        let last = self.sent.borrow_mut().take();
        if let Some(waiting) = waiting
            && last.as_ref() != Some(&waiting)
        {
            self.pass_on(waiting);
        }
    }
}

/// A development build's sandbox run can preview the other theme with `NOOKERY_THEME=Light`
/// or `Dark`, as the main process's nooks can: 1 light, 2 dark, 0 the system's.
fn scheme_override(sandbox: bool) -> i32 {
    if !(cfg!(any(debug_assertions, feature = "measure")) && sandbox) {
        return 0;
    }
    match std::env::var("NOOKERY_THEME").as_deref() {
        Ok("Light") => 1,
        Ok("Dark") => 2,
        _ => 0,
    }
}

/// The family the windows draw in: Segoe UI Variable Text, or Segoe UI where it isn't
/// installed (before Windows 11). Slint's font lookup takes one name and falls back to the
/// system's default, so the check is made here, once, through GDI's list of families.
pub fn font_family() -> &'static str {
    static FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        if font_installed("Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        }
    })
}

fn font_installed(family: &str) -> bool {
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        seen: LPARAM,
    ) -> i32 {
        // SAFETY: `seen` is the `bool` passed below, alive for the call.
        unsafe { *(seen as *mut bool) = true };
        0 // one is enough
    }
    let mut font: LOGFONTW = unsafe { std::mem::zeroed() };
    font.lfCharSet = DEFAULT_CHARSET;
    for (slot, c) in font
        .lfFaceName
        .iter_mut()
        .zip(family.encode_utf16().take(31))
    {
        *slot = c;
    }
    let mut seen = false;
    // SAFETY: the screen DC, released below; a callback that only sets `seen`.
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        EnumFontFamiliesExW(dc, &font, Some(found), &mut seen as *mut bool as LPARAM, 0);
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    seen
}

/// The window's HWND, once winit has made it (`None` on the testing backend).
pub(crate) fn hwnd(window: &slint::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    hwnd_of(&window.window_handle())
}

fn hwnd_of(handle: &slint::WindowHandle) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as _),
        _ => None,
    }
}

/// Where a window goes and how big it is, in physical pixels: `natural` (logical pixels) at
/// `scale`, made smaller where the monitor's work area (left, top, right, bottom) can't hold
/// it with its frame, and centred on that work area.
pub fn placement(
    natural: (f32, f32),
    scale: f32,
    (left, top, right, bottom): (i32, i32, i32, i32),
) -> (PhysicalPosition, PhysicalSize) {
    // The title bar and borders around the client area, and a little air.
    const FRAME: (f32, f32) = (16.0, 40.0);
    const AIR: f32 = 16.0;
    let fit = |natural: f32, frame: f32, room: i32| {
        let most = room as f32 - (frame + AIR) * scale;
        (natural * scale).min(most).max(1.0).round() as u32
    };
    let (work_w, work_h) = (right - left, bottom - top);
    let w = fit(natural.0, FRAME.0, work_w);
    let h = fit(natural.1, FRAME.1, work_h);
    let outer_w = w as i32 + (FRAME.0 * scale) as i32;
    let outer_h = h as i32 + (FRAME.1 * scale) as i32;
    let x = left + ((work_w - outer_w) / 2).max(0);
    let y = top + ((work_h - outer_h) / 2).max(0);
    (PhysicalPosition::new(x, y), PhysicalSize::new(w, h))
}

/// Places the window, before it is shown, centred on the work area of the monitor under the
/// pointer. The first time it also gets its natural size (made to fit a small or scaled-up
/// screen), so it never opens at whatever size its content would like.
fn place_under_pointer(window: &slint::Window, natural: (f32, f32), first: bool) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pointer = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls with valid out pointers.
    let (scale, work) = unsafe {
        if GetCursorPos(&mut pointer) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 {
            dpi_x = 96;
        }
        let w = info.rcWork;
        (dpi_x as f32 / 96.0, (w.left, w.top, w.right, w.bottom))
    };
    let natural = if first {
        natural
    } else {
        let size = window.size().to_logical(window.scale_factor());
        (size.width, size.height)
    };
    let (position, size) = placement(natural, scale, work);
    if first {
        window.set_size(size);
    }
    window.set_position(position);
}

/// Darkens the title bar when the Fluent style is dark (winit does it too, through an
/// undocumented call; this is the documented one), or lightens it.
fn use_dark_title_bar(hwnd: windows_sys::Win32::Foundation::HWND, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let on: i32 = dark.into();
    // SAFETY: a live HWND and a 4-byte BOOL.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&on as *const i32).cast(),
            size_of::<i32>() as u32,
        )
    };
}

/// The large icon (Alt+Tab, the taskbar at high DPI) from the exe's own app icon: Slint's
/// `Window.icon` (the PNG, in theme.slint) sets only the small one.
fn use_big_icon(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CYICON,
        SendMessageW, WM_SETICON,
    };
    /// IDI_NOOKERY in nookery-ui.rc.
    const APP_ICON: usize = 1;
    // SAFETY: this exe's module; a resource id as MAKEINTRESOURCE; a shared icon, never freed.
    unsafe {
        let icon = LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            APP_ICON as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_SHARED,
        );
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
        }
    }
}

/// Restores a minimised window and asks for the foreground (which the main process allowed
/// with `AllowSetForegroundWindow` before asking for the window).
fn bring_forward(window: &slint::Window) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // SAFETY: a live HWND.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}
