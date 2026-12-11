//! The UI process's windows and lifecycle.
//!
//! Most tests drive [`Windows`] and [`Session`] on Slint's testing backend (no screen). The
//! `exe_` tests run the real `nookery-ui.exe` over pipes, as the main process does.
//!
//! The binary has its own runner (no libtest): Slint's components live on one thread, and
//! copied into a folder as `nookery.exe` the binary is the stub main process that a lone
//! `nookery-ui.exe` starts (it writes `started` beside itself and exits).

use nookery_ipc::{
    Command, PROTOCOL, Status, ToMain, ToUi, WindowRequest, read_frame, write_frame,
};
use nookery_ui::link::{Session, gives_focus};
use nookery_ui::windows::{Kind, Windows};
use nookery_ui::{Args, exit};
use slint::platform::WindowEvent;
use std::cell::Cell;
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
        Windows::new(false, move || count.set(count.get() + 1)),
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
    assert!(!gives_focus(&Command::Tidy));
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
