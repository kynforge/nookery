//! The UI process's windows and lifecycle.
//!
//! Most tests drive [`Windows`] and [`Session`] on Slint's testing backend (no screen). The
//! `exe_` tests run the real `nookery-ui.exe` over pipes, as the main process does.
//!
//! The binary has its own runner (no libtest): Slint's components live on one thread, and
//! copied into a folder as `nookery.exe` the binary is the stub main process that a lone
//! `nookery-ui.exe` starts (it writes `started` beside itself and exits).

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};
use nookery_core::model::{Gradient, NookKind, NookTint};
use nookery_core::model::{Look, Settings};
use nookery_ipc::{
    Command, PROTOCOL, Status, ToMain, ToUi, WindowRequest, read_frame, write_frame,
};
use nookery_ipc::{NookChange, NookColour, NookSummary, Outcome, SettingChange};
use nookery_ui::link::{Session, gives_focus};
use nookery_ui::present;
use nookery_ui::ui::{SettingsModel, SettingsWindow, TidyModel, TidyWindow, WelcomeWindow};
use nookery_ui::windows::{Kind, Windows};
use nookery_ui::{Args, exit};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model};
use std::cell::{Cell, RefCell};
use std::io::BufReader;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::{Child, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

fn main() {
    let me = std::env::current_exe().expect("the test's own path");
    if me
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("nookery.exe"))
    {
        std::fs::write(me.with_file_name("started"), "started").expect("write the marker");
        return;
    }
    i_slint_backend_testing::init_no_event_loop();

    let tests: &[(&str, fn())] = &[
        ("arguments_parse", arguments_parse),
        ("each_kind_opens_one_window", each_kind_opens_one_window),
        (
            "a_second_request_brings_the_open_window_forward",
            a_second_request_brings_the_open_window_forward,
        ),
        (
            "closing_the_last_window_ends_the_loop",
            closing_the_last_window_ends_the_loop,
        ),
        ("a_closed_window_opens_again", a_closed_window_opens_again),
        ("no_window_before_hello", no_window_before_hello),
        (
            "hello_opens_the_window_asked_for",
            hello_opens_the_window_asked_for,
        ),
        ("open_requests_after_hello", open_requests_after_hello),
        ("close_closes_every_window", close_closes_every_window),
        (
            "another_protocol_shows_nothing_and_exits_3",
            another_protocol_shows_nothing_and_exits_3,
        ),
        (
            "the_connections_end_closes_every_window",
            the_connections_end_closes_every_window,
        ),
        ("status_is_kept", status_is_kept),
        (
            "a_window_that_cant_be_made_ends_it_with_6",
            a_window_that_cant_be_made_ends_it_with_6,
        ),
        (
            "no_hello_in_time_ends_it_with_7",
            no_hello_in_time_ends_it_with_7,
        ),
        (
            "the_font_is_segoe_ui_variable_or_segoe_ui",
            the_font_is_segoe_ui_variable_or_segoe_ui,
        ),
        (
            "focus_goes_with_commands_that_show_things",
            focus_goes_with_commands_that_show_things,
        ),
        (
            "settings_delete_asks_then_sends_delete_nook_now",
            settings_delete_asks_then_sends_delete_nook_now,
        ),
        (
            "settings_switches_send_one_setting",
            settings_switches_send_one_setting,
        ),
        (
            "settings_put_it_all_back_sends_release_everything",
            settings_put_it_all_back_sends_release_everything,
        ),
        (
            "settings_rename_enter_sends_the_title_and_esc_nothing",
            settings_rename_enter_sends_the_title_and_esc_nothing,
        ),
        (
            "settings_a_new_status_keeps_scroll_and_rename",
            settings_a_new_status_keeps_scroll_and_rename,
        ),
        ("settings_pages", settings_pages),
        ("settings_looks_for_new_nooks", settings_looks_for_new_nooks),
        (
            "settings_keys_reach_the_pages_and_the_looks",
            settings_keys_reach_the_pages_and_the_looks,
        ),
        (
            "settings_confirmations_act_as_dialogs_and_esc_closes",
            settings_confirmations_act_as_dialogs_and_esc_closes,
        ),
        (
            "settings_a_narrow_window_puts_the_buttons_under_the_title",
            settings_a_narrow_window_puts_the_buttons_under_the_title,
        ),
        (
            "settings_placement_fits_the_screen",
            settings_placement_fits_the_screen,
        ),
        (
            "nook_page_opens_from_nook_settings_and_highlights_its_nook",
            nook_page_opens_from_nook_settings_and_highlights_its_nook,
        ),
        (
            "nook_page_looks_and_colours_send_set_nook",
            nook_page_looks_and_colours_send_set_nook,
        ),
        (
            "nook_page_slider_sends_at_most_every_33_ms",
            nook_page_slider_sends_at_most_every_33_ms,
        ),
        (
            "nook_page_slider_keys_and_words",
            nook_page_slider_keys_and_words,
        ),
        ("nook_page_of_a_folder_view", nook_page_of_a_folder_view),
        ("nook_page_title_and_buttons", nook_page_title_and_buttons),
        ("nook_page_combo_boxes", nook_page_combo_boxes),
        ("nook_page_page_up_and_down", nook_page_page_up_and_down),
        (
            "nook_page_a_status_mid_drag_leaves_the_thumb",
            nook_page_a_status_mid_drag_leaves_the_thumb,
        ),
        (
            "nook_page_losing_focus_mid_drag_ends_it",
            nook_page_losing_focus_mid_drag_ends_it,
        ),
        (
            "nook_page_arrows_in_the_colour_and_look_rows_coalesce",
            nook_page_arrows_in_the_colour_and_look_rows_coalesce,
        ),
        (
            "nook_page_a_typed_title_is_kept_on_page_change_and_close",
            nook_page_a_typed_title_is_kept_on_page_change_and_close,
        ),
        (
            "nook_page_closing_sends_what_the_slider_holds",
            nook_page_closing_sends_what_the_slider_holds,
        ),
        (
            "nook_page_of_a_nook_that_goes_shows_general",
            nook_page_of_a_nook_that_goes_shows_general,
        ),
        (
            "tidy_my_desktop_sends_tidy_then_shows_all_tidy",
            tidy_my_desktop_sends_tidy_then_shows_all_tidy,
        ),
        (
            "tidy_undo_sends_undo_tidy_and_closes",
            tidy_undo_sends_undo_tidy_and_closes,
        ),
        (
            "tidy_a_refused_tidy_stays_on_the_plan",
            tidy_a_refused_tidy_stays_on_the_plan,
        ),
        (
            "tidy_already_tidy_new_empty_nook_sends_new_nook_and_closes",
            tidy_already_tidy_new_empty_nook_sends_new_nook_and_closes,
        ),
        (
            "tidy_the_plan_follows_the_status_and_keys_work",
            tidy_the_plan_follows_the_status_and_keys_work,
        ),
        (
            "tidy_sends_one_tidy_until_its_outcome",
            tidy_sends_one_tidy_until_its_outcome,
        ),
        (
            "tidy_a_changed_desktop_shows_the_new_plan_and_says_so",
            tidy_a_changed_desktop_shows_the_new_plan_and_says_so,
        ),
        (
            "tidy_asked_for_again_while_all_tidy_keeps_undo",
            tidy_asked_for_again_while_all_tidy_keeps_undo,
        ),
        (
            "guard_welcome_shows_exactly_its_controls",
            guard_welcome_shows_exactly_its_controls,
        ),
        (
            "welcome_says_nothing_until_the_first_status",
            welcome_says_nothing_until_the_first_status,
        ),
        (
            "guard_welcome_buttons_send_their_commands",
            guard_welcome_buttons_send_their_commands,
        ),
        (
            "guard_welcome_about_shows_and_goes_back",
            guard_welcome_about_shows_and_goes_back,
        ),
        (
            "welcome_sends_welcomed_once_however_it_closes",
            welcome_sends_welcomed_once_however_it_closes,
        ),
        (
            "settings_start_with_windows_shows_only_when_known",
            settings_start_with_windows_shows_only_when_known,
        ),
        (
            "settings_about_says_updates_are_off_without_a_feed",
            settings_about_says_updates_are_off_without_a_feed,
        ),
        (
            "settings_about_update_rows_send_their_commands",
            settings_about_update_rows_send_their_commands,
        ),
        (
            "settings_list_buttons_send_their_commands",
            settings_list_buttons_send_their_commands,
        ),
        ("exe_another_protocol_exits_3", exe_another_protocol_exits_3),
        (
            "exe_the_connections_end_ends_it",
            exe_the_connections_end_ends_it,
        ),
        ("exe_close_ends_it", exe_close_ends_it),
        ("exe_no_hello_exits_7", exe_no_hello_exits_7),
        (
            "exe_alone_starts_nookery_and_exits",
            exe_alone_starts_nookery_and_exits,
        ),
        (
            "settings_third_party_licences_list_every_package_and_open_to_their_text",
            settings_third_party_licences_list_every_package_and_open_to_their_text,
        ),
        (
            "exe_windows_have_the_app_icon",
            exe_windows_have_the_app_icon,
        ),
        (
            "exe_says_it_is_nookery_and_its_version",
            exe_says_it_is_nookery_and_its_version,
        ),
        (
            "exe_a_panic_logs_only_where_and_exits_9",
            exe_a_panic_logs_only_where_and_exits_9,
        ),
    ];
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
        match catch_unwind(AssertUnwindSafe(test)) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    println!("\n{} passed; {} failed", ran - failed.len(), failed.len());
    if !failed.is_empty() {
        std::process::exit(1);
    }
}

/// Windows whose `on_empty` counts its calls.
fn new_windows() -> (Rc<Windows>, Rc<Cell<u32>>) {
    let emptied = Rc::new(Cell::new(0));
    let count = emptied.clone();
    (
        Windows::new(false, move || count.set(count.get() + 1), |_| {}),
        emptied,
    )
}

fn close(windows: &Windows, kind: Kind) {
    windows
        .with_window(kind, |w| w.dispatch_event(WindowEvent::CloseRequested))
        .expect("the window was made");
}

fn hello() -> ToUi {
    ToUi::Hello {
        protocol: PROTOCOL,
        version: "0.0.0".into(),
    }
}

