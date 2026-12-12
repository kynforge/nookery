//! The installer's window ([`SetupWindow`]): which screen shows, and what its buttons do. The
//! work itself runs on a thread of its own ([`Setup::run`]), so the screens keep moving; its
//! progress is picked up by a timer that runs only while it does.
//!
//! - Welcome → Installing → Finish ("Open Nookery"). Installing holds at least
//!   [`INSTALLING_AT_LEAST`], so it never flashes.
//! - The same version installed: Open Nookery, or Reinstall. An older one: Update. A newer one:
//!   Open Nookery only. Run as administrator: Close only.
//! - A failure shows its code (never a path) and Copy details; nothing was changed.
//! - Esc and the title bar's Close are Cancel, except while installing, which has no Cancel
//!   (it takes under a second, and rolls back on any error anyway).
//! - The uninstaller's window ([`UninstallFlow`]) is described in [`super::uninstall`].

use super::uninstall::{self, Outcome, Plan, Released, Removed, Uninstall};
use super::{Done, Failure, First, Job, Progress, Setup, VERSION, exit};
use crate::ui::{SetupScreen, SetupWindow, Shell, Theme};
use nookery_core::release::SetupAction;
use nookery_win::install::{NOOKERY_EXE, Step};
use slint::{CloseRequestResponse, ComponentHandle, PlatformError, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// The Installing screen shows at least this long.
pub const INSTALLING_AT_LEAST: Duration = Duration::from_millis(700);
/// How often the work's progress is picked up while it runs.
const POLL: Duration = Duration::from_millis(30);

/// The installer's window and what it's doing.
pub struct Flow {
    inner: Rc<Inner>,
}

struct Inner {
    ui: SetupWindow,
    setup: Arc<Setup>,
    me: Weak<Inner>,
    /// The screen the licence goes back to.
    back: Cell<SetupScreen>,
    /// The job running, or the last one (for Try again).
    job: Cell<Job>,
    work: RefCell<Option<Work>>,
    poll: Timer,
    code: RefCell<String>,
    exit: Cell<i32>,
    closed: Cell<bool>,
    on_close: Box<dyn Fn()>,
}

/// A job on its thread.
struct Work {
    messages: mpsc::Receiver<Message>,
    started: Instant,
    finished: Option<Result<Done, Failure>>,
}

enum Message {
    Progress(Progress),
    Finished(Result<Done, Failure>),
}

impl Flow {
    /// The window, at the screen `setup` starts with (not shown yet). `on_close` runs once,
    /// when setup is done: the window has been hidden.
    pub fn new(setup: Arc<Setup>, on_close: impl Fn() + 'static) -> Result<Flow, PlatformError> {
        let ui = SetupWindow::new()?;
        ui.set_licence_text(crate::present::setup_licence_text().into());
        let inner = Rc::new_cyclic(|me| Inner {
            ui,
            setup,
            me: me.clone(),
            back: Cell::new(SetupScreen::Welcome),
            job: Cell::new(Job::Install),
            work: RefCell::new(None),
            poll: Timer::default(),
            code: RefCell::new(String::new()),
            exit: Cell::new(exit::OK),
            closed: Cell::new(false),
            on_close: Box::new(on_close),
        });
        inner.connect();
        inner.show_first();
        Ok(Flow { inner })
    }

    pub fn window(&self) -> &SetupWindow {
        &self.inner.ui
    }

    pub fn screen(&self) -> SetupScreen {
        self.inner.ui.get_screen()
    }

    /// What the process exits with: 0, or 1 after a refusal or a failure.
    pub fn exit_code(&self) -> i32 {
        self.inner.exit.get()
    }

    /// Whether setup is done and its window hidden.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }
}

impl Inner {
    fn connect(&self) {
        let me = self.me.clone();
        let with = move |f: fn(&Inner)| {
            let me = me.clone();
            move || {
                if let Some(inner) = me.upgrade() {
                    f(&inner);
                }
            }
        };
        self.ui.on_primary_clicked(with(Inner::primary));
        self.ui.on_secondary_clicked(with(Inner::secondary));
        self.ui.on_link_clicked(with(Inner::link));
        self.ui.on_close_clicked(with(Inner::cancel));
        let me = self.me.clone();
        self.ui.window().on_close_requested(move || {
            let Some(inner) = me.upgrade() else {
                return CloseRequestResponse::HideWindow;
            };
            if inner.busy() {
                return CloseRequestResponse::KeepWindowShown;
            }
            inner.finish();
            CloseRequestResponse::HideWindow
        });
    }

    fn show_first(&self) {
        let ui = &self.ui;
        let this = VERSION.to_owned();
        let screen = match self.setup.first() {
            First::Elevated => {
                self.exit.set(exit::FAILED);
                SetupScreen::Elevated
            }
            First::Action(SetupAction::Install) if self.setup.old_nooks => {
                SetupScreen::WelcomeOldNooks
            }
            First::Action(SetupAction::Install) => SetupScreen::Welcome,
            First::Action(SetupAction::Reinstall) => {
                ui.set_version(this.into());
                SetupScreen::AlreadyInstalled
            }
            First::Action(SetupAction::Update { from }) => {
                ui.set_version(from.to_string().into());
                ui.set_other_version(this.into());
                SetupScreen::Update
            }
            First::Action(SetupAction::NewerInstalled { installed }) => {
                ui.set_other_version(installed.to_string().into());
                SetupScreen::NewerInstalled
            }
        };
        ui.set_screen(screen);
    }

    fn busy(&self) -> bool {
        self.work.borrow().is_some()
    }

    fn primary(&self) {
        use SetupScreen as S;
        match self.ui.get_screen() {
            S::Welcome | S::WelcomeOldNooks => self.start(Job::Install),
            S::Update => self.start(Job::Update),
            S::NotClosed => self.start(self.job.get()),
            S::Finished | S::AlreadyInstalled | S::NewerInstalled => {
                self.open_nookery();
                self.close();
            }
            S::Licence => self.ui.set_screen(self.back.get()),
            S::Installing => {}
            _ => self.close(),
        }
    }

    fn secondary(&self) {
        use SetupScreen as S;
        match self.ui.get_screen() {
            S::AlreadyInstalled => self.start(Job::Reinstall),
            S::Failed => {
                let details = format!("Nookery Setup {VERSION}\r\nError {}", self.code.borrow());
                let _ = super::copy_text(&details);
            }
            S::Installing => {}
            _ => self.close(),
        }
    }

    fn link(&self) {
        let screen = self.ui.get_screen();
        if matches!(screen, SetupScreen::Welcome | SetupScreen::WelcomeOldNooks) {
            self.back.set(screen);
            self.ui.set_screen(SetupScreen::Licence);
        }
    }

    /// Esc, or the title bar's Close: Cancel, except while installing. From the licence it
    /// goes back.
    fn cancel(&self) {
        match self.ui.get_screen() {
            SetupScreen::Installing => {}
            SetupScreen::Licence => self.ui.set_screen(self.back.get()),
            _ => self.close(),
        }
    }

    fn start(&self, job: Job) {
        if self.busy() {
            return;
        }
        self.job.set(job);
        self.ui.set_progress(0.0);
        self.ui.set_step("".into());
        self.ui.set_screen(SetupScreen::Installing);
        let (send, messages) = mpsc::channel();
        let setup = self.setup.clone();
        let spawned = std::thread::Builder::new()
            .name("nookery-setup".into())
            .spawn(move || {
                let progress = send.clone();
                let result = setup.run(job, &mut |p| {
                    let _ = progress.send(Message::Progress(p));
                });
                let _ = send.send(Message::Finished(result));
            });
        if spawned.is_err() {
            self.land(Err(Failure::Failed("0.0".into())));
            return;
        }
        *self.work.borrow_mut() = Some(Work {
            messages,
            started: Instant::now(),
            finished: None,
        });
        let me = self.me.clone();
        self.poll.start(TimerMode::Repeated, POLL, move || {
            if let Some(inner) = me.upgrade() {
                inner.pick_up();
            }
        });
    }

    /// Takes the work's news; once it's finished and Installing has shown long enough, lands
    /// on the next screen.
    fn pick_up(&self) {
        let landed = {
            let mut work = self.work.borrow_mut();
            let Some(w) = work.as_mut() else {
                self.poll.stop();
                return;
            };
            loop {
                match w.messages.try_recv() {
                    Ok(Message::Progress(p)) => self.show_progress(p),
                    Ok(Message::Finished(result)) => w.finished = Some(result),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if w.finished.is_none() {
                            w.finished = Some(Err(Failure::Failed("0.0".into())));
                        }
                        break;
                    }
                }
            }
            if w.finished.is_some() && w.started.elapsed() >= INSTALLING_AT_LEAST {
                work.take().and_then(|w| w.finished)
            } else {
                None
            }
        };
        if let Some(result) = landed {
            self.poll.stop();
            self.land(result);
        }
    }

    fn show_progress(&self, p: Progress) {
        let (step, progress) = progress_words(p);
        self.ui.set_step(step.into());
        self.ui.set_progress(progress);
    }

    fn land(&self, result: Result<Done, Failure>) {
        match result {
            Ok(_) => {
                self.exit.set(exit::OK);
                if self.job.get() == Job::Update {
                    self.ui.set_other_version(VERSION.into());
                    self.ui.set_screen(SetupScreen::Updated);
                } else {
                    self.ui.set_screen(SetupScreen::Finished);
                }
            }
            Err(Failure::NotClosed) => {
                self.exit.set(exit::FAILED);
                self.ui.set_screen(SetupScreen::NotClosed);
            }
            Err(Failure::Failed(code)) => {
                self.exit.set(exit::FAILED);
                self.ui.set_code(code.as_str().into());
                *self.code.borrow_mut() = code;
                self.ui.set_screen(SetupScreen::Failed);
            }
        }
    }

    /// "Open Nookery": the installed `nookery.exe`, with no arguments.
    fn open_nookery(&self) {
        if let Ok(places) = self.setup.places() {
            let _ = super::launch(&places.dir().join(NOOKERY_EXE));
        }
    }

    fn close(&self) {
        if self.busy() {
            return;
        }
        let _ = self.ui.hide();
        self.finish();
    }

    fn finish(&self) {
        if !self.closed.replace(true) {
            (self.on_close)();
        }
    }
}

