#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! `nookery.exe`. Its command-line modes, and the normal start: the guards, the lock, then the
//! app itself (`app::run`).

mod app;
mod commands;
mod guard;
mod log;
mod menus;
mod places;
mod release_all;
mod stats_host;
mod tray;
mod ui_host;
mod updates;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Run as administrator to hide or show shared desktop shortcuts: just that, with no UI,
    // then exit, so the elevated run does nothing else. It writes nothing of its own, not even
    // a log line: the user can write to the log folder, and could point it somewhere else. Its
    // exit code is all it reports, and the unelevated caller logs that.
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
    // after a minute with no request and no window of its own open. The helper does nothing
    // else: no lock, no engine, no log (its client logs what goes wrong).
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

    // The always-on-top stats nook, in a process of its own (started by the running copy).
    if args.first().map(String::as_str) == Some(nookery_win::stats::VERB) {
        if places::dev_rules() && !places::is_sandbox() {
            return exit_code(1);
        }
        let Ok(dir) = places::data_dir() else {
            return exit_code(1);
        };
        let path = dir.join(nookery_core::stats::FILE_NAME);
        return exit_code(nookery_win::stats::run(&path, &|m| log::line(m)));
    }
    // Prints which processes present how often, to check the frame rate (needs admin or
    // Performance Log Users, and a console: run from a terminal).
    if args.first().map(String::as_str) == Some(nookery_win::stats::PROBE_VERB) {
        let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
        return exit_code(nookery_win::stats::probe(secs));
    }

    let code = match args.first().map(String::as_str) {
        Some("--release-all") => {
            release_all::run(args.get(1).map(String::as_str) == Some("--report"))
        }
        _ => normal_start(
            args.iter().any(|a| a.eq_ignore_ascii_case("--background")),
            update_failed(&args),
        ),
    };
    exit_code(code)
}

/// The normal start: one copy at a time, and only guard mode while Nooks 0.1.4 is installed.
/// Then the app runs until it's closed. `background`: `--background` was passed (Start with
/// Windows), so Welcome waits for a start someone asked for. `update_failed`: the setup file
/// that tried to install an update put this version back and started it with
/// `--update-failed <code>`.
fn normal_start(background: bool, update_failed: Option<u32>) -> i32 {
    // A development build never runs on the real desktop: it needs a sandbox. Checked before
    // anything else, so it doesn't even write a log line in the real data folder.
    if places::dev_rules() && !places::is_sandbox() {
        eprintln!("A development build of Nookery needs NOOKERY_SANDBOX.");
        return 1;
    }
    // The same AppUserModelID as the Start menu shortcut, so Windows groups the tray's
    // notifications and the taskbar with it.
    set_app_id();
    // Checked before the engine reads or writes anything. It only looks for a folder: while
    // 0.1.4 is installed, Nookery runs in guard mode (Welcome says why) and changes nothing.
    let old_nooks = places::old_nooks_installed();
    // At sign-in (Start with Windows) guard mode would show Welcome unasked, or, with nothing
    // to show, wait invisibly with no tray icon: it exits 2 at once instead, writing nothing.
    if old_nooks && background {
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
    if old_nooks {
        return guard::run(instance, signals);
    }
    // OLE on the UI thread, for the nooks' drag and drop. Without it they just take no drops.
    let ole = nookery_win::dragdrop::ole();
    if let Err(e) = &ole {
        log::report(
            "Couldn't start OLE: the nooks won't take drops.",
            e.raw_os_error().map(|c| c as u32),
        );
    }
    let code = app::run(instance, signals, background, update_failed);
    drop(ole);
    code
}

/// `SetCurrentProcessExplicitAppUserModelID(Nookery)`. Failing changes only the grouping.
fn set_app_id() {
    let id: Vec<u16> = nookery_win::install::APP_ID
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let hr = unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr())
    };
    if hr < 0 {
        log::report("Couldn't set Nookery's app ID.", Some(hr as u32));
    }
}

/// `--update-failed <code>`'s code.
fn update_failed(args: &[String]) -> Option<u32> {
    let at = args.iter().position(|a| a == "--update-failed")?;
    args.get(at + 1)?.parse().ok()
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
