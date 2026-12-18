//! Setup (`nookery-ui.exe --setup`): its flow, the install it does, and its screens.
//!
//! - **The flow**, headless: [`Flow`] on Slint's software renderer offscreen, over a sandbox
//!   install root (`<temp>\install\programs`, `start-menu`, `registry.json`). Install, Reinstall,
//!   Update (a running sandbox Nookery is closed and started again), a newer version, run as
//!   administrator, and a failure injected mid-install.
//! - **The uninstaller**, headless, over a sandbox with the real `nookery.exe` installed and
//!   items hidden in a nook: everything comes back before anything is removed; the settings box;
//!   a declined admin prompt (Try again, or Finish uninstalling); a release that fails; a
//!   running Nookery; Keep Nookery; and the exe's `--silent` exit codes and temp copy.
//! - **The exe**, run for real with `NOOKERY_SANDBOX` and `NOOKERY_PAYLOAD`: `--setup --silent`
//!   installs, and the installed `nookery-ui.exe` has no Mark of the Web though the setup file
//!   had one; with no payload it says so and exits 3; a faked elevated token changes nothing.
//! - **The screens**: every screen's words fit below the stage in the fixed 720 × 480 window,
//!   dark and light, at 100% and 150%, so no text is clipped. (In a layout, a Text's minimum
//!   is its whole line when it doesn't wrap, and its longest word and wrapped height when it
//!   does, so a layout whose minimum fits clips nothing.) With motion off every screen is a
//!   still frame, and a settled screen draws nothing more.
//! - With `NOOKERY_SETUP_SHOTS=<folder>`: every render is saved there as a PNG, with a sheet
//!   (`installer-final.png`: the flow left to right, dark on top, light below) and a 20 fps film
//!   of the dark flow (`installer-final.gif`). The film's frame cost at 150% goes to stderr.
//!   Nothing is written without it. (Run it with `--release`: the GIF encoder is slow
//!   unoptimised; the flow tests need a debug build's sandbox rules and are skipped there.)
//!
//! No test touches the real install places: the install module's counters of real folder
//! lookups and real `HKCU` opens are checked to be 0 at the end.
//!
//! Its own runner (no libtest): Slint's platform is set once per process and its components
//! live on one thread. Copied into a folder as `nookery.exe`, the binary is the stub Nookery
//! that setup installs and starts: it appends `start [<arguments>]` to `NOOKERY_STUB_LOG`, and
//! with `NOOKERY_STUB_HOLD` holds the sandbox's single-instance lock until it's asked to exit.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, ElementRoot};
use nookery_core::journal::HiddenJournal;
use nookery_core::json_file;
use nookery_core::model::{Layout, Nook, Placement, Rect};
use nookery_core::release::Version;
use nookery_ui::setup::screens::{Flow, INSTALLING_AT_LEAST, UninstallFlow};
use nookery_ui::setup::uninstall::Uninstall;
use nookery_ui::setup::{self, OwnedPayload, Setup};
use nookery_ui::ui::{SetupScreen, SetupWindow, Shell};
use nookery_win::hider;
use nookery_win::install::{self, Payload, motw, registry};
use nookery_win::instance::{self, Instance};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel};
use tempfile::TempDir;

const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 480.0;
/// The films' frame time: 20 fps.
const FRAME_MS: u64 = 50;
/// The shots' name.
const NAME: &str = "final";

/// Every screen, with its file name.
const SCREENS: [(SetupScreen, &str); 19] = [
    (SetupScreen::Welcome, "01-welcome"),
    (SetupScreen::WelcomeOldNooks, "02-welcome-0.1.4"),
    (SetupScreen::Installing, "03-installing"),
    (SetupScreen::Finished, "04-finished"),
    (SetupScreen::AlreadyInstalled, "05-already-installed"),
    (SetupScreen::Update, "06-update"),
    (SetupScreen::Updated, "07-updated"),
    (SetupScreen::NewerInstalled, "08-newer-installed"),
    (SetupScreen::Elevated, "09-elevated"),
    (SetupScreen::Failed, "10-failed"),
    (SetupScreen::NotClosed, "11-not-closed"),
    (SetupScreen::Licence, "12-licence"),
    (SetupScreen::UninstallConfirm, "13-uninstall-confirm"),
    (SetupScreen::PuttingBack, "14-putting-back"),
    (SetupScreen::Uninstalled, "15-uninstalled"),
    (SetupScreen::StillHidden, "16-still-hidden"),
    (SetupScreen::ReleaseFailed, "17-release-failed"),
    (SetupScreen::RemoveFailed, "18-remove-failed"),
    (SetupScreen::Updating, "19-updating"),
];

/// The sheet's flow, left to right.
const SHEET: [SetupScreen; 7] = [
    SetupScreen::Welcome,
    SetupScreen::Installing,
    SetupScreen::Finished,
    SetupScreen::Update,
    SetupScreen::UninstallConfirm,
    SetupScreen::PuttingBack,
    SetupScreen::Uninstalled,
];

/// The uninstall half of the film: each screen and how long it shows. `true`: a new window
/// opens (its intro plays). The install half is the real flow.
const FILM: [(SetupScreen, u64, bool); 3] = [
    (SetupScreen::UninstallConfirm, 2200, true),
    (SetupScreen::PuttingBack, 2600, false),
    (SetupScreen::Uninstalled, 2600, false),
];

fn main() {
    let me = std::env::current_exe().expect("the test's own path");
    if me
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("nookery.exe"))
    {
        stub();
        return;
    }
    slint::platform::set_platform(Box::new(Offscreen)).expect("the first platform");

    let mut tests: Vec<(&str, fn())> = vec![
        (
            "a_button_answers_the_first_pointer_click",
            a_button_answers_the_first_pointer_click,
        ),
        (
            "setup_mode_comes_from_the_arguments_and_the_name",
            setup_mode_comes_from_the_arguments_and_the_name,
        ),
        (
            "every_setup_screen_fits_moves_and_settles",
            every_setup_screen_fits_moves_and_settles,
        ),
    ];
    // The flow and the exe need a debug build's sandbox rules.
    if cfg!(debug_assertions) {
        tests.extend([
            (
                "install_goes_welcome_installing_finish_and_opens_nookery",
                install_goes_welcome_installing_finish_and_opens_nookery as fn(),
            ),
            (
                "the_same_version_is_already_installed_and_reinstall_repairs",
                the_same_version_is_already_installed_and_reinstall_repairs,
            ),
            (
                "an_older_version_updates_closing_and_restarting_nookery",
                an_older_version_updates_closing_and_restarting_nookery,
            ),
            (
                "an_install_closes_a_running_nookery_too_and_restarts_it_in_the_background",
                an_install_closes_a_running_nookery_too_and_restarts_it_in_the_background,
            ),
            (
                "in_guard_mode_an_update_restarts_nookery_plainly",
                in_guard_mode_an_update_restarts_nookery_plainly,
            ),
            (
                "enter_and_esc_work_at_open_and_tab_reaches_the_licence_link",
                enter_and_esc_work_at_open_and_tab_reaches_the_licence_link,
            ),
            (
                "a_newer_version_offers_no_install",
                a_newer_version_offers_no_install,
            ),
            (
                "run_as_administrator_is_refused_and_changes_nothing",
                run_as_administrator_is_refused_and_changes_nothing,
            ),
            (
                "a_failure_mid_install_shows_codes_only_and_changes_nothing",
                a_failure_mid_install_shows_codes_only_and_changes_nothing,
            ),
            (
                "the_licence_shows_in_place_with_back",
                the_licence_shows_in_place_with_back,
            ),
            (
                "with_0_1_4_installed_welcome_says_nookery_will_wait",
                with_0_1_4_installed_welcome_says_nookery_will_wait,
            ),
            (
                "silent_setup_installs_without_the_mark_of_the_web",
                silent_setup_installs_without_the_mark_of_the_web,
            ),
            (
                "without_a_payload_setup_says_so_and_exits_3",
                without_a_payload_setup_says_so_and_exits_3,
            ),
            (
                "a_faked_elevated_silent_setup_changes_nothing",
                a_faked_elevated_silent_setup_changes_nothing,
            ),
            (
                "uninstall_puts_everything_back_then_removes_nookery_and_keeps_settings",
                uninstall_puts_everything_back_then_removes_nookery_and_keeps_settings,
            ),
            (
                "ticking_remove_settings_removes_the_data_folder_after_a_complete_release",
                ticking_remove_settings_removes_the_data_folder_after_a_complete_release,
            ),
            (
                "settings_stay_while_an_unreadable_journal_is_left",
                settings_stay_while_an_unreadable_journal_is_left,
            ),
            (
                "a_declined_prompt_stops_at_still_hidden_then_try_again_finishes",
                a_declined_prompt_stops_at_still_hidden_then_try_again_finishes,
            ),
            (
                "finish_uninstalling_leaves_the_shared_records_and_the_data_folder",
                finish_uninstalling_leaves_the_shared_records_and_the_data_folder,
            ),
            (
                "a_release_that_fails_removes_nothing",
                a_release_that_fails_removes_nothing,
            ),
            (
                "a_running_nookery_is_closed_first",
                a_running_nookery_is_closed_first,
            ),
            (
                "removing_waits_for_a_closed_nookery_that_is_slow_to_exit",
                removing_waits_for_a_closed_nookery_that_is_slow_to_exit,
            ),
            ("keep_nookery_changes_nothing", keep_nookery_changes_nothing),
            ("silent_uninstall_exit_codes", silent_uninstall_exit_codes),
            (
                "silent_uninstall_from_the_install_folder_returns_the_real_result",
                silent_uninstall_from_the_install_folder_returns_the_real_result,
            ),
            (
                "update_fetch_downloads_a_newer_setup_file_into_pending",
                update_fetch_downloads_a_newer_setup_file_into_pending,
            ),
            (
                "update_fetch_answers_up_to_date_failed_and_never_writes_elsewhere",
                update_fetch_answers_up_to_date_failed_and_never_writes_elsewhere,
            ),
            (
                "apply_update_waits_installs_and_relaunches",
                apply_update_waits_installs_and_relaunches,
            ),
            (
                "apply_update_without_relaunch_starts_nothing",
                apply_update_without_relaunch_starts_nothing,
            ),
            (
                "a_failed_apply_rolls_back_and_relaunches_the_old_version_saying_so",
                a_failed_apply_rolls_back_and_relaunches_the_old_version_saying_so,
            ),
        ]);
    }
    let filter: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let mut failed = Vec::new();
    let mut ran = 0;
    for (name, test) in tests {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        ran += 1;
        eprint!("test {name} ... ");
        match catch_unwind(AssertUnwindSafe(test)) {
            Ok(()) => eprintln!("ok"),
            Err(_) => {
                eprintln!("FAILED");
                failed.push(name);
            }
        }
    }
    assert_eq!(
        install::real_folder_lookups(),
        0,
        "a real known folder was looked up"
    );
    assert_eq!(registry::real_opens(), 0, "a real HKCU key was opened");
    eprintln!("\n{ran} ran, {} failed", failed.len());
    if !failed.is_empty() {
        eprintln!("failed: {failed:#?}");
        std::process::exit(101);
    }
}

