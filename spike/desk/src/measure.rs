//! Instrumentation: the log, private bytes, QPC timing, the frame CSV, the loaded-module check and the display.
//! The log records counts, figures and error codes only, never paths or file names.

use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    path::PathBuf,
    sync::OnceLock,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::HMODULE,
    Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
    System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        ProcessStatus::{GetProcessMemoryInfo, K32EnumProcessModules, K32GetModuleBaseNameW, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    },
};

/// GPU user-mode driver DLLs (NVIDIA, AMD, Intel). None may be loaded.
const GPU_DRIVERS: [&str; 8] = ["nvwgf2umx", "nvldumdx", "amdxx64", "atidxx64", "aticfx64", "igd10iumd64", "igd12umd64", "igdumdim64"];

static START: OnceLock<Instant> = OnceLock::new();

pub fn start() {
    START.get_or_init(Instant::now);
}

/// Milliseconds since start.
pub fn elapsed_ms() -> u32 {
    START.get().map_or(0, |s| s.elapsed().as_millis() as u32)
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

/// Appends a line to `%TEMP%\nookery-desk-log.txt`, stamped with the seconds since start.
pub fn log(line: &str) {
    let t = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(temp("nookery-desk-log.txt")) {
        let _ = writeln!(f, "[{t:7.3}s] {line}");
    }
}

/// Private bytes (what `Get-Process` calls PrivateMemorySize64) and the working set, in bytes.
pub fn memory() -> (usize, usize) {
    let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) };
    if ok == 0 { (0, 0) } else { (c.PrivateUsage, c.WorkingSetSize) }
}

pub fn mb(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Logs private bytes and the working set under a label, and returns private bytes.
pub fn log_memory(label: &str) -> usize {
    let (private, ws) = memory();
    log(&format!("memory {label}: private {:.1} MB, working set {:.1} MB", mb(private), mb(ws)));
    private
}

pub fn qpc() -> i64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

pub fn qpc_frequency() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    })
}

pub fn qpc_ms(ticks: i64) -> f64 {
    ticks as f64 * 1000.0 / qpc_frequency() as f64
}

/// The main display's refresh rate, from `EnumDisplaySettingsW(…, ENUM_CURRENT_SETTINGS).dmDisplayFrequency`.
pub fn refresh_rate() -> u32 {
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) } == 0 || dm.dmDisplayFrequency <= 1 {
        60
    } else {
        dm.dmDisplayFrequency
    }
}

fn module_names() -> Vec<String> {
    let process = unsafe { GetCurrentProcess() };
    let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
    let mut needed = 0u32;
    let bytes = (modules.len() * size_of::<HMODULE>()) as u32;
    if unsafe { K32EnumProcessModules(process, modules.as_mut_ptr(), bytes, &mut needed) } == 0 {
        return Vec::new();
    }
    modules.truncate(needed as usize / size_of::<HMODULE>());
    modules
        .iter()
        .filter_map(|&m| {
            let mut name = [0u16; 260];
            let n = unsafe { K32GetModuleBaseNameW(process, m, name.as_mut_ptr(), name.len() as u32) };
            (n > 0).then(|| String::from_utf16_lossy(&name[..n as usize]).to_ascii_lowercase())
        })
        .collect()
}

/// Logs whether any GPU driver DLL is loaded, and whether the Direct3D runtime DLLs are.
pub fn log_modules(label: &str) {
    let names = module_names();
    let has = |dll: &str| names.iter().any(|n| n == dll);
    let drivers: Vec<&str> = GPU_DRIVERS.iter().copied().filter(|d| has(&format!("{d}.dll"))).collect();
    log(&format!(
        "modules {label}: {} loaded; GPU driver DLLs: {}; d3d11.dll {}; dxgi.dll {}; d3d10warp.dll {}; d2d1.dll {}; dwrite.dll {}",
        names.len(),
        if drivers.is_empty() { "none".to_string() } else { drivers.join(", ") },
        has("d3d11.dll"),
        has("dxgi.dll"),
        has("d3d10warp.dll"),
        has("d2d1.dll"),
        has("dwrite.dll"),
    ));
}

/// One pushed frame: the QPC time since the previous `UpdateLayeredWindow` of the same animation, and the time spent
/// drawing and pushing this frame.
pub struct Frame {
    pub animation: u32,
    pub interval_ms: f64,
    pub work_ms: f64,
}

/// Writes `%TEMP%\nookery-desk-frames.csv`.
pub fn write_frames(frames: &[Frame]) -> io::Result<()> {
    let mut f = BufWriter::new(File::create(temp("nookery-desk-frames.csv"))?);
    writeln!(f, "animation,frame,interval_ms,work_ms")?;
    for (i, fr) in frames.iter().enumerate() {
        writeln!(f, "{},{},{:.4},{:.4}", fr.animation, i + 1, fr.interval_ms, fr.work_ms)?;
    }
    f.flush()
}

/// Nearest-rank percentile (p in 0..=100) of unsorted values.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank.min(v.len()) - 1]
}

/// Logs the frame statistics of a run and the pass condition (c): p95 interval ≤ 1000 / min(refresh, 60) ms.
pub fn log_frame_stats(frames: &[Frame], refresh: u32, rate: f64) {
    let intervals: Vec<f64> = frames.iter().map(|f| f.interval_ms).collect();
    let work: Vec<f64> = frames.iter().map(|f| f.work_ms).collect();
    let bar = 1000.0 / f64::from(refresh.min(60));
    let p95 = percentile(&intervals, 95.0);
    log(&format!(
        "frames: {} intervals over {} animations at a {rate:.0} Hz timer (display {refresh} Hz); interval ms p50 {:.2}, p95 {p95:.2}, p99 {:.2}, max {:.2}; \
         work ms p50 {:.2}, p95 {:.2}, max {:.2}; bar {bar:.2} ms -> {}",
        intervals.len(),
        frames.last().map_or(0, |f| f.animation),
        percentile(&intervals, 50.0),
        percentile(&intervals, 99.0),
        percentile(&intervals, 100.0),
        percentile(&work, 50.0),
        percentile(&work, 95.0),
        percentile(&work, 100.0),
        if p95 <= bar { "pass" } else { "FAIL" },
    ));
}