// ---- the uninstaller ----------------------------------------------------------------------

/// The uninstaller's window: Confirm → Putting things back → Uninstalled. Shared shortcuts left
/// hidden (the prompt declined): Try again, or Finish uninstalling without them. A release
/// that doesn't finish: Nookery is still installed, and nothing was removed.
pub struct UninstallFlow {
    inner: Rc<UninstallInner>,
}

struct UninstallInner {
    ui: SetupWindow,
    uninstall: Arc<Uninstall>,
    me: Weak<UninstallInner>,
    work: RefCell<Option<UninstallWork>>,
    poll: Timer,
    /// Items shown so far, over every try.
    shown: Cell<usize>,
    /// The last release, when it left shared shortcuts hidden (for Finish uninstalling).
    left: Cell<Option<Released>>,
    exit: Cell<i32>,
    closed: Cell<bool>,
    on_close: Box<dyn Fn()>,
}

struct UninstallWork {
    messages: mpsc::Receiver<UninstallMessage>,
    started: Instant,
    /// Where it lands, once the work is done.
    landing: Option<Landing>,
}

enum UninstallMessage {
    Plan(Plan),
    Released(Released),
    Removed(Result<Removed, String>),
}

enum Landing {
    Released(Released),
    Removed(Result<Removed, String>),
}