// ---- the stub Nookery ----------------------------------------------------------------------

/// Copied as `nookery.exe`: records its start, and with `NOOKERY_STUB_HOLD` holds the
/// sandbox's lock as a running Nookery does until it's asked to exit (or a minute passes).
/// With `NOOKERY_STUB_SLOW_EXIT_MS` it then takes that long more to exit, as a real one can.
fn stub() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log = std::env::var_os("NOOKERY_STUB_LOG").map(PathBuf::from);
    let note = |line: &str| {
        if let Some(log) = &log {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .expect("the stub's log");
            writeln!(f, "{line}").expect("write the stub's log");
        }
    };
    note(&format!("start [{}]", args.join(" ")));
    let Some(sandbox) = std::env::var_os("NOOKERY_SANDBOX") else {
        return;
    };
    if std::env::var_os("NOOKERY_STUB_HOLD").is_none() {
        return;
    }
    let (asked, exit) = std::sync::mpsc::channel();
    let name = instance::sandbox_name(Path::new(&sandbox));
    if let Ok(Some(held)) = Instance::acquire(
        &name,
        || {},
        move || {
            let _ = asked.send(());
        },
    ) {
        let _ = exit.recv_timeout(Duration::from_secs(60));
        drop(held);
        note("exit");
        if let Some(ms) = std::env::var("NOOKERY_STUB_SLOW_EXIT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
}

// ---- the offscreen platform ----------------------------------------------------------------

thread_local! {
    /// Slint's clock, in ms: moved on by hand.
    static CLOCK: Cell<u64> = const { Cell::new(0) };
    /// The window most recently made.
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Offscreen;

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
        Ok(window)
    }
    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK.with(Cell::get))
    }
}

fn window() -> Rc<MinimalSoftwareWindow> {
    WINDOW.with(|w| w.borrow().clone().expect("a window was made"))
}

/// Moves the clock on in frame steps, running timers, change handlers and animations.
fn tick(ms: u64) {
    let mut left = ms;
    loop {
        let step = left.min(FRAME_MS);
        CLOCK.with(|c| c.set(c.get() + step));
        slint::platform::update_timers_and_animations();
        left -= step;
        if left == 0 {
            break;
        }
    }
}

/// A frame, as packed RGB.
#[derive(Clone, PartialEq)]
struct Frame {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

fn render(window: &MinimalSoftwareWindow) -> Frame {
    let size = window.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); width * height];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width);
    });
    let rgb = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    Frame { width, height, rgb }
}

/// Whether the window wants drawing again `ms` after it was last drawn.
fn draws_again(window: &MinimalSoftwareWindow, ms: u64) -> bool {
    // A real draw first: drawing is what records what the frame depends on.
    render(window);
    tick(ms);
    window.draw_if_needed(|_| {})
}

fn set_scale(window: &MinimalSoftwareWindow, scale: f32) {
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(PhysicalSize::new(
        (WIDTH * scale) as u32,
        (HEIGHT * scale) as u32,
    ));
}

fn set_dark(ui: &SetupWindow, dark: bool) {
    ui.global::<Shell>()
        .set_scheme_override(if dark { 2 } else { 1 });
}

// ---- the flow, headless --------------------------------------------------------------------

/// A throwaway sandbox, with the stub's log in it. Setup's places are `<sandbox>\install\…`.
struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::Builder::new()
            .prefix("nookery-setup-")
            .tempdir()
            .expect("a sandbox");
        // The stubs this process starts (through setup) find their sandbox and log here.
        // SAFETY: the runner is one thread; setup's work threads read no environment.
        unsafe {
            std::env::set_var("NOOKERY_SANDBOX", dir.path());
            std::env::set_var("NOOKERY_STUB_LOG", dir.path().join("stub.log"));
            std::env::remove_var("NOOKERY_STUB_HOLD");
            std::env::remove_var("NOOKERY_TEST_ADMIN");
        }
        Sandbox { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn setup(&self, version: &str) -> Setup {
        Setup {
            sandbox: Some(self.path().to_owned()),
            payload: payload(),
            version: version.parse().unwrap(),
            elevated: false,
            old_nooks: false,
            instance: instance::sandbox_name(self.path()),
            fail_rename_at: None,
        }
    }

    fn places(&self) -> install::Places {
        install::places(true, Some(self.path())).unwrap()
    }

    fn installed_version(&self) -> Option<Version> {
        install::installed(&self.places()).map(|i| i.version)
    }

    /// Installs `version` directly, as an earlier setup would have.
    fn install(&self, version: &str) {
        let p = payload();
        install::install(
            &self.places(),
            &Payload {
                nookery: &p.nookery,
                nookery_ui: &p.nookery_ui,
                licence: p.licence,
                notices: p.notices,
            },
            &version.parse().unwrap(),
            &mut |_| {},
        )
        .unwrap();
    }

    fn dir(&self) -> PathBuf {
        self.places().dir()
    }

    fn stub_log(&self) -> String {
        std::fs::read_to_string(self.path().join("stub.log")).unwrap_or_default()
    }

    /// Waits for the stub's log to hold `starts` starts.
    fn wait_for_starts(&self, starts: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = self.stub_log();
            if log.lines().filter(|l| l.starts_with("start")).count() >= starts {
                return log;
            }
            assert!(Instant::now() < deadline, "the stub didn't start: {log:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Every file under the sandbox's install root and data folder, with its bytes and time.
    fn snapshot(&self) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
        let mut all = BTreeMap::new();
        for root in ["install", "data"] {
            walk(&self.path().join(root), &mut all);
        }
        all
    }
}

fn walk(dir: &Path, all: &mut BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            all.insert(path.clone(), (Vec::new(), std::time::UNIX_EPOCH));
            walk(&path, all);
        } else {
            let modified = entry.metadata().unwrap().modified().unwrap();
            all.insert(path.clone(), (std::fs::read(&path).unwrap(), modified));
        }
    }
}

/// The stub (this test binary) as `nookery.exe`, a little `nookery-ui.exe`, and the texts.
fn payload() -> OwnedPayload {
    OwnedPayload {
        nookery: std::fs::read(std::env::current_exe().unwrap())
            .unwrap()
            .into(),
        nookery_ui: b"nookery-ui.exe, for the tests".to_vec(),
        licence: setup::LICENCE,
        notices: setup::NOTICES,
    }
}

/// Setup's window for `setup`, shown offscreen.
fn open(setup: Setup) -> Flow {
    let flow = Flow::new(Arc::new(setup), || {}).expect("the setup window");
    flow.window().show().expect("shown offscreen");
    tick(10);
    flow
}

/// The labels of the controls showing.
fn labels(flow: &Flow) -> Vec<String> {
    flow.window()
        .root_element()
        .query_descendants()
        .find_all()
        .iter()
        .filter_map(|e| e.accessible_label().map(|l| l.to_string()))
        .filter(|l| !l.is_empty())
        .collect()
}

fn click(flow: &Flow, label: &str) {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(flow.window(), label).collect();
    assert!(!found.is_empty(), "no {label:?} among {:?}", labels(flow));
    found[0].invoke_accessible_default_action();
    tick(10);
}

/// A real pointer click (press and release, with the move before it) at the middle of the
/// control labelled `label`, as a mouse gives it: not its accessible action.
fn pointer_click(window: &SetupWindow, label: &str) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let found: Vec<_> = ElementHandle::find_by_accessible_label(window, label).collect();
    assert!(!found.is_empty(), "no {label:?}");
    let at = found[0].absolute_position();
    let size = found[0].size();
    let position = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let w = window.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    tick(10);
}

/// Each button answers one click: the installer's Licence, Back and Install, and the
/// uninstaller's Keep Nookery.
fn a_button_answers_the_first_pointer_click() {
    let sb = Sandbox::new();
    let flow = open(sb.setup("1.0.0-rc.1"));
    pointer_click(flow.window(), "License and notices");
    assert_eq!(flow.screen(), SetupScreen::Licence, "one click on the link");
    pointer_click(flow.window(), "Back");
    assert_eq!(flow.screen(), SetupScreen::Welcome, "one click on Back");
    pointer_click(flow.window(), "Install");
    assert_ne!(flow.screen(), SetupScreen::Welcome, "one click on Install");
    wait_for(&flow, SetupScreen::Finished);
    pointer_click(flow.window(), "Close");
    assert!(flow.is_closed(), "one click on Close");

    let flow = UninstallFlow::new(
        Arc::new(Uninstall {
            sandbox: Some(sb.path().to_owned()),
            park: None,
        }),
        || {},
    )
    .unwrap();
    flow.window().show().unwrap();
    tick(10);
    pointer_click(flow.window(), "Keep Nookery");
    assert!(flow.is_closed(), "one click on Keep Nookery");
}

/// Ticks (and waits, for the work's thread) until the screen is `screen`.
fn wait_for(flow: &Flow, screen: SetupScreen) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while flow.screen() != screen {
        assert!(
            Instant::now() < deadline,
            "still at {:?}, waiting for {screen:?}",
            flow.screen()
        );
        std::thread::sleep(Duration::from_millis(10));
        tick(30);
    }
}