fn arguments_parse() {
    let args = |a: &[&str]| Args::parse(a.iter().map(|s| s.to_string()));
    assert_eq!(
        args(&[
            "--window",
            "settings",
            "--nook",
            "ab12",
            "--parent",
            "42",
            "--sandbox"
        ]),
        Ok(Args {
            window: Some(Kind::Settings),
            nook: Some("ab12".into()),
            parent: Some(42),
            sandbox: true,
            measure: false,
        })
    );
    assert_eq!(
        args(&["--window", "welcome"]).unwrap().window,
        Some(Kind::Welcome)
    );
    assert_eq!(
        args(&["--window", "tidy"]).unwrap().window,
        Some(Kind::Tidy)
    );
    assert_eq!(args(&[]), Ok(Args::default()));
    assert!(args(&["--window", "other"]).is_err());
    assert!(args(&["--window"]).is_err());
    assert!(args(&["--parent", "me"]).is_err());
    assert!(args(&["C:\\somewhere"]).is_err());
}

fn each_kind_opens_one_window() {
    for kind in Kind::ALL {
        let (windows, _) = new_windows();
        windows.open(kind).unwrap();
        assert!(windows.is_open(kind));
        assert_eq!(windows.open_count(), 1);
        assert_eq!(windows.made(kind), 1);
        for other in Kind::ALL.into_iter().filter(|k| *k != kind) {
            assert_eq!(windows.made(other), 0);
        }
        windows.close_all();
    }
}

fn a_second_request_brings_the_open_window_forward() {
    let (windows, emptied) = new_windows();
    windows.open(Kind::Settings).unwrap();
    windows.open(Kind::Settings).unwrap();
    assert_eq!(windows.made(Kind::Settings), 1);
    assert_eq!(windows.open_count(), 1);
    assert_eq!(emptied.get(), 0);
    windows.close_all();
}

fn closing_the_last_window_ends_the_loop() {
    let (windows, emptied) = new_windows();
    windows.open(Kind::Settings).unwrap();
    windows.open(Kind::Tidy).unwrap();
    close(&windows, Kind::Tidy);
    assert!(!windows.is_open(Kind::Tidy));
    assert_eq!(emptied.get(), 0, "Settings is still open");
    close(&windows, Kind::Settings);
    assert_eq!(windows.open_count(), 0);
    assert_eq!(emptied.get(), 1);
}

fn a_closed_window_opens_again() {
    let (windows, _) = new_windows();
    windows.open(Kind::Welcome).unwrap();
    windows.open(Kind::Tidy).unwrap();
    close(&windows, Kind::Welcome);
    windows.open(Kind::Welcome).unwrap();
    assert!(windows.is_open(Kind::Welcome));
    assert_eq!(
        windows.made(Kind::Welcome),
        1,
        "the hidden one is shown again"
    );
    windows.close_all();
}

fn no_window_before_hello() {
    let (windows, _) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), None);
    session.on_message(ToUi::Open {
        window: WindowRequest::Tidy,
    });
    session.on_message(ToUi::Status(Status::default()));
    assert_eq!(windows.open_count(), 0);
    assert!(session.status().is_none());
}

fn hello_opens_the_window_asked_for() {
    for kind in Kind::ALL {
        let (windows, _) = new_windows();
        let session = Session::new(windows.clone(), None, Some(kind), None);
        session.on_message(hello());
        assert!(windows.is_open(kind));
        assert_eq!(windows.open_count(), 1);
        // The main process also sends the request that started the UI: nothing new opens.
        let request = match kind {
            Kind::Settings => WindowRequest::Settings { nook: None },
            Kind::Welcome => WindowRequest::Welcome,
            Kind::Tidy => WindowRequest::Tidy,
            Kind::Find => WindowRequest::Find { items: Vec::new() },
        };
        session.on_message(ToUi::Open { window: request });
        assert_eq!(windows.made(kind), 1);
        assert_eq!(windows.open_count(), 1);
        windows.close_all();
    }
}

fn open_requests_after_hello() {
    let (windows, _) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Welcome), None);
    session.on_message(hello());
    session.on_message(ToUi::Open {
        window: WindowRequest::Settings {
            nook: Some("ab12".into()),
        },
    });
    session.on_message(ToUi::Open {
        window: WindowRequest::Unknown,
    });
    assert!(windows.is_open(Kind::Settings));
    assert!(windows.is_open(Kind::Welcome));
    assert_eq!(windows.open_count(), 2);
    assert_eq!(session.nook().as_deref(), Some("ab12"));
    windows.close_all();
}

fn close_closes_every_window() {
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), None);
    session.on_message(hello());
    session.on_message(ToUi::Open {
        window: WindowRequest::Tidy,
    });
    assert_eq!(windows.open_count(), 2);
    session.on_message(ToUi::Close);
    assert_eq!(windows.open_count(), 0);
    assert_eq!(emptied.get(), 1);
    assert_eq!(session.exit_code(), exit::OK);
}

fn another_protocol_shows_nothing_and_exits_3() {
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), None);
    session.on_message(ToUi::Hello {
        protocol: PROTOCOL + 1,
        version: "9.9.9".into(),
    });
    session.on_message(ToUi::Open {
        window: WindowRequest::Tidy,
    });
    assert_eq!(windows.open_count(), 0);
    assert_eq!(windows.made(Kind::Settings), 0);
    assert_eq!(emptied.get(), 1, "the loop ends");
    assert_eq!(session.exit_code(), exit::OTHER_VERSION);
}

fn the_connections_end_closes_every_window() {
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Tidy), None);
    session.on_message(hello());
    assert_eq!(windows.open_count(), 1);
    session.on_closed();
    assert_eq!(windows.open_count(), 0);
    assert_eq!(emptied.get(), 1);
}

fn status_is_kept() {
    let (windows, _) = new_windows();
    let session = Session::new(windows.clone(), None, None, None);
    session.on_message(hello());
    let status = Status {
        version: "1.2.3".into(),
        ..Status::default()
    };
    session.on_message(ToUi::Status(status.clone()));
    assert_eq!(session.status().as_ref(), Some(&status));
    assert_eq!(windows.open_count(), 0, "no window was asked for");
}

fn a_window_that_cant_be_made_ends_it_with_6() {
    // With another window open, it goes on.
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Tidy), None);
    session.on_message(hello());
    session.window_failed();
    assert_eq!(windows.open_count(), 1);
    assert_eq!(emptied.get(), 0);
    assert_eq!(session.exit_code(), exit::OK);
    windows.close_all();
    // With none open, it ends.
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, None, None);
    session.on_message(hello());
    session.window_failed();
    assert_eq!(emptied.get(), 1);
    assert_eq!(session.exit_code(), exit::NO_WINDOW);
    assert_eq!(session.command(Command::NewNook), None, "no link in tests");
}

fn no_hello_in_time_ends_it_with_7() {
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), None);
    session.hello_timed_out();
    assert_eq!(emptied.get(), 1);
    assert_eq!(session.exit_code(), exit::NO_HELLO);
    // After a Hello the timer changes nothing.
    let (windows, emptied) = new_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), None);
    session.on_message(hello());
    session.hello_timed_out();
    assert_eq!(windows.open_count(), 1);
    assert_eq!(emptied.get(), 0);
    assert_eq!(session.exit_code(), exit::OK);
    windows.close_all();
}

fn the_font_is_segoe_ui_variable_or_segoe_ui() {
    let family = nookery_ui::windows::font_family();
    assert!(
        family == "Segoe UI Variable Text" || family == "Segoe UI",
        "{family}"
    );
    let (windows, _) = new_windows();
    windows.open(Kind::Settings).unwrap();
    assert_eq!(windows.font_family(Kind::Settings).as_deref(), Some(family));
    windows.close_all();
}

fn focus_goes_with_commands_that_show_things() {
    assert!(gives_focus(&Command::NewNook));
    assert!(gives_focus(&Command::NewFolderView));
    assert!(gives_focus(&Command::RenameNook {
        id: "a".into(),
        title: "b".into()
    }));
    assert!(gives_focus(&Command::OpenDataFolder));
    assert!(!gives_focus(&Command::Tidy { plan: 0 }));
    assert!(!gives_focus(&Command::Welcomed));
    assert!(!gives_focus(&Command::DeleteNookNow { id: "a".into() }));
}

// The real exe, over pipes.

fn ui_exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_nookery-ui"))
}

fn start(args: &[&str]) -> Child {
    std::process::Command::new(ui_exe())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start nookery-ui.exe")
}

/// The UI's `Hello`, which comes first.
fn read_hello(child: &mut Child) -> BufReader<std::process::ChildStdout> {
    let mut out = BufReader::new(child.stdout.take().expect("piped stdout"));
    let first: ToMain = read_frame(&mut out).unwrap().expect("a frame");
    assert!(matches!(first, ToMain::Hello { protocol } if protocol == PROTOCOL));
    out
}