impl UninstallFlow {
    /// The window, at Confirm (not shown yet). `on_close` runs once, when it's done and the
    /// window hidden.
    pub fn new(
        uninstall: Arc<Uninstall>,
        on_close: impl Fn() + 'static,
    ) -> Result<UninstallFlow, PlatformError> {
        let ui = SetupWindow::new()?;
        ui.set_licence_text(crate::present::setup_licence_text().into());
        ui.set_screen(SetupScreen::UninstallConfirm);
        let inner = Rc::new_cyclic(|me| UninstallInner {
            ui,
            uninstall,
            me: me.clone(),
            work: RefCell::new(None),
            poll: Timer::default(),
            shown: Cell::new(0),
            left: Cell::new(None),
            exit: Cell::new(uninstall::exit::OK),
            closed: Cell::new(false),
            on_close: Box::new(on_close),
        });
        inner.connect();
        Ok(UninstallFlow { inner })
    }

    pub fn window(&self) -> &SetupWindow {
        &self.inner.ui
    }

    pub fn screen(&self) -> SetupScreen {
        self.inner.ui.get_screen()
    }

    /// What the process exits with ([`uninstall::exit`]).
    pub fn exit_code(&self) -> i32 {
        self.inner.exit.get()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }
}

impl UninstallInner {
    fn connect(&self) {
        let me = self.me.clone();
        let with = move |f: fn(&UninstallInner)| {
            let me = me.clone();
            move || {
                if let Some(inner) = me.upgrade() {
                    f(&inner);
                }
            }
        };
        self.ui.on_primary_clicked(with(UninstallInner::primary));
        self.ui
            .on_secondary_clicked(with(UninstallInner::secondary));
        self.ui.on_close_clicked(with(UninstallInner::cancel));
        let me = self.me.clone();
        self.ui.window().on_close_requested(move || {
            let Some(inner) = me.upgrade() else {
                return CloseRequestResponse::HideWindow;
            };
            if inner.busy() {
                return CloseRequestResponse::KeepWindowShown;
            }
            inner.cancelled();
            inner.finish();
            CloseRequestResponse::HideWindow
        });
    }

