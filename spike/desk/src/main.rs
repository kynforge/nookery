//! Spike: one nook window drawn on the CPU (Direct2D software target + DirectWrite into `UpdateLayeredWindow`), and
//! measured. Throwaway; see the results note in the vault.
//!
//! - `spike-desk.exe`: the window. Click the header to roll up or down; R runs 20 roll-up and roll-down cycles;
//!   Esc releases the icons, logs memory and quits.
//! - `--measure`: self-driving: logs memory before, with and after the icons, idles 10 s, runs the 20 cycles, writes
//!   the frame CSV, releases the icons and exits.
//! - `--measure --icons-only`: the icon figures alone: before, with all icons held, and 2 s after releasing them,
//!   with no idle wait or roll-ups in between.
//! - `--cached`: the fallback animation, which resizes the window over the full bitmap drawn once.
//! - `--fps <n>`: run the animation timer at n Hz instead of the display's refresh rate.
//!
//! Output: `%TEMP%\nookery-desk-log.txt` and `%TEMP%\nookery-desk-frames.csv`.

#![windows_subsystem = "windows"]

mod desktop;
mod icons;
mod measure;
mod render;
mod window;

pub struct Options {
    pub measure: bool,
    pub icons_only: bool,
    pub cached: bool,
    pub fps: Option<f64>,
}

fn main() {
    measure::start();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = Options {
        measure: args.iter().any(|a| a == "--measure"),
        icons_only: args.iter().any(|a| a == "--icons-only"),
        cached: args.iter().any(|a| a == "--cached"),
        fps: args.iter().position(|a| a == "--fps").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).filter(|&f: &f64| f > 0.0),
    };
    if let Err(e) = window::run(opts) {
        measure::log(&format!("failed: hr=0x{:08X}", e.code().0));
        std::process::exit(1);
    }
}