fn wait_exit(child: &mut Child, within: Duration) -> i32 {
    let until = Instant::now() + within;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().expect("an exit code");
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("nookery-ui.exe still runs after {within:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The process's private bytes.
fn private_bytes(child: &Child) -> usize {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the child's live process handle and a sized out struct.
    let ok = unsafe {
        GetProcessMemoryInfo(
            child.as_raw_handle() as _,
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    };
    assert_ne!(ok, 0);
    counters.PrivateUsage
}

fn exe_another_protocol_exits_3() {
    let mut child = start(&["--window", "settings", "--parent", "1", "--sandbox"]);
    let _out = read_hello(&mut child);
    let mut input = child.stdin.take().unwrap();
    write_frame(
        &mut input,
        &ToUi::Hello {
            protocol: PROTOCOL + 1,
            version: "9.9.9".into(),
        },
    )
    .unwrap();
    assert_eq!(
        wait_exit(&mut child, Duration::from_secs(5)),
        exit::OTHER_VERSION
    );
}

/// Shows a real Tidy window for about a second, then closes the pipe (the main process gone).
fn exe_the_connections_end_ends_it() {
    let started = Instant::now();
    let mut child = start(&["--window", "tidy", "--parent", "1", "--sandbox"]);
    let _out = read_hello(&mut child);
    let mut input = child.stdin.take().unwrap();
    write_frame(&mut input, &hello()).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let private = private_bytes(&child);
    println!(
        "  nookery-ui with Tidy open: {:.1} MB private ({:?} after start)",
        private as f64 / (1 << 20) as f64,
        started.elapsed()
    );
    assert!(private < 60 << 20, "over the plan's 60 MB stop line");
    drop(input);
    assert_eq!(wait_exit(&mut child, Duration::from_secs(5)), exit::OK);
}

fn exe_close_ends_it() {
    let mut child = start(&["--window", "welcome", "--parent", "1", "--sandbox"]);
    let _out = read_hello(&mut child);
    let mut input = child.stdin.take().unwrap();
    write_frame(&mut input, &hello()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    write_frame(&mut input, &ToUi::Close).unwrap();
    assert_eq!(wait_exit(&mut child, Duration::from_secs(5)), exit::OK);
}

fn exe_no_hello_exits_7() {
    let started = Instant::now();
    let mut child = start(&["--window", "settings", "--parent", "1", "--sandbox"]);
    let _out = read_hello(&mut child);
    let _input = child.stdin.take().unwrap(); // held open, silent
    assert_eq!(
        wait_exit(&mut child, Duration::from_secs(20)),
        exit::NO_HELLO
    );
    assert!(started.elapsed() >= Duration::from_secs(9));
}

fn exe_alone_starts_nookery_and_exits() {
    let folder = tempfile::tempdir().unwrap();
    let ui = folder.path().join("nookery-ui.exe");
    std::fs::copy(ui_exe(), &ui).unwrap();
    std::fs::copy(
        std::env::current_exe().unwrap(),
        folder.path().join("nookery.exe"),
    )
    .unwrap();
    let mut child = std::process::Command::new(&ui)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(wait_exit(&mut child, Duration::from_secs(5)), exit::OK);
    let marker = folder.path().join("started");
    let until = Instant::now() + Duration::from_secs(10);
    while !marker.exists() {
        assert!(Instant::now() < until, "nookery.exe wasn't started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Give the stub a moment to exit before the folder goes.
    std::thread::sleep(Duration::from_millis(200));
}

/// `exe`'s version resource: its fixed file version, and the named strings of its one
/// language block.
fn version_info(exe: &Path, names: &[&str]) -> ([u16; 4], Vec<String>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let path = wide(exe.as_os_str());
    // SAFETY: a NUL-terminated path; the buffer is the size Windows asked for.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut()) };
    assert_ne!(size, 0, "the exe has a version resource");
    let mut block = vec![0u8; size as usize];
    assert_ne!(
        unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, block.as_mut_ptr().cast()) },
        0
    );
    let query = |sub: &str| -> (*const u8, u32) {
        let sub = wide(std::ffi::OsStr::new(sub));
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
        // SAFETY: `block` holds the version resource; the result points into it.
        let ok = unsafe { VerQueryValueW(block.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) };
        assert_ne!(ok, 0, "the version resource has {sub:?}");
        (ptr.cast(), len)
    };
    let (fixed, _) = query("\\");
    // SAFETY: the root block is the VS_FIXEDFILEINFO.
    let fixed = unsafe { &*(fixed as *const VS_FIXEDFILEINFO) };
    let numbers = [
        (fixed.dwFileVersionMS >> 16) as u16,
        fixed.dwFileVersionMS as u16,
        (fixed.dwFileVersionLS >> 16) as u16,
        fixed.dwFileVersionLS as u16,
    ];
    let strings = names
        .iter()
        .map(|name| {
            let (ptr, len) = query(&format!("\\StringFileInfo\\080904B0\\{name}"));
            // SAFETY: `len` UTF-16 units, the last a NUL.
            let units = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
            String::from_utf16_lossy(units)
                .trim_end_matches('\0')
                .to_owned()
        })
        .collect();
    (numbers, strings)
}

/// The UI's windows carry the app icon (Slint's `Window.icon`), for the title bar and the
/// taskbar, not Windows' default.
fn exe_windows_have_the_app_icon() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, ICON_BIG, ICON_SMALL, SendMessageW, WM_GETICON,
    };
    let mut child = start(&["--window", "welcome", "--parent", "1", "--sandbox"]);
    let _out = read_hello(&mut child);
    let mut input = child.stdin.take().unwrap();
    write_frame(&mut input, &hello()).unwrap();
    struct Search {
        pid: u32,
        icons: Vec<(isize, isize)>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `data` is the `&mut Search` below, alive for the enumeration.
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid {
            let big = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_BIG as usize, 0) };
            let small = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_SMALL as usize, 0) };
            search.icons.push((big, small));
        }
        1
    }
    let until = Instant::now() + Duration::from_secs(5);
    let mut search = Search {
        pid: child.id(),
        icons: Vec::new(),
    };
    while Instant::now() < until {
        search.icons.clear();
        unsafe { EnumWindows(Some(each), &mut search as *mut Search as LPARAM) };
        if search
            .icons
            .iter()
            .any(|&(big, small)| big != 0 && small != 0)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    write_frame(&mut input, &ToUi::Close).unwrap();
    assert_eq!(wait_exit(&mut child, Duration::from_secs(5)), exit::OK);
    assert!(
        search
            .icons
            .iter()
            .any(|&(big, small)| big != 0 && small != 0),
        "a window with its icons: {:?}",
        search.icons
    );
}