    fn busy(&self) -> bool {
        self.work.borrow().is_some()
    }

    fn primary(&self) {
        use SetupScreen as S;
        match self.ui.get_screen() {
            // Keep Nookery.
            S::UninstallConfirm => self.close(),
            S::StillHidden => self.start(None),
            S::PuttingBack => {}
            _ => self.close(),
        }
    }

    fn secondary(&self) {
        use SetupScreen as S;
        match self.ui.get_screen() {
            S::UninstallConfirm => self.start(None),
            S::StillHidden => {
                let left = self.left.get();
                if left.is_some() {
                    self.start(left);
                }
            }
            _ => {}
        }
    }

    /// Esc, or the title bar's Close: Cancel, except while putting things back.
    fn cancel(&self) {
        if self.ui.get_screen() != SetupScreen::PuttingBack {
            self.cancelled();
            self.close();
        }
    }

    /// Leaving at Still hidden removes nothing.
    fn cancelled(&self) {
        if self.ui.get_screen() == SetupScreen::StillHidden {
            self.exit.set(uninstall::exit::FAILED);
        }
    }

    /// Puts things back, then removes Nookery if everything is; or with `finish` (the release
    /// that left shared shortcuts hidden), removes the rest of Nookery without them.
    fn start(&self, finish: Option<Released>) {
        if self.busy() {
            return;
        }
        let settings = self.ui.get_remove_settings();
        self.ui.set_screen(SetupScreen::PuttingBack);
        let (send, messages) = mpsc::channel();
        let uninstall = self.uninstall.clone();
        let spawned = std::thread::Builder::new()
            .name("nookery-uninstall".into())
            .spawn(move || {
                let released = match finish {
                    Some(released) => released,
                    None => {
                        let plan = send.clone();
                        let released = uninstall.release(&mut |p| {
                            let _ = plan.send(UninstallMessage::Plan(p));
                        });
                        let _ = send.send(UninstallMessage::Released(released));
                        if released.outcome != Outcome::Everything {
                            return;
                        }
                        released
                    }
                };
                let removed = uninstall.remove(&released, settings);
                let _ = send.send(UninstallMessage::Removed(removed));
            });
        if spawned.is_err() {
            self.land(Landing::Released(Released {
                shown: 0,
                shared_left: 0,
                journal_reset: false,
                journal_empty: false,
                outcome: Outcome::Failed,
                code: 0,
            }));
            return;
        }
        *self.work.borrow_mut() = Some(UninstallWork {
            messages,
            started: Instant::now(),
            landing: None,
        });
        let me = self.me.clone();
        self.poll.start(TimerMode::Repeated, POLL, move || {
            if let Some(inner) = me.upgrade() {
                inner.pick_up();
            }
        });
    }

