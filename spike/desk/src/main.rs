//! Spike: one nook window drawn on the CPU (Direct2D software target + DirectWrite into `UpdateLayeredWindow`), and
//! measured; then the shell helper, measured. Throwaway; see the results note in the vault.
//!
//! - `spike-desk.exe`: the window. Click the header to roll up or down; R runs 20 roll-up and roll-down cycles;
//!   Esc releases the icons, logs memory and quits. Right-click an item for Explorer's menu, shown by a shell helper;
//!   click an item to focus it; C copies the focused item to `%TEMP%\nookery-spike-copy\`; F opens the folder picker.
//! - `--in-process-menu`: the window process shows the right-click menu itself (for the comparison only).
//! - `--measure`: self-driving: logs memory before, with and after the icons, idles 10 s, runs the 20 cycles, writes
//!   the frame CSV, releases the icons and exits.
//! - `--measure --icons-only`: the icon figures alone: before, with all icons held, and 2 s after releasing them,
//!   with no idle wait or roll-ups in between.
//! - `--measure-helper`: self-driving Task 4 Step 3: three right-click menus, one copy and one picker through the
//!   helper, with the window's private bytes before and after; then five right-clicks 65 s apart, each after the
//!   last helper has exited. With `--in-process-menu`, five in-process menus 65 s apart instead. Menus and the
//!   picker close themselves; no menu command is ever invoked.
//! - `--shell-host <op> …`: the shell helper (see `helper.rs`).
//! - `--cached`: the fallback animation, which resizes the window over the full bitmap drawn once.
//! - `--fps <n>`: run the animation timer at n Hz instead of the display's refresh rate.
//!
//! Output: `%TEMP%\nookery-desk-log.txt`, `%TEMP%\nookery-desk-frames.csv` and `%TEMP%\nookery-helper.csv`.

#![windows_subsystem = "windows"]

mod desktop;
mod helper;
mod icons;
mod measure;
mod render;
mod shell;
mod window;

pub struct Options {
    pub measure: bool,
    pub icons_only: bool,
    pub measure_helper: bool,
    pub in_process_menu: bool,
    pub cached: bool,
    pub fps: Option<f64>,
}

fn main() {
    measure::start();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--shell-host") {
        std::process::exit(helper::run(&args[1..]));
    }
    let opts = Options {
        measure: args.iter().any(|a| a == "--measure"),
        icons_only: args.iter().any(|a| a == "--icons-only"),
        measure_helper: args.iter().any(|a| a == "--measure-helper"),
        in_process_menu: args.iter().any(|a| a == "--in-process-menu"),
        cached: args.iter().any(|a| a == "--cached"),
        fps: args.iter().position(|a| a == "--fps").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).filter(|&f: &f64| f > 0.0),
    };
    if let Err(e) = window::run(opts) {
        measure::log(&format!("failed: hr=0x{:08X}", e.code().0));
        std::process::exit(1);
    }
}
