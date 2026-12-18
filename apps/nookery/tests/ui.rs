//! The UI host, run for real in a sandbox against a **stub UI**: this test binary itself. The
//! app is started with `NOOKERY_UI_EXE` naming this binary and `NOOKERY_UI_STUB` naming a
//! base path; started that way, `main` acts as the UI process instead of running the tests
//! (so it has no test harness: libtest would print to stdout, which is the pipe).
//!
//! The stub, from the base path `<base>`:
//! - appends its pid to `<base>.pids`, and records what it gets in `<base>-<pid>.got`, one
//!   line each: `args …`, then `recv <json>` for each frame, and `eof` at the end;
//! - reads flags from `<base>.init`: `noread` (don't read until told), `ignore-close` (stay
//!   after `Close` and after the pipe ends), `hello <n>` (say hello with protocol `n`),
//!   `nohello` (say nothing);
//! - says hello, then follows `<base>-<pid>.cmd` as the test appends to it: `send <json>`
//!   writes a frame, `raw <text>` writes a frame whose body is `text` as it is, `read` starts
//!   reading.
//!
//! Started with `--update-fetch` (the update check), the stub appends its arguments to
//! `<base>.fetches` and answers as `<base>.fetch` says: `uptodate` (the default),
//! `ready <version>` (it first copies itself to `<dir>\pending\Nookery-Setup-<version>.exe`,
//! so that file is a stub too), `fail <code>`, or `slow` (up to date after 3 s). Started with
//! `--apply-update`, it appends its arguments to `<base>.apply` and exits.
//!
//! The app's nook windows appear on the screen briefly; every test ends the app. A release
//! build ignores the sandbox and `NOOKERY_UI_EXE`, so these tests run only in debug builds.

use std::path::PathBuf;

fn main() {
    if let Some(base) = std::env::var_os("NOOKERY_UI_STUB") {
        stub::run(PathBuf::from(base));
    }
    #[cfg(debug_assertions)]
    tests::run_all();
}

mod stub {
    use nookery_ipc::{PROTOCOL, read_frame};
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::Duration;

    static OUT: Mutex<()> = Mutex::new(());

