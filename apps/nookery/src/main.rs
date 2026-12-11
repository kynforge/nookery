#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! `nookery.exe`. For now only its command-line modes: the windows plan adds the normal
//! start.

mod log;
mod places;
mod release_all;

use std::process::ExitCode;
use std::time::Duration;
use velopack::VelopackApp;

/// Velopack ends the uninstall hook after 30 seconds: leave room to finish after the admin
/// prompt's share of that.
const UNINSTALL_DEADLINE: Duration = Duration::from_secs(25);

fn main() -> ExitCode {
    // Must run first: when the installer starts Nookery to install, update or uninstall it,
    // Velopack handles that here and exits. Uninstalling puts everything back on the desktop,
    // so no file is left hidden by an app that's gone. Updates are applied only when Nookery
    // asks, never on a start like the admin helper or --release-all.
    VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .on_before_uninstall_fast_callback(|_version| {
            release_all::run(Some(UNINSTALL_DEADLINE));
        })
        .run();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        // Run as administrator to hide or show shared desktop shortcuts: just that, with no
        // UI, then exit.
        // It runs elevated, so it writes nothing of its own, not even a log line: the user can
        // write to the log folder, and could point it somewhere else. Its exit code is all
        // it reports, and the unelevated caller logs that.
        Some(nookery_win::elevated::VERB) => match places::admin_folders() {
            Ok(folders) => nookery_win::elevated::handle(&args, &folders),
            Err(_) => 1,
        },
        Some("--release-all") => release_all::run(None),
        _ => 0,
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
