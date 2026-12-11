//! Start with Windows: a `Run` value, `HKCU\...\Run\Nookery` = `"<exe>" --background`, as
//! 0.1.4 had (`AutoStart.cs`), with Nookery's names. No admin rights, no Task Scheduler. It
//! shows in Settings > Apps > Startup and in Task Manager's Startup apps, whose switch lives in
//! `...\Explorer\StartupApproved\Run\Nookery` (12 bytes: an even first byte is on, an odd one
//! off; none is on).
//!
//! It goes through the installer's [`Registry`], so under the development rules it is the
//! sandbox's registry file, never the real value.

use crate::install::registry::{Registry, Value};
use crate::install::{self, Places, RUN_KEY, RUN_VALUE, STARTUP_APPROVED_KEY};
use nookery_core::paths::same;
use std::io;
use std::path::{Path, PathBuf};

/// The argument Start with Windows passes: Welcome waits for a start someone asked for.
pub const BACKGROUND: &str = "--background";

pub struct AutoStart<'a> {
    registry: &'a dyn Registry,
}

impl<'a> AutoStart<'a> {
    pub fn new(registry: &'a dyn Registry) -> AutoStart<'a> {
        AutoStart { registry }
    }

    /// The program the Run value starts, or None when there isn't one (or it can't be read).
    pub fn registered_path(&self) -> Option<PathBuf> {
        let Ok(Some(Value::String(command))) = self.registry.get(RUN_KEY, RUN_VALUE) else {
            return None;
        };
        let command = command.trim();
        let path = if let Some(rest) = command.strip_prefix('"') {
            &rest[..rest.find('"')?]
        } else {
            command.split(' ').next()?
        };
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    /// On: the Run value is there, points at an exe that exists, and Task Manager hasn't
    /// switched it off.
    pub fn is_on(&self) -> bool {
        let Some(exe) = self.registered_path() else {
            return false;
        };
        if !exe.is_file() {
            return false;
        }
        match self.registry.get(STARTUP_APPROVED_KEY, RUN_VALUE) {
            Ok(Some(Value::Binary(bytes))) => bytes.first().is_none_or(|b| b % 2 == 0),
            _ => true,
        }
    }

    /// Turns it on for `exe`. The user (or the first nook) asked for it, so a "disabled" left
    /// by Task Manager is cleared.
    pub fn enable(&self, exe: &Path) -> io::Result<()> {
        let command = format!(r#""{}" {BACKGROUND}"#, exe.display());
        self.registry
            .set(RUN_KEY, RUN_VALUE, &Value::String(command))?;
        self.registry.delete_value(STARTUP_APPROVED_KEY, RUN_VALUE)
    }

    /// Turns it off. Already off is fine.
    pub fn disable(&self) -> io::Result<()> {
        self.registry.delete_value(RUN_KEY, RUN_VALUE)
    }

    /// If it's on for a different copy of Nookery, points it at `exe` when this copy should
    /// own it: the installed copy always does, and any copy does once the registered exe is
    /// gone. A development build beside an installed copy leaves it alone. True if rewritten.
    pub fn repair_path(&self, exe: &Path, installed_copy: bool) -> io::Result<bool> {
        let Some(current) = self.registered_path() else {
            return Ok(false);
        };
        let (Some(current_text), Some(exe_text)) = (current.to_str(), exe.to_str()) else {
            return Ok(false);
        };
        if same(current_text, exe_text) {
            return Ok(false);
        }
        if current.is_file() && !installed_copy {
            return Ok(false);
        }
        self.enable(exe)?;
        Ok(true)
    }
}

/// Whether `exe` is the installed copy: it sits in the folder the Installed apps entry names.
pub fn is_installed_copy(exe: &Path, places: &Places) -> bool {
    let Some(installed) = install::installed(places) else {
        return false;
    };
    match (exe.parent().and_then(Path::to_str), installed.dir.to_str()) {
        (Some(folder), Some(dir)) => same(folder, dir),
        _ => false,
    }
}