    fn pick_up(&self) {
        let landing = {
            let mut work = self.work.borrow_mut();
            let Some(w) = work.as_mut() else {
                self.poll.stop();
                return;
            };
            loop {
                match w.messages.try_recv() {
                    Ok(UninstallMessage::Plan(p)) => {
                        self.ui.set_items(count(p.hidden));
                        self.ui.set_shared(count(p.shared));
                    }
                    Ok(UninstallMessage::Released(r)) => {
                        self.shown.set(self.shown.get() + r.shown);
                        if r.outcome != Outcome::Everything {
                            w.landing = Some(Landing::Released(r));
                        } else {
                            self.left.set(None);
                        }
                    }
                    Ok(UninstallMessage::Removed(r)) => w.landing = Some(Landing::Removed(r)),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if w.landing.is_none() {
                            w.landing = Some(Landing::Removed(Err("8.0".into())));
                        }
                        break;
                    }
                }
            }
            if w.landing.is_some() && w.started.elapsed() >= INSTALLING_AT_LEAST {
                work.take().and_then(|w| w.landing)
            } else {
                None
            }
        };
        if let Some(landing) = landing {
            self.poll.stop();
            self.land(landing);
        }
    }

    fn land(&self, landing: Landing) {
        match landing {
            Landing::Released(r) => match r.stop_code() {
                Some(code) => {
                    self.exit.set(uninstall::exit::FAILED);
                    self.ui.set_code(code.into());
                    self.ui.set_screen(SetupScreen::ReleaseFailed);
                }
                None => {
                    self.left.set(Some(r));
                    self.ui.set_shared(count(r.shared_left));
                    self.ui.set_screen(SetupScreen::StillHidden);
                }
            },
            Landing::Removed(Ok(removed)) => {
                let shared_left = self.left.get().is_some();
                self.exit.set(if shared_left {
                    uninstall::exit::SHARED_LEFT
                } else {
                    uninstall::exit::OK
                });
                self.ui.set_items(count(self.shown.get()));
                self.ui.set_remove_settings(removed.settings);
                self.ui.set_screen(SetupScreen::Uninstalled);
            }
            Landing::Removed(Err(code)) => {
                self.exit.set(uninstall::exit::FAILED);
                self.ui.set_code(code.into());
                self.ui.set_screen(SetupScreen::RemoveFailed);
            }
        }
    }

    fn close(&self) {
        if self.busy() {
            return;
        }
        let _ = self.ui.hide();
        self.finish();
    }

    fn finish(&self) {
        if !self.closed.replace(true) {
            (self.on_close)();
        }
    }
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// A job's step, in words, and how far along the bar it is.
pub(crate) fn progress_words(p: Progress) -> (&'static str, f32) {
    match p {
        Progress::Closing => ("Closing Nookery\u{2026}", 0.1),
        Progress::Step(Step::Copying) => ("Copying Nookery\u{2026}", 0.35),
        Progress::Step(Step::AddingToStart) => ("Adding it to Start\u{2026}", 0.7),
        Progress::Step(Step::Registering) => ("Adding it to Start\u{2026}", 0.85),
        Progress::Step(Step::Done) => ("Done", 1.0),
    }
}

