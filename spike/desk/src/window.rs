//! The nook window: a plain Win32 layered popup on the desktop layer, its roll-up animation, the R-key run, and the
//! self-driving `--measure` timeline.

use crate::{
    Options, desktop,
    icons::{self, Worker},
    measure::{self, Frame, log, log_memory, log_modules, qpc},
    render::{HEADER, HEIGHT, ICON_PX, LEFT, Renderer, TOP, WIDTH},
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU32, Ordering},
};
use windows::core::w;
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer, TIMER_ALL_ACCESS},
    },
    UI::{
        HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetThreadDpiAwarenessContext,
            MDT_EFFECTIVE_DPI,
        },
        Input::KeyboardAndMouse::VK_ESCAPE,
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GW_OWNER, GetWindow, IDC_ARROW, KillTimer, LoadCursorW, MSG,
            MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT,
            RegisterClassExW, SW_SHOWNOACTIVATE, SetTimer, ShowWindow, TranslateMessage, WM_APP, WM_DESTROY, WM_KEYDOWN,
            WM_LBUTTONDOWN, WM_QUIT, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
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
            "start: mode {}, drawing {}; per-monitor v2 {per_monitor_v2}; main monitor {dpi} dpi (scale {:.0}%), {refresh} Hz; \
             animation timer {rate:.0} Hz, roll {ROLL_MS:.0} ms",
            match (opts.measure, opts.icons_only) {
                (true, true) => "measure (icons only)",
                (true, false) => "measure",
                _ => "interactive",
            },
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
        worker.load(items, ICON_PX);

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
            })
        });

        message_loop();

        // Dropping the state stops the icon thread and frees the drawing resources.
        APP.with(|cell| cell.borrow_mut().take());
        windows_sys::Win32::Foundation::CloseHandle(timer);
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

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => unsafe { desktop::keep_at_bottom(lparam) },
        WM_LBUTTONDOWN => {
            let y = i32::from((lparam >> 16) as i16);
            with_app(|a| a.on_click(y));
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

    fn on_click(&mut self, y: i32) {
        if !self.in_run && y < self.px(HEADER) {
            self.begin_run(1);
        }
    }

    fn on_key(&mut self, vk: u32) {
        if vk == u32::from(b'R') && !self.in_run {
            log(&format!("R: {CYCLES} roll-up and roll-down cycles"));
            self.begin_run(2 * CYCLES);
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