fn exe_says_it_is_nookery_and_its_version() {
    let (numbers, strings) = version_info(
        ui_exe(),
        &[
            "ProductName",
            "FileDescription",
            "ProductVersion",
            "OriginalFilename",
            "CompanyName",
        ],
    );
    let n = |v: &str| v.parse::<u16>().unwrap();
    assert_eq!(
        numbers,
        [
            n(env!("CARGO_PKG_VERSION_MAJOR")),
            n(env!("CARGO_PKG_VERSION_MINOR")),
            n(env!("CARGO_PKG_VERSION_PATCH")),
            0
        ]
    );
    assert_eq!(
        strings,
        [
            "Nookery",
            "Nookery windows and setup",
            env!("CARGO_PKG_VERSION"),
            "nookery-ui.exe",
            "Kynforge",
        ]
    );
    let path: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        ui_exe().as_os_str().encode_wide().chain([0]).collect()
    };
    // SAFETY: index -1 with no out arrays asks only for the count.
    let icons = unsafe {
        windows_sys::Win32::UI::Shell::ExtractIconExW(
            path.as_ptr(),
            -1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    assert_eq!(icons, 1);
}

/// A panic (`NOOKERY_UI_PANIC`, debug builds: at the main process's `Hello`) reaches the main
/// process as a log line naming where, never the panic's message, and the process exits with
/// `exit::PANICKED`. The line passes the main process's filter, which drops any line holding
/// `\`, `/` or `:`.
fn exe_a_panic_logs_only_where_and_exits_9() {
    let mut child = std::process::Command::new(ui_exe())
        .args(["--window", "settings", "--parent", "1", "--sandbox"])
        .env("NOOKERY_UI_PANIC", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start nookery-ui.exe");
    let mut out = read_hello(&mut child);
    let mut input = child.stdin.take().unwrap();
    write_frame(&mut input, &hello()).unwrap();
    let mut logged = Vec::new();
    while let Ok(Some(frame)) = read_frame::<ToMain>(&mut out) {
        if let ToMain::Log { message, .. } = frame {
            logged.push(message);
        }
    }
    assert_eq!(
        wait_exit(&mut child, Duration::from_secs(5)),
        exit::PANICKED
    );
    assert_eq!(logged.len(), 1, "{logged:?}");
    let line = &logged[0];
    assert!(
        line.starts_with("The UI panicked at main.rs line "),
        "{line}"
    );
    assert!(!line.contains("secret"), "{line}");
    assert!(!line.contains(['\\', '/', ':']), "{line}");
}

// ---- Settings ---------------------------------------------------------------------------------

type Sent = Rc<RefCell<Vec<Command>>>;

fn recording_windows() -> (Rc<Windows>, Sent) {
    let sent: Sent = Rc::default();
    let log = sent.clone();
    (
        Windows::new(false, || {}, move |c| log.borrow_mut().push(c)),
        sent,
    )
}

fn summary(id: &str, title: &str, items: usize) -> NookSummary {
    NookSummary {
        id: id.into(),
        title: title.into(),
        items,
        ..NookSummary::default()
    }
}

fn two_nooks() -> Status {
    Status {
        nooks: vec![summary("aa01", "Work", 3), summary("bb02", "Games", 0)],
        claimed: 3,
        loose: 4,
        settings: Settings {
            keep_tidy: true,
            quick_hide: false,
            default_look: Look::Glass,
            ..Settings::default()
        },
        version: "0.2.0".into(),
        ..Status::default()
    }
}

/// Settings open on `status`, with what it sends recorded.
fn settings_with(status: Status) -> (Rc<Windows>, SettingsWindow, Sent) {
    let (windows, sent) = recording_windows();
    windows.show_status(status);
    windows.open(Kind::Settings).unwrap();
    let w = windows.settings().expect("Settings was made");
    // Tall enough that every control of General is inside the window: the search skips what
    // is scrolled out of sight.
    w.window().set_size(slint::LogicalSize::new(900.0, 3000.0));
    (windows, w, sent)
}

/// The control labelled `label` (not a text that merely reads the same).
fn find(w: &SettingsWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .unwrap_or_else(|| {
            let all: Vec<String> = w
                .root_element()
                .query_descendants()
                .find_all()
                .iter()
                .filter_map(|e| e.accessible_label().map(|l| l.to_string()))
                .filter(|l| !l.is_empty())
                .collect();
            panic!("no control labelled {label:?} among {all:?}")
        })
}

fn exists(w: &SettingsWindow, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, label)
        .next()
        .is_some()
}

fn click(w: &SettingsWindow, label: &str) {
    find(w, label).invoke_accessible_default_action();
}

fn press(w: &SettingsWindow, key: Key) {
    let text: slint::SharedString = key.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

/// About's "Third-party licences": a row for every package in THIRD-PARTY-NOTICES.txt, in
/// name order; one opens to its licence's text, and closes again.
fn settings_third_party_licences_list_every_package_and_open_to_their_text() {
    let (windows, w, _) = settings_with(two_nooks());
    let model = w.global::<SettingsModel>();
    click(&w, "About");
    click(&w, "Third-party licenses");
    assert_eq!(model.get_page(), "licences");
    // Every package the file names, counted from its "Packages:" lines.
    let named: usize = present::NOTICES
        .lines()
        .filter_map(|l| l.trim_end().strip_prefix("Packages: "))
        .map(|l| l.split(", ").count())
        .sum();
    let rows = model.get_licences();
    assert!(named > 100, "{named}");
    assert_eq!(rows.row_count(), named);
    let first = rows.row_data(0).unwrap();
    let label = format!("{} {}, {}", first.name, first.version, first.licence);
    assert!(rows.iter().all(|r| r.name.as_str() >= first.name.as_str()));
    // Closed: no text. Opened: its section's text shows under it.
    let text = model.invoke_licence_text(first.section);
    assert!(text.len() > 100, "{text}");
    assert!(!exists(&w, &text));
    let row = find(&w, &label);
    assert_eq!(row.accessible_expanded(), Some(false));
    click(&w, &label);
    assert_eq!(model.get_licence_open(), 0);
    assert!(exists(&w, &text));
    assert_eq!(find(&w, &label).accessible_expanded(), Some(true));
    click(&w, &label);
    assert_eq!(model.get_licence_open(), -1);
    assert!(!exists(&w, &text));
    // Slint's own licence is among them, and About keeps "Made with Slint".
    assert!(
        rows.iter()
            .any(|r| r.name == "slint" && r.licence == "LicenseRef-Slint-Royalty-free-2.0")
    );
    click(&w, "Back to About");
    assert_eq!(model.get_page(), "about");
    assert!(exists(&w, "Made with Slint"));
    windows.close_all();
}

fn settings_delete_asks_then_sends_delete_nook_now() {
    let (windows, w, sent) = settings_with(two_nooks());
    click(&w, "Delete Work");
    assert!(sent.borrow().is_empty(), "it asks first");
    assert!(exists(&w, "Delete \u{201C}Work\u{201D}?"));
    click(&w, "Delete nook");
    assert_eq!(
        *sent.borrow(),
        [Command::DeleteNookNow { id: "aa01".into() }]
    );
    click(&w, "Delete Games");
    click(&w, "Cancel");
    assert_eq!(sent.borrow().len(), 1, "Cancel sends nothing");
    assert_eq!(w.global::<SettingsModel>().get_confirm(), "");
    windows.close_all();
}

fn settings_switches_send_one_setting() {
    let (windows, w, sent) = settings_with(two_nooks());
    // Switches, with their state (Toggle in UI Automation).
    let quick = find(&w, "Double-click the desktop to hide everything");
    assert_eq!(quick.accessible_role(), Some(AccessibleRole::Switch));
    assert_eq!(quick.accessible_checked(), Some(false));
    click(&w, "Keep my desktop tidy");
    click(&w, "Double-click the desktop to hide everything");
    assert_eq!(quick.accessible_checked(), Some(true));
    assert_eq!(
        *sent.borrow(),
        [
            Command::SetSetting(SettingChange::KeepTidy(false)),
            Command::SetSetting(SettingChange::QuickHide(true)),
        ]
    );
    windows.close_all();
}

fn settings_put_it_all_back_sends_release_everything() {
    let (windows, w, sent) = settings_with(two_nooks());
    click(&w, "Put everything back on the desktop…");
    assert!(exists(&w, "Put everything back?"));
    click(&w, "Cancel");
    assert!(sent.borrow().is_empty());
    click(&w, "Put everything back on the desktop…");
    click(&w, "Put it all back");
    assert_eq!(*sent.borrow(), [Command::ReleaseEverything]);
    windows.close_all();
}

fn settings_rename_enter_sends_the_title_and_esc_nothing() {
    let (windows, w, sent) = settings_with(two_nooks());
    let model = w.global::<SettingsModel>();

    click(&w, "Rename Work");
    assert_eq!(model.get_renaming(), "aa01");
    let edit = find(&w, "New title for Work");
    assert_eq!(edit.accessible_value().as_deref(), Some("Work"));
    edit.set_accessible_value("Esc'd");
    press(&w, Key::Escape);
    assert_eq!(model.get_renaming(), "");
    assert!(sent.borrow().is_empty(), "Esc sends nothing");

    click(&w, "Rename Work");
    find(&w, "New title for Work").set_accessible_value("  Projects  ");
    press(&w, Key::Return);
    assert_eq!(model.get_renaming(), "");
    assert_eq!(
        *sent.borrow(),
        [Command::SetNook {
            id: "aa01".into(),
            change: NookChange::Title("Projects".into()),
        }]
    );

    // An unchanged or empty title asks for nothing.
    click(&w, "Rename Games");
    press(&w, Key::Return);
    click(&w, "Rename Games");
    find(&w, "New title for Games").set_accessible_value("   ");
    press(&w, Key::Return);
    assert_eq!(sent.borrow().len(), 1);
    windows.close_all();
}

fn settings_a_new_status_keeps_scroll_and_rename() {
    let (windows, w, _sent) = settings_with(two_nooks());
    w.window().set_size(slint::LogicalSize::new(600.0, 400.0));
    let model = w.global::<SettingsModel>();
    model.set_general_scroll(-120.0);
    click(&w, "Rename Games");
    find(&w, "New title for Games").set_accessible_value("Half typ");

    let mut next = two_nooks();
    next.nooks[0].items = 9;
    next.claimed = 9;
    windows.show_status(next);

    let rows = model.get_nooks();
    assert_eq!(rows.row_count(), 2);
    assert_eq!(rows.row_data(0).unwrap().detail, "9 items");
    assert_eq!(model.get_renaming(), "bb02");
    assert_eq!(
        find(&w, "New title for Games")
            .accessible_value()
            .as_deref(),
        Some("Half typ")
    );
    assert_eq!(model.get_general_scroll(), -120.0);

    // A nook added ahead of it rebuilds the rows: the half-typed title stays.
    let mut more = two_nooks();
    more.nooks.insert(0, summary("cc03", "New", 0));
    windows.show_status(more);
    assert_eq!(model.get_nooks().row_count(), 3);
    assert_eq!(model.get_renaming(), "bb02");
    assert_eq!(
        find(&w, "New title for Games")
            .accessible_value()
            .as_deref(),
        Some("Half typ")
    );

    // The nook being renamed goes: so does its rename.
    let mut gone = two_nooks();
    gone.nooks.pop();
    windows.show_status(gone);
    assert_eq!(model.get_renaming(), "");
    assert_eq!(model.get_nooks().row_count(), 1);
    windows.close_all();
}

fn settings_pages() {
    let (windows, sent) = recording_windows();
    let session = Session::new(
        windows.clone(),
        None,
        Some(Kind::Settings),
        Some("bb02".into()),
    );
    session.on_message(hello());
    session.on_message(ToUi::Status(two_nooks()));
    let w = windows.settings().unwrap();
    w.window().set_size(slint::LogicalSize::new(900.0, 3000.0));
    let model = w.global::<SettingsModel>();
    // `--nook` came before the Status that names the nook: its page shows once it does.
    assert_eq!(model.get_page(), "bb02");
    click(&w, "General");
    session.on_message(ToUi::Open {
        window: WindowRequest::Settings {
            nook: Some("bb02".into()),
        },
    });
    assert_eq!(model.get_page(), "bb02");
    // The tray's "About Nookery".
    session.on_message(ToUi::Open {
        window: WindowRequest::Settings {
            nook: Some("about".into()),
        },
    });
    assert_eq!(model.get_page(), "about");
    click(&w, "Open data folder");
    click(&w, "Open log folder");
    assert_eq!(
        *sent.borrow(),
        [Command::OpenDataFolder, Command::OpenLogFolder]
    );
    // A nook's page whose nook goes shows General.
    click(&w, "General");
    click(&w, "Settings for Work");
    assert_eq!(model.get_page(), "aa01");
    let mut gone = two_nooks();
    gone.nooks.remove(0);
    session.on_message(ToUi::Status(gone));
    assert_eq!(model.get_page(), "general");
    // A page for a nook that isn't there leaves the page as it is.
    click(&w, "About");
    session.on_message(ToUi::Open {
        window: WindowRequest::Settings {
            nook: Some("ffff".into()),
        },
    });
    assert_eq!(model.get_page(), "about");
    windows.close_all();
}

fn settings_looks_for_new_nooks() {
    let (windows, w, sent) = settings_with(two_nooks());
    let model = w.global::<SettingsModel>();
    assert_eq!(model.get_default_look(), 1, "Glass");
    assert_eq!(find(&w, "Glass look").accessible_checked(), Some(true));
    assert_eq!(find(&w, "Neon look").accessible_checked(), Some(false));
    click(&w, "Neon look");
    assert_eq!(find(&w, "Neon look").accessible_checked(), Some(true));

    // "Use this look on every nook" asks first, naming the look shown as chosen.
    click(&w, "Use this look on every nook");
    assert!(exists(&w, "Use Neon on all 2 nooks?"));
    click(&w, "Cancel");
    click(&w, "Use this look on every nook");
    click(&w, "Use Neon");
    assert_eq!(
        *sent.borrow(),
        [
            Command::SetSetting(SettingChange::DefaultLook(Look::Neon)),
            Command::ApplyLookToAll(Look::Neon),
        ]
    );
    windows.close_all();
}

/// Tab until `key` does something: the looks are one stop, and the arrows move the choice.
fn settings_keys_reach_the_pages_and_the_looks() {
    let (windows, w, sent) = settings_with(two_nooks());
    let model = w.global::<SettingsModel>();
    // General, then the first nook: Space opens its page.
    press(&w, Key::Tab);
    press(&w, Key::Tab);
    press(&w, Key::Space);
    assert_eq!(model.get_page(), "aa01");
    press(&w, Key::Return);
    assert_eq!(model.get_page(), "aa01");
    // Back to General with Shift+Tab, Enter.
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    press(&w, Key::Tab);
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    press(&w, Key::Return);
    assert_eq!(model.get_page(), "general");

    let mut tabs = 0;
    while model.get_default_look() == 1 {
        tabs += 1;
        assert!(tabs < 60, "the looks are reachable with Tab");
        press(&w, Key::Tab);
        press(&w, Key::RightArrow);
    }
    assert_eq!(model.get_default_look(), 2);
    press(&w, Key::RightArrow);
    press(&w, Key::RightArrow);
    press(&w, Key::LeftArrow);
    assert_eq!(model.get_default_look(), 2, "it stops at Minimal");
    let looks: Vec<Command> = sent.borrow().clone();
    assert_eq!(
        looks,
        [
            Command::SetSetting(SettingChange::DefaultLook(Look::Neon)),
            Command::SetSetting(SettingChange::DefaultLook(Look::Minimal)),
            Command::SetSetting(SettingChange::DefaultLook(Look::Neon)),
        ]
    );
    windows.close_all();
}

fn settings_confirmations_act_as_dialogs_and_esc_closes() {
    let (windows, w, sent) = settings_with(two_nooks());
    let model = w.global::<SettingsModel>();

    // Cancel has the focus: Enter says no.
    click(&w, "Delete Work");
    press(&w, Key::Return);
    assert_eq!(model.get_confirm(), "");
    assert!(sent.borrow().is_empty());

    // Esc says no, and the window stays.
    click(&w, "Delete Work");
    press(&w, Key::Escape);
    assert_eq!(model.get_confirm(), "");
    assert!(windows.is_open(Kind::Settings));

    // Tab stays on the two buttons.
    click(&w, "Delete Work");
    for _ in 0..3 {
        press(&w, Key::Tab);
    }
    press(&w, Key::Return);
    assert_eq!(
        *sent.borrow(),
        [Command::DeleteNookNow { id: "aa01".into() }]
    );

    // With nothing to cancel, Esc closes the window.
    press(&w, Key::Escape);
    assert!(!windows.is_open(Kind::Settings));
    windows.close_all();
}

fn settings_a_narrow_window_puts_the_buttons_under_the_title() {
    let (windows, w, _sent) = settings_with(two_nooks());
    let wide = find(&w, "Settings for Work").absolute_position();
    w.window().set_size(slint::LogicalSize::new(660.0, 3000.0));
    let narrow = find(&w, "Settings for Work").absolute_position();
    assert!(wide.x > 500.0, "{wide:?}");
    assert!(narrow.x < 300.0, "{narrow:?}");
    assert!(narrow.y > wide.y, "{narrow:?} {wide:?}");
    windows.close_all();
}

/// Settings open on nook `id`'s page, as "Nook settings…" opens it.
fn nook_page_with(status: Status, id: &str) -> (Rc<Windows>, Session, SettingsWindow, Sent) {
    let (windows, sent) = recording_windows();
    let session = Session::new(windows.clone(), None, Some(Kind::Settings), Some(id.into()));
    session.on_message(hello());
    session.on_message(ToUi::Status(status));
    let w = windows.settings().unwrap();
    w.window().set_size(slint::LogicalSize::new(900.0, 3000.0));
    (windows, session, w, sent)
}

fn set_nook(id: &str, change: NookChange) -> Command {
    Command::SetNook {
        id: id.into(),
        change,
    }
}

fn nook_page_opens_from_nook_settings_and_highlights_its_nook() {
    let (windows, session, w, _sent) = nook_page_with(two_nooks(), "bb02");
    let model = w.global::<SettingsModel>();
    assert_eq!(model.get_page(), "bb02");
    assert_eq!(find(&w, "Games").accessible_item_selected(), Some(true));
    assert_eq!(find(&w, "General").accessible_item_selected(), Some(false));
    // Sidebar entries are tabs in a tab list (SelectionItem in UI Automation), and
    // selecting one runs its default action.
    assert_eq!(
        find(&w, "General").accessible_role(),
        Some(AccessibleRole::Tab)
    );
    assert_eq!(
        find(&w, "Pages").accessible_role(),
        Some(AccessibleRole::TabList)
    );
    find(&w, "About").invoke_accessible_default_action();
    assert_eq!(model.get_page(), "about");
    assert_eq!(find(&w, "About").accessible_item_selected(), Some(true));
    model.set_page("bb02".into());
    assert_eq!(
        find(&w, "Title").accessible_value().as_deref(),
        Some("Games")
    );
    // The nook goes (deleted elsewhere): General.
    let mut gone = two_nooks();
    gone.nooks.pop();
    session.on_message(ToUi::Status(gone));
    assert_eq!(model.get_page(), "general");
    windows.close_all();

    // An unknown id opens General.
    let (windows, _session, w, _sent) = nook_page_with(two_nooks(), "ffff");
    assert_eq!(w.global::<SettingsModel>().get_page(), "general");
    windows.close_all();
}

fn nook_page_looks_and_colours_send_set_nook() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    assert_eq!(find(&w, "Fluent look").accessible_checked(), Some(true));
    click(&w, "Neon look");
    assert_eq!(find(&w, "Neon look").accessible_checked(), Some(true));
    assert_eq!(find(&w, "None").accessible_checked(), Some(true));
    click(&w, "Aurora gradient");
    assert_eq!(find(&w, "Aurora gradient").accessible_checked(), Some(true));
    click(&w, "Blue");
    assert_eq!(
        *sent.borrow(),
        [
            set_nook("aa01", NookChange::Look(Look::Neon)),
            set_nook(
                "aa01",
                NookChange::Colour(NookColour::Gradient(Gradient::Aurora))
            ),
            set_nook(
                "aa01",
                NookChange::Colour(NookColour::Solid(NookTint::Blue))
            ),
        ]
    );
    // Until the main process answers, a Status that doesn't have the change yet leaves it.
    windows.show_status(two_nooks());
    assert_eq!(find(&w, "Neon look").accessible_checked(), Some(true));
    // Answered with nothing changed (refused): the page goes back.
    for _ in 0..3 {
        windows.answered(&Outcome::Done);
    }
    assert_eq!(find(&w, "Fluent look").accessible_checked(), Some(true));
    assert_eq!(find(&w, "None").accessible_checked(), Some(true));
    let mut confirmed = two_nooks();
    confirmed.nooks[0].look = Look::Glass;
    windows.show_status(confirmed);
    assert_eq!(find(&w, "Glass look").accessible_checked(), Some(true));
    windows.close_all();
}

fn transparencies(sent: &Sent) -> Vec<u8> {
    sent.borrow()
        .iter()
        .filter_map(|c| match c {
            Command::SetNook {
                change: NookChange::Transparency(t),
                ..
            } => Some(*t),
            _ => None,
        })
        .collect()
}

fn nook_page_slider_sends_at_most_every_33_ms() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    // Dragged from 0 to 90 in 18 steps within 100 ms.
    for step in 1..=18 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(5));
        model.invoke_nook_transparency_moved("aa01".into(), step * 5);
    }
    model.invoke_nook_transparency_released("aa01".into(), 90);
    let during = transparencies(&sent);
    assert!(during.len() <= 3, "{during:?}");
    assert_eq!(during.last(), Some(&90));
    // Still: no more, and the timer has stopped.
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(200));
    assert_eq!(transparencies(&sent), during);

    // Let go before the timer fires: the value goes at once.
    model.invoke_nook_transparency_moved("aa01".into(), 40);
    model.invoke_nook_transparency_released("aa01".into(), 35);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    assert_eq!(transparencies(&sent)[during.len()..], [35]);
    windows.close_all();
}

