//! `Nookery-Setup-<v>.exe --apply-update --wait <pid> [--relaunch]`: installing a downloaded
//! update, run by `nookery.exe` from `<install folder>\pending\` as it exits (Restart to
//! update, or Exit while an update waits). The main process only starts it once no drag,
//! notice or picker holds it back.
//!
//! 1. Waits up to [`WAIT`] for process `<pid>` to end. [`Setup::run`] then closes any copy
//!    still holding the single-instance lock, as an update from the window does.
//! 2. The same install as setup's Update ([`Setup::run`]): every file in place together, or
//!    none, rolled back on any failure.
//! 3. Done, with `--relaunch`: Nookery is started with no arguments (a normal start; Welcome
//!    doesn't open, it has welcomed already). The next start deletes the used setup file.
//! 4. Failed, with `--relaunch`: the old version, as it was, is started with
//!    `--update-failed <code>`, so About says so.
//! 5. A window ("Updating Nookery", with the steps) shows only if this takes over
//!    [`WINDOW_AFTER`].
//!
//! Exit codes are setup's ([`exit`]).

use super::screens;
use super::{Done, Failure, First, Job, Progress, Setup, exit};
use crate::ui::{SetupScreen, SetupWindow};
use nookery_core::release::SetupAction;
use nookery_win::install::NOOKERY_EXE;
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// How long the exiting Nookery has to end.
pub const WAIT: Duration = Duration::from_secs(15);
/// The window shows only for an update that takes longer than this.
pub const WINDOW_AFTER: Duration = Duration::from_secs(1);

enum Message {
    Progress(Progress),
    Finished(Result<Done, Failure>),
}

/// The number `--update-failed` carries: the Windows error, or `9100 + <stage>` without one
/// (9101 when Nookery didn't close).
pub fn failure_code(failure: &Failure) -> u32 {
    match failure {
        Failure::NotClosed => 9101,
        Failure::Failed(code) => {
            let (stage, os) = code.split_once('.').unwrap_or((code.as_str(), "0"));
            match os.parse::<u32>() {
                Ok(os) if os != 0 => os,
                _ => 9100 + stage.parse::<u32>().unwrap_or(0),
            }
        }
    }
}

/// `--apply-update`. `select_renderer` readies Slint, should the window be needed.
pub fn run(
    wait: u32,
    relaunch: bool,
    select_renderer: fn() -> Result<(), slint::PlatformError>,
) -> i32 {
    let setup = match Setup::from_env() {
        Ok(setup) => setup,
        Err(code) => return code,
    };
    let Ok(places) = setup.places() else {
        return exit::FAILED;
    };
    let nookery = places.dir().join(NOOKERY_EXE);
    wait_for_exit(wait, WAIT);

    let job = match setup.first() {
        First::Elevated => return exit::FAILED,
        First::Action(SetupAction::Install) => Job::Install,
        First::Action(SetupAction::Reinstall) => Job::Reinstall,
        First::Action(SetupAction::Update { .. }) => Job::Update,
        // Already newer: nothing to install.
        First::Action(SetupAction::NewerInstalled { .. }) => {
            if relaunch {
                let _ = super::launch(&nookery);
            }
            return exit::OK;
        }
    };

    let setup = Arc::new(setup);
    let (send, messages) = mpsc::channel();
    let worker = setup.clone();
    let spawned = std::thread::Builder::new()
        .name("nookery-apply".into())
        .spawn(move || {
            let progress = send.clone();
            let result = worker.run(job, &mut |p| {
                let _ = progress.send(Message::Progress(p));
            });
            let _ = send.send(Message::Finished(result));
        });
    let result = if spawned.is_err() {
        Err(Failure::Failed("0.0".into()))
    } else {
        wait_for_result(Rc::new(messages), select_renderer, setup.sandbox.is_some())
    };

    match result {
        Ok(_) => {
            if relaunch {
                let _ = super::launch(&nookery);
            }
            exit::OK
        }
        Err(failure) => {
            if relaunch {
                let code = failure_code(&failure);
                let _ = super::launch_with(&nookery, &format!("--update-failed {code}"));
            }
            exit::FAILED
        }
    }
}

/// The result, quietly if it comes within [`WINDOW_AFTER`], otherwise with the window up
/// until it does. A worker that ended without one failed.
fn wait_for_result(
    messages: Rc<mpsc::Receiver<Message>>,
    select_renderer: fn() -> Result<(), slint::PlatformError>,
    sandbox: bool,
) -> Result<Done, Failure> {
    let lost = || Err(Failure::Failed("0.0".into()));
    let until = std::time::Instant::now() + WINDOW_AFTER;
    let mut last = None;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        match messages.recv_timeout(left) {
            Ok(Message::Finished(result)) => return result,
            Ok(Message::Progress(p)) => last = Some(p),
            Err(mpsc::RecvTimeoutError::Disconnected) => return lost(),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
        }
    }
    if window_allowed()
        && select_renderer().is_ok()
        && let Some(result) = with_window(messages.clone(), last, sandbox)
    {
        return result;
    }
    loop {
        match messages.recv() {
            Ok(Message::Finished(result)) => return result,
            Ok(Message::Progress(_)) => {}
            Err(_) => return lost(),
        }
    }
}

/// Development builds, for tests: `NOOKERY_APPLY_WINDOW=off` keeps the window away.
fn window_allowed() -> bool {
    !(super::dev_rules() && std::env::var("NOOKERY_APPLY_WINDOW").as_deref() == Ok("off"))
}

/// Shows "Updating Nookery" until the result comes. None if the window couldn't be shown
/// (the result is still to come).
fn with_window(
    messages: Rc<mpsc::Receiver<Message>>,
    last: Option<Progress>,
    sandbox: bool,
) -> Option<Result<Done, Failure>> {
    let ui = SetupWindow::new().ok()?;
    ui.set_screen(SetupScreen::Updating);
    ui.set_progress(0.1);
    if let Some(p) = last {
        let (step, progress) = screens::progress_words(p);
        ui.set_step(step.into());
        ui.set_progress(progress);
    }
    // No Cancel: it's quick, and rolls back on any error anyway.
    ui.window()
        .on_close_requested(|| CloseRequestResponse::KeepWindowShown);
    let result: Rc<RefCell<Option<Result<Done, Failure>>>> = Rc::new(RefCell::new(None));
    let poll = Timer::default();
    let (weak, landed) = (ui.as_weak(), result.clone());
    poll.start(TimerMode::Repeated, Duration::from_millis(30), move || {
        let Some(ui) = weak.upgrade() else { return };
        loop {
            match messages.try_recv() {
                Ok(Message::Progress(p)) => {
                    let (step, progress) = screens::progress_words(p);
                    ui.set_step(step.into());
                    ui.set_progress(progress);
                }
                Ok(Message::Finished(r)) => {
                    *landed.borrow_mut() = Some(r);
                    let _ = ui.hide();
                    let _ = slint::quit_event_loop();
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *landed.borrow_mut() = Some(Err(Failure::Failed("0.0".into())));
                    let _ = ui.hide();
                    let _ = slint::quit_event_loop();
                    return;
                }
            }
        }
    });
    let shown = screens::show_and_wait(&ui, sandbox);
    poll.stop();
    if !shown {
        return None;
    }
    result.borrow_mut().take()
}

/// Waits up to `wait` for process `pid` to end. A pid that can't be opened has ended (or
/// was never there).
fn wait_for_exit(pid: u32, wait: Duration) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: plain Win32 calls; the handle is closed below.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return;
        }
        WaitForSingleObject(
            process,
            u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1),
        );
        CloseHandle(process);
    }
}
