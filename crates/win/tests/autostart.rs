//! Start with Windows against the sandbox's file-backed registry (0.1.4's `AutoStartTests` and
//! `AutoStartRepairTests`, with Nookery's names, plus `StartupApproved` and the installed copy).
//! No test opens the real `HKCU`: each checks the real-access counters stay 0.

use nookery_core::release::Version;
use nookery_win::autostart::{self, AutoStart};
use nookery_win::install::registry::{self, Value};
use nookery_win::install::{self, Payload, Places, RUN_KEY, STARTUP_APPROVED_KEY};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Sandbox {
    dir: TempDir,
    places: Places,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::Builder::new()
            .prefix("nookery-autostart-")
            .tempdir()
            .unwrap();
        let places = install::places(true, Some(dir.path())).unwrap();
        Sandbox { dir, places }
    }

    fn auto(&self) -> AutoStart<'_> {
        AutoStart::new(self.places.registry.as_ref())
    }

    /// A real (empty) file standing in for an exe.
    fn exe(&self, folder: &str) -> PathBuf {
        let dir = self.dir.path().join(folder);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("nookery.exe");
        fs::write(&exe, b"").unwrap();
        exe
    }

    fn run_value(&self) -> Option<Value> {
        self.places.registry.get(RUN_KEY, "Nookery").unwrap()
    }

    fn approved(&self, first: u8) {
        let mut bytes = vec![0u8; 12];
        bytes[0] = first;
        self.places
            .registry
            .set(STARTUP_APPROVED_KEY, "Nookery", &Value::Binary(bytes))
            .unwrap();
    }

    /// Installs into the sandbox; returns the installed `nookery.exe`.
    fn install(&self) -> PathBuf {
        let payload = Payload {
            nookery: b"nookery",
            nookery_ui: b"ui",
            licence: "MIT",
            notices: "",
        };
        let version: Version = "1.0.0".parse().unwrap();
        let dir = install::install(&self.places, &payload, &version, &mut |_| {}).unwrap();
        dir.join("nookery.exe")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(registry::real_opens(), 0, "the real HKCU was opened");
            assert_eq!(install::real_folder_lookups(), 0);
        }
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

// ---- 0.1.4's tests -----------------------------------------------------------------------------

#[test]
fn start_with_windows_registers_and_unregisters() {
    let sb = Sandbox::new();
    let exe = sb.exe("apps");
    let auto = sb.auto();

    assert!(!auto.is_on());
    auto.enable(&exe).unwrap();
    assert!(auto.is_on());
    assert_eq!(
        sb.run_value(),
        Some(Value::String(format!(
            r#""{}" --background"#,
            exe.display()
        )))
    );

    auto.disable().unwrap();
    assert!(!auto.is_on());
    assert_eq!(sb.run_value(), None);
    auto.disable().unwrap(); // already off: fine
}

#[test]
fn start_with_windows_follows_nookery_when_it_moves_and_is_left_alone_otherwise() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    let installed = sb.exe(r"Programs\Nookery");
    assert!(
        !auto.repair_path(&installed, true).unwrap(),
        "off: nothing to repair"
    );

    auto.enable(Path::new(r"C:\Dev\nookery.exe")).unwrap();
    assert!(auto.repair_path(&installed, true).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &installed));
    let other_case = PathBuf::from(installed.display().to_string().to_uppercase());
    assert!(!auto.repair_path(&other_case, true).unwrap());
}

#[test]
fn a_development_build_never_takes_start_with_windows_from_an_installed_copy() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    let installed = sb.exe(r"Programs\Nookery");
    let development = sb.exe(r"dev\target\debug");
    auto.enable(&installed).unwrap();

    assert!(!auto.repair_path(&development, false).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &installed));
}

#[test]
fn the_installed_copy_takes_start_with_windows_over_from_a_development_build() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    let installed = sb.exe(r"Programs\Nookery");
    let development = sb.exe(r"dev\target\debug");
    auto.enable(&development).unwrap();

    assert!(auto.repair_path(&installed, true).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &installed));
}

#[test]
fn any_copy_takes_over_when_the_registered_one_is_gone() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    let development = sb.exe(r"dev\target\debug");
    // A build folder that was cleaned.
    auto.enable(&sb.dir.path().join(r"cleaned\nookery.exe"))
        .unwrap();

    assert!(auto.repair_path(&development, false).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &development));
}

// ---- added for Nookery -------------------------------------------------------------------------

#[test]
fn task_managers_switch_is_read_and_turning_on_clears_it() {
    let sb = Sandbox::new();
    let exe = sb.exe("apps");
    let auto = sb.auto();
    auto.enable(&exe).unwrap();

    sb.approved(3); // odd: switched off in Task Manager
    assert!(!auto.is_on());
    sb.approved(2); // even: on
    assert!(auto.is_on());
    sb.approved(1);
    assert!(!auto.is_on());

    auto.enable(&exe).unwrap();
    assert!(auto.is_on());
    assert_eq!(
        sb.places
            .registry
            .get(STARTUP_APPROVED_KEY, "Nookery")
            .unwrap(),
        None
    );
}

#[test]
fn a_run_value_whose_exe_is_gone_is_off() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    auto.enable(&sb.dir.path().join(r"gone\nookery.exe"))
        .unwrap();
    assert!(!auto.is_on());
}

#[test]
fn the_registered_path_reads_quoted_and_bare_commands() {
    let sb = Sandbox::new();
    let auto = sb.auto();
    let set = |s: &str| {
        sb.places
            .registry
            .set(RUN_KEY, "Nookery", &Value::String(s.into()))
            .unwrap()
    };
    assert_eq!(auto.registered_path(), None);
    set(r#""C:\Program Files\N\nookery.exe" --background"#);
    assert_eq!(
        auto.registered_path(),
        Some(PathBuf::from(r"C:\Program Files\N\nookery.exe"))
    );
    set(r"C:\N\nookery.exe --background");
    assert_eq!(
        auto.registered_path(),
        Some(PathBuf::from(r"C:\N\nookery.exe"))
    );
    set(r#""unterminated"#);
    assert_eq!(auto.registered_path(), None);
}

#[test]
fn repair_leaves_a_dev_copy_alone_while_the_installed_exe_exists_and_takes_over_when_its_gone() {
    let sb = Sandbox::new();
    let installed = sb.install();
    let development = sb.exe(r"dev\target\debug");
    assert!(autostart::is_installed_copy(&installed, &sb.places));
    assert!(!autostart::is_installed_copy(&development, &sb.places));
    let auto = sb.auto();
    auto.enable(&installed).unwrap();

    assert!(!auto.repair_path(&development, false).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &installed));

    install::remove(&sb.places, &mut |_| {}).unwrap();
    // `remove` deletes the Run value itself; put back one pointing at the gone copy.
    auto.enable(&installed).unwrap();
    assert!(!auto.is_on());
    assert!(auto.repair_path(&development, false).unwrap());
    assert!(same(&auto.registered_path().unwrap(), &development));
}
