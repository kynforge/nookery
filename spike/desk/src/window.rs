//! The nook window: a plain Win32 layered popup on the desktop layer, its roll-up animation, the R-key run, the
//! right-click, C and F that start the shell helper, and the self-driving `--measure` and `--measure-helper` timelines.

use crate::{
    Options, desktop, helper,
    icons::{self, Worker},
    measure::{self, Frame, Tag, log, log_memory, log_modules, qpc},
    render::{HEADER, HEIGHT, ICON_PX, LEFT, Renderer, TOP, WIDTH},
    shell,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::core::w;
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcessId, INFINITE, SetWaitableTimer,
            TIMER_ALL_ACCESS,
        },
    },
    UI::{
        HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetThreadDpiAwarenessContext,
            MDT_EFFECTIVE_DPI,
        },
        Input::KeyboardAndMouse::VK_ESCAPE,
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GW_OWNER, GetWindow, IDC_ARROW, KillTimer, LoadCursorW, MSG,
            MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, QS_ALLINPUT,
            RegisterClassExW, SW_SHOWNOACTIVATE, SetTimer, ShowWindow, TranslateMessage, WM_APP, WM_DESTROY, WM_KEYDOWN,
            WM_LBUTTONDOWN, WM_QUIT, WM_RBUTTONUP, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
            WS_POPUP,
        },
    },
};

const WM_ICONS: u32 = WM_APP + 1;
const TIMER_NEXT_ANIMATION: usize = 1;
const TIMER_MEASURE: usize = 2;
/// 0.1.4's roll-up: 170 ms, cubic ease-out.
const ROLL_MS: f64 = 170.0;
/// The pause between the animations of an R run.
const PAUSE_MS: u32 = 150;
/// An R run: this many roll-ups, each followed by a roll-down.
const CYCLES: u32 = 20;
const ITEMS: usize = 40;

// `--measure-helper`.
/// (a)'s three right-clicks: on Matt's Desktop, a shortcut, the one folder, and another shortcut (all on screen).
const A_ITEMS: [usize; 3] = [0, 6, 3];
/// (c)'s right-clicks all go to this item, a shortcut.
const COLD_ITEM: usize = 0;
const COLD_RUNS: u32 = 5;
/// Between (c)'s right-clicks, so the helper (which stays 60 s after its menu) has exited each time.
const COLD_GAP_MS: u32 = 65_000;
const STEP_GAP_MS: u32 = 5_000;
/// After each of (a)'s memory readings, so a driver can sample `Get-Process` in the same state.
const HOLD_MS: u32 = 3_000;
/// Gives up waiting for helpers after this many 1 s checks.
const MAX_WAITS: u32 = 120;
/// (a)'s copy: a 1 MiB file the spike makes in %TEMP%, copied into %TEMP%\nookery-spike-copy\. Both are removed at
/// the end.
const COPY_SOURCE: &str = "nookery-spike-source.bin";
const COPY_FOLDER: &str = "nookery-spike-copy";

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the window's state, unless it is already in use further up the stack (a message sent from inside a
/// handler, such as `WM_WINDOWPOSCHANGING` from `UpdateLayeredWindow`; those need no state).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut app| app.as_mut().map(f)))
}

struct Anim {
    from: f32,
    to: f32,
    start: i64,
}

/// Where `--measure-helper` is in its timeline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HStep {
    Starting,
    Before,
    Click(usize),
    Copy,
    Pick,
    WaitA,
    After,
    Cold(u32),
    WaitEnd,
}

/// A right-click whose menu the window process shows itself (`--in-process-menu`).
struct MenuRequest {
    path: PathBuf,
    pt: POINT,
    t0: u64,
    tag: Tag,
}

/// Where `--measure` is in its timeline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Starting,
    Idle,
    Run,
    Rolling,
    Release,
    AfterRelease,
    AfterWorker,
}