fn nook_page_slider_keys_and_words() {
    let mut status = two_nooks();
    status.nooks[0].transparency = 45;
    let (windows, _session, w, sent) = nook_page_with(status, "aa01");
    let slider = find(&w, "Transparency");
    // A number, so UI Automation offers RangeValue; the description says what it counts.
    assert_eq!(slider.accessible_role(), Some(AccessibleRole::Slider));
    assert_eq!(slider.accessible_value().as_deref(), Some("45"));
    assert_eq!(
        slider.accessible_description().as_deref(),
        Some("Percent see-through")
    );
    slider.invoke_accessible_increment_action();
    assert_eq!(transparencies(&sent), [50]);
    assert_eq!(
        find(&w, "Transparency").accessible_value().as_deref(),
        Some("50")
    );
    windows.close_all();
}

fn folder_status() -> Status {
    let mut s = two_nooks();
    s.nooks.push(NookSummary {
        kind: NookKind::Folder,
        folder: Some(r"C:\Sandbox\Projects".into()),
        ..summary("cc03", "Projects", 8)
    });
    s
}

fn nook_page_of_a_folder_view() {
    let (windows, _session, w, sent) = nook_page_with(folder_status(), "cc03");
    assert!(!exists(&w, "Keep tidy"));
    assert!(exists(&w, r"C:\Sandbox\Projects"));
    let page = w
        .global::<SettingsModel>()
        .get_nook_pages()
        .row_data(2)
        .unwrap();
    let sorts: Vec<String> = page.sorts.iter().map(|s| s.to_string()).collect();
    assert_eq!(sorts, ["Name", "Type", "Date modified"]);
    click(&w, "Open folder");
    assert_eq!(
        *sent.borrow(),
        [Command::OpenNookFolder { id: "cc03".into() }]
    );
    windows.close_all();

    let (windows, _session, w, _sent) = nook_page_with(folder_status(), "aa01");
    assert!(exists(&w, "Keep tidy"));
    let page = w
        .global::<SettingsModel>()
        .get_nook_pages()
        .row_data(0)
        .unwrap();
    assert_eq!(page.sorts.row_data(0).as_deref(), Some("My own order"));
    windows.close_all();
}

fn nook_page_title_and_buttons() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    find(&w, "Title").mock_single_click(slint::platform::PointerEventButton::Left);
    find(&w, "Title").set_accessible_value("  Office ");
    press(&w, Key::Return);
    assert_eq!(
        *sent.borrow(),
        [set_nook("aa01", NookChange::Title("Office".into()))]
    );
    // An empty title puts the last one back; the same title isn't asked for again.
    find(&w, "Title").set_accessible_value("   ");
    press(&w, Key::Return);
    assert_eq!(
        find(&w, "Title").accessible_value().as_deref(),
        Some("Office")
    );
    find(&w, "Title").set_accessible_value("Office ");
    press(&w, Key::Return);
    assert_eq!(sent.borrow().len(), 1);

    click(&w, "Roll up");
    click(&w, "Delete nook…");
    assert_eq!(model.get_confirm(), "delete");
    click(&w, "Delete nook");
    assert_eq!(
        sent.borrow()[1..],
        [
            set_nook("aa01", NookChange::RolledUp(true)),
            Command::DeleteNookNow { id: "aa01".into() },
        ]
    );
    windows.close_all();
}