fn setup_mode_comes_from_the_arguments_and_the_name() {
    use nookery_ui::setup::Mode;
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let ui = "nookery-ui.exe";
    let named = "Nookery-Setup-1.0.0-rc.1.exe";
    assert_eq!(
        setup::mode(&args(&["--setup"]), ui),
        Some(Mode::Setup { silent: false })
    );
    assert_eq!(
        setup::mode(&args(&["--setup", "--silent"]), ui),
        Some(Mode::Setup { silent: true })
    );
    assert_eq!(
        setup::mode(&args(&["--silent", "--setup"]), named),
        Some(Mode::Setup { silent: true })
    );
    // No arguments: setup under any name but nookery-ui.exe, in any case.
    assert_eq!(setup::mode(&[], named), Some(Mode::Setup { silent: false }));
    assert_eq!(setup::mode(&[], "Nookery-UI.EXE"), None);
    // The window modes, and anything else, aren't setup.
    assert_eq!(setup::mode(&args(&["--parent", "12"]), named), None);
    // The setup file run silently, by its name alone.
    assert_eq!(
        setup::mode(&args(&["--silent"]), named),
        Some(Mode::Setup { silent: true })
    );
    assert_eq!(setup::mode(&args(&["--silent"]), ui), None);
    // The updates' modes, under either name.
    assert_eq!(
        setup::mode(
            &args(&["--update-fetch", "--parent", "12", "--dir", r"C:\x"]),
            ui
        ),
        Some(Mode::UpdateFetch {
            parent: 12,
            dir: r"C:\x".into()
        })
    );
    assert_eq!(
        setup::mode(
            &args(&["--apply-update", "--relaunch", "--wait", "7"]),
            named
        ),
        Some(Mode::ApplyUpdate {
            wait: 7,
            relaunch: true
        })
    );
    assert_eq!(
        setup::mode(&args(&["--apply-update", "--wait", "7"]), named),
        Some(Mode::ApplyUpdate {
            wait: 7,
            relaunch: false
        })
    );
    assert_eq!(setup::mode(&args(&["--apply-update"]), named), None);
    assert_eq!(
        setup::mode(&args(&["--update-fetch", "--dir", "x"]), ui),
        None
    );
    assert_eq!(
        setup::mode(&args(&["--apply-update", "--wait", "x"]), named),
        None
    );
    assert_eq!(setup::mode(&args(&["--setup", "--other"]), ui), None);
}

fn install_goes_welcome_installing_finish_and_opens_nookery() {
    let sb = Sandbox::new();
    let flow = open(sb.setup("1.0.0-rc.1"));
    assert_eq!(flow.screen(), SetupScreen::Welcome);
    assert_eq!(flow.window().get_page().primary, "Install");

    let started = Instant::now();
    click(&flow, "Install");
    assert_eq!(flow.screen(), SetupScreen::Installing);
    wait_for(&flow, SetupScreen::Finished);
    assert!(
        started.elapsed() >= INSTALLING_AT_LEAST,
        "Installing flashed"
    );
    assert_eq!(flow.window().get_step(), "Done");

    let dir = sb.dir();
    for file in [
        install::NOOKERY_EXE,
        install::NOOKERY_UI_EXE,
        install::LICENCE_FILE,
        install::NOTICES_FILE,
    ] {
        assert!(dir.join(file).is_file(), "{file} installed");
    }
    assert!(sb.places().shortcut().is_file(), "the Start shortcut");
    assert_eq!(sb.installed_version(), Some("1.0.0-rc.1".parse().unwrap()));
    assert_eq!(sb.stub_log(), "", "nothing started yet");

    click(&flow, "Open Nookery");
    assert!(flow.is_closed(), "setup closes");
    assert_eq!(flow.exit_code(), 0);
    // The installed nookery.exe, with no arguments.
    assert_eq!(sb.wait_for_starts(1).trim(), "start []");
}

fn the_same_version_is_already_installed_and_reinstall_repairs() {
    let sb = Sandbox::new();
    sb.install("1.0.0-rc.1");
    let exe = sb.dir().join(install::NOOKERY_EXE);
    std::fs::remove_file(&exe).unwrap();

    let flow = open(sb.setup("1.0.0-rc.1"));
    assert_eq!(flow.screen(), SetupScreen::AlreadyInstalled);
    assert!(
        flow.window().get_page().body.contains(&format!(
            "{} is already installed",
            env!("CARGO_PKG_VERSION")
        )),
        "{}",
        flow.window().get_page().body
    );
    click(&flow, "Reinstall");
    wait_for(&flow, SetupScreen::Finished);
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        std::fs::read(std::env::current_exe().unwrap()).unwrap(),
        "nookery.exe repaired"
    );
    // Nothing was running, so nothing was started.
    assert_eq!(sb.stub_log(), "");
}

fn an_older_version_updates_closing_and_restarting_nookery() {
    let sb = Sandbox::new();
    sb.install("0.9.0");
    // The data folder and Start with Windows, which an update leaves alone.
    let data = sb.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("layout.json"), b"{\"nooks\":[]}").unwrap();
    let places = sb.places();
    let run = registry::Value::String(format!(
        "\"{}\" --background",
        sb.dir().join(install::NOOKERY_EXE).display()
    ));
    places
        .registry
        .set(install::RUN_KEY, install::RUN_VALUE, &run)
        .unwrap();
    let data_before = std::fs::read(data.join("layout.json")).unwrap();
    let data_time = std::fs::metadata(data.join("layout.json"))
        .unwrap()
        .modified()
        .unwrap();

    // The old version, running, and slow to exit once it has let go of its lock, as a real
    // one can be: the update waits for it.
    let name = instance::sandbox_name(sb.path());
    let mut running = Command::new(sb.dir().join(install::NOOKERY_EXE))
        .env("NOOKERY_STUB_HOLD", "1")
        .env("NOOKERY_STUB_SLOW_EXIT_MS", "2500")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !instance::is_running(&name) {
        assert!(Instant::now() < deadline, "the stub never took the lock");
        std::thread::sleep(Duration::from_millis(20));
    }

    let flow = open(sb.setup("1.0.0-rc.1"));
    assert_eq!(flow.screen(), SetupScreen::Update);
    assert_eq!(
        flow.window().get_page().body,
        format!("Update Nookery 0.9.0 to {}.", env!("CARGO_PKG_VERSION"))
    );
    // The copy started again holds the lock too, so the test can see it running.
    // SAFETY: one thread.
    unsafe { std::env::set_var("NOOKERY_STUB_HOLD", "1") };
    click(&flow, "Update");
    wait_for(&flow, SetupScreen::Updated);
    unsafe { std::env::remove_var("NOOKERY_STUB_HOLD") };

    // Closed, swapped, started again.
    let deadline = Instant::now() + Duration::from_secs(10);
    while running.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the old copy is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = sb.wait_for_starts(2);
    assert_eq!(
        log.lines().collect::<Vec<_>>()[..3],
        ["start []", "exit", "start [--background]"],
        "{log}"
    );
    assert_eq!(sb.installed_version(), Some("1.0.0-rc.1".parse().unwrap()));
    assert!(
        flow.window()
            .get_page()
            .body
            .contains(&format!("{} is installed", env!("CARGO_PKG_VERSION"))),
    );
    // Untouched: the data folder's bytes and time, and the Run value.
    assert_eq!(
        std::fs::read(data.join("layout.json")).unwrap(),
        data_before
    );
    assert_eq!(
        std::fs::metadata(data.join("layout.json"))
            .unwrap()
            .modified()
            .unwrap(),
        data_time
    );
    assert_eq!(
        places
            .registry
            .get(install::RUN_KEY, install::RUN_VALUE)
            .unwrap(),
        Some(run)
    );

    click(&flow, "Close");
    assert!(flow.is_closed());
    // The copy started again: asked to close, as an update would.
    let lock = instance::close_running(&name, Duration::from_secs(10))
        .unwrap()
        .expect("the restarted stub closes");
    drop(lock);
}

/// The installed stub, started holding the sandbox's lock as a running Nookery does.
fn run_installed_stub(sb: &Sandbox) -> std::process::Child {
    let name = instance::sandbox_name(sb.path());
    let running = Command::new(sb.dir().join(install::NOOKERY_EXE))
        .env("NOOKERY_STUB_HOLD", "1")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !instance::is_running(&name) {
        assert!(Instant::now() < deadline, "the stub never took the lock");
        std::thread::sleep(Duration::from_millis(20));
    }
    running
}

fn an_install_closes_a_running_nookery_too_and_restarts_it_in_the_background() {
    let sb = Sandbox::new();
    // Installed files and a running copy, but no Installed apps entry: an Install.
    sb.install("1.0.0-rc.1");
    let places = sb.places();
    places.registry.delete_key(install::UNINSTALL_KEY).unwrap();
    let mut running = run_installed_stub(&sb);

    let flow = open(sb.setup("1.0.0-rc.1"));
    assert_eq!(flow.screen(), SetupScreen::Welcome);
    click(&flow, "Install");
    wait_for(&flow, SetupScreen::Finished);
    running.wait().unwrap();
    let log = sb.wait_for_starts(2);
    assert_eq!(
        log.lines().collect::<Vec<_>>()[..3],
        ["start []", "exit", "start [--background]"],
        "{log}"
    );
}

fn in_guard_mode_an_update_restarts_nookery_plainly() {
    let sb = Sandbox::new();
    sb.install("0.9.0");
    let mut running = run_installed_stub(&sb);
    let mut setup = sb.setup("1.0.0-rc.1");
    setup.old_nooks = true;
    let flow = open(setup);
    click(&flow, "Update");
    wait_for(&flow, SetupScreen::Updated);
    running.wait().unwrap();
    let log = sb.wait_for_starts(2);
    assert_eq!(
        log.lines().collect::<Vec<_>>()[..3],
        ["start []", "exit", "start []"],
        "{log}"
    );
}

fn key(flow_window: &SetupWindow, text: slint::SharedString) {
    flow_window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    flow_window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    tick(10);
}