struct App {
    hwnd: HWND,
    opts: Options,
    renderer: Renderer,
    worker: Worker,
    pos: POINT,
    /// The current height in DIPs (`HEIGHT` open, `HEADER` rolled up).
    height: f32,
    rolled_up: bool,
    anim: Option<Anim>,
    /// A one-shot high-resolution timer, armed for the next frame only while an animation plays.
    timer: HANDLE,
    /// QPC ticks between frames (the display's refresh rate, or `--fps`), and per roll.
    period: i64,
    duration: i64,
    refresh: u32,
    rate: f64,
    /// Animations left in the current run (a click is a run of one; R is a run of 2 × CYCLES).
    remaining: u32,
    in_run: bool,
    animation: u32,
    last_push: Option<i64>,
    frames: Vec<Frame>,
    step: Step,
    before_icons: usize,
    // The shell helper.
    pid: u32,
    items: Vec<PathBuf>,
    focused: usize,
    helpers: Vec<helper::Started>,
    /// The label for the next right-click's figures (a measured step), else "interactive".
    pending_label: Option<String>,
    hstep: HStep,
    waits: u32,
    before_a: usize,
}

pub fn run(opts: Options) -> windows::core::Result<()> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("NookerySpikeDesk").0,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        TASKBAR_CREATED.store(desktop::taskbar_created_message(), Ordering::Relaxed);

        // Per-Monitor v2 (from the manifest): positions and sizes are physical pixels on the main monitor.
        let per_monitor_v2 = AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0;
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let scale = dpi as f32 / 96.0;
        let px = |dip: f32| (dip * scale).round() as i32;
        let pos = POINT { x: px(LEFT), y: px(TOP) };
        let refresh = measure::refresh_rate();
        let rate = opts.fps.unwrap_or(f64::from(refresh));
        log(&format!(
            "start: mode {}, menus {}, drawing {}; per-monitor v2 {per_monitor_v2}; main monitor {dpi} dpi (scale {:.0}%), {refresh} Hz; \
             animation timer {rate:.0} Hz, roll {ROLL_MS:.0} ms",
            match (opts.measure, opts.icons_only, opts.measure_helper) {
                (true, true, _) => "measure (icons only)",
                (true, false, _) => "measure",
                (false, _, true) => "measure-helper",
                _ => "interactive",
            },
            if opts.in_process_menu { "in this process" } else { "in the shell helper" },
            if opts.cached { "cached bitmap (fallback)" } else { "every frame" },
            scale * 100.0,
        ));

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            w!("NookerySpikeDesk").0,
            w!("Nookery spike").0,
            WS_POPUP,
            pos.x,
            pos.y,
            px(WIDTH),
            px(HEIGHT),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        // 0.1.4's order: glass, then the desktop layer.
        let dark = desktop::is_dark();
        desktop::apply_glass(hwnd, dark, 0x0100_0000, true);
        desktop::attach(hwnd);
        let progman = desktop::progman();
        log(&format!("desktop layer: owned by Progman {}", !progman.is_null() && GetWindow(hwnd, GW_OWNER) == progman));

        // The menu shown in this process needs an STA with OLE, as the helper has. Only for the comparison.
        let ole = opts.in_process_menu && OleInitialize(None).is_ok();
        if opts.measure_helper && !opts.in_process_menu {
            prepare_copy_source();
        }

        let items = icons::desktop_items(ITEMS);
        let labels: Vec<String> = items.iter().map(|p| icons::label(p)).collect();
        let renderer = Renderer::new(dpi, "Nookery spike", &labels, dark)?;
        let (w, h) = renderer.size_px();
        log(&format!("window {w} x {h} px at ({}, {}); {} items; dark {dark}", pos.x, pos.y, labels.len()));
        renderer.draw(HEIGHT)?;
        renderer.push(hwnd, pos, h);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let before_icons = log_memory("before icon extraction");
        log_modules("before icon extraction");
        let worker = Worker::start(hwnd, WM_ICONS);
        worker.load(items.clone(), ICON_PX);

        let mut timer = CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
        if timer.is_null() {
            log("high-resolution timer unavailable; using a normal one");
            timer = CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), 0, TIMER_ALL_ACCESS);
        }
        let freq = measure::qpc_frequency() as f64;
        APP.with(|cell| {
            *cell.borrow_mut() = Some(App {
                hwnd,
                opts,
                renderer,
                worker,
                pos,
                height: HEIGHT,
                rolled_up: false,
                anim: None,
                timer,
                period: (freq / rate).round() as i64,
                duration: (freq * ROLL_MS / 1000.0).round() as i64,
                refresh,
                rate,
                remaining: 0,
                in_run: false,
                animation: 0,
                last_push: None,
                frames: Vec::new(),
                step: Step::Starting,
                before_icons,
                pid: GetCurrentProcessId(),
                items,
                focused: 0,
                helpers: Vec::new(),
                pending_label: None,
                hstep: HStep::Starting,
                waits: 0,
                before_a: 0,
            })
        });

        message_loop();

        // Dropping the state stops the icon thread and frees the drawing resources.
        APP.with(|cell| cell.borrow_mut().take());
        windows_sys::Win32::Foundation::CloseHandle(timer);
        if ole {
            OleUninitialize();
        }
        log("exit");
    }
    Ok(())
}