fn settings_placement_fits_the_screen() {
    // 1080p at 150%: 760 DIP of client is more than the work area holds.
    let (at, size) = nookery_ui::windows::placement((720.0, 760.0), 1.5, (0, 0, 1920, 1032));
    assert_eq!((size.width, size.height), (1080, 948));
    assert_eq!((at.x, at.y), (408, 12));
    // Room to spare: the natural size, centred.
    let (at, size) = nookery_ui::windows::placement((720.0, 760.0), 1.0, (0, 0, 1920, 1040));
    assert_eq!((size.width, size.height), (720, 760));
    assert_eq!((at.x, at.y), (592, 120));
    // A second monitor to the left.
    let (at, _) = nookery_ui::windows::placement((720.0, 760.0), 1.0, (-1920, 0, 0, 1040));
    assert_eq!(at.x, -1920 + 592);
}

fn settings_start_with_windows_shows_only_when_known() {
    let (windows, w, sent) = settings_with(two_nooks());
    assert!(!exists(&w, "Start Nookery when I sign in"));
    let mut known = two_nooks();
    known.start_with_windows = Some(false);
    windows.show_status(known);
    click(&w, "Start Nookery when I sign in");
    assert_eq!(*sent.borrow(), [Command::SetStartWithWindows(true)]);
    windows.close_all();
}

fn settings_about_says_updates_are_off_without_a_feed() {
    let (windows, w, sent) = settings_with(two_nooks());
    click(&w, "About");
    let model = w.global::<SettingsModel>();
    assert_eq!(
        model.get_update_line(),
        "This build of Nookery doesn't check for updates."
    );
    assert!(!exists(&w, "Check now"));
    assert!(!exists(&w, "Check for updates automatically"));
    assert!(!exists(&w, "Restart now"));
    assert!(sent.borrow().is_empty());
    windows.close_all();
}

fn settings_about_update_rows_send_their_commands() {
    use nookery_ipc::{UpdateState, UpdateStatus};
    let mut status = two_nooks();
    status.update = Some(Box::new(UpdateStatus {
        checked_at: None,
        state: UpdateState::Ready {
            version: "1.1.0".into(),
            notes: vec!["Faster nooks".into()],
        },
    }));
    status.settings.check_for_updates = true;
    let (windows, w, sent) = settings_with(status.clone());
    click(&w, "About");
    let model = w.global::<SettingsModel>();
    assert!(
        model
            .get_update_line()
            .starts_with("Nookery 1.1.0 is ready.")
    );
    assert_eq!(model.get_update_notes().row_count(), 1);
    let auto = find(&w, "Check for updates automatically");
    assert_eq!(auto.accessible_checked(), Some(true));
    click(&w, "Check for updates automatically");
    click(&w, "Check now");
    click(&w, "Restart now");
    assert_eq!(
        *sent.borrow(),
        [
            Command::SetSetting(SettingChange::CheckForUpdates(false)),
            Command::CheckForUpdatesNow,
            Command::RestartToUpdate,
        ]
    );

    // While checking, Check now can't be pressed again, and Restart now goes.
    status.update = Some(Box::new(UpdateStatus {
        checked_at: None,
        state: UpdateState::Checking,
    }));
    windows.show_status(status);
    assert!(!model.get_update_can_check());
    assert!(!exists(&w, "Restart now"));
    assert_eq!(model.get_update_line(), "Checking…");
    windows.close_all();
}

fn settings_list_buttons_send_their_commands() {
    let (windows, w, sent) = settings_with(two_nooks());
    click(&w, "New nook");
    click(&w, "New folder view…");
    click(&w, "Tidy my desktop…");
    assert_eq!(
        *sent.borrow(),
        [Command::NewNook, Command::NewFolderView, Command::OpenTidy]
    );
    let model = w.global::<SettingsModel>();
    assert!(model.get_summary().starts_with("2 nooks holding 3 items."));
    click(&w, "Settings for Work");
    assert_eq!(model.get_page(), "aa01");
    windows.close_all();
}

fn value_of(w: &SettingsWindow, label: &str) -> String {
    find(w, label)
        .accessible_value()
        .map(|v| v.to_string())
        .unwrap_or_default()
}

fn nook_page_combo_boxes() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    assert_eq!(value_of(&w, "Icon size"), "Medium");
    model.invoke_set_nook_icon_size("aa01".into(), 2);
    model.invoke_set_nook_sort("aa01".into(), 1);
    model.invoke_set_nook_collects("aa01".into(), 1);
    let (collects, collects_name) = present::collects()[1].clone();
    assert_eq!(
        *sent.borrow(),
        [
            set_nook("aa01", NookChange::IconSize(present::ICON_SIZES[2].0)),
            set_nook("aa01", NookChange::Sort(present::sorts(true)[1].0)),
            set_nook("aa01", NookChange::Collects(collects)),
        ]
    );
    // Shown at once.
    assert_eq!(value_of(&w, "Icon size"), present::ICON_SIZES[2].1);
    assert_eq!(value_of(&w, "Sort by"), present::sorts(true)[1].1);
    assert_eq!(value_of(&w, "Keep tidy"), collects_name);
    // A Status from elsewhere moves them.
    let mut status = two_nooks();
    status.nooks[0].icon_size = present::ICON_SIZES[0].0;
    windows.show_status(status);
    assert_eq!(value_of(&w, "Icon size"), present::ICON_SIZES[0].1);
    windows.close_all();
}

/// The slider's centre (where its thumb is at 45) and its width.
fn slider_centre(w: &SettingsWindow) -> (slint::LogicalPosition, f32) {
    let slider = find(w, "Transparency");
    let (p, size) = (slider.absolute_position(), slider.size());
    (
        slint::LogicalPosition::new(p.x + size.width / 2.0, p.y + size.height / 2.0),
        size.width,
    )
}

fn pointer(w: &SettingsWindow, event: &str, at: slint::LogicalPosition) {
    let button = PointerEventButton::Left;
    w.window().dispatch_event(match event {
        "down" => WindowEvent::PointerPressed {
            position: at,
            button,
        },
        "up" => WindowEvent::PointerReleased {
            position: at,
            button,
        },
        _ => WindowEvent::PointerMoved { position: at },
    });
}

fn at_45() -> Status {
    let mut status = two_nooks();
    status.nooks[0].transparency = 45;
    status
}

fn with_transparency(t: u8) -> Status {
    let mut status = two_nooks();
    status.nooks[0].transparency = t;
    status
}

/// A new Status, and the change handlers it sets off (they run as the event loop turns).
fn show(windows: &Windows, status: Status) {
    windows.show_status(status);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
}

fn nook_page_page_up_and_down() {
    let (windows, _session, w, sent) = nook_page_with(at_45(), "aa01");
    // A click on the thumb gives the slider the keyboard.
    let (centre, _) = slider_centre(&w);
    pointer(&w, "down", centre);
    pointer(&w, "up", centre);
    let before = transparencies(&sent).len();
    press(&w, Key::PageUp);
    assert_eq!(value_of(&w, "Transparency"), "65");
    press(&w, Key::PageDown);
    press(&w, Key::PageDown);
    assert_eq!(value_of(&w, "Transparency"), "25");
    press(&w, Key::PageDown);
    press(&w, Key::PageDown);
    assert_eq!(value_of(&w, "Transparency"), "0", "held at 0");
    assert_eq!(transparencies(&sent)[before..], [65, 45, 25, 5, 0]);
    windows.close_all();
}

fn nook_page_a_status_mid_drag_leaves_the_thumb() {
    let (windows, _session, w, sent) = nook_page_with(at_45(), "aa01");
    let (centre, width) = slider_centre(&w);
    let right = slint::LogicalPosition::new(centre.x + width / 4.0, centre.y);
    pointer(&w, "down", centre);
    pointer(&w, "move", right);
    let dragged = value_of(&w, "Transparency");
    assert_ne!(dragged, "45", "it was dragged");
    // A Status from elsewhere mid-drag, before anything is sent: the thumb stays under the
    // pointer.
    show(&windows, with_transparency(0));
    assert_eq!(value_of(&w, "Transparency"), dragged);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    let first = *transparencies(&sent).last().expect("sent while dragged");
    show(&windows, at_45());
    assert_eq!(value_of(&w, "Transparency"), dragged);
    pointer(&w, "up", right);
    let last = *transparencies(&sent).last().unwrap();
    assert_eq!(value_of(&w, "Transparency"), last.to_string());

    // After it's let go, a Status for an earlier step doesn't move it back...
    show(&windows, with_transparency(first.saturating_sub(5)));
    assert_eq!(value_of(&w, "Transparency"), last.to_string());
    // ...nor once it says the same and every command is answered.
    show(&windows, with_transparency(last));
    for _ in 0..transparencies(&sent).len() {
        windows.answered(&Outcome::Done);
    }
    assert_eq!(value_of(&w, "Transparency"), last.to_string());
    // Then a Status from elsewhere moves it.
    show(&windows, with_transparency(10));
    assert_eq!(value_of(&w, "Transparency"), "10");
    windows.close_all();
}

fn nook_page_losing_focus_mid_drag_ends_it() {
    let (windows, _session, w, sent) = nook_page_with(at_45(), "aa01");
    let (centre, width) = slider_centre(&w);
    pointer(&w, "down", centre);
    pointer(
        &w,
        "move",
        slint::LogicalPosition::new(centre.x + width / 4.0, centre.y),
    );
    let dragged = value_of(&w, "Transparency");
    // Another window comes forward: the drag ends where it is, and is sent.
    w.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(transparencies(&sent).last().unwrap().to_string(), dragged);
    // Answered: a Status moves the slider again.
    for _ in 0..transparencies(&sent).len() {
        windows.answered(&Outcome::Done);
    }
    show(&windows, with_transparency(20));
    assert_eq!(value_of(&w, "Transparency"), "20");
    windows.close_all();
}