fn enter_and_esc_work_at_open_and_tab_reaches_the_licence_link() {
    use slint::platform::Key;
    // Enter, with no click first: Install.
    let sb = Sandbox::new();
    let flow = open(sb.setup("1.0.0-rc.1"));
    key(flow.window(), Key::Return.into());
    assert_eq!(flow.screen(), SetupScreen::Installing);
    wait_for(&flow, SetupScreen::Finished);
    // And on the next screen too: Esc closes.
    key(flow.window(), Key::Escape.into());
    assert!(flow.is_closed());

    // Esc at open: Cancel.
    let sb = Sandbox::new();
    let flow = open(sb.setup("1.0.0-rc.1"));
    key(flow.window(), Key::Escape.into());
    assert!(flow.is_closed());
    assert!(!sb.path().join("install").exists());

    // Tab reaches the link (it comes first, left of the buttons); Space opens it.
    let flow = open(sb.setup("1.0.0-rc.1"));
    key(flow.window(), Key::Tab.into());
    key(flow.window(), " ".into());
    assert_eq!(flow.screen(), SetupScreen::Licence);
    key(flow.window(), Key::Escape.into());
    assert_eq!(flow.screen(), SetupScreen::Welcome);

    // The uninstaller: Enter is Keep Nookery.
    let flow = UninstallFlow::new(
        Arc::new(Uninstall {
            sandbox: Some(sb.path().to_owned()),
            park: None,
        }),
        || {},
    )
    .unwrap();
    flow.window().show().unwrap();
    tick(10);
    key(flow.window(), Key::Return.into());
    assert!(flow.is_closed());
    assert_eq!(flow.exit_code(), 0);
}

fn a_newer_version_offers_no_install() {
    let sb = Sandbox::new();
    sb.install("9.0.0");
    let before = sb.snapshot();
    let flow = open(sb.setup("1.0.0-rc.1"));
    assert_eq!(flow.screen(), SetupScreen::NewerInstalled);
    assert_eq!(
        flow.window().get_page().body,
        "A newer Nookery (9.0.0) is already installed."
    );
    let page = flow.window().get_page();
    assert_eq!(page.primary, "Open Nookery");
    assert_eq!(page.secondary, "");
    for label in ["Install", "Update", "Reinstall"] {
        assert_eq!(
            ElementHandle::find_by_accessible_label(flow.window(), label).count(),
            0,
            "no {label}"
        );
    }
    assert!(sb.snapshot() == before, "nothing changed");
}

fn run_as_administrator_is_refused_and_changes_nothing() {
    let sb = Sandbox::new();
    let mut setup = sb.setup("1.0.0-rc.1");
    setup.elevated = true;
    let before = sb.snapshot();
    let flow = open(setup);
    assert_eq!(flow.screen(), SetupScreen::Elevated);
    assert_eq!(flow.window().get_page().primary, "Close");
    assert_eq!(flow.window().get_page().secondary, "");
    // Enter is Close here.
    click(&flow, "Close");
    assert!(flow.is_closed());
    assert_eq!(flow.exit_code(), 1);
    assert!(sb.snapshot() == before, "nothing changed");
    assert!(!sb.path().join("install").exists());
}

fn a_failure_mid_install_shows_codes_only_and_changes_nothing() {
    for (installed, fail_at) in [(None, 2), (Some("0.9.0"), 2), (Some("0.9.0"), 4)] {
        let sb = Sandbox::new();
        // The two roots are there already, as on any Windows profile.
        let places = sb.places();
        std::fs::create_dir_all(&places.programs).unwrap();
        std::fs::create_dir_all(&places.start_menu).unwrap();
        if let Some(v) = installed {
            sb.install(v);
        }
        let before = sb.snapshot();
        let mut setup = sb.setup("1.0.0-rc.1");
        setup.fail_rename_at = Some(fail_at);
        let flow = open(setup);
        click(&flow, flow.window().get_page().primary.as_str());
        wait_for(&flow, SetupScreen::Failed);

        let page = flow.window().get_page();
        assert_eq!(page.body, "Nothing was changed.");
        let code = flow.window().get_code().to_string();
        assert!(
            code.split('.').count() == 2 && code.split('.').all(|p| p.parse::<u32>().is_ok()),
            "a code, not a message: {code:?}"
        );
        for text in [&page.heading, &page.body, &page.code] {
            assert!(
                !text.contains(['\\', '/', ':']) && !text.contains("rename"),
                "no path or message: {text:?}"
            );
        }
        assert_eq!(flow.exit_code(), 1);
        // The sandbox as it was: no .new folder, no .old file, the same bytes and times.
        let after = sb.snapshot();
        assert!(
            after == before,
            "{installed:?}, rename {fail_at}: changed: {:?}",
            after
                .keys()
                .filter(|k| !before.contains_key(*k))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            sb.installed_version(),
            installed.map(|v| v.parse().unwrap())
        );
        click(&flow, "Close");
        assert!(flow.is_closed());
    }
}

fn the_licence_shows_in_place_with_back() {
    let sb = Sandbox::new();
    let flow = open(sb.setup("1.0.0-rc.1"));
    click(&flow, "License and notices");
    assert_eq!(flow.screen(), SetupScreen::Licence);
    let text = flow.window().get_licence_text();
    assert!(
        text.contains("free software under the MIT license"),
        "{text}"
    );
    assert!(text.contains("slint "), "the packages are listed");
    click(&flow, "Back");
    assert_eq!(flow.screen(), SetupScreen::Welcome);
}

fn with_0_1_4_installed_welcome_says_nookery_will_wait() {
    let sb = Sandbox::new();
    let mut setup = sb.setup("1.0.0-rc.1");
    setup.old_nooks = true;
    let flow = open(setup);
    assert_eq!(flow.screen(), SetupScreen::WelcomeOldNooks);
    let page = flow.window().get_page();
    assert_eq!(
        page.alert,
        "Clearpane Nooks 0.1.4 is installed. Nookery will wait until you uninstall it."
    );
    // It installs as usual: guard mode does the rest, and setup never touches 0.1.4.
    assert_eq!(page.primary, "Install");
}

// ---- the exe -------------------------------------------------------------------------------

/// `nookery-ui.exe`, copied as the setup file `Nookery-Setup-<v>.exe` into `<sandbox>\download`.
fn setup_file(sb: &Sandbox) -> PathBuf {
    let dir = sb.path().join("download");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("Nookery-Setup-{}.exe", setup::VERSION));
    std::fs::copy(env!("CARGO_BIN_EXE_nookery-ui"), &file).unwrap();
    file
}

fn silent(sb: &Sandbox, exe: &Path, payload: bool, elevated: bool) -> std::process::Output {
    let mut command = Command::new(exe);
    command
        .args(["--setup", "--silent"])
        .env("NOOKERY_SANDBOX", sb.path())
        .env_remove("NOOKERY_FAKE_ELEVATED")
        .env_remove("NOOKERY_PAYLOAD");
    if payload {
        command.env("NOOKERY_PAYLOAD", std::env::current_exe().unwrap());
    }
    if elevated {
        command.env("NOOKERY_FAKE_ELEVATED", "1");
    }
    command.output().expect("run setup")
}

fn silent_setup_installs_without_the_mark_of_the_web() {
    let sb = Sandbox::new();
    let file = setup_file(&sb);
    // Downloaded: the setup file carries the Mark of the Web.
    let mut zone = file.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    std::fs::write(PathBuf::from(zone), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    assert!(motw::has_mark(&file));

    let out = silent(&sb, &file, true, false);
    assert_eq!(out.status.code(), Some(0), "{out:?}");

    let dir = sb.dir();
    let ui = dir.join(install::NOOKERY_UI_EXE);
    assert_eq!(std::fs::read(&ui).unwrap(), std::fs::read(&file).unwrap());
    assert!(
        !motw::has_mark(&ui),
        "the installed nookery-ui.exe has no mark"
    );
    assert!(!motw::has_mark(&dir.join(install::NOOKERY_EXE)));
    assert_eq!(
        std::fs::read(dir.join(install::NOOKERY_EXE)).unwrap(),
        std::fs::read(std::env::current_exe().unwrap()).unwrap()
    );
    assert!(dir.join(install::LICENCE_FILE).is_file());
    assert!(dir.join(install::NOTICES_FILE).is_file());
    assert!(sb.places().shortcut().is_file());
    assert_eq!(
        sb.installed_version(),
        Some(setup::VERSION.parse().unwrap())
    );
    // Silent starts nothing.
    assert_eq!(sb.stub_log(), "");
}

fn without_a_payload_setup_says_so_and_exits_3() {
    let sb = Sandbox::new();
    let file = setup_file(&sb);
    let out = silent(&sb, &file, false, false);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("This build has no setup payload"));
    assert!(!sb.path().join("install").exists());
}

fn a_faked_elevated_silent_setup_changes_nothing() {
    let sb = Sandbox::new();
    let file = setup_file(&sb);
    let out = silent(&sb, &file, true, true);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!sb.path().join("install").exists());
}

// ---- the uninstaller -----------------------------------------------------------------------

/// The real `nookery.exe` (built now if it isn't up to date), beside `nookery-ui.exe`: the
/// uninstaller runs its `--release-all --report`.
fn real_nookery() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let profile = Path::new(env!("CARGO_BIN_EXE_nookery-ui"))
                .parent()
                .unwrap();
            let status = Command::new(env!("CARGO"))
                .args(["build", "-p", "nookery", "--offline", "--quiet"])
                .env("CARGO_TARGET_DIR", profile.parent().unwrap())
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .status()
                .expect("run cargo build");
            assert!(status.success(), "nookery.exe didn't build");
            profile.join("nookery.exe")
        })
        .clone()
}

/// What an uninstall test starts with: a sandbox Nookery installed (the real `nookery.exe`,
/// and `nookery_ui` as `nookery-ui.exe`), Start with Windows on, and `users` items on the
/// user's desktop and `shared` on the shared one, all hidden in one nook.
struct Desk {
    sb: Sandbox,
    user: Vec<String>,
    shared: Vec<String>,
}