    fn append(path: &Path, line: &str) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }

    fn with_suffix(base: &Path, suffix: &str) -> PathBuf {
        let mut s = base.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    }

    fn write_body(body: &[u8]) {
        let _held = OUT.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = io::stdout().lock();
        let _ = out.write_all(&(body.len() as u32).to_le_bytes());
        let _ = out.write_all(body);
        let _ = out.flush();
    }

    fn start_reading(got: PathBuf, ignore_close: bool) {
        std::thread::spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                match read_frame::<serde_json::Value>(&mut input) {
                    Ok(Some(v)) => {
                        append(&got, &format!("recv {v}"));
                        if v["type"] == "Close" && !ignore_close {
                            std::process::exit(0);
                        }
                    }
                    _ => {
                        append(&got, "eof");
                        if !ignore_close {
                            std::process::exit(0);
                        }
                        return;
                    }
                }
            }
        });
    }

    /// `--update-fetch --parent <pid> --dir <dir>`: answers as `<base>.fetch` says.
    fn fetch(base: &Path, args: &[String]) -> ! {
        append(&with_suffix(base, ".fetches"), &args.join(" "));
        let what = fs::read_to_string(with_suffix(base, ".fetch")).unwrap_or_default();
        let what = what.trim();
        let dir = args
            .iter()
            .position(|a| a == "--dir")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        let line = if let Some(version) = what.strip_prefix("ready ") {
            // The hash and size of the file left waiting, as a real fetch answers.
            let mut bytes = Vec::new();
            if let Some(dir) = dir {
                let pending = dir.join("pending");
                let _ = fs::create_dir_all(&pending);
                let file = pending.join(format!("Nookery-Setup-{version}.exe"));
                if !file.exists() {
                    let _ = fs::copy(std::env::current_exe().unwrap(), &file);
                }
                bytes = fs::read(&file).unwrap_or_default();
            }
            let sha = nookery_core::release::to_hex(&nookery_win::verify::sha256(&bytes));
            format!(
                r#"{{"Ready":"{version}","Notes":["Faster nooks","Fixes"],"Sha256":"{sha}","Size":{}}}"#,
                bytes.len()
            )
        } else if let Some(code) = what.strip_prefix("fail ") {
            format!(r#"{{"Failed":{code}}}"#)
        } else {
            if what == "slow" {
                std::thread::sleep(Duration::from_secs(3));
            }
            r#"{"UpToDate":true}"#.to_owned()
        };
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        std::process::exit(0);
    }

    pub fn run(base: PathBuf) -> ! {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("--update-fetch") => fetch(&base, &args),
            Some("--apply-update") => {
                append(&with_suffix(&base, ".apply"), &args.join(" "));
                std::process::exit(0);
            }
            _ => {}
        }
        let pid = std::process::id();
        let got = with_suffix(&base, &format!("-{pid}.got"));
        let cmd = with_suffix(&base, &format!("-{pid}.cmd"));
        let init = fs::read_to_string(with_suffix(&base, ".init")).unwrap_or_default();
        let flag = |name: &str| init.lines().any(|l| l.trim() == name);
        let ignore_close = flag("ignore-close");
        let hello = init
            .lines()
            .find_map(|l| l.trim().strip_prefix("hello ")?.parse::<u32>().ok())
            .unwrap_or(PROTOCOL);
        append(&got, &format!("args {}", args.join(" ")));
        append(&with_suffix(&base, ".pids"), &pid.to_string());

        if !flag("nohello") {
            write_body(format!(r#"{{"type":"Hello","Protocol":{hello}}}"#).as_bytes());
        }
        if !flag("noread") {
            start_reading(got.clone(), ignore_close);
        }
        let mut done = 0;
        loop {
            let text = fs::read_to_string(&cmd).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            for line in &lines[done.min(lines.len())..] {
                if let Some(json) = line.strip_prefix("send ") {
                    write_body(json.as_bytes());
                } else if let Some(raw) = line.strip_prefix("raw ") {
                    write_body(raw.as_bytes());
                } else if *line == "read" {
                    start_reading(got.clone(), ignore_close);
                } else if *line == "exit" {
                    // The user closed its last window.
                    std::process::exit(0);
                }
            }
            done = lines.len();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(debug_assertions)]
mod tests {
    use nookery_core::json_file;
    use nookery_core::model::{
        Gradient, IconSize, Layout, Look, Nook, NookKind, Placement, Rect, SortOrder,
    };
    use nookery_ipc::{Command, NookChange, NookColour, SettingChange, ToMain};
    use nookery_win::hider;
    use serde_json::Value;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command as Process, Stdio};
    use std::time::{Duration, Instant};
    use tempfile::TempDir;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, SendMessageW, WM_APP,
    };
    use windows_sys::core::BOOL;

    // The app's test messages (see `test_messages` in app.rs).
    const TEST_MENU: u32 = WM_APP + 20;
    const TEST_ROLL: u32 = WM_APP + 22;
    const TEST_STATE: u32 = WM_APP + 23;
    const TEST_COMMAND: u32 = WM_APP + 43;
    const TEST_TRAY_SETTINGS: u32 = WM_APP + 45;
    const TEST_NOOK_SETTINGS: u32 = WM_APP + 46;
    const TEST_UI_PID: u32 = WM_APP + 47;
    const TEST_TRAY_TIDY: u32 = WM_APP + 48;
    const TEST_STATUS: u32 = WM_APP + 44;
    const COMMAND_NEW_NOOK: usize = 0;
    const COMMAND_TIDY: usize = 3;
    const COMMAND_EXIT: usize = 7;
    const TEST_TRAY_MENU: u32 = WM_APP + 50;
    const TEST_DRAG: u32 = WM_APP + 51;
    const TEST_BALLOON_CLICK: u32 = WM_APP + 52;
    const TEST_DELETE_NOOK: u32 = WM_APP + 34;

    type Test = (&'static str, fn());

    pub fn run_all() {
        let tests: &[Test] = &[
            (
                "settings_starts_one_ui_that_gets_hello_then_a_status_and_a_second_settings_reuses_it",
                settings_starts_one_ui_that_gets_hello_then_a_status_and_a_second_settings_reuses_it,
            ),
            (
                "set_nook_transparency_saves_it_then_a_status_and_the_outcome_follow",
                set_nook_transparency_saves_it_then_a_status_and_the_outcome_follow,
            ),
            (
                "unknown_ids_empty_titles_and_big_numbers_are_refused_or_clamped",
                unknown_ids_empty_titles_and_big_numbers_are_refused_or_clamped,
            ),
            (
                "a_refused_command_still_gets_a_status_before_its_outcome",
                a_refused_command_still_gets_a_status_before_its_outcome,
            ),
            (
                "looks_are_told_at_once_and_go_in_with_the_next_change",
                looks_are_told_at_once_and_go_in_with_the_next_change,
            ),
            (
                "a_second_tidy_of_the_same_plan_does_nothing_and_keeps_undo",
                a_second_tidy_of_the_same_plan_does_nothing_and_keeps_undo,
            ),
            (
                "looks_changed_after_a_tidy_keep_its_undo",
                looks_changed_after_a_tidy_keep_its_undo,
            ),
            (
                "a_tidy_after_the_desktop_changed_is_refused_with_the_new_plan",
                a_tidy_after_the_desktop_changed_is_refused_with_the_new_plan,
            ),
            (
                "a_tidy_is_refused_unless_it_showed_the_plan_as_it_is",
                a_tidy_is_refused_unless_it_showed_the_plan_as_it_is,
            ),
            (
                "an_undo_windows_wont_allow_yet_can_be_tried_again",
                an_undo_windows_wont_allow_yet_can_be_tried_again,
            ),
            (
                "guard_mode_shows_welcome_and_touches_nothing",
                guard_mode_shows_welcome_and_touches_nothing,
            ),
            (
                "guard_mode_a_second_start_brings_welcome_forward",
                guard_mode_a_second_start_brings_welcome_forward,
            ),
            (
                "guard_mode_release_all_ends_it_at_once",
                guard_mode_release_all_ends_it_at_once,
            ),
            (
                "guard_mode_replaces_a_stuck_welcome_and_keeps_running",
                guard_mode_replaces_a_stuck_welcome_and_keeps_running,
            ),
            (
                "guard_mode_at_sign_in_exits_2_at_once",
                guard_mode_at_sign_in_exits_2_at_once,
            ),
            (
                "guard_mode_without_the_ui_exits_2",
                guard_mode_without_the_ui_exits_2,
            ),
            (
                "an_empty_clearpane_nooks_folder_starts_normally",
                an_empty_clearpane_nooks_folder_starts_normally,
            ),
            (
                "a_first_start_opens_welcome",
                a_first_start_opens_welcome,
            ),
            (
                "a_start_with_nooks_once_welcomed_starts_no_ui",
                a_start_with_nooks_once_welcomed_starts_no_ui,
            ),
            (
                "a_background_start_with_no_nooks_starts_no_ui",
                a_background_start_with_no_nooks_starts_no_ui,
            ),
            (
                "a_background_first_start_starts_no_ui",
                a_background_first_start_starts_no_ui,
            ),
            (
                "the_trays_tidy_opens_the_tidy_window_and_no_dialog",
                the_trays_tidy_opens_the_tidy_window_and_no_dialog,
            ),
            (
                "looks_set_just_before_exit_are_saved",
                looks_set_just_before_exit_are_saved,
            ),
            (
                "looks_set_just_before_tidy_survive_its_undo",
                looks_set_just_before_tidy_survive_its_undo,
            ),
            (
                "bringing_old_nooks_over_is_refused",
                bringing_old_nooks_over_is_refused,
            ),
            (
                "settings_switches_start_with_windows_on_and_off",
                settings_switches_start_with_windows_on_and_off,
            ),
            (
                "start_with_windows_switched_off_in_settings_stays_off_after_a_restart",
                start_with_windows_switched_off_in_settings_stays_off_after_a_restart,
            ),
            (
                "a_burst_of_changes_while_the_ui_reads_nothing_keeps_the_app_free_and_queues_one_status",
                a_burst_of_changes_while_the_ui_reads_nothing_keeps_the_app_free_and_queues_one_status,
            ),
            (
                "killing_the_ui_leaves_the_app_running_and_the_next_settings_starts_another",
                killing_the_ui_leaves_the_app_running_and_the_next_settings_starts_another,
            ),
            (
                "exit_sends_close_and_a_ui_that_ignores_it_is_gone_within_2_s",
                exit_sends_close_and_a_ui_that_ignores_it_is_gone_within_2_s,
            ),
            (
                "a_malformed_frame_closes_the_connection_with_one_line_and_no_body",
                a_malformed_frame_closes_the_connection_with_one_line_and_no_body,
            ),
            (
                "another_protocol_gets_hello_and_close_and_is_logged",
                another_protocol_gets_hello_and_close_and_is_logged,
            ),
            (
                "a_command_that_arrives_during_a_nook_menu_runs_after_it_closes",
                a_command_that_arrives_during_a_nook_menu_runs_after_it_closes,
            ),
            (
                "nook_settings_opens_the_nooks_own_page",
                nook_settings_opens_the_nooks_own_page,
            ),
            (
                "delete_nook_now_removes_the_nook_without_a_notice_and_shows_its_items",
                delete_nook_now_removes_the_nook_without_a_notice_and_shows_its_items,
            ),
            (
                "open_data_folder_asks_for_the_sandboxs_data_folder",
                open_data_folder_asks_for_the_sandboxs_data_folder,
            ),
            (
                "apply_look_to_all_sets_every_nook_and_the_default_that_new_nooks_take",
                apply_look_to_all_sets_every_nook_and_the_default_that_new_nooks_take,
            ),
            (
                "a_second_start_opens_settings_or_welcome_with_no_nooks",
                a_second_start_opens_settings_or_welcome_with_no_nooks,
            ),
            (
                "an_idle_connected_ui_costs_the_app_no_cpu",
                an_idle_connected_ui_costs_the_app_no_cpu,
            ),
            (
                "a_ui_that_sends_too_much_while_the_app_is_busy_is_ended_and_nothing_runs",
                a_ui_that_sends_too_much_while_the_app_is_busy_is_ended_and_nothing_runs,
            ),
            (
                "a_flood_of_log_lines_from_the_ui_writes_only_a_few",
                a_flood_of_log_lines_from_the_ui_writes_only_a_few,
            ),
            (
                "a_ui_that_never_says_hello_is_ended_and_the_next_settings_starts_another",
                a_ui_that_never_says_hello_is_ended_and_the_next_settings_starts_another,
            ),
            (
                "a_ui_that_leaves_an_open_unread_is_replaced_by_the_next_request",
                a_ui_that_leaves_an_open_unread_is_replaced_by_the_next_request,
            ),
            (
                "titles_from_the_ui_lose_control_characters_and_stop_at_256",
                titles_from_the_ui_lose_control_characters_and_stop_at_256,
            ),
            (
                "updates_are_off_without_a_feed_and_no_fetch_ever_starts",
                updates_are_off_without_a_feed_and_no_fetch_ever_starts,
            ),
            (
                "a_copy_that_isnt_installed_doesnt_check_for_updates",
                a_copy_that_isnt_installed_doesnt_check_for_updates,
            ),
            (
                "the_first_check_waits_then_ready_is_announced_once_across_restarts",
                the_first_check_waits_then_ready_is_announced_once_across_restarts,
            ),
            (
                "check_now_runs_one_fetch_at_once_and_a_failure_shows_its_code",
                check_now_runs_one_fetch_at_once_and_a_failure_shows_its_code,
            ),
            (
                "restart_to_update_waits_for_a_drag_then_starts_the_setup_and_closes",
                restart_to_update_waits_for_a_drag_then_starts_the_setup_and_closes,
            ),
            (
                "restart_to_update_waits_for_a_notice_in_a_nook",
                restart_to_update_waits_for_a_notice_in_a_nook,
            ),
            (
                "exit_with_an_update_waiting_installs_it_without_a_restart",
                exit_with_an_update_waiting_installs_it_without_a_restart,
            ),
            (
                "a_failed_install_shows_its_code_and_two_delete_the_waiting_file",
                a_failed_install_shows_its_code_and_two_delete_the_waiting_file,
            ),
            (
                "a_swapped_or_unrecorded_waiting_file_is_deleted_never_run",
                a_swapped_or_unrecorded_waiting_file_is_deleted_never_run,
            ),
            (
                "an_install_tried_at_exit_that_didnt_take_counts_as_a_failure",
                an_install_tried_at_exit_that_didnt_take_counts_as_a_failure,
            ),
            (
                "exit_mid_drag_leaves_the_update_waiting",
                exit_mid_drag_leaves_the_update_waiting,
            ),
        ];
        let filters: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .collect();
        let chosen: Vec<&Test> = tests
            .iter()
            .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f)))
            .collect();
        println!("\nrunning {} tests", chosen.len());
        let mut failed = Vec::new();
        for (name, test) in chosen {
            let began = Instant::now();
            let ok = std::panic::catch_unwind(test).is_ok();
            println!(
                "test {name} ... {} ({:.1} s)",
                if ok { "ok" } else { "FAILED" },
                began.elapsed().as_secs_f64()
            );
            if !ok {
                failed.push(*name);
            }
        }
        if failed.is_empty() {
            println!("\ntest result: ok.");
        } else {
            println!("\nfailures: {failed:?}\ntest result: FAILED.");
            std::process::exit(101);
        }
    }

    // ---- the sandbox and the app ----------------------------------------------------------

    struct Sandbox {
        dir: TempDir,
    }

    impl Sandbox {
        fn new() -> Sandbox {
            let dir = tempfile::Builder::new()
                .prefix("nookery-ui-")
                .tempdir()
                .unwrap();
            for d in ["user", "shared", "folder", "data"] {
                fs::create_dir(dir.path().join(d)).unwrap();
            }
            // Welcomed already: only the tests of Welcome's rule start without it.
            fs::write(
                dir.path().join("data").join("settings.json"),
                r#"{"QuickHide": false, "HasWelcomed": true}"#,
            )
            .unwrap();
            Sandbox { dir }
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn data(&self, name: &str) -> PathBuf {
            self.path().join("data").join(name)
        }

        fn file(&self, name: &str) -> String {
            let p = self.path().join("user").join(name);
            fs::write(&p, "x").unwrap();
            p.to_str().unwrap().to_owned()
        }

        /// A group nook `group` with `files`, and a folder view `folder`.
        fn nooks(&self, files: &[String], title: &str) {
            let r = Rect {
                x: 40.0,
                y: 40.0,
                width: 300.0,
                height: 200.0,
            };
            let nook = |id: &str, x: f64| Nook {
                id: id.to_owned(),
                title: id.to_owned(),
                kind: NookKind::Group,
                folder_path: None,
                items: Vec::new(),
                placement: Placement {
                    display_id: "TEST".to_owned(),
                    display_bounds: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 1920.0,
                        height: 1080.0,
                    },
                    rect: Rect { x, ..r },
                },
                rolled_up: false,
                tint: Default::default(),
                icon_size: Default::default(),
                sort: Default::default(),
                collects: None,
                sort_rules: Vec::new(),
                look: Default::default(),
                gradient: None,
                transparency: 0,
            };
            let group = Nook {
                items: files.to_vec(),
                title: title.to_owned(),
                ..nook("group", 40.0)
            };
            let folder = Nook {
                kind: NookKind::Folder,
                folder_path: Some(self.path().join("folder").to_str().unwrap().to_owned()),
                sort: SortOrder::Name,
                ..nook("folder", 360.0)
            };
            json_file::save(
                &self.data("layout.json"),
                &Layout {
                    nooks: vec![group, folder],
                    ..Layout::default()
                },
            )
            .unwrap();
        }

        fn layout(&self) -> Layout {
            json_file::load(&self.data("layout.json"), Layout::default, &|_| {}).unwrap()
        }

        /// The saved layout, once `ready` holds for it (saving waits 400 ms after a change).
        fn layout_when(&self, ready: impl Fn(&Layout) -> bool) -> Layout {
            let mut layout = Layout::default();
            assert!(
                eventually(Duration::from_secs(5), || {
                    layout = self.layout();
                    ready(&layout)
                }),
                "the layout was saved as expected: {:?}",
                layout.nooks.iter().map(|n| &n.id).collect::<Vec<_>>()
            );
            layout
        }

        fn log(&self) -> String {
            fs::read_to_string(self.path().join("data").join("logs").join("nookery.log"))
                .unwrap_or_default()
        }

        /// The stub's base path.
        fn stub(&self) -> PathBuf {
            self.path().join("stub")
        }

        fn init(&self, flags: &str) {
            fs::write(self.path().join("stub.init"), flags).unwrap();
        }

        fn command(&self, args: &[&str]) -> Process {
            let mut c = Process::new(env!("CARGO_BIN_EXE_nookery"));
            c.args(args)
                .env("NOOKERY_SANDBOX", self.path())
                .env("NOOKERY_UI_EXE", std::env::current_exe().unwrap())
                .env("NOOKERY_UI_STUB", self.stub())
                .env("NOOKERY_TEST_FOCUS", "lenient")
                .env("NOOKERY_TEST_NOTIFY", "record")
                .env("NOOKERY_TEST_OPEN", "record")
                .env_remove("NOOKERY_OLD_NOOKS_ROOT")
                .env_remove("NOOKERY_TOPMOST")
                .env_remove("NOOKERY_FEED_URL")
                .env_remove("NOOKERY_TEST_UPDATE_DELAY_MS")
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c
        }

        fn start(&self, extra: &[(&str, &str)]) -> App {
            self.start_with(&[], extra)
        }

        fn start_with(&self, args: &[&str], extra: &[(&str, &str)]) -> App {
            let mut c = self.command(args);
            for (k, v) in extra {
                c.env(k, v);
            }
            self.start_process(c)
        }

        /// As `start`, but the copy installed into the sandbox (`install\programs`), which
        /// is then the installed copy. Installs it first if it isn't there.
        fn start_installed(&self) -> App {
            self.start_installed_with(&[], &[])
        }

        /// As `start_installed`, with `args` and the environment `extra`.
        fn start_installed_with(&self, args: &[&str], extra: &[(&str, &str)]) -> App {
            let places = nookery_win::install::places(true, Some(self.path())).unwrap();
            let exe = places.dir().join("nookery.exe");
            if !exe.exists() {
                let bytes = fs::read(env!("CARGO_BIN_EXE_nookery")).unwrap();
                let payload = nookery_win::install::Payload {
                    nookery: &bytes,
                    nookery_ui: b"",
                    licence: "MIT",
                    notices: "",
                };
                let version = env!("CARGO_PKG_VERSION").parse().unwrap();
                nookery_win::install::install(&places, &payload, &version, &mut |_| {}).unwrap();
            }
            let base = self.command(args);
            let mut c = Process::new(exe);
            c.args(base.get_args());
            for (k, v) in base.get_envs() {
                match v {
                    Some(v) => c.env(k, v),
                    None => c.env_remove(k),
                };
            }
            for (k, v) in extra {
                c.env(k, v);
            }
            c.stdout(Stdio::null()).stderr(Stdio::null());
            self.start_process(c)
        }

        /// The sandbox's Run value, as text.
        fn run_value(&self) -> Option<String> {
            let places = nookery_win::install::places(true, Some(self.path())).unwrap();
            match places
                .registry
                .get(nookery_win::install::RUN_KEY, "Nookery")
                .unwrap()
            {
                Some(nookery_win::install::registry::Value::String(s)) => Some(s),
                None => None,
                other => panic!("{other:?}"),
            }
        }

        fn start_process(&self, mut c: Process) -> App {
            let child = c.spawn().expect("start nookery.exe");
            let pid = child.id();
            let mut app = App {
                child,
                hwnd: std::ptr::null_mut(),
            };
            assert!(
                eventually(Duration::from_secs(10), || {
                    app.hwnd = windows_of(pid, "Nookery.App")
                        .first()
                        .copied()
                        .unwrap_or(std::ptr::null_mut());
                    !app.hwnd.is_null()
                }),
                "the app's window"
            );
            app.ask(TEST_STATE, 0); // started and free
            app
        }

        /// Ends the app the way an uninstall would.
        fn release_all(&self, mut app: App) {
            let mut c = self.command(&["--release-all"]).spawn().unwrap();
            let _ = c.wait();
            assert!(app.exited_within(Duration::from_secs(10)), "the app closed");
        }
    }

    struct App {
        child: Child,
        hwnd: HWND,
    }

    impl App {
        fn pid(&self) -> u32 {
            self.child.id()
        }

        /// Sends a test message, again until the app isn't busy (it answers -1 then).
        fn ask(&self, msg: u32, wparam: usize) -> isize {
            let mut answer = -1;
            eventually(Duration::from_secs(5), || {
                answer = unsafe { SendMessageW(self.hwnd, msg, wparam, 0) };
                answer != -1
            });
            assert_ne!(answer, -1, "the app stayed busy");
            answer
        }

        fn exited_within(&mut self, wait: Duration) -> bool {
            eventually(wait, || self.child.try_wait().unwrap().is_some())
        }

        /// The tray's Settings, then the stub's pid once it has greeted and been answered.
        fn open_settings(&self, sb: &Sandbox) -> u32 {
            self.ask(TEST_TRAY_SETTINGS, 0);
            let mut pid = 0;
            assert!(
                eventually(Duration::from_secs(10), || {
                    pid = self.ask(TEST_UI_PID, 0) as u32;
                    pid != 0 && received(sb, pid).iter().any(|m| m["type"] == "Status")
                }),
                "the stub UI started and got a status"
            );
            pid
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    fn eventually(wait: Duration, mut done: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + wait;
        loop {
            if done() {
                return true;
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn windows_of(pid: u32, class: &str) -> Vec<HWND> {
        struct Search<'a> {
            pid: u32,
            class: &'a str,
            found: Vec<HWND>,
        }
        unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
            // SAFETY: `data` is the `&mut Search` below, alive for the enumeration.
            let search = unsafe { &mut *(data as *mut Search) };
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            if pid == search.pid {
                let mut buf = [0u16; 64];
                let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
                if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == search.class {
                    search.found.push(hwnd);
                }
            }
            1
        }
        let mut search = Search {
            pid,
            class,
            found: Vec::new(),
        };
        unsafe { EnumWindows(Some(each), &mut search as *mut Search as LPARAM) };
        search.found
    }

    // ---- the stub -------------------------------------------------------------------------

    fn stub_file(sb: &Sandbox, pid: u32, ext: &str) -> PathBuf {
        let mut s = sb.stub().into_os_string();
        s.push(format!("-{pid}.{ext}"));
        PathBuf::from(s)
    }

    fn stub_pids(sb: &Sandbox) -> Vec<u32> {
        let mut s = sb.stub().into_os_string();
        s.push(".pids");
        fs::read_to_string(PathBuf::from(s))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    fn got(sb: &Sandbox, pid: u32) -> String {
        fs::read_to_string(stub_file(sb, pid, "got")).unwrap_or_default()
    }

    /// The frames stub `pid` has received, in order.
    fn received(sb: &Sandbox, pid: u32) -> Vec<Value> {
        got(sb, pid)
            .lines()
            .filter_map(|l| l.strip_prefix("recv "))
            .filter_map(|j| serde_json::from_str(j).ok())
            .collect()
    }

    fn tell(sb: &Sandbox, pid: u32, line: &str) {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(stub_file(sb, pid, "cmd"))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    /// The stub sends command `command` with sequence number `seq`.
    fn send(sb: &Sandbox, pid: u32, seq: u32, command: Command) {
        let json = serde_json::to_string(&ToMain::Command { seq, command }).unwrap();
        tell(sb, pid, &format!("send {json}"));
    }

    /// The outcome stub `pid` got for `seq`, once it has.
    fn outcome(sb: &Sandbox, pid: u32, seq: u32) -> Value {
        let mut found = Value::Null;
        assert!(
            eventually(Duration::from_secs(10), || {
                found = received(sb, pid)
                    .into_iter()
                    .find(|m| m["type"] == "Outcome" && m["Seq"] == seq)
                    .map(|m| m["Outcome"].clone())
                    .unwrap_or(Value::Null);
                !found.is_null()
            }),
            "an outcome for {seq}: {}",
            got(sb, pid)
        );
        found
    }

    fn alive(pid: u32) -> bool {
        // SAFETY: plain calls; the handle is closed below.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return false;
            }
            let running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            CloseHandle(h);
            running
        }
    }

    fn kill(pid: u32) {
        // SAFETY: as above.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            assert!(!h.is_null());
            TerminateProcess(h, 9);
            CloseHandle(h);
        }
    }

    /// Process `pid`'s CPU time so far, in 100 ns units.
    fn cpu(pid: u32) -> u64 {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut a, mut b, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: as above; the out pointers are live.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            assert!(!h.is_null());
            GetProcessTimes(h, &mut a, &mut b, &mut kernel, &mut user);
            CloseHandle(h);
        }
        let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        t(kernel) + t(user)
    }

    // ---- the tests ------------------------------------------------------------------------

    fn settings_starts_one_ui_that_gets_hello_then_a_status_and_a_second_settings_reuses_it() {
        let sb = Sandbox::new();
        let files = [sb.file("a.txt"), sb.file("b.txt")];
        sb.file("loose.txt");
        sb.nooks(&files, "group");
        let app = sb.start(&[]);

        let pid = app.open_settings(&sb);

        let got = received(&sb, pid);
        assert_eq!(got[0]["type"], "Hello", "{got:?}");
        assert_eq!(got[0]["Protocol"], nookery_ipc::PROTOCOL);
        assert_eq!(got[1]["type"], "Status", "{got:?}");
        let status = &got[1];
        assert_eq!(status["Nooks"].as_array().unwrap().len(), 2);
        assert_eq!(status["Claimed"], 2);
        assert_eq!(status["Loose"], 1);
        assert_eq!(status["Tidy"]["Loose"], 1);
        assert_eq!(status["Version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(got[2]["type"], "Open");
        let args = self::got(&sb, pid);
        assert!(
            args.lines().next().unwrap().starts_with(&format!(
                "args --window settings --parent {} --sandbox",
                app.pid()
            )),
            "{args}"
        );

        app.ask(TEST_TRAY_SETTINGS, 0);

        assert!(
            eventually(Duration::from_secs(5), || received(&sb, pid)
                .iter()
                .filter(|m| m["type"] == "Open")
                .count()
                == 2),
            "a second Open to the same UI"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(stub_pids(&sb), [pid], "no second UI started");
        sb.release_all(app);
        assert!(!files.iter().any(|f| hider::is_hidden(f)));
    }

    fn set_nook_transparency_saves_it_then_a_status_and_the_outcome_follow() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        let before = received(&sb, pid).len();

        send(
            &sb,
            pid,
            41,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Transparency(50),
            },
        );

        assert_eq!(outcome(&sb, pid, 41), "Done");
        let after: Vec<Value> = received(&sb, pid).split_off(before);
        let status_at = after.iter().position(|m| m["type"] == "Status");
        let outcome_at = after.iter().position(|m| m["type"] == "Outcome");
        assert!(status_at.is_some() && status_at < outcome_at, "{after:?}");
        let status = &after[status_at.unwrap()];
        assert_eq!(status["Nooks"][0]["Transparency"], 50);
        assert!(
            eventually(Duration::from_secs(5), || fs::read_to_string(
                sb.data("layout.json")
            )
            .unwrap()
            .contains("\"Transparency\": 50")),
            "saved"
        );
        sb.release_all(app);
    }

    /// The window moves a switch before it asks: a refusal must still bring a `Status`, so
    /// the switch goes back.
    fn a_refused_command_still_gets_a_status_before_its_outcome() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        let before = received(&sb, pid).len();

        send(
            &sb,
            pid,
            7,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Title("   ".into()),
            },
        );

        assert!(outcome(&sb, pid, 7)["Refused"].is_string());
        let after: Vec<Value> = received(&sb, pid).split_off(before);
        let status_at = after.iter().position(|m| m["type"] == "Status");
        let outcome_at = after.iter().position(|m| m["type"] == "Outcome");
        assert!(status_at.is_some() && status_at < outcome_at, "{after:?}");
        assert_eq!(after[status_at.unwrap()]["Nooks"][0]["Title"], "group");
        sb.release_all(app);
    }

    /// Looks take the fast path (told from the last status, saved later), and a change
    /// that follows keeps them.
    fn looks_are_told_at_once_and_go_in_with_the_next_change() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        let changes = [
            NookChange::Colour(NookColour::Gradient(Gradient::Aurora)),
            NookChange::Look(Look::Neon),
            NookChange::Transparency(40),
            NookChange::IconSize(IconSize::Large),
        ];
        for (seq, change) in (1..).zip(changes) {
            send(
                &sb,
                pid,
                seq,
                Command::SetNook {
                    id: "group".into(),
                    change,
                },
            );
            assert_eq!(outcome(&sb, pid, seq), "Done", "{seq}");
            let status = received(&sb, pid)
                .into_iter()
                .rfind(|m| m["type"] == "Status")
                .unwrap();
            let nook = &status["Nooks"][0];
            assert_eq!(nook["Colour"]["Gradient"], "Aurora", "{seq}");
            if seq >= 2 {
                assert_eq!(nook["Look"], "Neon", "{seq}");
            }
            if seq >= 3 {
                assert_eq!(nook["Transparency"], 40, "{seq}");
            }
        }

        let layout = sb.layout_when(|l| l.nooks[0].icon_size == IconSize::Large);
        let n = &layout.nooks[0];
        assert_eq!(
            (n.gradient, n.look, n.transparency),
            (Some(Gradient::Aurora), Look::Neon, 40)
        );
        sb.release_all(app);
    }

    // ---- guard mode: Nooks 0.1.4 is installed ------------------------------------------------

    const TEST_WHAT_RUNS: u32 = WM_APP + 49;

    /// A fake 0.1.4 install inside the sandbox (never the real `%LOCALAPPDATA%`): its exe,
    /// `Clearpane.Nooks\current\Nooks.exe`, as an empty file.
    fn old_root(sb: &Sandbox) -> PathBuf {
        let root = sb.path().join("old");
        let current = root.join("Clearpane.Nooks").join("current");
        fs::create_dir_all(&current).unwrap();
        fs::write(current.join("Nooks.exe"), b"").unwrap();
        root
    }

    /// A `Clearpane.Nooks` folder without 0.1.4's exe (logs, or a half-finished uninstall)
    /// isn't 0.1.4: the app starts as usual.
    fn an_empty_clearpane_nooks_folder_starts_normally() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let root = sb.path().join("old");
        fs::create_dir_all(root.join("Clearpane.Nooks")).unwrap();
        let root = root.to_str().unwrap().to_owned();

        let app = sb.start(&[("NOOKERY_OLD_NOOKS_ROOT", &root)]);

        // Not guard mode (bit 0); a tray icon (bit 1) and an engine (bit 2).
        let mut runs = 0;
        assert!(
            eventually(Duration::from_secs(10), || {
                runs = app.ask(TEST_WHAT_RUNS, 0);
                runs & 0b111 == 0b110
            }),
            "what runs: {runs:#b}"
        );
        assert!(windows_of(app.pid(), "Nookery.Guard").is_empty());
        sb.release_all(app);
    }

    fn guard_command(sb: &Sandbox, args: &[&str]) -> Process {
        let mut c = sb.command(args);
        c.env("NOOKERY_OLD_NOOKS_ROOT", old_root(sb));
        c
    }

    /// Guard mode, once its window is up.
    fn start_guard(sb: &Sandbox, extra: &[(&str, &str)]) -> App {
        let mut c = guard_command(sb, &[]);
        for (k, v) in extra {
            c.env(k, v);
        }
        let child = c.spawn().expect("start nookery.exe");
        let pid = child.id();
        let mut app = App {
            child,
            hwnd: std::ptr::null_mut(),
        };
        assert!(
            eventually(Duration::from_secs(10), || {
                app.hwnd = windows_of(pid, "Nookery.Guard")
                    .first()
                    .copied()
                    .unwrap_or(std::ptr::null_mut());
                !app.hwnd.is_null()
            }),
            "guard mode's window"
        );
        app
    }

    fn exit_code_within(app: &mut App, wait: Duration) -> Option<i32> {
        let until = Instant::now() + wait;
        loop {
            if let Some(status) = app.child.try_wait().unwrap() {
                return status.code();
            }
            if Instant::now() > until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The data folder's files (logs apart), with their sizes and times.
    fn data_files(sb: &Sandbox) -> Vec<(String, u64, std::time::SystemTime)> {
        let mut files: Vec<_> = fs::read_dir(sb.path().join("data"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name() != "logs")
            .map(|e| {
                let meta = e.metadata().unwrap();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    meta.modified().unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn guard_mode_shows_welcome_and_touches_nothing() {
        let sb = Sandbox::new();
        let files = [sb.file("a.txt"), sb.file("b.txt")];
        sb.nooks(&files[..1], "group");
        let before = data_files(&sb);
        assert!(before.iter().any(|f| f.0 == "layout.json"));

        let mut app = start_guard(&sb, &[]);

        assert!(
            eventually(Duration::from_secs(10), || started_with(&sb, "welcome")
                == 1),
            "Welcome"
        );
        let pid = stub_pids(&sb)[0];
        let mut status = Value::Null;
        assert!(eventually(Duration::from_secs(5), || {
            status = received(&sb, pid)
                .into_iter()
                .find(|m| m["type"] == "Status")
                .unwrap_or(Value::Null);
            !status.is_null()
        }));
        assert_eq!(
            status["OldNooks"],
            serde_json::json!({"ImportAvailable": false, "CopyTaken": false, "Leftovers": 0})
        );
        assert_eq!(status["Nooks"], serde_json::json!([]));
        assert!(status["StartWithWindows"].is_null(), "the switch is hidden");
        // No engine, no tray icon, no nooks.
        assert_eq!(app.ask(TEST_WHAT_RUNS, 0), 1);
        assert!(windows_of(app.pid(), "Nookery.Nook").is_empty());
        assert!(windows_of(app.pid(), "Nookery.App").is_empty());
        std::thread::sleep(Duration::from_millis(500));
        assert!(files.iter().all(|f| !hider::is_hidden(f)), "nothing hidden");

        // Everything but Welcomed is refused.
        send(
            &sb,
            pid,
            1,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        assert_eq!(
            outcome(&sb, pid, 1)["Refused"],
            "Nooks 0.1.4 is still installed"
        );
        send(&sb, pid, 2, Command::ReleaseEverything);
        assert_eq!(
            outcome(&sb, pid, 2)["Refused"],
            "Nooks 0.1.4 is still installed"
        );
        send(&sb, pid, 3, Command::BringNooksOver);
        assert_eq!(
            outcome(&sb, pid, 3)["Refused"],
            "Nooks 0.1.4 is still installed"
        );
        send(&sb, pid, 4, Command::Welcomed);
        assert_eq!(outcome(&sb, pid, 4), "Done");

        // Welcome closes: the UI exits, and so does guard mode, with 2.
        tell(&sb, pid, "exit");
        assert_eq!(exit_code_within(&mut app, Duration::from_secs(5)), Some(2));
        assert_eq!(data_files(&sb), before, "no data file created or touched");
        assert!(files.iter().all(|f| !hider::is_hidden(f)));
    }

    fn guard_mode_a_second_start_brings_welcome_forward() {
        let sb = Sandbox::new();
        let mut app = start_guard(&sb, &[]);
        assert!(eventually(Duration::from_secs(10), || started_with(
            &sb, "welcome"
        ) == 1));
        let pid = stub_pids(&sb)[0];
        assert!(eventually(Duration::from_secs(5), || received(&sb, pid)
            .iter()
            .any(|m| m["type"] == "Hello")));

        let second = guard_command(&sb, &[]).status().unwrap();

        assert_eq!(second.code(), Some(0));
        assert!(
            eventually(Duration::from_secs(5), || received(&sb, pid)
                .iter()
                .any(|m| m["type"] == "Open" && m["Window"] == "Welcome")),
            "{}",
            got(&sb, pid)
        );
        assert_eq!(stub_pids(&sb).len(), 1, "the same UI");
        tell(&sb, pid, "exit");
        assert_eq!(exit_code_within(&mut app, Duration::from_secs(5)), Some(2));
    }

    fn guard_mode_release_all_ends_it_at_once() {
        let sb = Sandbox::new();
        let mut app = start_guard(&sb, &[]);
        assert!(eventually(Duration::from_secs(10), || started_with(
            &sb, "welcome"
        ) == 1));

        let began = Instant::now();
        let mut release = guard_command(&sb, &["--release-all"]).spawn().unwrap();

        assert_eq!(exit_code_within(&mut app, Duration::from_secs(2)), Some(2));
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(release.wait().unwrap().code(), Some(0));
    }

    /// Asks the running copy to show itself, as a second start does (the lock's event).
    fn signal_show(sb: &Sandbox) {
        use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
        let name = format!(
            r"Local\{}.Show",
            nookery_win::instance::sandbox_name(sb.path())
        );
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let event = CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr());
            assert!(!event.is_null());
            SetEvent(event);
            CloseHandle(event);
        }
    }

    fn guard_mode_replaces_a_stuck_welcome_and_keeps_running() {
        let sb = Sandbox::new();
        // The first UI reads nothing: once the pipe is full, an Open stays unread.
        sb.init("noread");
        let mut app = start_guard(&sb, &[("NOOKERY_TEST_UI_OPEN_MS", "300")]);
        let mut first = 0;
        assert!(eventually(Duration::from_secs(10), || {
            first = app.ask(TEST_UI_PID, 0) as u32;
            first != 0
        }));
        // It has read its flags (it writes its arguments after).
        assert!(eventually(Duration::from_secs(5), || got(&sb, first)
            .starts_with("args ")));
        sb.init("");

        // Welcome asked for again and again, as second starts would.
        let mut second = 0;
        let replaced = eventually(Duration::from_secs(20), || {
            signal_show(&sb);
            std::thread::sleep(Duration::from_millis(10));
            second = app.ask(TEST_UI_PID, 0) as u32;
            second != 0 && second != first
        });

        assert!(replaced, "a fresh UI replaced the stuck one");
        assert_eq!(app.child.try_wait().unwrap(), None, "guard mode still runs");
        assert!(eventually(Duration::from_secs(5), || !alive(first)));
        assert!(eventually(Duration::from_secs(5), || received(&sb, second)
            .iter()
            .any(|m| m["type"] == "Open" && m["Window"] == "Welcome")
            || got(&sb, second).starts_with("args --window welcome ")));
        let pid = second;
        tell(&sb, pid, "exit");
        assert_eq!(exit_code_within(&mut app, Duration::from_secs(5)), Some(2));
    }

    fn guard_mode_at_sign_in_exits_2_at_once() {
        let sb = Sandbox::new();
        let before = data_files(&sb);
        let began = Instant::now();

        let status = guard_command(&sb, &["--background"]).status().unwrap();

        assert_eq!(status.code(), Some(2));
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(stub_pids(&sb).is_empty(), "no Welcome at sign-in");
        assert_eq!(data_files(&sb), before);
        assert!(
            !sb.path().join("data").join("logs").exists(),
            "not even a log line"
        );
    }

    fn guard_mode_without_the_ui_exits_2() {
        let sb = Sandbox::new();
        let before = data_files(&sb);
        let missing = sb.path().join("no-ui.exe");
        let mut c = guard_command(&sb, &[]);
        c.env("NOOKERY_UI_EXE", &missing);
        let mut app = App {
            child: c.spawn().unwrap(),
            hwnd: std::ptr::null_mut(),
        };

        assert_eq!(exit_code_within(&mut app, Duration::from_secs(10)), Some(2));
        assert!(
            sb.log().contains("Couldn't start the UI process."),
            "{}",
            sb.log()
        );
        assert_eq!(data_files(&sb), before);
    }

    /// The id of the last plan stub `pid` was told (waiting for a first `Status`), as a
    /// Tidy window echoes it.
    fn told_plan(sb: &Sandbox, pid: u32) -> u64 {
        let mut id = None;
        assert!(eventually(Duration::from_secs(5), || {
            id = received(sb, pid)
                .iter()
                .rev()
                .find(|m| m["type"] == "Status")
                .and_then(|m| m["Tidy"]["Id"].as_u64());
            id.is_some()
        }));
        id.unwrap()
    }

    /// The last `Status` stub `pid` got before its outcome for `seq`.
    fn status_before(sb: &Sandbox, pid: u32, seq: u32) -> Value {
        outcome(sb, pid, seq);
        let got = received(sb, pid);
        let at = got
            .iter()
            .position(|m| m["type"] == "Outcome" && m["Seq"] == seq)
            .unwrap();
        got[..at]
            .iter()
            .rev()
            .find(|m| m["type"] == "Status")
            .cloned()
            .expect("a status before the outcome")
    }

    fn a_second_tidy_of_the_same_plan_does_nothing_and_keeps_undo() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        sb.file("loose.txt");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(
            &sb,
            pid,
            1,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        send(
            &sb,
            pid,
            2,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );

        assert_eq!(outcome(&sb, pid, 1), "Done");
        // The second still echoes the plan the first tidied: it changes nothing.
        assert_eq!(outcome(&sb, pid, 2)["Refused"], "the desktop changed");
        assert_eq!(status_before(&sb, pid, 2)["CanUndo"], true);
        send(&sb, pid, 3, Command::UndoTidy);
        assert_eq!(outcome(&sb, pid, 3), "Done");
        sb.layout_when(|l| l.nooks.len() == 2);
        sb.release_all(app);
    }

    fn looks_changed_after_a_tidy_keep_its_undo() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        sb.file("loose.txt");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        send(
            &sb,
            pid,
            1,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        assert_eq!(outcome(&sb, pid, 1), "Done");

        send(
            &sb,
            pid,
            2,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Transparency(70),
            },
        );
        assert_eq!(outcome(&sb, pid, 2), "Done");
        assert_eq!(status_before(&sb, pid, 2)["CanUndo"], true);
        send(&sb, pid, 3, Command::UndoTidy);

        assert_eq!(outcome(&sb, pid, 3), "Done");
        // Back to the group and the folder view, and the group keeps its new looks.
        let layout = sb.layout_when(|l| l.nooks.len() == 2 && l.nooks[0].transparency == 70);
        assert!(
            layout.nooks[0]
                .items
                .iter()
                .all(|p| !p.ends_with("loose.txt"))
        );
        sb.release_all(app);
    }

    fn a_tidy_after_the_desktop_changed_is_refused_with_the_new_plan() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        sb.file("loose.txt");
        // Statuses wait long enough for the test to act before the change is told.
        let app = sb.start(&[("NOOKERY_TEST_STATUS_MS", "4000")]);
        let pid = app.open_settings(&sb);
        assert!(eventually(Duration::from_secs(5), || received(&sb, pid)
            .iter()
            .any(|m| m["type"] == "Status" && m["Tidy"]["Loose"] == 1)));

        sb.file("arrived.txt");
        assert!(
            eventually(Duration::from_secs(3), || {
                app.ask(TEST_STATUS, 0);
                fs::read_to_string(sb.data("test-status.txt"))
                    .unwrap_or_default()
                    .contains(" loose=2 ")
            }),
            "the app saw it"
        );
        assert!(
            !received(&sb, pid)
                .iter()
                .any(|m| m["type"] == "Status" && m["Tidy"]["Loose"] == 2),
            "not yet told"
        );
        send(
            &sb,
            pid,
            1,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );

        assert_eq!(outcome(&sb, pid, 1)["Refused"], "the desktop changed");
        assert_eq!(status_before(&sb, pid, 1)["Tidy"]["Loose"], 2);
        assert_eq!(sb.layout_when(|_| true).nooks.len(), 2, "nothing tidied");
        // The window shows the new plan: Tidy goes ahead.
        send(
            &sb,
            pid,
            2,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        assert_eq!(outcome(&sb, pid, 2), "Done");
        sb.release_all(app);
    }

    fn a_tidy_is_refused_unless_it_showed_the_plan_as_it_is() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        sb.file("loose.txt");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        let told = told_plan(&sb, pid);

        // An id the main process didn't tell for the plan as it is (an older plan's, say).
        send(&sb, pid, 1, Command::Tidy { plan: told ^ 1 });
        assert_eq!(outcome(&sb, pid, 1)["Refused"], "the desktop changed");
        assert_eq!(sb.layout_when(|_| true).nooks.len(), 2, "nothing tidied");
        assert_eq!(
            status_before(&sb, pid, 1)["Tidy"]["Id"],
            told,
            "the same plan, told again"
        );

        // The id as it was told: tidied.
        send(&sb, pid, 2, Command::Tidy { plan: told });
        assert_eq!(outcome(&sb, pid, 2), "Done");
        sb.release_all(app);
    }

    fn an_undo_windows_wont_allow_yet_can_be_tried_again() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let shared = sb.path().join("shared").join("shared.txt");
        fs::write(&shared, "x").unwrap();
        let app = sb.start(&[("NOOKERY_TEST_ADMIN", "decline")]);
        let pid = app.open_settings(&sb);
        send(
            &sb,
            pid,
            1,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        assert_eq!(outcome(&sb, pid, 1), "Done");
        assert!(eventually(Duration::from_secs(5), || hider::is_hidden(
            shared.to_str().unwrap()
        )));

        // Windows won't let it show again without admin rights, and the prompt is declined.
        let deny = |on: bool| {
            let file = shared.to_str().unwrap();
            let args: &[&str] = if on {
                &[file, "/deny", "*S-1-1-0:(WA)"]
            } else {
                &[file, "/remove:d", "*S-1-1-0"]
            };
            assert!(
                Process::new("icacls")
                    .args(args)
                    .stdout(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        };
        deny(true);
        send(&sb, pid, 2, Command::UndoTidy);
        let refused = outcome(&sb, pid, 2);
        deny(false);
        assert_eq!(refused, "SharedStayPut");
        assert_eq!(status_before(&sb, pid, 2)["CanUndo"], true);

        send(&sb, pid, 3, Command::UndoTidy);
        assert_eq!(outcome(&sb, pid, 3), "Done");
        assert!(eventually(Duration::from_secs(5), || !hider::is_hidden(
            shared.to_str().unwrap()
        )));
        sb.release_all(app);
    }

    /// The stub UIs started with `--window {window}`.
    fn started_with(sb: &Sandbox, window: &str) -> usize {
        stub_pids(sb)
            .iter()
            .filter(|&&pid| got(sb, pid).starts_with(&format!("args --window {window} ")))
            .count()
    }

    fn a_first_start_opens_welcome() {
        let sb = Sandbox::new();
        fs::write(sb.data("settings.json"), r#"{"QuickHide": false}"#).unwrap();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        assert!(
            eventually(Duration::from_secs(10), || started_with(&sb, "welcome")
                == 1),
            "Welcome"
        );
        sb.release_all(app);
    }

    fn a_start_with_nooks_once_welcomed_starts_no_ui() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(stub_pids(&sb), [0u32; 0]);
        sb.release_all(app);
    }

    fn a_background_start_with_no_nooks_starts_no_ui() {
        let sb = Sandbox::new();
        json_file::save(&sb.data("layout.json"), &Layout::default()).unwrap();
        let app = sb.start_with(&["--background"], &[]);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(stub_pids(&sb), [0u32; 0]);
        // Without it, an empty layout asks for Welcome.
        sb.release_all(app);
        let app = sb.start(&[]);
        assert!(
            eventually(Duration::from_secs(10), || started_with(&sb, "welcome")
                == 1),
            "Welcome"
        );
        sb.release_all(app);
    }

    /// Sign-in before anyone was welcomed (setup's Open Nookery not used): still silent, and
    /// Welcome comes at the next start someone asks for.
    fn a_background_first_start_starts_no_ui() {
        let sb = Sandbox::new();
        fs::write(sb.data("settings.json"), r#"{"QuickHide": false}"#).unwrap();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start_with(&["--background"], &[]);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(stub_pids(&sb), [0u32; 0]);
        sb.release_all(app);
        let app = sb.start(&[]);
        assert!(
            eventually(Duration::from_secs(10), || started_with(&sb, "welcome")
                == 1),
            "Welcome"
        );
        sb.release_all(app);
    }

    fn the_trays_tidy_opens_the_tidy_window_and_no_dialog() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);

        app.ask(TEST_TRAY_TIDY, 0);
        assert!(
            eventually(Duration::from_secs(10), || started_with(&sb, "tidy") == 1),
            "the UI started with Tidy"
        );
        // A UI that runs is sent `Open(Tidy)`.
        let pid = stub_pids(&sb)[0];
        assert!(eventually(Duration::from_secs(5), || received(&sb, pid)
            .iter()
            .any(|m| m["type"] == "Hello")));
        app.ask(TEST_TRAY_TIDY, 0);
        assert!(
            eventually(Duration::from_secs(5), || received(&sb, pid)
                .iter()
                .any(|m| m["type"] == "Open" && m["Window"] == "Tidy")),
            "{}",
            got(&sb, pid)
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(windows_of(app.pid(), "#32770").is_empty(), "no dialog");
        sb.release_all(app);
    }

    /// Exit comes well inside the save's wait: the looks waiting in the app are saved.
    fn looks_set_just_before_exit_are_saved() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let mut app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        send(
            &sb,
            pid,
            1,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Transparency(70),
            },
        );
        assert_eq!(outcome(&sb, pid, 1), "Done");

        unsafe { PostMessageW(app.hwnd, TEST_COMMAND, COMMAND_EXIT, 0) };

        assert!(app.exited_within(Duration::from_secs(5)), "the app exited");
        let n = &sb.layout().nooks[0];
        assert_eq!((n.transparency, n.items.len()), (70, 1));
        let _ = sb.command(&["--release-all"]).spawn().unwrap().wait();
    }

    /// Tidy's Undo puts back the layout as it stood, looks set just before included.
    fn looks_set_just_before_tidy_survive_its_undo() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        sb.file("loose.txt");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        send(
            &sb,
            pid,
            1,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Transparency(70),
            },
        );
        send(
            &sb,
            pid,
            2,
            Command::Tidy {
                plan: told_plan(&sb, pid),
            },
        );
        assert_eq!(outcome(&sb, pid, 2), "Done");
        send(&sb, pid, 3, Command::UndoTidy);
        assert_eq!(outcome(&sb, pid, 3), "Done");

        // Back to the group and the folder view, the group still at 70.
        let layout = sb.layout_when(|l| l.nooks.len() == 2 && l.nooks[0].transparency == 70);
        assert!(
            layout.nooks[0]
                .items
                .iter()
                .all(|p| !p.ends_with("loose.txt"))
        );
        sb.release_all(app);
    }

    fn unknown_ids_empty_titles_and_big_numbers_are_refused_or_clamped() {
        let sb = Sandbox::new();
        sb.nooks(&[sb.file("a.txt")], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(
            &sb,
            pid,
            1,
            Command::RenameNook {
                id: "nope".into(),
                title: "x".into(),
            },
        );
        send(
            &sb,
            pid,
            2,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Title("   ".into()),
            },
        );
        send(
            &sb,
            pid,
            3,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Transparency(200),
            },
        );
        send(&sb, pid, 4, Command::DeleteNookNow { id: "nope".into() });
        send(
            &sb,
            pid,
            5,
            Command::SetNook {
                id: "folder".into(),
                change: NookChange::Collects(Some(nookery_core::model::Category::Pictures)),
            },
        );
        tell(
            &sb,
            pid,
            r#"send {"type":"Command","Seq":6,"Command":"MakeCoffee"}"#,
        );
        send(
            &sb,
            pid,
            7,
            Command::SetNook {
                id: "folder".into(),
                change: NookChange::Sort(SortOrder::Manual),
            },
        );

        assert!(outcome(&sb, pid, 1)["Refused"].is_string());
        assert!(outcome(&sb, pid, 2)["Refused"].is_string());
        assert_eq!(outcome(&sb, pid, 3), "Done");
        assert!(outcome(&sb, pid, 4)["Refused"].is_string());
        assert!(outcome(&sb, pid, 5)["Refused"].is_string());
        assert!(outcome(&sb, pid, 6)["Refused"].is_string());
        assert!(
            outcome(&sb, pid, 7)["Refused"].is_string(),
            "a folder view is sorted"
        );
        let layout = sb.layout_when(|l| l.nooks[0].transparency != 0);
        assert_eq!(layout.nooks[0].transparency, 90);
        assert_eq!(layout.nooks[0].title, "group");
        assert_eq!(layout.nooks[1].collects, None);
        assert_eq!(stub_pids(&sb), [pid], "the UI is still connected");
        sb.release_all(app);
    }

    fn bringing_old_nooks_over_is_refused() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(&sb, pid, 1, Command::BringNooksOver);
        send(&sb, pid, 2, Command::ShowLeftovers);

        for seq in 1..=2 {
            assert_eq!(
                outcome(&sb, pid, seq)["Refused"],
                "not in this build yet",
                "{seq}"
            );
        }
        let status = received(&sb, pid)
            .into_iter()
            .find(|m| m["type"] == "Status")
            .unwrap();
        assert!(status["OldNooks"].is_null());
        sb.release_all(app);
    }

    /// A development copy here: it doesn't turn it on by itself, but the switch works.
    fn settings_switches_start_with_windows_on_and_off() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);
        let first = received(&sb, pid)
            .into_iter()
            .find(|m| m["type"] == "Status")
            .unwrap();
        assert_eq!(first["StartWithWindows"], false);

        send(&sb, pid, 1, Command::SetStartWithWindows(true));
        assert_eq!(outcome(&sb, pid, 1), "Done");
        assert_eq!(status_before(&sb, pid, 1)["StartWithWindows"], true);
        let exe = std::path::absolute(env!("CARGO_BIN_EXE_nookery")).unwrap();
        assert_eq!(
            sb.run_value(),
            Some(format!(r#""{}" --background"#, exe.display()))
        );
        assert!(
            sb.log().contains("Start with Windows switched on."),
            "{}",
            sb.log()
        );

        send(&sb, pid, 2, Command::SetStartWithWindows(false));
        assert_eq!(outcome(&sb, pid, 2), "Done");
        assert_eq!(status_before(&sb, pid, 2)["StartWithWindows"], false);
        assert_eq!(sb.run_value(), None);
        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sb.data("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["AutoStartDecided"], true);
        sb.release_all(app);
        assert_eq!(nookery_win::install::registry::real_opens(), 0);
    }

    fn start_with_windows_switched_off_in_settings_stays_off_after_a_restart() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start_installed();
        // The first nook turned it on.
        assert!(
            eventually(Duration::from_secs(5), || sb.run_value().is_some()),
            "on with the first nook"
        );
        let pid = app.open_settings(&sb);
        send(&sb, pid, 1, Command::SetStartWithWindows(false));
        assert_eq!(outcome(&sb, pid, 1), "Done");
        assert_eq!(sb.run_value(), None);
        // Ended without a release (which would switch it off anyway).
        drop(app);

        let app = sb.start_installed();
        let pid = app.open_settings(&sb);
        let status = received(&sb, pid)
            .into_iter()
            .find(|m| m["type"] == "Status")
            .unwrap();
        assert_eq!(status["StartWithWindows"], false);
        assert_eq!(sb.run_value(), None);
        sb.release_all(app);
    }

    fn a_burst_of_changes_while_the_ui_reads_nothing_keeps_the_app_free_and_queues_one_status() {
        let sb = Sandbox::new();
        // Long titles make each status big, so the pipe holds only a few.
        sb.nooks(&[], &"t".repeat(1500));
        sb.init("noread");
        let app = sb.start(&[]);
        app.ask(TEST_TRAY_SETTINGS, 0);
        let mut pid = 0;
        assert!(eventually(Duration::from_secs(10), || {
            pid = app.ask(TEST_UI_PID, 0) as u32;
            pid != 0 && sb.log().contains("Started the UI process.")
        }));
        std::thread::sleep(Duration::from_millis(500)); // its hello is answered

        for _ in 0..11 {
            let began = Instant::now();
            app.ask(TEST_ROLL, 0);
            assert!(
                began.elapsed() < Duration::from_secs(1),
                "the app stays free"
            );
        }
        tell(&sb, pid, "read");

        assert!(
            eventually(Duration::from_secs(10), || {
                let statuses: Vec<Value> = received(&sb, pid)
                    .into_iter()
                    .filter(|m| m["type"] == "Status")
                    .collect();
                // Eleven rolls: rolled up at the end.
                statuses
                    .last()
                    .is_some_and(|s| s["Nooks"][0]["RolledUp"] == true)
            }),
            "the newest status arrives"
        );
        std::thread::sleep(Duration::from_millis(1000));
        let statuses = received(&sb, pid)
            .into_iter()
            .filter(|m| m["type"] == "Status")
            .count();
        // The first, what the pipe held (two of ~3 KB in its 4 KB), the one being written
        // and at most one queued: never one per change.
        assert!(statuses <= 6, "{statuses} statuses for 10 changes");
        sb.release_all(app);
    }

    fn killing_the_ui_leaves_the_app_running_and_the_next_settings_starts_another() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let mut app = sb.start(&[]);
        let first = app.open_settings(&sb);

        kill(first);

        assert!(
            eventually(Duration::from_secs(5), || app.ask(TEST_UI_PID, 0) == 0),
            "the app saw the UI go"
        );
        assert!(!app.exited_within(Duration::from_millis(200)));
        let second = app.open_settings(&sb);
        assert_ne!(first, second);
        assert_eq!(stub_pids(&sb), [first, second]);
        sb.release_all(app);
    }

    fn exit_sends_close_and_a_ui_that_ignores_it_is_gone_within_2_s() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        sb.init("ignore-close");
        let mut app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        unsafe { PostMessageW(app.hwnd, TEST_COMMAND, COMMAND_EXIT, 0) };

        assert!(app.exited_within(Duration::from_secs(5)), "the app exited");
        let exited = Instant::now();
        assert!(
            received(&sb, pid).iter().any(|m| m["type"] == "Close"),
            "{}",
            got(&sb, pid)
        );
        assert!(
            eventually(Duration::from_secs(2), || !alive(pid)),
            "the stub is gone"
        );
        assert!(exited.elapsed() <= Duration::from_secs(2));
    }

    fn a_malformed_frame_closes_the_connection_with_one_line_and_no_body() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        tell(
            &sb,
            pid,
            r#"raw {"type":"Command","Seq":1,"Command":{"Secret title"#,
        );

        assert!(
            eventually(Duration::from_secs(5), || !alive(pid)),
            "the stub was let go"
        );
        assert_eq!(app.ask(TEST_UI_PID, 0), 0);
        let log = sb.log();
        assert_eq!(
            log.matches("The UI process sent something unreadable.")
                .count(),
            1,
            "{log}"
        );
        assert!(!log.contains("Secret"), "{log}");
        sb.release_all(app);
    }

    fn another_protocol_gets_hello_and_close_and_is_logged() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        sb.init("hello 999");
        let app = sb.start(&[]);
        app.ask(TEST_TRAY_SETTINGS, 0);
        let mut pid = 0;
        assert!(eventually(Duration::from_secs(10), || {
            pid = stub_pids(&sb).first().copied().unwrap_or(0);
            pid != 0 && received(&sb, pid).iter().any(|m| m["type"] == "Close")
        }));

        let got = received(&sb, pid);
        let kinds: Vec<&Value> = got.iter().map(|m| &m["type"]).collect();
        assert_eq!(kinds, ["Hello", "Close"]);
        assert!(sb.log().contains("The UI process is from another version."));
        assert!(
            eventually(Duration::from_secs(5), || !alive(pid)),
            "the stub went"
        );
        sb.release_all(app);
    }

    fn a_command_that_arrives_during_a_nook_menu_runs_after_it_closes() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[("NOOKERY_TEST_MENU_CLOSE_MS", "1500")]);
        let pid = app.open_settings(&sb);

        unsafe { PostMessageW(app.hwnd, TEST_MENU, 0, 0) };
        assert!(
            eventually(Duration::from_secs(5), || unsafe {
                SendMessageW(app.hwnd, TEST_STATE, 0, 0)
            } == -1),
            "the menu opened"
        );
        send(
            &sb,
            pid,
            7,
            Command::SetNook {
                id: "group".into(),
                change: NookChange::Look(Look::Neon),
            },
        );
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            unsafe { SendMessageW(app.hwnd, TEST_STATE, 0, 0) },
            -1,
            "the menu is still open"
        );
        assert!(
            !received(&sb, pid).iter().any(|m| m["type"] == "Outcome"),
            "nothing ran yet"
        );

        assert_eq!(outcome(&sb, pid, 7), "Done");
        sb.layout_when(|l| l.nooks[0].look == Look::Neon);
        sb.release_all(app);
    }

    fn nook_settings_opens_the_nooks_own_page() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        app.ask(TEST_NOOK_SETTINGS, 0);

        assert!(
            eventually(Duration::from_secs(5), || received(&sb, pid).iter().any(
                |m| m["type"] == "Open" && m["Window"]["Settings"]["Nook"] == "group"
            )),
            "{}",
            got(&sb, pid)
        );
        sb.release_all(app);
    }

    fn delete_nook_now_removes_the_nook_without_a_notice_and_shows_its_items() {
        let sb = Sandbox::new();
        let files = [sb.file("a.txt"), sb.file("b.txt")];
        sb.nooks(&files, "group");
        let app = sb.start(&[]);
        assert!(eventually(Duration::from_secs(5), || files
            .iter()
            .all(|f| hider::is_hidden(f))));
        let pid = app.open_settings(&sb);

        send(&sb, pid, 3, Command::DeleteNookNow { id: "group".into() });

        assert_eq!(outcome(&sb, pid, 3), "Done");
        assert_eq!(app.ask(TEST_STATE, 0) & 8, 0, "no notice");
        let layout = sb.layout_when(|l| l.nooks.len() == 1);
        assert_eq!(layout.nooks[0].id, "folder");
        assert!(
            eventually(Duration::from_secs(5), || files
                .iter()
                .all(|f| !hider::is_hidden(f))),
            "its items show again"
        );
        sb.release_all(app);
    }

    fn open_data_folder_asks_for_the_sandboxs_data_folder() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(&sb, pid, 1, Command::OpenDataFolder);
        assert_eq!(outcome(&sb, pid, 1), "Started");
        assert_eq!(
            fs::read_to_string(sb.data("test-opens.txt")).unwrap(),
            sb.path().join("data").to_str().unwrap()
        );
        send(&sb, pid, 2, Command::OpenLogFolder);
        assert_eq!(outcome(&sb, pid, 2), "Started");
        assert_eq!(
            fs::read_to_string(sb.data("test-opens.txt")).unwrap(),
            sb.path().join("data").join("logs").to_str().unwrap()
        );
        sb.release_all(app);
    }

    fn apply_look_to_all_sets_every_nook_and_the_default_that_new_nooks_take() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let loose = sb.file("loose.txt");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(&sb, pid, 1, Command::ApplyLookToAll(Look::Glass));
        assert_eq!(outcome(&sb, pid, 1), "Done");
        sb.layout_when(|l| l.nooks.iter().all(|n| n.look == Look::Glass));
        assert!(
            fs::read_to_string(sb.data("settings.json"))
                .unwrap()
                .contains("\"DefaultLook\": \"Glass\"")
        );

        send(
            &sb,
            pid,
            2,
            Command::SetSetting(SettingChange::DefaultLook(Look::Minimal)),
        );
        assert_eq!(outcome(&sb, pid, 2), "Done");
        app.ask(TEST_COMMAND, COMMAND_NEW_NOOK);
        assert!(
            eventually(Duration::from_secs(5), || sb.layout().nooks.len() == 3),
            "a new nook"
        );
        let layout = sb.layout();
        assert_eq!(layout.nooks[2].look, Look::Minimal);
        assert_eq!(layout.nooks[0].look, Look::Glass);

        // Tidy's new nook takes it too.
        app.ask(TEST_COMMAND, COMMAND_TIDY);
        let layout = sb.layout_when(|l| l.nooks.len() == 4);
        assert!(layout.nooks[3].items.contains(&loose));
        assert_eq!(layout.nooks[3].look, Look::Minimal);
        sb.release_all(app);
    }

    fn a_second_start_opens_settings_or_welcome_with_no_nooks() {
        for (nooks, window) in [(true, "settings"), (false, "welcome")] {
            let sb = Sandbox::new();
            if nooks {
                sb.nooks(&[], "group");
            } else {
                json_file::save(&sb.data("layout.json"), &Layout::default()).unwrap();
            }
            let app = sb.start(&[]);

            let mut again = sb.command(&[]).spawn().unwrap();
            assert_eq!(again.wait().unwrap().code(), Some(0));

            assert!(
                eventually(Duration::from_secs(10), || stub_pids(&sb)
                    .first()
                    .is_some_and(
                        |&pid| got(&sb, pid).starts_with(&format!("args --window {window} "))
                    )),
                "{window}"
            );
            sb.release_all(app);
        }
    }

    fn an_idle_connected_ui_costs_the_app_no_cpu() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        app.open_settings(&sb);
        std::thread::sleep(Duration::from_secs(2)); // settled

        let before = cpu(app.pid());
        std::thread::sleep(Duration::from_secs(10));
        let used = cpu(app.pid()) - before;

        // A clock tick (15.6 ms) at most.
        assert!(used <= 156_250, "{} ms of CPU", used / 10_000);
        sb.release_all(app);
    }

    fn a_ui_that_sends_too_much_while_the_app_is_busy_is_ended_and_nothing_runs() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[("NOOKERY_TEST_MENU_CLOSE_MS", "2500")]);
        let pid = app.open_settings(&sb);

        unsafe { PostMessageW(app.hwnd, TEST_MENU, 0, 0) };
        assert!(
            eventually(Duration::from_secs(5), || unsafe {
                SendMessageW(app.hwnd, TEST_STATE, 0, 0)
            } == -1),
            "the menu opened"
        );
        // More than the 64 the app keeps for later, in one go.
        let lines: Vec<String> = (1..=70)
            .map(|seq| {
                let json = serde_json::to_string(&ToMain::Command {
                    seq,
                    command: Command::SetNook {
                        id: "group".into(),
                        change: NookChange::Look(Look::Neon),
                    },
                })
                .unwrap();
                format!("send {json}")
            })
            .collect();
        tell(&sb, pid, &lines.join("\n"));

        assert!(
            eventually(Duration::from_secs(10), || !alive(pid)),
            "the UI was ended"
        );
        assert_eq!(app.ask(TEST_UI_PID, 0), 0);
        let log = sb.log();
        assert_eq!(
            log.matches("The UI process sent too much at once: it was ended.")
                .count(),
            1,
            "{log}"
        );
        assert!(
            !received(&sb, pid).iter().any(|m| m["type"] == "Outcome"),
            "nothing ran"
        );
        std::thread::sleep(Duration::from_millis(600)); // a save would have happened
        assert_eq!(sb.layout().nooks[0].look, Look::default());
        let second = app.open_settings(&sb);
        assert_ne!(second, pid);
        sb.release_all(app);
    }

    fn a_flood_of_log_lines_from_the_ui_writes_only_a_few() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        let lines: Vec<String> = (0..100)
            .map(|i| {
                let json = serde_json::to_string(&ToMain::Log {
                    message: format!("Flood {i}."),
                    code: None,
                })
                .unwrap();
                format!("send {json}")
            })
            .collect();
        tell(&sb, pid, &lines.join("\n"));
        send(&sb, pid, 1, Command::Welcomed); // after them all

        assert_eq!(outcome(&sb, pid, 1), "Done");
        let log = sb.log();
        assert_eq!(log.matches("UI: Flood ").count(), 20, "{log}");
        assert_eq!(
            log.matches("UI: more log lines were left out (too many).")
                .count(),
            1
        );
        assert!(alive(pid), "the UI stays");
        sb.release_all(app);
    }

    fn a_ui_that_never_says_hello_is_ended_and_the_next_settings_starts_another() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        sb.init("nohello");
        let app = sb.start(&[("NOOKERY_TEST_UI_HELLO_MS", "1000")]);
        app.ask(TEST_TRAY_SETTINGS, 0);
        let mut first = 0;
        assert!(eventually(Duration::from_secs(10), || {
            first = stub_pids(&sb).first().copied().unwrap_or(0);
            first != 0
        }));

        assert!(
            eventually(Duration::from_secs(10), || !alive(first)),
            "the silent UI was ended"
        );
        assert_eq!(app.ask(TEST_UI_PID, 0), 0);
        assert_eq!(
            sb.log()
                .matches("The UI process didn't say hello in time: it was ended.")
                .count(),
            1
        );

        sb.init("");
        let second = app.open_settings(&sb);
        assert_ne!(first, second);
        std::thread::sleep(Duration::from_millis(1500)); // past the wait: the timer stopped
        assert_eq!(
            app.ask(TEST_UI_PID, 0) as u32,
            second,
            "a UI that said hello stays"
        );
        sb.release_all(app);
    }

    fn a_ui_that_leaves_an_open_unread_is_replaced_by_the_next_request() {
        let sb = Sandbox::new();
        // A status bigger than the pipe holds: the writer waits inside it, so the Open after
        // it stays unread.
        sb.nooks(&[], &"t".repeat(9000));
        sb.init("noread");
        let app = sb.start(&[("NOOKERY_TEST_UI_OPEN_MS", "500")]);
        app.ask(TEST_TRAY_SETTINGS, 0);
        let mut first = 0;
        assert!(eventually(Duration::from_secs(10), || {
            first = app.ask(TEST_UI_PID, 0) as u32;
            first != 0
        }));
        std::thread::sleep(Duration::from_millis(1000)); // greeted, and past the wait

        sb.init("");
        app.ask(TEST_TRAY_SETTINGS, 0);

        assert!(
            eventually(Duration::from_secs(10), || !alive(first)),
            "the stuck UI was ended"
        );
        let mut second = 0;
        assert!(
            eventually(Duration::from_secs(10), || {
                second = app.ask(TEST_UI_PID, 0) as u32;
                second != 0
                    && second != first
                    && received(&sb, second).iter().any(|m| m["type"] == "Open")
            }),
            "a new UI got the Open"
        );
        assert_eq!(
            sb.log()
                .matches("The UI process stopped answering: starting a new one.")
                .count(),
            1
        );
        sb.release_all(app);
    }

    fn titles_from_the_ui_lose_control_characters_and_stop_at_256() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start(&[]);
        let pid = app.open_settings(&sb);

        send(
            &sb,
            pid,
            1,
            Command::RenameNook {
                id: "group".into(),
                title: format!("Line\none\u{7}{}", "x".repeat(400)),
            },
        );
        send(
            &sb,
            pid,
            2,
            Command::SetNook {
                id: "folder".into(),
                change: NookChange::Title("\u{7}\u{1b}".into()),
            },
        );

        assert_eq!(outcome(&sb, pid, 1), "Done");
        assert!(outcome(&sb, pid, 2)["Refused"].is_string());
        let layout = sb.layout_when(|l| l.nooks[0].title != "group");
        let title = &layout.nooks[0].title;
        assert_eq!(title.chars().count(), 256);
        assert!(title.starts_with("Line one xxx"), "{title}");
        assert!(!title.chars().any(char::is_control));
        assert_eq!(layout.nooks[1].title, "folder");
        sb.release_all(app);
    }

    // ---- updates (a local stand-in feed: the stub answers for the fetch process) -------------

    /// Never contacted: the stub UI answers `--update-fetch` itself.
    const FEED: &str = "http://127.0.0.1:9/nookery-feed.json";

    fn with_updates(delay_ms: &str) -> [(&'static str, String); 2] {
        [
            ("NOOKERY_FEED_URL", FEED.to_owned()),
            ("NOOKERY_TEST_UPDATE_DELAY_MS", delay_ms.to_owned()),
        ]
    }

    fn env_of<'a>(pairs: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
        pairs.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }

    fn fetches(sb: &Sandbox) -> usize {
        fs::read_to_string(sb.stub().with_extension("fetches"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn applied(sb: &Sandbox) -> String {
        fs::read_to_string(sb.stub().with_extension("apply")).unwrap_or_default()
    }

    fn fetch_answers(sb: &Sandbox, what: &str) {
        fs::write(sb.stub().with_extension("fetch"), what).unwrap();
    }

    fn pending(sb: &Sandbox) -> PathBuf {
        nookery_win::install::places(true, Some(sb.path()))
            .unwrap()
            .dir()
            .join("pending")
    }

    /// The latest status the UI `pid` got.
    fn last_status(sb: &Sandbox, pid: u32) -> Value {
        received(sb, pid)
            .into_iter()
            .rev()
            .find(|m| m["type"] == "Status")
            .unwrap_or(Value::Null)
    }

    /// Waits until the UI's latest status says `ready` about the update.
    fn update_when(sb: &Sandbox, pid: u32, ready: impl Fn(&Value) -> bool) -> Value {
        let mut update = Value::Null;
        assert!(
            eventually(Duration::from_secs(10), || {
                update = last_status(sb, pid)["Update"].clone();
                ready(&update)
            }),
            "the update's state: {update}"
        );
        update
    }

    fn is_ready(update: &Value) -> bool {
        update["State"]["Ready"]["Version"] == "9.9.9"
    }

    fn update_notices(sb: &Sandbox) -> usize {
        fs::read_to_string(sb.data("test-notifications.txt"))
            .unwrap_or_default()
            .matches("Nookery 9.9.9 is ready to install.")
            .count()
    }

    fn tray_menu(app: &App, sb: &Sandbox) -> Vec<String> {
        app.ask(TEST_TRAY_MENU, 0);
        fs::read_to_string(sb.data("test-tray-menu.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Whether process `pid` has `dll` loaded, by `tasklist /m`.
    fn has_module(pid: u32, dll: &str) -> bool {
        let out = Process::new("tasklist")
            .args([
                "/m",
                dll,
                "/fi",
                &format!("PID eq {pid}"),
                "/fo",
                "csv",
                "/nh",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }

    fn updates_are_off_without_a_feed_and_no_fetch_ever_starts() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let app = sb.start_installed_with(&[], &[("NOOKERY_TEST_UPDATE_DELAY_MS", "1")]);
        let pid = app.open_settings(&sb);
        assert!(last_status(&sb, pid)["Update"].is_null(), "About says off");

        send(&sb, pid, 1, Command::CheckForUpdatesNow);
        assert_eq!(
            outcome(&sb, pid, 1)["Refused"],
            "this build doesn't check for updates"
        );
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(fetches(&sb), 0);
        assert!(!tray_menu(&app, &sb).contains(&"Restart to update".to_owned()));
        sb.release_all(app);
    }

    fn a_copy_that_isnt_installed_doesnt_check_for_updates() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let env = with_updates("1");
        let app = sb.start(&env_of(&env));
        let pid = app.open_settings(&sb);
        assert_eq!(last_status(&sb, pid)["Update"]["State"], "NotInstalled");
        send(&sb, pid, 1, Command::CheckForUpdatesNow);
        assert_eq!(
            outcome(&sb, pid, 1)["Refused"],
            "this copy of Nookery isn't the installed one"
        );
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(fetches(&sb), 0);
        sb.release_all(app);
    }

    fn the_first_check_waits_then_ready_is_announced_once_across_restarts() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        fetch_answers(&sb, "ready 9.9.9");
        let env = with_updates("1000");
        let started = Instant::now();
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        std::thread::sleep(Duration::from_millis(500).saturating_sub(started.elapsed()));
        assert_eq!(fetches(&sb), 0, "not before the delay");

        let update = update_when(&sb, pid, is_ready);
        assert!(started.elapsed() >= Duration::from_millis(900));
        assert_eq!(fetches(&sb), 1);
        assert_eq!(update["State"]["Ready"]["Notes"][0], "Faster nooks");
        assert!(update["CheckedAt"].as_u64().is_some());
        assert!(pending(&sb).join("Nookery-Setup-9.9.9.exe").is_file());
        assert!(eventually(Duration::from_secs(5), || update_notices(&sb) == 1));
        let menu = tray_menu(&app, &sb);
        assert_eq!(menu[menu.len() - 2..], ["Restart to update", "Exit"]);
        // The check ran in its own process: WinHTTP never loads here.
        assert!(
            has_module(app.pid(), "user32.dll"),
            "the check can see modules"
        );
        assert!(!has_module(app.pid(), "winhttp.dll"));
        // The tray's glyphs are uncompressed, so no imaging codec loads to read them.
        assert!(!has_module(app.pid(), "windowscodecs.dll"));
        assert!(!has_module(app.pid(), "IconCodecService.dll"));

        // A click on the notification opens About.
        app.ask(TEST_BALLOON_CLICK, 0);
        assert!(
            eventually(Duration::from_secs(5), || received(&sb, pid).iter().any(
                |m| m["type"] == "Open" && m["Window"]["Settings"]["Nook"] == "about"
            )),
            "{}",
            got(&sb, pid)
        );
        drop(app);

        // Restarted: the waiting file makes it Ready at once, and the next check finds the
        // same version: no second notification.
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        assert!(is_ready(&last_status(&sb, pid)["Update"]));
        assert!(eventually(Duration::from_secs(10), || fetches(&sb) == 2));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(update_notices(&sb), 1);
        assert!(applied(&sb).is_empty(), "never applied at start-up");
        sb.release_all(app);
    }

    fn check_now_runs_one_fetch_at_once_and_a_failure_shows_its_code() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        fs::write(
            sb.data("settings.json"),
            r#"{"QuickHide": false, "HasWelcomed": true, "CheckForUpdates": false}"#,
        )
        .unwrap();
        fetch_answers(&sb, "slow");
        let env = with_updates("1");
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(fetches(&sb), 0, "automatic checks are off");
        assert_eq!(last_status(&sb, pid)["Update"]["State"], "Idle");

        send(&sb, pid, 1, Command::CheckForUpdatesNow);
        send(&sb, pid, 2, Command::CheckForUpdatesNow);
        assert_eq!(outcome(&sb, pid, 1), "Done");
        assert_eq!(outcome(&sb, pid, 2), "Done");
        update_when(&sb, pid, |u| u["State"] == "Checking");
        update_when(&sb, pid, |u| {
            u["State"] == "Idle" && u["CheckedAt"].is_u64()
        });
        assert_eq!(fetches(&sb), 1, "one fetch at a time");

        fetch_answers(&sb, "fail 12007");
        send(&sb, pid, 3, Command::CheckForUpdatesNow);
        let update = update_when(&sb, pid, |u| u["State"]["Failed"].is_object());
        assert_eq!(update["State"]["Failed"]["Code"], 12007);
        sb.release_all(app);
    }

    /// Installed, with 9.9.9 ready (and announced).
    fn ready_app(sb: &Sandbox) -> (App, u32) {
        sb.nooks(&[], "group");
        fetch_answers(sb, "ready 9.9.9");
        let env = with_updates("1");
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(sb);
        update_when(sb, pid, is_ready);
        (app, pid)
    }

    fn restart_to_update_waits_for_a_drag_then_starts_the_setup_and_closes() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);

        app.ask(TEST_DRAG, 1);
        send(&sb, pid, 1, Command::RestartToUpdate);
        assert_eq!(outcome(&sb, pid, 1), "Started");
        std::thread::sleep(Duration::from_millis(1200));
        assert!(applied(&sb).is_empty(), "not during a drag");
        assert!(!app.exited_within(Duration::ZERO));

        app.ask(TEST_DRAG, 0);
        assert!(
            app.exited_within(Duration::from_secs(5)),
            "closed for the update"
        );
        assert!(eventually(Duration::from_secs(5), || !applied(&sb).is_empty()));
        assert_eq!(
            applied(&sb).trim(),
            format!("--apply-update --relaunch --wait {}", app.pid())
        );
        assert!(sb.log().contains("Nookery stopped (restarting to update)."));
        // It hid nothing (its nooks are empty), so there's nothing to put back.
    }

    fn restart_to_update_waits_for_a_notice_in_a_nook() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);

        app.ask(TEST_DELETE_NOOK, 0); // "Delete this nook?" shows in the nook
        send(&sb, pid, 1, Command::RestartToUpdate);
        assert_eq!(outcome(&sb, pid, 1), "Started");
        std::thread::sleep(Duration::from_millis(1200));
        assert!(applied(&sb).is_empty(), "not while a notice is open");
        assert!(!app.exited_within(Duration::ZERO));
        sb.release_all(app);
    }

    fn exit_with_an_update_waiting_installs_it_without_a_restart() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);
        send(&sb, pid, 1, Command::Exit);
        assert!(app.exited_within(Duration::from_secs(5)));
        assert!(eventually(Duration::from_secs(5), || !applied(&sb).is_empty()));
        assert_eq!(
            applied(&sb).trim(),
            format!("--apply-update --wait {}", app.pid())
        );
    }

    /// Writes `settings.json` with `change` made to what is there.
    fn change_settings(sb: &Sandbox, change: impl FnOnce(&mut Value)) {
        let path = sb.data("settings.json");
        let mut settings: Value = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        change(&mut settings);
        fs::write(&path, settings.to_string()).unwrap();
    }

    /// Records `bytes` as the waiting 9.9.9's checked file, as a fetch's answer does.
    fn record_waiting(sb: &Sandbox, bytes: &[u8]) {
        let sha = nookery_core::release::to_hex(&nookery_win::verify::sha256(bytes));
        change_settings(sb, |s| {
            s["PendingUpdate"] =
                serde_json::json!({ "Version": "9.9.9", "Sha256": sha, "Size": bytes.len() });
        });
    }

    fn settings_on_disk(sb: &Sandbox) -> Value {
        serde_json::from_str(&fs::read_to_string(sb.data("settings.json")).unwrap()).unwrap()
    }

    fn a_failed_install_shows_its_code_and_two_delete_the_waiting_file() {
        let sb = Sandbox::new();
        sb.nooks(&[], "group");
        let env = with_updates("600000");
        // The first start installs the copy; then a waiting 9.9.9.
        let app = sb.start_installed_with(&[], &env_of(&env));
        sb.release_all(app);
        fs::create_dir_all(pending(&sb)).unwrap();
        let waiting = pending(&sb).join("Nookery-Setup-9.9.9.exe");
        fs::write(&waiting, "stub").unwrap();
        record_waiting(&sb, b"stub");
        // One at or below this version is deleted at the start.
        let old = pending(&sb).join(format!("Nookery-Setup-{}.exe", env!("CARGO_PKG_VERSION")));
        fs::write(&old, "old").unwrap();
        sb.nooks(&[], "group");

        let app = sb.start_installed_with(&["--update-failed", "5"], &env_of(&env));
        let pid = app.open_settings(&sb);
        let update = last_status(&sb, pid)["Update"].clone();
        assert_eq!(update["State"]["ApplyFailed"]["Code"], 5, "{update}");
        assert_eq!(last_status(&sb, pid)["Settings"]["UpdateFailures"], 1);
        assert!(waiting.is_file(), "kept after one failure");
        assert!(!old.exists());
        assert!(!tray_menu(&app, &sb).contains(&"Restart to update".to_owned()));
        drop(app);

        let app = sb.start_installed_with(&["--update-failed", "6"], &env_of(&env));
        let pid = app.open_settings(&sb);
        assert_eq!(
            last_status(&sb, pid)["Update"]["State"]["ApplyFailed"]["Code"],
            6
        );
        assert!(!waiting.exists(), "deleted after two");
        assert!(last_status(&sb, pid)["Settings"]["UpdateFailures"].is_null());
        sb.release_all(app);
    }

    fn a_swapped_or_unrecorded_waiting_file_is_deleted_never_run() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);
        let waiting = pending(&sb).join("Nookery-Setup-9.9.9.exe");
        assert_eq!(settings_on_disk(&sb)["PendingUpdate"]["Version"], "9.9.9");
        // Swapped for other bytes of the same size: only the hash can tell.
        let mut bytes = fs::read(&waiting).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        fs::write(&waiting, &bytes).unwrap();

        send(&sb, pid, 1, Command::RestartToUpdate);
        assert_eq!(outcome(&sb, pid, 1)["Refused"], "no update is waiting");
        assert!(!waiting.exists(), "deleted");
        assert!(sb.log().contains("its SHA-256 changed"), "{}", sb.log());
        update_when(&sb, pid, |u| u["State"] == "Idle");
        assert!(settings_on_disk(&sb)["PendingUpdate"].is_null());
        // Exit now just exits.
        send(&sb, pid, 2, Command::Exit);
        assert!(app.exited_within(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(500));
        assert!(applied(&sb).is_empty(), "never run");

        // A waiting file with no record of its check is deleted at the start, not offered.
        fs::write(&waiting, "planted").unwrap();
        let env = with_updates("600000");
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        assert_eq!(last_status(&sb, pid)["Update"]["State"], "Idle");
        assert!(!waiting.exists());
        sb.release_all(app);
    }

    fn an_install_tried_at_exit_that_didnt_take_counts_as_a_failure() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);
        let waiting = pending(&sb).join("Nookery-Setup-9.9.9.exe");
        fetch_answers(&sb, "");
        send(&sb, pid, 1, Command::Exit);
        assert!(app.exited_within(Duration::from_secs(5)));
        assert_eq!(settings_on_disk(&sb)["TriedUpdate"], "9.9.9");

        // The setup (the stub) installed nothing: the next start, still below 9.9.9, counts it.
        let env = with_updates("600000");
        let mut app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        let settings = last_status(&sb, pid)["Settings"].clone();
        assert_eq!(settings["UpdateFailures"], 1, "{settings}");
        assert!(settings["TriedUpdate"].is_null());
        assert!(waiting.is_file(), "kept after one failure");
        assert!(is_ready(&last_status(&sb, pid)["Update"]));

        send(&sb, pid, 1, Command::Exit);
        assert!(app.exited_within(Duration::from_secs(5)));
        let app = sb.start_installed_with(&[], &env_of(&env));
        let pid = app.open_settings(&sb);
        assert!(!waiting.exists(), "deleted after two");
        let settings = last_status(&sb, pid)["Settings"].clone();
        assert!(settings["UpdateFailures"].is_null(), "{settings}");
        assert!(settings["PendingUpdate"].is_null(), "{settings}");
        assert_eq!(last_status(&sb, pid)["Update"]["State"], "Idle");
        sb.release_all(app);
    }

    fn exit_mid_drag_leaves_the_update_waiting() {
        let sb = Sandbox::new();
        let (mut app, pid) = ready_app(&sb);
        app.ask(TEST_DRAG, 1);
        send(&sb, pid, 1, Command::Exit);
        assert!(app.exited_within(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(500));
        assert!(applied(&sb).is_empty(), "not during a drag");
        assert!(pending(&sb).join("Nookery-Setup-9.9.9.exe").is_file());
        assert!(settings_on_disk(&sb)["TriedUpdate"].is_null());
    }
}
