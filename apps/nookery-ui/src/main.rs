//! `nookery-ui.exe`: see the library's docs.

#![windows_subsystem = "windows"]

use nookery_ipc::{PROTOCOL, ToMain};
use nookery_ui::link::{HELLO_WAIT, Link, Session};
use nookery_ui::windows::Windows;
use nookery_ui::{Args, exit};
use std::rc::Rc;
use std::time::Duration;

thread_local! {
    /// The Slint thread's session, for messages handed over from the connection's reader.
    static SESSION: std::cell::OnceCell<Rc<Session>> = const { std::cell::OnceCell::new() };
}

/// How long the last messages (a log line) get to be written at exit.
const FLUSH_WAIT: Duration = Duration::from_millis(500);

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let Ok(args) = Args::parse(std::env::args().skip(1)) else {
        return exit::BAD_ARGUMENTS;
    };
    #[cfg(any(debug_assertions, feature = "measure"))]
    if args.measure {
        return measure::run();
    }
    let Some(parent) = args.parent else {
        return start_main();
    };
    set_app_id();

    let selected = select_renderer();
    let Ok(link) = Link::start(
        parent,
        std::io::stdin(),
        std::io::stdout(),
        |message| {
            let _ = slint::invoke_from_event_loop(move || {
                SESSION.with(|s| {
                    if let Some(s) = s.get() {
                        s.on_message(message);
                    }
                });
            });
        },
        || {
            let _ = slint::invoke_from_event_loop(|| {
                SESSION.with(|s| {
                    if let Some(s) = s.get() {
                        s.on_closed();
                    }
                });
            });
        },
    ) else {
        // No threads to send with: say hello and why straight down the pipe, then go.
        let mut out = std::io::stdout();
        let _ = nookery_ipc::write_frame(&mut out, &ToMain::Hello { protocol: PROTOCOL });
        let _ = nookery_ipc::write_frame(
            &mut out,
            &ToMain::Log {
                message: "The settings window couldn't start its connection.".into(),
                code: None,
            },
        );
        return exit::NO_LINK;
    };
    if selected.is_err() {
        link.log("The settings window couldn't start its renderer.", None);
        link.close(FLUSH_WAIT);
        return exit::NO_RENDERER;
    }

    let windows = Windows::new(
        args.sandbox,
        || {
            let _ = slint::quit_event_loop();
        },
        |command| {
            SESSION.with(|s| {
                if let Some(s) = s.get() {
                    s.command(command);
                }
            });
        },
    );
    let session = Rc::new(Session::new(windows, Some(link), args.window, args.nook));
    SESSION.with(|s| {
        let _ = s.set(session.clone());
    });
    let waiting = session.clone();
    slint::Timer::single_shot(HELLO_WAIT, move || waiting.hello_timed_out());
    let code = if slint::run_event_loop_until_quit().is_err() {
        session.log("The settings window's event loop failed.", None);
        exit::NO_RENDERER
    } else {
        session.exit_code()
    };
    if let Some(link) = session.take_link() {
        link.close(FLUSH_WAIT);
    }
    code
}

/// Slint's winit backend with its software renderer, chosen in code so `SLINT_BACKEND` can't
/// pick another (and no other is compiled in).
fn select_renderer() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
}

/// Its own taskbar button, apart from the nooks'.
fn set_app_id() {
    let id: Vec<u16> = "Nookery.Settings\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated wide string.
    unsafe { windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
}

/// Run on its own: start `nookery.exe` from this exe's folder (a second launch of it opens
/// Settings) and exit.
fn start_main() -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        return exit::NO_MAIN;
    };
    match std::process::Command::new(exe.with_file_name("nookery.exe")).spawn() {
        Ok(_) => exit::OK,
        Err(_) => exit::NO_MAIN,
    }
}

/// `--measure-ui`: the sample window, centred, for 10 s; prints the time from process start
/// to the first frame on stderr.
#[cfg(any(debug_assertions, feature = "measure"))]
mod measure {
    use nookery_ui::ui::MeasureWindow;
    use slint::ComponentHandle;
    use std::time::Duration;

    pub fn run() -> i32 {
        if super::select_renderer().is_err() {
            return nookery_ui::exit::NO_RENDERER;
        }
        let window = MeasureWindow::new().expect("the measure window");
        window.show().expect("show the measure window");
        slint::Timer::single_shot(Duration::ZERO, || {
            eprintln!("first frame after {} ms", since_process_start_ms());
        });
        slint::Timer::single_shot(Duration::from_secs(10), || {
            let _ = slint::quit_event_loop();
        });
        let _ = slint::run_event_loop_until_quit();
        nookery_ui::exit::OK
    }

    fn since_process_start_ms() -> u64 {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user, mut now) =
            (zero, zero, zero, zero, zero);
        // SAFETY: valid out pointers for the current process.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            );
            GetSystemTimeAsFileTime(&mut now);
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        ticks(now).saturating_sub(ticks(created)) / 10_000
    }
}