impl Desk {
    fn new(users: usize, shared: usize, nookery_ui: &[u8]) -> Desk {
        let sb = Sandbox::new();
        let places = sb.places();
        let nookery = std::fs::read(real_nookery()).unwrap();
        install::install(
            &places,
            &Payload {
                nookery: &nookery,
                nookery_ui,
                licence: setup::LICENCE,
                notices: setup::NOTICES,
            },
            &"1.0.0-rc.1".parse().unwrap(),
            &mut |_| {},
        )
        .unwrap();
        let run = registry::Value::String(format!(
            "\"{}\" --background",
            sb.dir().join(install::NOOKERY_EXE).display()
        ));
        places
            .registry
            .set(install::RUN_KEY, install::RUN_VALUE, &run)
            .unwrap();

        let make = |folder: &str, n: usize| -> Vec<String> {
            let dir = sb.path().join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            (0..n)
                .map(|i| {
                    let path = dir.join(format!("item {i}.txt"));
                    std::fs::write(&path, "x").unwrap();
                    path.to_str().unwrap().to_owned()
                })
                .collect()
        };
        let user = make("user", users);
        let shared = make("shared", shared);
        let all: Vec<String> = user.iter().chain(&shared).cloned().collect();
        assert_eq!(hider::set_hidden(&all, true).done.len(), all.len());
        let mut journal = HiddenJournal::empty();
        for p in &all {
            journal = journal.with(p, "n", None);
        }
        let layout = Layout {
            nooks: vec![nook("n", &all)],
            ..Layout::default()
        };
        let data = sb.path().join("data");
        json_file::save(&data.join("layout.json"), &layout).unwrap();
        json_file::save(&data.join("hidden.json"), &journal).unwrap();
        Desk { sb, user, shared }
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        self.user.iter().chain(&self.shared)
    }

    fn data(&self) -> PathBuf {
        self.sb.path().join("data")
    }

    /// The shared items need the admin prompt, and it's declined (`true`); or Windows lets
    /// them show without it (`false`).
    fn decline_shared(&self, decline: bool) {
        for s in &self.shared {
            let args: &[&str] = if decline {
                &["/deny", "*S-1-1-0:(WA)"]
            } else {
                &["/remove:d", "*S-1-1-0"]
            };
            let ok = Command::new("icacls")
                .arg(s)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "icacls");
        }
        // SAFETY: the runner is one thread; the release's child reads it when it starts.
        unsafe {
            if decline {
                std::env::set_var("NOOKERY_TEST_ADMIN", "decline");
            } else {
                std::env::remove_var("NOOKERY_TEST_ADMIN");
            }
        }
    }

    /// Every install place is gone: the folder, the shortcut, Start with Windows and the
    /// Installed apps entry.
    fn assert_removed(&self) {
        let places = self.sb.places();
        assert!(!places.dir().exists(), "the install folder");
        assert!(!places.shortcut().exists(), "the Start shortcut");
        assert_eq!(
            places
                .registry
                .get(install::RUN_KEY, install::RUN_VALUE)
                .unwrap(),
            None,
            "Start with Windows"
        );
        assert_eq!(
            places
                .registry
                .get(install::UNINSTALL_KEY, "DisplayName")
                .unwrap(),
            None,
            "the Installed apps entry"
        );
        assert_eq!(install::installed(&places), None);
    }

    /// Everything under the install root, with bytes and times.
    fn install_snapshot(&self) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
        let mut all = BTreeMap::new();
        walk(&self.sb.path().join("install"), &mut all);
        all
    }

    fn journal_records(&self) -> usize {
        json_file::load(
            &self.data().join("hidden.json"),
            HiddenJournal::empty,
            &|_| {},
        )
        .unwrap()
        .entries
        .len()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        if !self.shared.is_empty() {
            self.decline_shared(false);
        }
    }
}

fn nook(id: &str, items: &[String]) -> Nook {
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 300.0,
        height: 200.0,
    };
    Nook {
        id: id.to_owned(),
        title: id.to_owned(),
        kind: Default::default(),
        folder_path: None,
        items: items.to_vec(),
        placement: Placement {
            display_id: "D".to_owned(),
            display_bounds: rect,
            rect,
        },
        rolled_up: false,
        tint: Default::default(),
        icon_size: Default::default(),
        sort: Default::default(),
        collects: None,
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

/// The uninstaller's window for the desk's sandbox, shown offscreen, at Confirm.
fn open_uninstall(desk: &Desk) -> UninstallFlow {
    let flow = UninstallFlow::new(
        Arc::new(Uninstall {
            sandbox: Some(desk.sb.path().to_owned()),
            park: None,
        }),
        || {},
    )
    .expect("the uninstaller's window");
    flow.window().show().expect("shown offscreen");
    tick(10);
    assert_eq!(flow.screen(), SetupScreen::UninstallConfirm);
    flow
}

fn press(flow: &UninstallFlow, label: &str) {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(flow.window(), label).collect();
    assert!(!found.is_empty(), "no {label:?} at {:?}", flow.screen());
    found[0].invoke_accessible_default_action();
    tick(10);
}

/// Ticks until the screen is `screen` (a release can take a while: it closes Nookery first).
fn wait_until(flow: &UninstallFlow, screen: SetupScreen) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while flow.screen() != screen {
        assert!(
            Instant::now() < deadline,
            "still at {:?}, waiting for {screen:?}",
            flow.screen()
        );
        std::thread::sleep(Duration::from_millis(10));
        tick(30);
    }
}

fn uninstall_puts_everything_back_then_removes_nookery_and_keeps_settings() {
    let desk = Desk::new(6, 2, b"nookery-ui.exe, for the tests");
    let flow = open_uninstall(&desk);
    let page = flow.window().get_page();
    assert_eq!(page.primary, "Keep Nookery", "the default keeps it");
    assert_eq!(page.secondary, "Uninstall");
    assert!(!flow.window().get_remove_settings(), "unticked at first");

    press(&flow, "Uninstall");
    assert_eq!(flow.screen(), SetupScreen::PuttingBack);
    wait_until(&flow, SetupScreen::Uninstalled);

    for item in desk.all() {
        assert!(!hider::is_hidden(item), "{item} shows again");
    }
    desk.assert_removed();
    assert!(desk.data().join("hidden.json").exists(), "settings kept");
    assert_eq!(desk.journal_records(), 0);
    assert_eq!(flow.window().get_items(), 8);
    assert!(!flow.window().get_remove_settings());
    assert_eq!(
        slint::Model::row_count(&flow.window().get_page().ticks),
        2,
        "no 'Your settings were removed'"
    );
    press(&flow, "Close");
    assert!(flow.is_closed());
    assert_eq!(flow.exit_code(), 0);
}

fn ticking_remove_settings_removes_the_data_folder_after_a_complete_release() {
    let desk = Desk::new(6, 2, b"nookery-ui.exe, for the tests");
    let flow = open_uninstall(&desk);
    press(&flow, "Also remove my Nookery settings");
    assert!(flow.window().get_remove_settings(), "ticked");
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::Uninstalled);

    for item in desk.all() {
        assert!(!hider::is_hidden(item));
    }
    desk.assert_removed();
    assert!(!desk.data().exists(), "the data folder is gone");
    assert!(desk.sb.path().join("user").is_dir(), "nothing else");
    assert!(flow.window().get_remove_settings());
    assert_eq!(flow.exit_code(), 0);
}

fn settings_stay_while_an_unreadable_journal_is_left() {
    let desk = Desk::new(2, 0, b"nookery-ui.exe, for the tests");
    // A journal set aside as unreadable: it may still list hidden items.
    std::fs::write(desk.data().join("hidden.json.bad"), "{ not json").unwrap();
    let flow = open_uninstall(&desk);
    press(&flow, "Also remove my Nookery settings");
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::Uninstalled);
    desk.assert_removed();
    assert!(
        desk.data().join("hidden.json.bad").exists(),
        "the data folder stays"
    );
    assert!(!flow.window().get_remove_settings(), "and says so");
    assert_eq!(flow.exit_code(), 0);
}

fn a_declined_prompt_stops_at_still_hidden_then_try_again_finishes() {
    let desk = Desk::new(6, 2, b"nookery-ui.exe, for the tests");
    desk.decline_shared(true);
    let flow = open_uninstall(&desk);
    press(&flow, "Also remove my Nookery settings");
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::StillHidden);

    assert_eq!(flow.window().get_shared(), 2);
    let page = flow.window().get_page();
    assert_eq!(page.primary, "Try again");
    assert_eq!(page.secondary, "Finish uninstalling");
    for item in &desk.user {
        assert!(!hider::is_hidden(item));
    }
    for item in &desk.shared {
        assert!(hider::is_hidden(item), "{item} still hidden");
    }
    assert!(
        desk.sb.dir().join(install::NOOKERY_EXE).is_file(),
        "nothing removed yet"
    );

    // Accepted this time.
    desk.decline_shared(false);
    press(&flow, "Try again");
    wait_until(&flow, SetupScreen::Uninstalled);
    for item in desk.all() {
        assert!(!hider::is_hidden(item));
    }
    desk.assert_removed();
    assert!(!desk.data().exists(), "ticked, and now complete");
    assert_eq!(flow.window().get_items(), 8);
    assert_eq!(flow.exit_code(), 0);
}

fn finish_uninstalling_leaves_the_shared_records_and_the_data_folder() {
    let desk = Desk::new(6, 2, b"nookery-ui.exe, for the tests");
    desk.decline_shared(true);
    let flow = open_uninstall(&desk);
    press(&flow, "Also remove my Nookery settings");
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::StillHidden);

    press(&flow, "Finish uninstalling");
    wait_until(&flow, SetupScreen::Uninstalled);
    desk.assert_removed();
    for item in &desk.shared {
        assert!(hider::is_hidden(item), "{item} still hidden");
    }
    assert_eq!(
        desk.journal_records(),
        2,
        "hidden.json keeps its 2 records though the box was ticked"
    );
    assert!(
        !flow.window().get_remove_settings(),
        "settings kept, and said so"
    );
    assert_eq!(flow.window().get_items(), 6);
    assert_eq!(flow.exit_code(), 2);
}

