//! `nookery-ui.exe`: see the library's docs.

#![windows_subsystem = "windows"]

use nookery_ipc::{PROTOCOL, ToMain};
use nookery_ui::link::{HELLO_WAIT, Link, Session};
use nookery_ui::windows::Windows;
use nookery_ui::{Args, exit, setup};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

thread_local! {
    /// The Slint thread's session, for messages handed over from the connection's reader.
    static SESSION: std::cell::OnceCell<Rc<Session>> = const { std::cell::OnceCell::new() };
}

/// How long the last messages (a log line) get to be written at exit.
const FLUSH_WAIT: Duration = Duration::from_millis(500);

/// Set once the connection to the main process has started (its `Hello` queued), so a panic
/// can tell it where.
static LINKED: AtomicBool = AtomicBool::new(false);

fn main() {
    std::process::exit(run());
}

/// The window modes' panic hook (the setup modes keep the default, and unwind, so an install
/// a panic interrupts rolls back): a panic tells the main process where it happened, as `<file> line <n>` (the file's name
/// only, never the message, which could hold a path), then the process exits with
/// [`exit::PANICKED`]. Exiting here, rather than unwinding, also covers a panic inside one of
/// winit's window procedures, which can't unwind. The main process survives a UI that's gone.
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if LINKED.load(Ordering::SeqCst) {
            let at = info.location().map_or_else(
                || "an unknown place".to_owned(),
                |l| {
                    let file = std::path::Path::new(l.file())
                        .file_name()
                        .map_or_else(|| "a file".into(), |n| n.to_string_lossy());
                    format!("{file} line {}", l.line())
                },
            );
            let line = ToMain::Log {
                message: format!("The UI panicked at {at}."),
                code: None,
            };
            // Written straight to the pipe: one frame is one write under stdout's lock, so it
            // doesn't interleave with the connection's writer. On its own thread, so a main
            // process that stopped reading can't hold the exit up past FLUSH_WAIT.
            let (done, written) = std::sync::mpsc::channel();
            let writer = std::thread::Builder::new().spawn(move || {
                let _ = nookery_ipc::write_frame(&mut std::io::stdout().lock(), &line);
                let _ = done.send(());
            });
            if writer.is_ok() {
                let _ = written.recv_timeout(FLUSH_WAIT);
            }
        }
        previous(info);
        std::process::exit(exit::PANICKED);
    }));
}

fn run() -> i32 {
    // The setup modes, picked before anything else: they never run beside the windows.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    match setup::mode(&raw, &exe_name) {
        Some(setup::Mode::Setup { silent }) => return run_setup(silent),
        Some(setup::Mode::Uninstall { silent, from }) => return run_uninstall(silent, from),
        Some(setup::Mode::UpdateFetch { dir, .. }) => {
            return setup::fetch::run_and_answer(&dir);
        }
        Some(setup::Mode::ApplyUpdate { wait, relaunch }) => {
            return setup::apply::run(wait, relaunch, select_renderer);
        }
        None => {}
    }
    install_panic_hook();

    let Ok(args) = Args::parse(raw) else {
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
    // Development builds only, for tests: panic at the main process's `Hello`.
    #[cfg(debug_assertions)]
    let panic_at_hello = std::env::var_os("NOOKERY_UI_PANIC").is_some();
    let Ok(link) = Link::start(
        parent,
        std::io::stdin(),
        std::io::stdout(),
        move |message| {
            #[cfg(debug_assertions)]
            let panics = panic_at_hello && matches!(message, nookery_ipc::ToUi::Hello { .. });
            let _ = slint::invoke_from_event_loop(move || {
                #[cfg(debug_assertions)]
                if panics {
                    panic!("NOOKERY_UI_PANIC, with a secret: C:\\secret\\file.txt");
                }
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
    LINKED.store(true, Ordering::SeqCst);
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

/// Setup, with its window or `--silent`ly.
fn run_setup(silent: bool) -> i32 {
    let setup = match setup::Setup::from_env() {
        Ok(setup) => setup,
        Err(code) => return code,
    };
    if silent {
        return setup::run_silent(&setup);
    }
    if select_renderer().is_err() {
        return setup::exit::FAILED;
    }
    setup::screens::run(setup)
}

/// The uninstaller: from the install folder, its copy in `%TEMP%` is started; the copy
/// (`--from`) does the work, with its window or `--silent`ly, then deletes its folder.
fn run_uninstall(silent: bool, from: Option<std::path::PathBuf>) -> i32 {
    use setup::uninstall;
    let Some(from) = from else {
        return uninstall::hop(silent);
    };
    let code = match uninstall::Uninstall::from_env(&from) {
        Err(code) => code,
        Ok(u) if silent => uninstall::run_silent(&u),
        Ok(u) => match select_renderer() {
            Ok(()) => setup::screens::run_uninstall(u),
            Err(_) => uninstall::exit::FAILED,
        },
    };
    uninstall::clean_up_temp_copy();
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