fn nook_page_arrows_in_the_colour_and_look_rows_coalesce() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    // Five quick steps through the colours: each shows at once, one is sent.
    for i in 1..=5 {
        model.invoke_step_nook_colour("aa01".into(), i);
    }
    assert_eq!(find(&w, "Violet").accessible_checked(), Some(true));
    assert_eq!(
        find(&w, "Color").accessible_value().as_deref(),
        Some("Violet")
    );
    assert!(sent.borrow().is_empty());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    model.invoke_step_nook_look("aa01".into(), 1);
    model.invoke_step_nook_look("aa01".into(), 2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(
        *sent.borrow(),
        [
            set_nook(
                "aa01",
                NookChange::Colour(NookColour::Solid(NookTint::Violet))
            ),
            set_nook("aa01", NookChange::Look(Look::ALL[2])),
        ]
    );
    // A click goes at once; the same colour isn't asked for twice.
    click(&w, "Violet");
    click(&w, "Aurora gradient");
    assert_eq!(sent.borrow().len(), 3);
    assert_eq!(
        find(&w, "Color").accessible_value().as_deref(),
        Some("Aurora gradient")
    );
    // Quiet: the timers have stopped.
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(200));
    assert_eq!(sent.borrow().len(), 3);
    windows.close_all();
}

fn nook_page_a_typed_title_is_kept_on_page_change_and_close() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    // Typed (cut at 256 characters), then another page: it's saved.
    let long = "x".repeat(300);
    assert_eq!(
        model.invoke_title_edited("aa01".into(), long.as_str().into()),
        "x".repeat(256).as_str()
    );
    model.set_page("bb02".into());
    // Change handlers run as the event loop turns.
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(
        *sent.borrow(),
        [set_nook("aa01", NookChange::Title("x".repeat(256)))]
    );
    // Typed on the next page, then the window closes: saved too.
    model.invoke_title_edited("bb02".into(), "Play ".into());
    close(&windows, Kind::Settings);
    assert_eq!(
        sent.borrow()[1..],
        [set_nook("bb02", NookChange::Title("Play".into()))]
    );
    windows.close_all();
}

fn nook_page_closing_sends_what_the_slider_holds() {
    let (windows, _session, w, sent) = nook_page_with(two_nooks(), "aa01");
    let model = w.global::<SettingsModel>();
    model.invoke_nook_transparency_moved("aa01".into(), 30);
    assert!(transparencies(&sent).is_empty(), "not yet");
    close(&windows, Kind::Settings);
    assert_eq!(transparencies(&sent), [30]);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    assert_eq!(transparencies(&sent), [30]);
    windows.close_all();
}

fn nook_page_of_a_nook_that_goes_shows_general() {
    let (windows, _session, w, _sent) = nook_page_with(two_nooks(), "bb02");
    let model = w.global::<SettingsModel>();
    assert_eq!(model.get_page(), "bb02");
    let mut status = two_nooks();
    status.nooks.pop();
    windows.show_status(status);
    assert_eq!(model.get_page(), "general");
    windows.close_all();
}

// ---- Tidy and Welcome -------------------------------------------------------------------------

fn loose_status() -> Status {
    use nookery_core::model::Category;
    Status {
        tidy: nookery_ipc::TidyPlan {
            rows: vec![(Category::Documents, 2), (Category::Pictures, 3)],
            loose: 5,
            shared: 0,
            id: 1,
        },
        loose: 5,
        start_with_windows: Some(true),
        ..Status::default()
    }
}

/// After a Tidy: everything is in nooks, and it can be undone.
fn tidied_status() -> Status {
    Status {
        nooks: vec![
            summary("aa01", "Documents", 2),
            summary("bb02", "Pictures", 3),
        ],
        claimed: 5,
        can_undo: true,
        start_with_windows: Some(true),
        ..Status::default()
    }
}

fn pump() {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
}

fn tidy_with(status: Status) -> (Rc<Windows>, TidyWindow, Sent) {
    let (windows, sent) = recording_windows();
    windows.show_status(status);
    windows.open(Kind::Tidy).unwrap();
    let w = windows.tidy().expect("Tidy was made");
    pump();
    (windows, w, sent)
}

fn control(root: &impl ComponentHandle, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(root, label)
        .find(|e| e.accessible_role() != Some(AccessibleRole::Text))
}

fn tap(root: &impl ComponentHandle, label: &str) {
    control(root, label)
        .unwrap_or_else(|| panic!("no control labelled {label:?}"))
        .invoke_accessible_default_action();
    pump();
}

fn key(root: &impl ComponentHandle, key: Key) {
    let text: slint::SharedString = key.into();
    root.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    root.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    pump();
}

fn heading(root: &impl ComponentHandle) -> String {
    for h in [
        "All tidy",
        "Welcome to Nookery",
        "Tidy my desktop",
        "About Nookery",
    ] {
        if ElementHandle::find_by_accessible_label(root, h)
            .any(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Text))
        {
            return h.into();
        }
    }
    String::new()
}

fn tidy_my_desktop_sends_tidy_then_shows_all_tidy() {
    let (windows, w, sent) = tidy_with(loose_status());
    assert_eq!(heading(&w), "Tidy my desktop");
    assert_eq!(w.global::<TidyModel>().get_state(), "plan");

    key(&w, Key::Tab);
    key(&w, Key::Tab); // to the "Tidy my desktop" button
    key(&w, Key::Return);
    assert_eq!(*sent.borrow(), [tidy_shown()]);

    // The main process sends the Status, then the Outcome.
    windows.show_status(tidied_status());
    windows.answered(&Outcome::Done);
    pump();
    let m = w.global::<TidyModel>();
    assert_eq!(m.get_state(), "done");
    assert_eq!(heading(&w), "All tidy");
    assert_eq!(m.get_body(), "5 items are now in 2 nooks.");
    assert!(m.get_note().contains("Nookery starts with Windows"));
    assert!(control(&w, "Undo").is_some());
    assert!(control(&w, "Done").is_some());
    assert!(windows.is_open(Kind::Tidy));

    // Enter is "Done", though "Tidy my desktop" had the keys; opening it again starts at the
    // plan.
    key(&w, Key::Return);
    assert!(!windows.is_open(Kind::Tidy));
    windows.show_status(loose_status());
    windows.open(Kind::Tidy).unwrap();
    pump();
    assert_eq!(w.global::<TidyModel>().get_state(), "plan");
}

fn tidy_undo_sends_undo_tidy_and_closes() {
    let (windows, w, sent) = tidy_with(loose_status());
    tap(&w, "Tidy my desktop");
    windows.show_status(tidied_status());
    windows.answered(&Outcome::Done);
    pump();

    tap(&w, "Undo");

    assert_eq!(*sent.borrow(), [tidy_shown(), Command::UndoTidy]);
    assert!(!windows.is_open(Kind::Tidy));
}

fn tidy_a_refused_tidy_stays_on_the_plan() {
    let (windows, w, sent) = tidy_with(loose_status());
    tap(&w, "Tidy my desktop");
    windows.answered(&Outcome::Refused("no".into()));
    pump();
    assert_eq!(w.global::<TidyModel>().get_state(), "plan");
    // An answer to some other command doesn't turn it either.
    windows.show_status(tidied_status());
    sent.borrow_mut().clear();
    assert_eq!(w.global::<TidyModel>().get_state(), "tidy");
}

fn tidy_already_tidy_new_empty_nook_sends_new_nook_and_closes() {
    let (windows, w, sent) = tidy_with(Status::default());
    assert_eq!(w.global::<TidyModel>().get_state(), "tidy");
    assert!(
        w.global::<TidyModel>()
            .get_body()
            .starts_with("Your desktop is already tidy")
    );
    assert!(control(&w, "Close").is_some());

    tap(&w, "New empty nook");

    assert_eq!(*sent.borrow(), [Command::NewNook]);
    assert!(!windows.is_open(Kind::Tidy));
}

fn tidy_the_plan_follows_the_status_and_keys_work() {
    let (windows, w, sent) = tidy_with(loose_status());
    let rows = w.global::<TidyModel>().get_rows();
    assert_eq!(rows.row_count(), 2);
    assert_eq!(rows.row_data(0).unwrap().title, "Documents");
    assert!(control(&w, "Documents: 2").is_some(), "rows are labelled");

    let mut more = loose_status();
    more.tidy.rows[0].1 = 4;
    more.tidy.loose = 7;
    more.tidy.id = 2;
    windows.show_status(more.clone());
    pump();
    assert_eq!(
        w.global::<TidyModel>()
            .get_rows()
            .row_data(0)
            .unwrap()
            .count,
        4
    );
    assert_eq!(
        w.global::<TidyModel>().get_body(),
        "Nookery will sort your 7 desktop items like this:"
    );

    // Enter on a focused button presses that button, not the accent one.
    key(&w, Key::Tab);
    key(&w, Key::Return);
    assert_eq!(*sent.borrow(), [TIDY; 0], "Not now, not Tidy");
    assert!(!windows.is_open(Kind::Tidy));
    windows.open(Kind::Tidy).unwrap();
    pump();

    // Enter tidies (with the plan shown now); Esc closes.
    key(&w, Key::Return);
    assert_eq!(*sent.borrow(), [Command::Tidy { plan: more.tidy.id }]);
    key(&w, Key::Escape);
    assert!(!windows.is_open(Kind::Tidy));
    // 520 wide, as tall as its content.
    let size = w.window().size();
    let scale = w.window().scale_factor();
    assert_eq!((size.width as f32 / scale).round(), 520.0);
    assert!(size.height > 0);
}