fn a_release_that_fails_removes_nothing() {
    let desk = Desk::new(3, 0, b"nookery-ui.exe, for the tests");
    let before = desk.install_snapshot();
    let journal = std::fs::read(desk.data().join("hidden.json")).unwrap();
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(desk.data().join("hidden.json"))
            .unwrap()
    };
    let flow = open_uninstall(&desk);
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::ReleaseFailed);
    drop(held);

    assert_eq!(
        flow.window().get_code(),
        "5.32",
        "a sharing violation, as a code"
    );
    assert!(desk.install_snapshot() == before, "nothing removed");
    assert_eq!(
        std::fs::read(desk.data().join("hidden.json")).unwrap(),
        journal
    );
    for item in desk.all() {
        assert!(hider::is_hidden(item));
    }
    press(&flow, "Close");
    assert_eq!(flow.exit_code(), 1);
}

fn a_running_nookery_is_closed_first() {
    let desk = Desk::new(2, 0, b"nookery-ui.exe, for the tests");
    let stub = desk.sb.path().join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), stub.join("nookery.exe")).unwrap();
    let mut running = Command::new(stub.join("nookery.exe"))
        .env("NOOKERY_STUB_HOLD", "1")
        .spawn()
        .unwrap();
    let name = instance::sandbox_name(desk.sb.path());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !instance::is_running(&name) {
        assert!(Instant::now() < deadline, "the stub didn't start");
        std::thread::sleep(Duration::from_millis(20));
    }

    let flow = open_uninstall(&desk);
    press(&flow, "Uninstall");
    wait_until(&flow, SetupScreen::Uninstalled);
    let _ = running.wait();
    assert!(
        desk.sb.stub_log().contains("exit"),
        "{:?}",
        desk.sb.stub_log()
    );
    desk.assert_removed();
    for item in desk.all() {
        assert!(!hider::is_hidden(item));
    }
}

fn removing_waits_for_a_closed_nookery_that_is_slow_to_exit() {
    use nookery_ui::setup::uninstall::{Outcome, Released};
    let sb = Sandbox::new();
    sb.install("0.9.0");
    // Running from the install folder, then closed as the release closes it: it lets go of
    // its lock at once but exits only 2.5 s later, and until then the folder can't move.
    let name = instance::sandbox_name(sb.path());
    let mut running = Command::new(sb.dir().join(install::NOOKERY_EXE))
        .env("NOOKERY_STUB_HOLD", "1")
        .env("NOOKERY_STUB_SLOW_EXIT_MS", "2500")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !instance::is_running(&name) {
        assert!(Instant::now() < deadline, "the stub never took the lock");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(
        instance::close_running(&name, Duration::from_secs(10))
            .unwrap()
            .expect("the stub closes"),
    );
    assert!(running.try_wait().unwrap().is_none(), "not exited yet");

    let uninstall = Uninstall {
        sandbox: Some(sb.path().to_path_buf()),
        park: None,
    };
    let released = Released {
        shown: 0,
        shared_left: 0,
        journal_reset: false,
        journal_empty: true,
        outcome: Outcome::Everything,
        code: 0,
    };
    if let Err(code) = uninstall.remove(&released, false) {
        panic!("Error {code}");
    }
    assert!(running.try_wait().unwrap().is_some(), "waited for it");
    assert!(!sb.dir().exists());
}

fn keep_nookery_changes_nothing() {
    let desk = Desk::new(2, 1, b"nookery-ui.exe, for the tests");
    let before = desk.sb.snapshot();
    let flow = open_uninstall(&desk);
    press(&flow, "Keep Nookery");
    assert!(flow.is_closed());
    assert_eq!(flow.exit_code(), 0);
    assert!(desk.sb.snapshot() == before, "nothing changed");
    for item in desk.all() {
        assert!(hider::is_hidden(item));
    }
}

/// The installed `nookery-ui.exe`'s copy in `<sandbox>\temp`, run `--uninstall --silent --from
/// <from>` with `TEMP` there too.
fn silent_uninstall(desk: &Desk, from: &Path) -> std::process::Output {
    let temp = desk.sb.path().join("temp");
    let copy = temp.join("Nookery-uninstall-test");
    std::fs::create_dir_all(&copy).unwrap();
    let exe = copy.join(install::NOOKERY_UI_EXE);
    std::fs::copy(env!("CARGO_BIN_EXE_nookery-ui"), &exe).unwrap();
    Command::new(&exe)
        .args(["--uninstall", "--silent", "--from"])
        .arg(from)
        .env("NOOKERY_SANDBOX", desk.sb.path())
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .output()
        .expect("run the uninstaller")
}

fn silent_uninstall_exit_codes() {
    let ui = std::fs::read(env!("CARGO_BIN_EXE_nookery-ui")).unwrap();

    // Complete: 0, and the settings are kept.
    let desk = Desk::new(3, 1, &ui);
    let out = silent_uninstall(&desk, &desk.sb.dir());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    desk.assert_removed();
    for item in desk.all() {
        assert!(!hider::is_hidden(item));
    }
    assert!(desk.data().join("hidden.json").exists());
    drop(desk);

    // Shared shortcuts left hidden: 2, and everything else removed.
    let desk = Desk::new(3, 2, &ui);
    desk.decline_shared(true);
    let out = silent_uninstall(&desk, &desk.sb.dir());
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    desk.assert_removed();
    assert_eq!(desk.journal_records(), 2);
    drop(desk);

    // A release that fails: 1, nothing removed.
    let desk = Desk::new(3, 0, &ui);
    let before = desk.install_snapshot();
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(desk.data().join("hidden.json"))
            .unwrap()
    };
    let out = silent_uninstall(&desk, &desk.sb.dir());
    drop(held);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(desk.install_snapshot() == before, "nothing removed");

    // A folder that isn't the install's: 1, nothing done.
    let out = silent_uninstall(&desk, &desk.sb.path().join("user"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(desk.install_snapshot() == before, "nothing removed");
    for item in desk.all() {
        assert!(hider::is_hidden(item));
    }
}

/// The installed `nookery-ui.exe --uninstall --silent`, run for real with `TEMP` in the
/// sandbox: the first process hops to its copy there and waits for it.
fn installed_silent_uninstall(desk: &Desk) -> std::process::Output {
    let temp = desk.sb.path().join("temp");
    std::fs::create_dir_all(&temp).unwrap();
    Command::new(desk.sb.dir().join(install::NOOKERY_UI_EXE))
        .args(["--uninstall", "--silent"])
        .env("NOOKERY_SANDBOX", desk.sb.path())
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .output()
        .expect("run the installed uninstaller")
}

fn temp_copies(desk: &Desk) -> usize {
    std::fs::read_dir(desk.sb.path().join("temp"))
        .map(|d| {
            d.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("Nookery-uninstall-")
                })
                .count()
        })
        .unwrap_or(0)
}

fn silent_uninstall_from_the_install_folder_returns_the_real_result() {
    let ui = std::fs::read(env!("CARGO_BIN_EXE_nookery-ui")).unwrap();

    // Complete: 0, and everything is already gone when it returns, the folder its first
    // process ran from included.
    let desk = Desk::new(2, 0, &ui);
    let out = installed_silent_uninstall(&desk);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    desk.assert_removed();
    for item in desk.all() {
        assert!(!hider::is_hidden(item));
    }
    // Soft: the temp copy's folder should be gone within 10 s of its exit.
    let deadline = Instant::now() + Duration::from_secs(12);
    while temp_copies(&desk) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    if temp_copies(&desk) == 0 {
        eprint!("(the temp copy's folder is gone) ");
    } else {
        eprint!("(soft check: the temp copy's folder is still there after 12 s) ");
    }
    drop(desk);

    // Shared shortcuts left hidden: 2.
    let desk = Desk::new(2, 1, &ui);
    desk.decline_shared(true);
    let out = installed_silent_uninstall(&desk);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    desk.assert_removed();
    drop(desk);

    // A release that fails: 1, and the install is as it was, its nookery-ui.exe included.
    let desk = Desk::new(2, 0, &ui);
    let before = desk.install_snapshot();
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(desk.data().join("hidden.json"))
            .unwrap()
    };
    let out = installed_silent_uninstall(&desk);
    drop(held);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(desk.install_snapshot() == before, "nothing removed");
}

// ---- updates: the fetch and the apply ------------------------------------------------------

/// Path to (status, body).
type Routes = Arc<std::sync::Mutex<BTreeMap<String, (u16, Vec<u8>)>>>;

/// A test HTTP server on 127.0.0.1: answers each path from its table (404 otherwise), and
/// counts the requests for each.
struct FeedServer {
    port: u16,
    routes: Routes,
    hits: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
}

impl FeedServer {
    fn start() -> FeedServer {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes: Routes = Arc::default();
        let hits: Arc<std::sync::Mutex<BTreeMap<String, usize>>> = Arc::default();
        let (table, count) = (routes.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (table, count) = (table.clone(), count.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut first = String::new();
                    if reader.read_line(&mut first).is_err() {
                        return;
                    }
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                    *count.lock().unwrap().entry(path.clone()).or_default() += 1;
                    let (status, body) = table
                        .lock()
                        .unwrap()
                        .get(&path)
                        .cloned()
                        .unwrap_or((404, b"not here".to_vec()));
                    let mut out = stream;
                    let _ = write!(
                        out,
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = out.write_all(&body);
                });
            }
        });
        FeedServer { port, routes, hits }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn serve(&self, path: &str, status: u16, body: &[u8]) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, body.to_vec()));
    }

    fn hits(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }

    /// A feed for `version` naming `/setup.exe`, with `body`'s size and `hash`.
    fn feed(&self, version: &str, size: usize, hash: &[u8; 32], url: Option<&str>) {
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        let feed = format!(
            r#"{{"Version":"{version}","Url":"{}","Sha256":"{hex}","Size":{size},"Notes":["Faster nooks."]}}"#,
            url.map_or_else(|| self.url("/setup.exe"), str::to_owned)
        );
        self.serve("/feed.json", 200, feed.as_bytes());
    }
}

