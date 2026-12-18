//! `nookery-ui.exe`: Nookery's ordinary windows (Settings, Welcome and the Tidy preview), in a
//! separate Slint process that runs only while one of them is open.
//!
//! - The main process (`nookery.exe`) starts it with
//!   `--window settings|welcome|tidy [--nook <id>] --parent <pid> [--sandbox]` and talks to it
//!   over the child's stdin and stdout ([`link`]). It reads and writes no files: it shows what
//!   the main process sends and asks it to act.
//! - It draws with Slint's software renderer only (femtovg and Skia aren't compiled in), so it
//!   never creates a GPU device.
//! - Started on its own (no `--parent`), it starts `nookery.exe` from its own folder and exits;
//!   that launch then opens Settings.
//! - It is also the setup file ([`setup`]): `--setup [--silent]`, or run with no arguments
//!   under any other name (`Nookery-Setup-<version>.exe`).

pub mod link;
pub mod present;
pub mod setup;
pub mod windows;
pub mod words;

/// The compiled `.slint` files.
#[allow(clippy::all, clippy::pedantic)]
pub mod ui {
    slint::include_modules!();
}

/// Exit codes.
pub mod exit {
    /// The windows closed, or the main process said `Close`, or went away.
    pub const OK: i32 = 0;
    /// The command line didn't parse.
    pub const BAD_ARGUMENTS: i32 = 2;
    /// The main process speaks another protocol: no window was shown.
    pub const OTHER_VERSION: i32 = 3;
    /// Slint's software renderer couldn't start.
    pub const NO_RENDERER: i32 = 4;
    /// Started on its own, it couldn't start `nookery.exe`.
    pub const NO_MAIN: i32 = 5;
    /// A window couldn't be made, and none was open.
    pub const NO_WINDOW: i32 = 6;
    /// The main process's `Hello` didn't come within `link::HELLO_WAIT`.
    pub const NO_HELLO: i32 = 7;
    /// The connection's threads couldn't start.
    pub const NO_LINK: i32 = 8;
    /// It panicked: the main process was told where (never the message), if linked.
    pub const PANICKED: i32 = 9;
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    /// The window to open once the main process's `Hello` matches.
    pub window: Option<windows::Kind>,
    /// The nook whose page Settings opens at.
    pub nook: Option<String>,
    /// The main process's pid. Without it the exe was run on its own.
    pub parent: Option<u32>,
    /// A sandbox run: title bars say "Sandbox".
    pub sandbox: bool,
    /// `--measure-ui` (debug and `measure` builds only): the sample window for 10 s.
    pub measure: bool,
}

impl Args {
    /// Parses the arguments after the exe's name. Any argument it doesn't know is an error.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--window" => {
                    let kind = args.next().ok_or("--window needs a window")?;
                    parsed.window = Some(match kind.as_str() {
                        "settings" => windows::Kind::Settings,
                        "welcome" => windows::Kind::Welcome,
                        "tidy" => windows::Kind::Tidy,
                        "find" => windows::Kind::Find,
                        _ => return Err("--window is settings, welcome, tidy or find".into()),
                    });
                }
                "--nook" => parsed.nook = Some(args.next().ok_or("--nook needs an id")?),
                "--parent" => {
                    let pid = args.next().ok_or("--parent needs a pid")?;
                    parsed.parent = Some(pid.parse().map_err(|_| "--parent needs a pid")?);
                }
                "--sandbox" => parsed.sandbox = true,
                "--measure-ui" if cfg!(any(debug_assertions, feature = "measure")) => {
                    parsed.measure = true
                }
                _ => return Err("an argument this build doesn't know".into()),
            }
        }
        Ok(parsed)
    }
}