fn welcome_sends_welcomed_once_however_it_closes() {
    let welcomed = |sent: &Sent| {
        sent.borrow()
            .iter()
            .filter(|c| **c == Command::Welcomed)
            .count()
    };
    // Its close button.
    let (windows, sent) = recording_windows();
    windows.show_status(loose_status());
    windows.open(Kind::Welcome).unwrap();
    let w: WelcomeWindow = windows.welcome().unwrap();
    pump();
    assert_eq!(heading(&w), "Welcome to Nookery");
    assert!(
        w.global::<TidyModel>()
            .get_body()
            .starts_with("Nookery keeps your desktop tidy in labeled glass panels that sit")
    );
    assert!(control(&w, "Start with an empty nook").is_some());
    close(&windows, Kind::Welcome);
    windows.close(Kind::Welcome);
    windows.close_all();
    assert_eq!(welcomed(&sent), 1);

    // "Not now".
    let (windows, sent) = recording_windows();
    windows.show_status(loose_status());
    windows.open(Kind::Welcome).unwrap();
    let w = windows.welcome().unwrap();
    pump();
    tap(&w, "Not now");
    assert_eq!(welcomed(&sent), 1);

    // "Start with an empty nook".
    let (windows, sent) = recording_windows();
    windows.show_status(loose_status());
    windows.open(Kind::Welcome).unwrap();
    let w = windows.welcome().unwrap();
    pump();
    tap(&w, "Start with an empty nook");
    assert_eq!(*sent.borrow(), [Command::NewNook, Command::Welcomed]);

    // The main process closing everything.
    let (windows, sent) = recording_windows();
    windows.open(Kind::Welcome).unwrap();
    windows.close_all();
    assert_eq!(welcomed(&sent), 1);
}

fn tidy_sends_one_tidy_until_its_outcome() {
    let (windows, w, sent) = tidy_with(loose_status());
    tap(&w, "Tidy my desktop");
    assert!(w.global::<TidyModel>().get_busy());
    assert_eq!(
        control(&w, "Tidy my desktop").unwrap().accessible_enabled(),
        Some(false),
        "the button is off while it waits"
    );
    // Enter and the button's own callback do nothing meanwhile.
    key(&w, Key::Return);
    w.global::<TidyModel>().invoke_tidy();
    assert_eq!(*sent.borrow(), [tidy_shown()]);

    windows.answered(&Outcome::NothingToDo);
    pump();
    assert!(!w.global::<TidyModel>().get_busy());
    key(&w, Key::Return);
    assert_eq!(*sent.borrow(), [tidy_shown(), tidy_shown()]);
}

fn tidy_a_changed_desktop_shows_the_new_plan_and_says_so() {
    let (windows, w, sent) = tidy_with(loose_status());
    tap(&w, "Tidy my desktop");
    // The main process tells the plan as it is now, then refuses.
    let mut more = loose_status();
    more.tidy.rows[0].1 = 4;
    more.tidy.loose = 7;
    more.tidy.id = 2;
    windows.show_status(more.clone());
    windows.answered(&Outcome::Refused(
        nookery_ui::windows::DESKTOP_CHANGED.into(),
    ));
    pump();
    let m = w.global::<TidyModel>();
    assert_eq!(m.get_state(), "plan");
    assert_eq!(
        m.get_body(),
        "Nookery will sort your 7 desktop items like this:"
    );
    assert_eq!(m.get_notice(), nookery_ui::words::DESKTOP_CHANGED_NOTICE);
    assert!(
        ElementHandle::find_by_accessible_label(&w, nookery_ui::words::DESKTOP_CHANGED_NOTICE)
            .next()
            .is_some(),
        "read out"
    );
    // Tidy again goes ahead with the plan it shows now, and the notice goes.
    tap(&w, "Tidy my desktop");
    assert_eq!(
        *sent.borrow(),
        [tidy_shown(), Command::Tidy { plan: more.tidy.id }]
    );
    assert_eq!(w.global::<TidyModel>().get_notice(), "");
    // Another refusal says nothing about the desktop.
    windows.answered(&Outcome::Refused("no monitor was reported".into()));
    pump();
    assert_eq!(w.global::<TidyModel>().get_notice(), "");
}

fn tidy_asked_for_again_while_all_tidy_keeps_undo() {
    let (windows, w, _sent) = tidy_with(loose_status());
    tap(&w, "Tidy my desktop");
    windows.show_status(tidied_status());
    windows.answered(&Outcome::Done);
    pump();

    windows.open(Kind::Tidy).unwrap();
    pump();

    assert_eq!(w.global::<TidyModel>().get_state(), "done");
    assert!(control(&w, "Undo").is_some());
}

const TIDY: Command = Command::Tidy { plan: 0 };

/// The Tidy that Tidy sends for `loose_status()`: with the plan it shows.
fn tidy_shown() -> Command {
    Command::Tidy {
        plan: loose_status().tidy.id,
    }
}

// ---- Welcome while 0.1.4 is installed ---------------------------------------------------------

fn guard_status(old: nookery_ipc::OldNooks) -> Status {
    Status {
        old_nooks: Some(old),
        ..Status::default()
    }
}

fn guard_welcome(old: nookery_ipc::OldNooks) -> (Rc<Windows>, WelcomeWindow, Sent) {
    let (windows, sent) = recording_windows();
    windows.show_status(guard_status(old));
    windows.open(Kind::Welcome).unwrap();
    let w = windows.welcome().unwrap();
    pump();
    (windows, w, sent)
}

const GUARD_CONTROLS: [&str; 9] = [
    "Bring my nooks over",
    "Copy them again",
    "Show them",
    "Close",
    "Tidy my desktop",
    "Not now",
    "Start with an empty nook",
    "About Nookery",
    "Back",
];

fn guard_welcome_shows_exactly_its_controls() {
    use nookery_ipc::OldNooks;
    let old = |import_available, copy_taken, leftovers| OldNooks {
        import_available,
        copy_taken,
        leftovers,
    };
    let cases: [(OldNooks, &[&str]); 6] = [
        // This plan's only value: no import button.
        (old(false, false, 0), &["Close", "About Nookery"]),
        (
            old(true, false, 0),
            &["Bring my nooks over", "Close", "About Nookery"],
        ),
        (
            old(true, true, 0),
            &["Copy them again", "Close", "About Nookery"],
        ),
        // A copy taken, but no import now: nothing to copy again.
        (old(false, true, 0), &["Close", "About Nookery"]),
        (
            old(false, false, 3),
            &["Show them", "Close", "About Nookery"],
        ),
        (
            old(true, true, 2),
            &["Copy them again", "Show them", "Close", "About Nookery"],
        ),
    ];
    for (o, expected) in cases {
        let (_windows, w, _sent) = guard_welcome(o);
        let shown: Vec<&str> = GUARD_CONTROLS
            .iter()
            .copied()
            .filter(|c| control(&w, c).is_some())
            .collect();
        assert_eq!(shown, expected, "{o:?}");
        assert_eq!(heading(&w), "Welcome to Nookery");
        let m = w.global::<TidyModel>();
        assert_eq!(m.get_body(), nookery_ui::words::GUARD_BODY);
        let text = |t: &str| {
            ElementHandle::find_by_accessible_label(&w, t)
                .next()
                .is_some()
        };
        assert_eq!(
            text(nookery_ui::words::IMPORT_EXPLANATION),
            o.import_available && !o.copy_taken
        );
        assert_eq!(
            text(nookery_ui::words::COPY_TAKEN),
            o.import_available && o.copy_taken
        );
        assert_eq!(
            text(&nookery_ui::words::leftovers(o.leftovers)),
            o.leftovers > 0
        );
    }
}

fn guard_welcome_buttons_send_their_commands() {
    use nookery_ipc::OldNooks;
    let (windows, w, sent) = guard_welcome(OldNooks {
        import_available: true,
        copy_taken: false,
        leftovers: 2,
    });
    tap(&w, "Bring my nooks over");
    tap(&w, "Show them");
    assert_eq!(
        *sent.borrow(),
        [Command::BringNooksOver, Command::ShowLeftovers]
    );
    assert!(windows.is_open(Kind::Welcome), "they don't close it");

    let (windows, w, sent) = guard_welcome(OldNooks {
        import_available: true,
        copy_taken: true,
        leftovers: 0,
    });
    tap(&w, "Copy them again");
    assert_eq!(*sent.borrow(), [Command::BringNooksOver]);
    // Enter is Close; closing says welcomed, as ever.
    key(&w, Key::Return);
    assert!(!windows.is_open(Kind::Welcome));
    assert_eq!(*sent.borrow(), [Command::BringNooksOver, Command::Welcomed]);
}

// Settings can't open while 0.1.4 is installed, so guard mode's Welcome has its own About
// (the version, and Slint's About, which its licence asks for); Back and Esc come back.
fn guard_welcome_about_shows_and_goes_back() {
    use nookery_ipc::OldNooks;
    let (windows, w, sent) = guard_welcome(OldNooks {
        import_available: true,
        copy_taken: false,
        leftovers: 2,
    });
    let about = nookery_ui::words::about(&Status::default().version);
    let says = |t: &str| {
        ElementHandle::find_by_accessible_label(&w, t)
            .next()
            .is_some()
    };
    assert!(!says(&about));
    for back in [true, false] {
        tap(&w, "About Nookery");
        assert_eq!(heading(&w), "About Nookery");
        assert!(says(&about));
        assert!(!says(nookery_ui::words::GUARD_BODY));
        let shown: Vec<&str> = GUARD_CONTROLS
            .iter()
            .copied()
            .filter(|c| control(&w, c).is_some())
            .collect();
        assert_eq!(shown, ["Close", "Back"]);
        if back {
            tap(&w, "Back");
        } else {
            key(&w, Key::Escape);
        }
        assert_eq!(heading(&w), "Welcome to Nookery");
        assert!(control(&w, "Bring my nooks over").is_some());
        assert!(windows.is_open(Kind::Welcome));
    }
    assert!(sent.borrow().is_empty(), "About sends nothing");
    // Enter in About is Back, too.
    tap(&w, "About Nookery");
    key(&w, Key::Return);
    assert_eq!(heading(&w), "Welcome to Nookery");
    assert!(windows.is_open(Kind::Welcome));
    windows.close_all();
}

fn welcome_says_nothing_until_the_first_status() {
    let (windows, sent) = recording_windows();
    windows.open(Kind::Welcome).unwrap();
    let w = windows.welcome().unwrap();
    pump();
    let m = w.global::<TidyModel>();
    assert_eq!(m.get_state(), "wait");
    assert_eq!(m.get_body(), "");
    let shown: Vec<&str> = GUARD_CONTROLS
        .iter()
        .copied()
        .filter(|c| control(&w, c).is_some())
        .collect();
    assert_eq!(shown, ["Close"]);
    // The first Status brings the content.
    windows.show_status(loose_status());
    pump();
    assert_eq!(w.global::<TidyModel>().get_state(), "plan");
    assert!(sent.borrow().is_empty());
}