/// `nookery-ui.exe --update-fetch` for the sandbox's install folder (or `dir`), with the
/// feed at `feed`: its exit code and its one line.
fn update_fetch(sb: &Sandbox, feed: &str, dir: Option<&Path>) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nookery-ui"))
        .args([
            "--update-fetch",
            "--parent",
            &std::process::id().to_string(),
        ])
        .arg("--dir")
        .arg(dir.map_or_else(|| sb.dir(), Path::to_owned))
        .env("NOOKERY_SANDBOX", sb.path())
        .env("NOOKERY_FEED_URL", feed)
        .output()
        .expect("run the fetch");
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "one line: {text:?}");
    (out.status.code(), text.trim().to_owned())
}

fn pending_names(sb: &Sandbox) -> Vec<String> {
    std::fs::read_dir(sb.dir().join("pending"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn update_fetch_downloads_a_newer_setup_file_into_pending() {
    use nookery_ipc::FetchReply;
    let sb = Sandbox::new();
    sb.install(setup::VERSION);
    let pending = sb.dir().join("pending");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(pending.join("Nookery-Setup-0.9.0.exe"), "old").unwrap();
    std::fs::write(pending.join("Nookery-Setup-9.9.9.exe.part"), "half").unwrap();

    let server = FeedServer::start();
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
    server.serve("/setup.exe", 200, &body);
    server.feed(
        "9.9.9",
        body.len(),
        &nookery_win::fetch::sha256(&body),
        None,
    );

    let (code, line) = update_fetch(&sb, &server.url("/feed.json"), None);
    assert_eq!(code, Some(0));
    assert_eq!(
        FetchReply::parse(&line),
        Some(FetchReply::Ready {
            version: "9.9.9".into(),
            notes: vec!["Faster nooks.".into()],
            sha256: nookery_core::release::to_hex(&nookery_win::fetch::sha256(&body)),
            size: body.len() as u64,
        }),
        "{line}"
    );
    assert_eq!(
        pending_names(&sb),
        ["Nookery-Setup-9.9.9.exe"],
        "the rest are gone"
    );
    assert_eq!(
        std::fs::read(pending.join("Nookery-Setup-9.9.9.exe")).unwrap(),
        body
    );

    // Again: already there with the right hash, so not downloaded again.
    let (_, again) = update_fetch(&sb, &server.url("/feed.json"), None);
    assert_eq!(again, line);
    assert_eq!(server.hits("/setup.exe"), 1);
}

fn update_fetch_answers_up_to_date_failed_and_never_writes_elsewhere() {
    use nookery_ipc::FetchReply;
    let server = FeedServer::start();
    let body = b"a setup file".to_vec();
    server.serve("/setup.exe", 200, &body);
    let sha = nookery_win::fetch::sha256(&body);

    // This version: up to date, and nothing is written.
    let sb = Sandbox::new();
    sb.install(setup::VERSION);
    server.feed(setup::VERSION, body.len(), &sha, None);
    let (code, line) = update_fetch(&sb, &server.url("/feed.json"), None);
    assert_eq!(code, Some(0));
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::UpToDate));
    assert!(!sb.dir().join("pending").exists());

    // A wrong hash: no file, not even a part.
    server.feed("9.9.9", body.len(), &[7; 32], None);
    let (_, line) = update_fetch(&sb, &server.url("/feed.json"), None);
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::Failed(9004)));
    assert_eq!(pending_names(&sb), Vec::<String>::new());

    // No feed there.
    let (_, line) = update_fetch(&sb, &server.url("/missing.json"), None);
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::Failed(404)));

    // A link to plain http anywhere but 127.0.0.1 is refused before anything connects.
    server.feed(
        "9.9.9",
        body.len(),
        &sha,
        Some("http://example.invalid/setup.exe"),
    );
    let (_, line) = update_fetch(&sb, &server.url("/feed.json"), None);
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::Failed(9007)));

    // A folder that isn't the install's: refused, and nothing written there.
    server.feed("9.9.9", body.len(), &sha, None);
    let elsewhere = sb.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (_, line) = update_fetch(&sb, &server.url("/feed.json"), Some(&elsewhere));
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::Failed(9008)));
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

    // No feed in this build: off.
    let (_, line) = update_fetch(&sb, "", None);
    assert_eq!(FetchReply::parse(&line), Some(FetchReply::Failed(9009)));
    assert_eq!(
        server.hits("/setup.exe"),
        1,
        "downloaded only for the wrong hash"
    );
}

/// The sandbox at 0.9.0, with this build's `nookery-ui.exe` waiting in `pending\` as the
/// setup file for this version.
fn update_waiting(sb: &Sandbox) -> PathBuf {
    sb.install("0.9.0");
    let pending = sb.dir().join("pending");
    std::fs::create_dir_all(&pending).unwrap();
    let file = pending.join(format!("Nookery-Setup-{}.exe", setup::VERSION));
    std::fs::copy(env!("CARGO_BIN_EXE_nookery-ui"), &file).unwrap();
    file
}

fn apply_update(sb: &Sandbox, file: &Path, wait: u32, relaunch: bool) -> std::process::Output {
    let mut command = Command::new(file);
    command.args(["--apply-update", "--wait", &wait.to_string()]);
    if relaunch {
        command.arg("--relaunch");
    }
    command
        .env("NOOKERY_SANDBOX", sb.path())
        .env("NOOKERY_PAYLOAD", std::env::current_exe().unwrap())
        .env("NOOKERY_APPLY_WINDOW", "off")
        .env_remove("NOOKERY_FAKE_ELEVATED")
        .output()
        .expect("run the apply")
}