/// Setup with its window: shows it centred on the monitor under the pointer, runs the event
/// loop until setup is done, and returns the exit code. The renderer has been selected.
pub fn run(setup: Setup) -> i32 {
    let flow = match Flow::new(Arc::new(setup), || {
        let _ = slint::quit_event_loop();
    }) {
        Ok(flow) => flow,
        Err(_) => return exit::FAILED,
    };
    if !show_and_wait(flow.window(), flow.inner.setup.sandbox.is_some()) {
        return exit::FAILED;
    }
    flow.exit_code()
}

/// The uninstaller with its window, as [`run`].
pub fn run_uninstall(uninstall: Uninstall) -> i32 {
    let sandbox = uninstall.sandbox.is_some();
    let flow = match UninstallFlow::new(Arc::new(uninstall), || {
        let _ = slint::quit_event_loop();
    }) {
        Ok(flow) => flow,
        Err(_) => return uninstall::exit::FAILED,
    };
    if !show_and_wait(flow.window(), sandbox) {
        return uninstall::exit::FAILED;
    }
    flow.exit_code()
}

/// Shows `ui` centred on the monitor under the pointer and runs the event loop until the flow
/// quits it. False if the window couldn't be shown.
pub(crate) fn show_and_wait(ui: &SetupWindow, sandbox: bool) -> bool {
    ui.global::<Shell>().set_sandbox(sandbox);
    ui.global::<Shell>().set_scheme_override(scheme(sandbox));
    ui.global::<Theme>()
        .set_font_family(crate::windows::font_family().into());
    ui.set_motion(animation_effects());
    place_centred(ui.window());
    if ui.show().is_err() {
        return false;
    }
    let hwnd = crate::windows::hwnd(ui.window());
    if let Some(hwnd) = hwnd {
        round_corners(hwnd);
        // The uninstaller's copy in %TEMP% was allowed the foreground by the process that
        // started it; without asking, it can open behind Installed apps, where Enter and Esc
        // never reach it.
        // SAFETY: a live HWND.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd) };
    }
    ui.invoke_focus_keys();
    // The loops run only while the window has the focus; a change is set only when it
    // happens, so an idle window still draws nothing.
    let focus = Timer::default();
    let weak = ui.as_weak();
    focus.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        if let (Some(ui), Some(hwnd)) = (weak.upgrade(), hwnd) {
            // SAFETY: plain Win32 call.
            let active =
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }
                    == hwnd;
            if ui.get_active() != active {
                ui.set_active(active);
            }
        }
    });
    let _ = slint::run_event_loop_until_quit();
    true
}

/// Dark, the installer's hero. A development build's sandbox can preview light with
/// `NOOKERY_THEME=Light`.
fn scheme(sandbox: bool) -> i32 {
    if super::dev_rules() && sandbox && std::env::var("NOOKERY_THEME").as_deref() == Ok("Light") {
        1
    } else {
        2
    }
}

/// Windows' "Animation effects" (Settings › Accessibility › Visual effects).
fn animation_effects() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut on: i32 = 1;
    // SAFETY: a BOOL out pointer, as the action asks.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut on as *mut i32).cast(),
            0,
        )
    };
    ok == 0 || on != 0
}

/// Sizes the frameless window and centres it on the work area of the monitor under the
/// pointer.
fn place_centred(window: &slint::Window) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pointer = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls with valid out pointers.
    let (scale, work) = unsafe {
        GetCursorPos(&mut pointer);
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
        (dpi_x as f32 / 96.0, info.rcWork)
    };
    let w = (720.0 * scale).round() as i32;
    let h = (480.0 * scale).round() as i32;
    let x = work.left + ((work.right - work.left - w) / 2).max(0);
    let y = work.top + ((work.bottom - work.top - h) / 2).max(0);
    window.set_size(slint::PhysicalSize::new(w as u32, h as u32));
    window.set_position(slint::PhysicalPosition::new(x, y));
}

/// Windows 11's rounded corners (and its shadow) for the frameless window.
fn round_corners(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    let round = DWMWCP_ROUND;
    // SAFETY: a live HWND and a 4-byte value.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&round as *const i32).cast(),
            size_of::<i32>() as u32,
        )
    };
}
