//! The main process's side of the stats nook: starts `nookery.exe --stats` while the stats
//! nook is on, and turns it on and off from the tray. The stats process owns its window and
//! its file (`stats.json`); it turns itself off there when hidden from its own menu, and it
//! ends with this process (it is in a job that does).

use crate::log;
use nookery_win::child::{self, Process};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `GetExitCodeProcess` while a process runs.
const STILL_ACTIVE: u32 = 259;

pub struct StatsHost {
    path: PathBuf,
    process: Option<Process>,
}

impl StatsHost {
    pub fn new(data_dir: &Path) -> StatsHost {
        StatsHost {
            path: data_dir.join(nookery_core::stats::FILE_NAME),
            process: None,
        }
    }

    fn running(&mut self) -> bool {
        if self
            .process
            .as_ref()
            .is_some_and(|p| p.exit_code() != Some(STILL_ACTIVE))
        {
            self.process = None;
        }
        self.process.is_some()
    }

    /// Whether the stats nook shows (for the tray's check mark).
    pub fn is_on(&mut self) -> bool {
        self.running()
    }

    /// At start: shows the stats nook if it was on.
    pub fn start_if_on(&mut self) {
        let settings = nookery_win::stats::load(&self.path, &|m| log::line(m));
        if settings.on {
            self.spawn();
        }
    }

    fn spawn(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                log::line(&format!("Stats nook: can't find nookery.exe ({e})."));
                return;
            }
        };
        match child::spawn(&exe, &[OsStr::new(nookery_win::stats::VERB)], true) {
            Ok(c) => self.process = Some(c.process),
            Err(e) => log::line(&format!("Stats nook: couldn't start ({e}).")),
        }
    }

    /// The tray's "Stats nook": shows it, or hides it, and remembers which.
    pub fn toggle(&mut self) {
        let on = !self.running();
        let mut settings = nookery_win::stats::load(&self.path, &|m| log::line(m));
        settings.on = on;
        if let Err(e) = nookery_win::stats::save(&self.path, &settings) {
            log::line(&format!("Stats nook: couldn't save its settings ({e})."));
        }
        if on {
            self.spawn();
        } else if let Some(p) = self.process.take() {
            p.kill();
            p.wait(Duration::from_secs(2));
        }
    }

    /// Ends the stats process (on exit; its file keeps it on for next time).
    pub fn stop(&mut self) {
        if let Some(p) = self.process.take() {
            p.kill();
        }
    }
}