fn apply_update_waits_installs_and_relaunches() {
    let sb = Sandbox::new();
    let file = update_waiting(&sb);
    // The exiting Nookery: a process that ends in about a second.
    let mut exiting = Command::new("ping")
        .args(["-n", "2", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let out = apply_update(&sb, &file, exiting.id(), true);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        exiting.try_wait().unwrap().is_some(),
        "it waited for the old process"
    );
    assert_eq!(
        sb.installed_version(),
        Some(setup::VERSION.parse().unwrap())
    );
    assert_eq!(
        std::fs::read(sb.dir().join(install::NOOKERY_UI_EXE)).unwrap(),
        std::fs::read(&file).unwrap(),
        "the setup file is the new nookery-ui.exe"
    );
    assert_eq!(sb.wait_for_starts(1).trim(), "start []", "a normal start");
}

fn apply_update_without_relaunch_starts_nothing() {
    let sb = Sandbox::new();
    let file = update_waiting(&sb);
    let out = apply_update(&sb, &file, u32::MAX - 7, false);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        sb.installed_version(),
        Some(setup::VERSION.parse().unwrap())
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(sb.stub_log(), "");
}

fn a_failed_apply_rolls_back_and_relaunches_the_old_version_saying_so() {
    let sb = Sandbox::new();
    let file = update_waiting(&sb);
    let before = sb.snapshot();
    // SAFETY: one thread; the apply process reads it.
    unsafe { std::env::set_var("NOOKERY_SETUP_FAIL_AT", "2") };
    let out = apply_update(&sb, &file, u32::MAX - 7, true);
    unsafe { std::env::remove_var("NOOKERY_SETUP_FAIL_AT") };
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(sb.snapshot() == before, "rolled back");
    assert_eq!(sb.installed_version(), Some("0.9.0".parse().unwrap()));
    assert_eq!(
        sb.wait_for_starts(1).trim(),
        "start [--update-failed 9102]",
        "the copying stage, with no Windows error"
    );
}

// ---- the screens ---------------------------------------------------------------------------

/// How long after a screen shows its still is taken: mid-stream for the moving screens, so
/// the sheet shows the show; settled for the rest.
fn still_at(screen: SetupScreen) -> u64 {
    match screen {
        SetupScreen::Installing | SetupScreen::PuttingBack => 1_100,
        SetupScreen::Finished | SetupScreen::Uninstalled => 650,
        _ => 3_000,
    }
}

/// The fake data each screen shows.
fn show(ui: &SetupWindow, screen: SetupScreen) {
    ui.set_screen(screen);
    ui.set_version("1.0.0".into());
    ui.set_other_version(
        match screen {
            SetupScreen::Update | SetupScreen::Updated => "1.1.0",
            SetupScreen::NewerInstalled => "1.2.0",
            _ => "",
        }
        .into(),
    );
    ui.set_items(37);
    ui.set_shared(3);
    ui.set_code("2.32".into());
    ui.set_progress(0.4);
    ui.set_step("Copying Nookery\u{2026}".into());
    ui.set_remove_settings(screen == SetupScreen::Uninstalled);
    ui.set_licence_text(setup::LICENCE.into());
}

fn every_setup_screen_fits_moves_and_settles() {
    let ui = SetupWindow::new().expect("the setup window");
    ui.show().expect("shown offscreen");
    let window = window();

    let shots = std::env::var_os("NOOKERY_SETUP_SHOTS").map(PathBuf::from);
    if let Some(dir) = &shots {
        std::fs::create_dir_all(dir).expect("the shots folder");
    }

    // Motion off: every screen is its final frame at once, and stays so.
    set_scale(&window, 1.0);
    set_dark(&ui, true);
    ui.set_motion(false);
    for screen in [
        SetupScreen::Welcome,
        SetupScreen::Installing,
        SetupScreen::Finished,
        SetupScreen::PuttingBack,
    ] {
        show(&ui, screen);
        ui.invoke_replay_intro();
        tick(1);
        let first = render(&window);
        tick(3_000);
        assert!(
            first == render(&window),
            "{screen:?}: with motion off the first frame is the last"
        );
    }
    ui.set_motion(true);

    // Settled, a screen draws nothing; a moving one draws on only while the window is active.
    for (screen, active, moves) in [
        (SetupScreen::Welcome, false, false),
        (SetupScreen::Finished, false, false),
        (SetupScreen::Installing, true, true),
        (SetupScreen::Installing, false, false),
    ] {
        ui.set_active(active);
        show(&ui, screen);
        tick(6_000);
        assert_eq!(
            draws_again(&window, 200),
            moves,
            "{screen:?}, active {active}: draws again"
        );
    }
    ui.set_active(true);

    let mut misfits = Vec::new();
    let mut checked = 0;
    // Two rows for the sheet: dark, then light.
    let mut rows: Vec<Vec<Frame>> = Vec::new();
    for dark in [true, false] {
        set_dark(&ui, dark);
        let mut row = Vec::new();
        for scale in [1.0_f32, 1.5] {
            set_scale(&window, scale);
            for (screen, file) in SCREENS {
                show(&ui, screen);
                tick(still_at(screen));
                assert_eq!(ui.get_dark(), dark, "{file}: the theme follows");
                let (w, h) = (ui.get_need_width(), ui.get_need_height());
                if w > WIDTH || h > HEIGHT {
                    misfits.push(format!(
                        "{} {file} at {}%: needs {w}x{h}",
                        if dark { "dark" } else { "light" },
                        scale * 100.0
                    ));
                }
                assert!(
                    !ui.get_page().heading.is_empty(),
                    "{file}: every screen has a heading"
                );
                checked += 1;
                let Some(dir) = &shots else { continue };
                let frame = render(&window);
                let theme = if dark { "dark" } else { "light" };
                let percent = (scale * 100.0) as u32;
                write_png(
                    &dir.join(format!("{NAME}-{theme}-{percent}-{file}.png")),
                    &frame,
                );
                if scale == 1.0 && SHEET.contains(&screen) {
                    row.push((SHEET.iter().position(|s| *s == screen), frame));
                }
            }
        }
        row.sort_by_key(|(i, _)| *i);
        rows.push(row.into_iter().map(|(_, f)| f).collect());
    }
    assert_eq!(checked, 2 * 2 * SCREENS.len());
    assert!(misfits.is_empty(), "screens that don't fit: {misfits:#?}");
    drop(ui);

    let Some(dir) = &shots else { return };
    write_png(
        &dir.join(format!("installer-{NAME}.png")),
        &contact_sheet(&rows),
    );
    let cost = film(1.5).1;
    eprintln!(
        "frame cost at 150%, full redraw: {:.1} ms average, {:.1} ms worst",
        cost.iter().sum::<f64>() / cost.len() as f64,
        cost.iter().cloned().fold(0.0, f64::max)
    );
    let (frames, _) = film(1.0);
    // Every tenth frame as a PNG too: GIF viewers differ, and the GIF's 256 colours band.
    let stills = dir.join(format!("film-{NAME}"));
    std::fs::create_dir_all(&stills).expect("the film's folder");
    for (i, f) in frames.iter().enumerate().step_by(10) {
        write_png(&stills.join(format!("{i:03}.png")), f);
    }
    write_gif(&dir.join(format!("installer-{NAME}.gif")), &frames);
}

/// The dark flow at `scale`, frame by frame: the frames, and each one's render time in ms.
/// The install half is the real flow, into a sandbox, with its window opening; the uninstall
/// half (Task 8's) is the screens with fake data.
fn film(scale: f32) -> (Vec<Frame>, Vec<f64>) {
    let mut frames = Vec::new();
    let mut cost = Vec::new();
    let mut shoot = |window: &MinimalSoftwareWindow| {
        tick(FRAME_MS);
        let start = Instant::now();
        frames.push(render(window));
        cost.push(start.elapsed().as_secs_f64() * 1_000.0);
    };

    // Release builds have no sandbox rules: the flow is filmed only where it can run.
    if cfg!(debug_assertions) {
        let sb = Sandbox::new();
        let flow = open(sb.setup(setup::VERSION));
        let window = window();
        set_dark(flow.window(), true);
        set_scale(&window, scale);
        flow.window().invoke_replay_intro();
        for _ in 0..3_000 / FRAME_MS {
            shoot(&window);
        }
        click(&flow, "Install");
        // Real time passes for the work's thread; the film's clock moves a frame at a time.
        let mut on_finish = 0;
        while on_finish < 2_600 / FRAME_MS {
            std::thread::sleep(Duration::from_millis(FRAME_MS));
            shoot(&window);
            if flow.screen() == SetupScreen::Finished {
                on_finish += 1;
            }
        }
        drop(flow);
    }

    let ui = SetupWindow::new().expect("the setup window");
    ui.show().expect("shown offscreen");
    let window = window();
    set_dark(&ui, true);
    set_scale(&window, scale);
    for (screen, ms, opens) in FILM {
        show(&ui, screen);
        if opens {
            ui.invoke_replay_intro();
        }
        for _ in 0..ms / FRAME_MS {
            shoot(&window);
        }
    }
    (frames, cost)
}

/// The frames in rows, with a gutter round each.
fn contact_sheet(rows: &[Vec<Frame>]) -> Frame {
    const GUTTER: usize = 32;
    const BACKDROP: [u8; 3] = [0x3A, 0x3F, 0x4A];
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let (fw, fh) = (rows[0][0].width, rows[0][0].height);
    let width = GUTTER + cols * (fw + GUTTER);
    let height = GUTTER + rows.len() * (fh + GUTTER);
    let mut rgb: Vec<u8> = BACKDROP.repeat(width * height);
    for (r, row) in rows.iter().enumerate() {
        for (c, f) in row.iter().enumerate() {
            let (x0, y0) = (GUTTER + c * (fw + GUTTER), GUTTER + r * (fh + GUTTER));
            for y in 0..f.height {
                let src = &f.rgb[y * f.width * 3..(y + 1) * f.width * 3];
                let at = ((y0 + y) * width + x0) * 3;
                rgb[at..at + src.len()].copy_from_slice(src);
            }
        }
    }
    Frame { width, height, rgb }
}

// ---- the films: each frame stores only the box that changed --------------------------------------

fn changed_box(a: &Frame, b: &Frame) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..a.height {
        let row = y * a.width * 3;
        for x in 0..a.width {
            let i = row + x * 3;
            if a.rgb[i..i + 3] != b.rgb[i..i + 3] {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    (x0 != usize::MAX).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

fn write_gif(path: &Path, frames: &[Frame]) {
    let (w, h) = (frames[0].width, frames[0].height);
    let file = std::fs::File::create(path).expect("the GIF file");
    let mut gif = gif::Encoder::new(file, w as u16, h as u16, &[]).expect("a GIF encoder");
    gif.set_repeat(gif::Repeat::Infinite).expect("it loops");
    let delay = (FRAME_MS / 10) as u16;
    let mut pending: Option<gif::Frame> = None;
    for (i, f) in frames.iter().enumerate() {
        let changed = if i == 0 {
            Some((0, 0, w, h))
        } else {
            changed_box(&frames[i - 1], f)
        };
        let Some((x, y, bw, bh)) = changed else {
            if let Some(p) = pending.as_mut() {
                p.delay += delay;
            }
            continue;
        };
        if let Some(p) = pending.take() {
            gif.write_frame(&p).expect("a GIF frame");
        }
        let mut part = Vec::with_capacity(bw * bh * 3);
        for row in y..y + bh {
            let at = (row * w + x) * 3;
            part.extend_from_slice(&f.rgb[at..at + bw * 3]);
        }
        let mut frame = gif::Frame::from_rgb_speed(bw as u16, bh as u16, &part, 10);
        frame.left = x as u16;
        frame.top = y as u16;
        frame.delay = delay;
        frame.dispose = gif::DisposalMethod::Keep;
        pending = Some(frame);
    }
    if let Some(p) = pending {
        gif.write_frame(&p).expect("the last GIF frame");
    }
}

// ---- a small PNG writer: fixed-Huffman deflate with run matches ---------------------------------

fn write_png(path: &Path, f: &Frame) {
    let stride = f.width * 3;
    let mut raw = Vec::with_capacity((stride + 1) * f.height);
    for y in 0..f.height {
        raw.push(0); // no filter
        raw.extend_from_slice(&f.rgb[y * stride..(y + 1) * stride]);
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(f.width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(f.height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib(&raw, stride + 1));
    chunk(&mut png, b"IEND", &[]);
    std::fs::write(path, png).expect("the PNG is written");
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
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

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    /// Writes `count` bits of `value`, least significant first.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// Writes a Huffman code, most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let mut rev = 0;
        for i in 0..len {
            rev |= ((code >> i) & 1) << (len - 1 - i);
        }
        self.put(rev, len);
    }
    fn literal(&mut self, v: u32) {
        match v {
            0..=143 => self.code(0x30 + v, 8),
            144..=255 => self.code(0x190 + v - 144, 9),
            256..=279 => self.code(v - 256, 7),
            _ => self.code(0xC0 + v - 280, 8),
        }
    }
}

const LEN_BASE: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// zlib with one fixed-Huffman block. Matches look back one pixel or one row only, which is
/// what flat UI art repeats.
fn zlib(data: &[u8], row: usize) -> Vec<u8> {
    let mut bits = Bits {
        out: vec![0x78, 0x01],
        acc: 0,
        n: 0,
    };
    bits.put(1, 1); // final block
    bits.put(1, 2); // fixed Huffman
    let run = |i: usize, d: usize| {
        if d > i || d > 32_768 {
            return 0;
        }
        let mut n = 0;
        while n < 258 && i + n < data.len() && data[i + n] == data[i + n - d] {
            n += 1;
        }
        n
    };
    let mut i = 0;
    while i < data.len() {
        let (a, b) = (run(i, 3), run(i, row));
        let (len, dist) = if a >= b { (a, 3) } else { (b, row) };
        if len < 3 {
            bits.literal(u32::from(data[i]));
            i += 1;
            continue;
        }
        let (len, dist) = (len as u32, dist as u32);
        let li = LEN_BASE
            .iter()
            .rposition(|&b| b <= len)
            .expect("a length code");
        bits.literal(257 + li as u32);
        bits.put(len - LEN_BASE[li], LEN_EXTRA[li]);
        let di = DIST_BASE
            .iter()
            .rposition(|&b| b <= dist)
            .expect("a distance code");
        bits.code(di as u32, 5);
        bits.put(dist - DIST_BASE[di], DIST_EXTRA[di]);
        i += len as usize;
    }
    bits.literal(256);
    if bits.n > 0 {
        bits.out.push(bits.acc as u8);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    bits.out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    bits.out
}
