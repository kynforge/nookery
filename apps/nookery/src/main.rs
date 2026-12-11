#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! `nookery.exe`. Its command-line modes, and the normal start: the guards, the lock, then the
//! app itself (`app::run`).

mod app;
mod child;
mod commands;
mod log;
mod menus;
mod places;
mod release_all;
mod tray;
mod ui_host;

use std::process::ExitCode;
use std::time::Duration;
use velopack::VelopackApp;

/// Velopack ends the uninstall hook after 30 seconds: leave room to finish after the admin
/// prompt's share of that.
const UNINSTALL_DEADLINE: Duration = Duration::from_secs(25);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Run as administrator to hide or show shared desktop shortcuts: just that, with no UI,
    // then exit. Handled before Velopack, which never starts Nookery with this argument, so
    // the elevated run does nothing else. It writes nothing of its own, not even a log line:
    // the user can write to the log folder, and could point it somewhere else. Its exit code
    // is all it reports, and the unelevated caller logs that.
    //
    // An elevated start is given a fresh environment, not the caller's, so it doesn't see
    // NOOKERY_SANDBOX: in a sandbox it works on the real folders' rules and refuses the
    // sandbox's paths. Sandbox tests of shared items stop at the admin prompt.
    if args.first().map(String::as_str) == Some(nookery_win::elevated::VERB) {
        let code = match places::admin_folders() {
            Ok(folders) => nookery_win::elevated::handle(&args, &folders),
            Err(_) => 1,
        };
        return exit_code(code);
    }

    // The shell helper: makes icons, opens files and shows Explorer's menus for the running
    // copy (`--parent <pid>` names it), over stdin and stdout, then exits when stdin closes or
    // after a minute with no request and no window of its own open. Handled before Velopack,
    // which never starts Nookery with this argument, so the helper does nothing else: no
    // lock, no engine, no log (its client logs what goes wrong).
    if args.first().map(String::as_str) == Some(nookery_win::shell_host::VERB) {
        return exit_code(nookery_win::shell_host::host_main(&args[1..]));
    }

    // Development builds only, for tests: whether the embedded manifest made this process
    // Per-Monitor v2. Prints `per-monitor-v2` or `other`.
    #[cfg(debug_assertions)]
    if args.first().map(String::as_str) == Some("--dpi-awareness") {
        let v2 = nookery_win::displays::is_per_monitor_v2();
        println!("{}", if v2 { "per-monitor-v2" } else { "other" });
        return ExitCode::SUCCESS;
    }

    // When the installer starts Nookery to install, update or uninstall it, Velopack handles
    // that here and exits. Uninstalling puts everything back on the desktop, so no file is
    // left hidden by an app that's gone. Updates are applied only when Nookery asks, never on
    // a start like --release-all.
    VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .on_before_uninstall_fast_callback(|_version| {
            release_all::run(Some(UNINSTALL_DEADLINE));
        })
        .run();

    let code = match args.first().map(String::as_str) {
        Some("--release-all") => release_all::run(None),
        _ => normal_start(args.iter().any(|a| a.eq_ignore_ascii_case("--background"))),
    };
    exit_code(code)
}

/// The normal start: one copy at a time, and nothing at all while Nooks 0.1.4 is installed.
/// Then the app runs until it's closed. `background`: `--background` was passed (Start with
/// Windows), so Welcome waits for a start someone asked for.
fn normal_start(background: bool) -> i32 {
    // A development build never runs on the real desktop: it needs a sandbox. Checked before
    // anything else, so it doesn't even write a log line in the real data folder.
    if places::dev_rules() && !places::is_sandbox() {
        eprintln!("A development build of Nookery needs NOOKERY_SANDBOX.");
        return 1;
    }
    // Checked before the lock is taken, so a copy stopped here (with its message box up)
    // never blocks release-all or ignores another start's request to show itself; and before
    // the engine reads or writes anything, and before any log line. It only looks for a folder.
    if places::old_nooks_installed() {
        tell_old_nooks_is_installed();
        return places::OLD_NOOKS_EXIT;
    }
    // Requests from other starts arrive on the lock's own thread; the app picks them up.
    let signals = app::Signals::new();
    let (show, exit) = (signals.clone(), signals.clone());
    // `app::run` keeps it for the life of the app.
    let instance = match nookery_win::instance::Instance::acquire(
        &places::instance_name(),
        move || show.request_show(),
        move || exit.request_exit(),
    ) {
        Ok(Some(instance)) => instance,
        // Another copy is running and has been asked to show itself.
        Ok(None) => return 0,
        Err(e) => {
            log::report(
                "Couldn't take the single-instance lock.",
                e.raw_os_error().map(|c| c as u32),
            );
            return 1;
        }
    };
    // OLE on the UI thread, for the nooks' drag and drop. Without it they just take no drops.
    let ole = nookery_win::dragdrop::ole();
    if let Err(e) = &ole {
        log::report(
            "Couldn't start OLE: the nooks won't take drops.",
            e.raw_os_error().map(|c| c as u32),
        );
    }
    let code = app::run(instance, signals, background);
    drop(ole);
    code
}

/// Says why Nookery won't start. Release builds only: a development build is run by tests.
fn tell_old_nooks_is_installed() {
    if places::dev_rules() {
        eprintln!("Nooks 0.1.4 is installed: Nookery starts nothing.");
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let text = wide(concat!(
        "Nooks 0.1.4 is still installed, and it looks after your desktop until it's ",
        "uninstalled. Nookery hasn't changed anything.\n\nUninstall Nooks, then start ",
        "Nookery again.",
    ));
    let caption = wide("Nookery");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        )
    };
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