/// Messages, plus the animation timer while an animation plays. Idle, this waits on messages alone.
fn message_loop() {
    let mut msg = MSG::default();
    loop {
        let timer = with_app(|a| a.anim.is_some().then_some(a.timer)).flatten();
        let handles = [timer.unwrap_or(std::ptr::null_mut())];
        let count = u32::from(timer.is_some());
        let r = unsafe { MsgWaitForMultipleObjectsEx(count, handles.as_ptr(), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        if count == 1 && r == WAIT_OBJECT_0 {
            with_app(App::tick);
            continue;
        }
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                return;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// `(x, y)` of a mouse message, in client pixels.
fn point_of(lparam: LPARAM) -> (i32, i32) {
    (i32::from(lparam as i16), i32::from((lparam >> 16) as i16))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // An in-process menu's messages (`--in-process-menu`) go to the shell first.
    if let Some(result) = shell::on_message(hwnd, msg, wparam, lparam) {
        return result;
    }
    match msg {
        WM_WINDOWPOSCHANGING => unsafe { desktop::keep_at_bottom(lparam) },
        WM_LBUTTONDOWN => {
            let (x, y) = point_of(lparam);
            with_app(|a| a.on_click(x, y));
            return 0;
        }
        WM_RBUTTONUP => {
            let (x, y) = point_of(lparam);
            // The menu runs outside the state's borrow: its modal loop dispatches this window's messages.
            if let Some(Some(r)) = with_app(|a| a.on_right_click(x, y)) {
                let auto = with_app(|a| a.opts.measure_helper).unwrap_or(false);
                match shell::show_menu(hwnd, &r.path, r.pt, r.t0, auto, r.tag.clone()) {
                    Ok(m) => {
                        measure::record(&r.tag, "menu_items", f64::from(m.items));
                        log(&format!(
                            "in-process menu {} closed; {} entries; came to the front {}; command {}; invoked {}",
                            r.tag.label,
                            m.items,
                            m.foreground,
                            m.command,
                            m.invoked.map_or("nothing".into(), |i| i.map_or_else(|e| format!("hr=0x{:08X}", e.code().0), |()| "ok".into()))
                        ));
                    }
                    Err(e) => log(&format!("in-process menu failed: hr=0x{:08X}", e.code().0)),
                }
            }
            return 0;
        }
        WM_KEYDOWN => {
            with_app(|a| a.on_key(wparam as u32));
            return 0;
        }
        WM_TIMER => {
            with_app(|a| a.on_timer(wparam));
            return 0;
        }
        WM_ICONS => {
            with_app(App::on_icons);
            return 0;
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            // Explorer restarted: belong to its new desktop.
            desktop::attach(hwnd);
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl App {
    fn px(&self, dip: f32) -> i32 {
        self.renderer.px(dip)
    }

    fn redraw(&mut self) {
        if let Err(e) = self.renderer.draw(self.height) {
            log(&format!("draw failed: hr=0x{:08X}", e.code().0));
        }
        self.renderer.push(self.hwnd, self.pos, self.px(self.height));
    }

    fn on_click(&mut self, x: i32, y: i32) {
        if y < self.px(HEADER) {
            if !self.in_run {
                self.begin_run(1);
            }
        } else if let Some(i) = self.renderer.item_at(x, y, self.height) {
            self.focused = i;
            log(&format!("focus: item {i}"));
        }
    }

    fn on_key(&mut self, vk: u32) {
        if vk == u32::from(b'R') && !self.in_run {
            log(&format!("R: {CYCLES} roll-up and roll-down cycles"));
            self.begin_run(2 * CYCLES);
        } else if vk == u32::from(b'C') {
            let source = self.items[self.focused].clone();
            self.start_copy(&source, "interactive");
        } else if vk == u32::from(b'F') {
            self.start_pick("interactive");
        } else if vk == u32::from(VK_ESCAPE) {
            self.release_icons();
            log_memory("after releasing all icons");
            unsafe { DestroyWindow(self.hwnd) };
        }
    }

    fn on_timer(&mut self, id: usize) {
        unsafe { KillTimer(self.hwnd, id) };
        match id {
            TIMER_NEXT_ANIMATION => self.start_animation(),
            TIMER_MEASURE if self.opts.measure_helper => self.helper_step(),
            TIMER_MEASURE => self.measure_step(),
            _ => {}
        }
    }

    fn on_icons(&mut self) {
        let Ok(batch) = self.worker.batches.try_recv() else { return };
        let total = batch.icons.len();
        let mut failures: Vec<String> = batch.icons.iter().filter_map(|r| r.as_ref().err()).map(|hr| format!("0x{hr:08X}")).collect();
        failures.sort();
        failures.dedup();
        let held = self.renderer.set_icons(batch.icons);
        log(&format!(
            "icons: {held} of {total} extracted at {ICON_PX} px in {:.0} ms on the worker; failures: {}",
            batch.elapsed_ms,
            if failures.is_empty() { "none".into() } else { failures.join(" ") }
        ));
        self.redraw();
        let held_bytes = log_memory(&format!("with all {held} icons held"));
        log(&format!("icons held add {:.1} MB of private bytes", measure::mb(held_bytes) - measure::mb(self.before_icons)));
        if self.opts.measure_helper && self.hstep == HStep::Starting {
            self.hnext(HStep::Before, 10_000u32.saturating_sub(measure::elapsed_ms()));
        }
        if self.opts.measure && self.step == Step::Starting {
            if self.opts.icons_only {
                self.next(Step::Release, 2_000);
            } else {
                self.next(Step::Idle, 10_000u32.saturating_sub(measure::elapsed_ms()));
            }
        }
    }

    fn release_icons(&mut self) {
        self.renderer.release_icons();
        self.redraw();
    }

    // ---- roll-up --------------------------------------------------------------------------------------------------

    fn begin_run(&mut self, animations: u32) {
        self.in_run = true;
        self.remaining = animations;
        self.animation = 0;
        self.frames.clear();
        self.start_animation();
    }

    fn start_animation(&mut self) {
        self.remaining -= 1;
        self.animation += 1;
        self.rolled_up = !self.rolled_up;
        let to = if self.rolled_up { HEADER } else { HEIGHT };
        if self.opts.cached {
            // The fallback cuts every frame from the full nook, drawn once.
            if let Err(e) = self.renderer.draw(HEIGHT) {
                log(&format!("draw failed: hr=0x{:08X}", e.code().0));
            }
        }
        let start = qpc();
        self.anim = Some(Anim { from: self.height, to, start });
        self.last_push = None;
        self.arm(start);
    }

    /// Arms the timer for the next tick of the animation's frame grid after `now`.
    fn arm(&mut self, now: i64) {
        let Some(anim) = &self.anim else { return };
        let due = anim.start + ((now - anim.start) / self.period + 1) * self.period;
        let wait = due - qpc();
        // Relative due times are negative, in 100 ns units.
        let relative = -((wait.max(0) as i128 * 10_000_000 / measure::qpc_frequency() as i128) as i64).max(1);
        unsafe { SetWaitableTimer(self.timer, &relative, 0, None, std::ptr::null(), 0) };
    }

    fn tick(&mut self) {
        let started = qpc();
        let Some(anim) = &self.anim else { return };
        let t = ((started - anim.start) as f64 / self.duration as f64).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let height = anim.from + (anim.to - anim.from) * eased as f32;
        let last = t >= 1.0;
        self.frame(height, !self.opts.cached || last, started);
        if last {
            self.finish_animation();
        } else {
            self.arm(qpc());
        }
    }

    /// Draws (unless the fallback reuses the full bitmap) and pushes one frame, timing it.
    fn frame(&mut self, height: f32, draw: bool, started: i64) {
        if draw && let Err(e) = self.renderer.draw(height) {
            log(&format!("draw failed: hr=0x{:08X}", e.code().0));
        }
        let pushed = qpc();
        self.renderer.push(self.hwnd, self.pos, self.px(height));
        let done = qpc();
        if let Some(previous) = self.last_push {
            self.frames.push(Frame {
                animation: self.animation,
                interval_ms: measure::qpc_ms(pushed - previous),
                work_ms: measure::qpc_ms(done - started),
            });
        }
        self.last_push = Some(pushed);
        self.height = height;
    }

    fn finish_animation(&mut self) {
        self.anim = None;
        if self.remaining > 0 {
            unsafe { SetTimer(self.hwnd, TIMER_NEXT_ANIMATION, PAUSE_MS, None) };
            return;
        }
        self.in_run = false;
        if let Err(e) = measure::write_frames(&self.frames) {
            log(&format!("couldn't write the frame CSV: {:?}", e.kind()));
        }
        measure::log_frame_stats(&self.frames, self.refresh, self.rate);
        if self.opts.measure && self.step == Step::Rolling {
            log_memory("after the roll-ups, icons still held");
            log_modules("after the roll-ups");
            self.next(Step::Release, 5_000);
        }
    }

    // ---- --measure ------------------------------------------------------------------------------------------------

    fn next(&mut self, step: Step, after_ms: u32) {
        self.step = step;
        unsafe { SetTimer(self.hwnd, TIMER_MEASURE, after_ms.max(1), None) };
    }

    fn measure_step(&mut self) {
        match self.step {
            Step::Idle => {
                log_memory("after 10 s idle");
                log_modules("after 10 s idle");
                self.next(Step::Run, 5_000);
            }
            Step::Run => {
                log(&format!("measure: {CYCLES} roll-up and roll-down cycles"));
                self.step = Step::Rolling;
                self.begin_run(2 * CYCLES);
            }
            Step::Release => {
                self.release_icons();
                self.next(Step::AfterRelease, 2_000);
            }
            Step::AfterRelease => {
                let after = log_memory("2 s after releasing all icons");
                log(&format!(
                    "released icons leave {:+.1} MB of private bytes against before extraction (threshold 3 MB)",
                    measure::mb(after) - measure::mb(self.before_icons)
                ));
                self.worker.stop();
                self.next(Step::AfterWorker, 1_000);
            }
            Step::AfterWorker => {
                let after = log_memory("after the icon thread exits");
                log(&format!("  that is {:+.1} MB against before extraction", measure::mb(after) - measure::mb(self.before_icons)));
                log("measure: done");
                unsafe { DestroyWindow(self.hwnd) };
            }
            Step::Starting | Step::Rolling => {}
        }
    }
}

/// Makes (a)'s copy source, a 1 MiB file in %TEMP%, and clears the copy folder of an earlier run. Both are the spike's
/// own; nothing on the Desktop is copied in a measured run.
fn prepare_copy_source() {
    let _ = std::fs::remove_dir_all(measure::temp(COPY_FOLDER));
    let bytes: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    if let Err(e) = std::fs::write(measure::temp(COPY_SOURCE), bytes) {
        log(&format!("couldn't make the copy source: {:?}", e.kind()));
    }
}

fn remove_copy_files() {
    let source = std::fs::remove_file(measure::temp(COPY_SOURCE));
    let folder = std::fs::remove_dir_all(measure::temp(COPY_FOLDER));
    log(&format!("cleanup: copy source removed {}, copy folder removed {}", source.is_ok(), folder.is_ok()));
}

/// The median of a few values (the middle one, or the mean of the middle two).
fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

fn log_module_counts(label: &str) {
    let (all, outside) = measure::module_counts();
    log(&format!("modules {label}: {all} loaded, {outside} from outside the Windows folder (the exe aside)"));
}

// ---- the shell helper -----------------------------------------------------------------------------------------------

impl App {
    /// A right-click at client point (`x`, `y`): on an item, record `t0`, then start the helper for its menu (or, with
    /// `--in-process-menu`, hand the menu back to show here).
    fn on_right_click(&mut self, x: i32, y: i32) -> Option<MenuRequest> {
        let t0 = measure::filetime_now();
        let label = self.pending_label.take().unwrap_or_else(|| "interactive".into());
        let i = self.renderer.item_at(x, y, self.height)?;
        self.focused = i;
        let pt = POINT { x: self.pos.x + x, y: self.pos.y + y };
        let path = self.items.get(i)?.clone();
        if self.opts.in_process_menu {
            let tag = Tag { run: self.pid, op: "menu-in-process".into(), label };
            return Some(MenuRequest { path, pt, t0, tag });
        }
        let args = ["menu".into(), path.to_string_lossy().into_owned(), pt.x.to_string(), pt.y.to_string(), t0.to_string()];
        self.start_helper(&args, label);
        None
    }

    /// Starts `--shell-host <args…> --run <pid> --label <label>`, plus `--auto` in a measured run.
    fn start_helper(&mut self, args: &[String], label: String) {
        let mut args = args.to_vec();
        args.extend(["--run".into(), self.pid.to_string(), "--label".into(), label]);
        if self.opts.measure_helper {
            args.push("--auto".into());
        }
        match helper::start(&args) {
            Ok(started) => {
                self.helpers.retain(|h| !h.exited());
                self.helpers.push(started);
            }
            Err(e) => log(&format!("couldn't start the helper: hr=0x{:08X}", e.code().0)),
        }
    }

    fn start_copy(&mut self, source: &std::path::Path, label: &str) {
        let args = ["copy".into(), source.to_string_lossy().into_owned(), measure::temp(COPY_FOLDER).to_string_lossy().into_owned()];
        self.start_helper(&args, label.into());
    }

    fn start_pick(&mut self, label: &str) {
        self.start_helper(&["pick".into()], label.into());
    }

    fn helpers_running(&self) -> usize {
        self.helpers.iter().filter(|h| !h.exited()).count()
    }

    /// Right-clicks item `i` the way a person would: a `WM_RBUTTONUP` at its icon, through the same handler.
    fn right_click_item(&mut self, i: usize, label: String) {
        let (x, y) = self.renderer.item_point(i);
        self.pending_label = Some(label);
        let lparam = ((y as u16 as u32) << 16 | x as u16 as u32) as LPARAM;
        unsafe { PostMessageW(self.hwnd, WM_RBUTTONUP, 0, lparam) };
    }

    // ---- --measure-helper -----------------------------------------------------------------------------------------

    fn hnext(&mut self, step: HStep, after_ms: u32) {
        self.hstep = step;
        unsafe { SetTimer(self.hwnd, TIMER_MEASURE, after_ms.max(1), None) };
    }

    /// Polls until no helper is running: true when they've all exited, else the step is checked again in a second.
    fn helpers_done(&mut self, step: HStep) -> bool {
        let running = self.helpers_running();
        if running == 0 {
            self.waits = 0;
            return true;
        }
        self.waits += 1;
        if self.waits > MAX_WAITS {
            log(&format!("measure-helper: {running} helper(s) still running after {MAX_WAITS} s; going on"));
            self.waits = 0;
            return true;
        }
        self.hnext(step, 1_000);
        false
    }

    fn helper_step(&mut self) {
        let in_process = self.opts.in_process_menu;
        match self.hstep {
            HStep::Before => {
                self.before_a = log_memory("(a) before the shell operations");
                log_modules("(a) before");
                log_module_counts("(a) before");
                self.hnext(if in_process { HStep::Cold(1) } else { HStep::Click(0) }, HOLD_MS);
            }
            HStep::Click(k) => {
                log(&format!("measure-helper: right-click a{} on item {}", k + 1, A_ITEMS[k]));
                self.right_click_item(A_ITEMS[k], format!("a{}", k + 1));
                self.hnext(if k + 1 < A_ITEMS.len() { HStep::Click(k + 1) } else { HStep::Copy }, STEP_GAP_MS);
            }
            HStep::Copy => {
                log("measure-helper: copy the 1 MiB source");
                self.start_copy(&measure::temp(COPY_SOURCE), "copy");
                self.hnext(HStep::Pick, STEP_GAP_MS);
            }
            HStep::Pick => {
                log("measure-helper: folder picker");
                self.start_pick("pick");
                self.hnext(HStep::WaitA, STEP_GAP_MS);
            }
            HStep::WaitA => {
                if self.helpers_done(HStep::WaitA) {
                    log("measure-helper: every helper has exited");
                    self.hnext(HStep::After, 2_000);
                }
            }
            HStep::After => {
                let after = log_memory("(a) after three menus, a copy and a picker, every helper exited");
                let growth = measure::mb(after) - measure::mb(self.before_a);
                log(&format!("(a) the window process grew {growth:+.2} MB (pass below 0.5 MB) -> {}", if growth < 0.5 { "pass" } else { "FAIL" }));
                log_modules("(a) after");
                log_module_counts("(a) after");
                self.hnext(HStep::Cold(1), HOLD_MS);
            }
            HStep::Cold(n) => {
                if !in_process && !self.helpers_done(HStep::Cold(n)) {
                    return;
                }
                let label = format!("{}{n}", if in_process { "p" } else { "c" });
                log(&format!("measure-helper: cold right-click {label} on item {COLD_ITEM}; no helper running"));
                self.right_click_item(COLD_ITEM, label);
                self.hnext(if n < COLD_RUNS { HStep::Cold(n + 1) } else { HStep::WaitEnd }, if n < COLD_RUNS { COLD_GAP_MS } else { 5_000 });
            }
            HStep::WaitEnd => {
                if self.helpers_done(HStep::WaitEnd) {
                    self.summarise();
                    if !in_process {
                        remove_copy_files();
                    }
                    log_memory("end of measure-helper");
                    log_module_counts("end of measure-helper");
                    log("measure-helper: done");
                    unsafe { DestroyWindow(self.hwnd) };
                }
            }
            HStep::Starting => {}
        }
    }

    /// Logs every figure the helpers (or the in-process menus) wrote for this run, then (b) and (c).
    fn summarise(&self) {
        let rows = measure::read_rows(self.pid);
        let value = |label: &str, metric: &str| rows.iter().find(|r| r.label == label && r.metric == metric).map(|r| r.value);
        let mut labels: Vec<&str> = Vec::new();
        for r in &rows {
            if !labels.contains(&r.label.as_str()) {
                labels.push(&r.label);
            }
        }
        for label in &labels {
            let op = rows.iter().find(|r| r.label == *label).map_or("", |r| r.op.as_str());
            let parts: Vec<String> = rows.iter().filter(|r| r.label == *label).map(|r| format!("{} {}", r.metric, r.value)).collect();
            log(&format!("summary {label} ({op}): {}", parts.join(", ")));
        }
        // Peaks of the helpers whose op is `op`, in MB.
        let peaks = |op: &str| -> Vec<f64> {
            let of_op = |l: &&&str| rows.iter().any(|r| r.label == **l && r.op == op);
            labels.iter().filter(of_op).filter_map(|l| value(l, "peak_private_bytes")).map(|b| b / (1024.0 * 1024.0)).collect()
        };
        let mb_list = |v: &[f64]| v.iter().map(|x| format!("{x:.1}")).collect::<Vec<_>>().join(", ");
        if !self.opts.in_process_menu {
            let menus = peaks("menu");
            log(&format!(
                "(b) helper peak private MB: menus [{}] (median {:.1}, max {:.1}); copy [{}]; picker [{}]",
                mb_list(&menus),
                median(&menus),
                menus.iter().copied().fold(f64::NAN, f64::max),
                mb_list(&peaks("copy")),
                mb_list(&peaks("pick")),
            ));
        }
        let prefix = if self.opts.in_process_menu { "p" } else { "c" };
        let delays: Vec<f64> = (1..=COLD_RUNS).filter_map(|n| value(&format!("{prefix}{n}"), "delay_ms")).collect();
        let m = median(&delays);
        log(&format!(
            "(c) {} right-click to menu, ms: [{}]; median {m:.1}{}",
            if self.opts.in_process_menu { "in-process" } else { "cold helper" },
            delays.iter().map(|d| format!("{d:.1}")).collect::<Vec<_>>().join(", "),
            if self.opts.in_process_menu { String::new() } else { format!(" -> {} 250 ms", if m > 250.0 { "over" } else { "within" }) },
        ));
        let stage = |metric: &str| median(&(1..=COLD_RUNS).filter_map(|n| value(&format!("{prefix}{n}"), metric)).collect::<Vec<_>>());
        let helper_stages = if self.opts.in_process_menu {
            String::new()
        } else {
            format!("helper main {:.1}, OLE and owner window ready {:.1}, ", stage("at_main_ms"), stage("at_ready_ms"))
        };
        log(&format!(
            "(c) where the time goes, median ms since the right-click: {helper_stages}QueryContextMenu done {:.1}, menu shown {m:.1}",
            stage("at_query_ms"),
        ));
    }
}
