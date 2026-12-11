//! Instrumentation: the log, private bytes, QPC timing, the frame CSV, the loaded-module check, the display, and the
//! shell helper's CSV. The log and the CSV record counts, figures and error codes only, never paths or file names.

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
        ProcessStatus::{
            GetProcessMemoryInfo, K32EnumProcessModules, K32GetModuleBaseNameW, K32GetModuleFileNameExW, PROCESS_MEMORY_COUNTERS,
            PROCESS_MEMORY_COUNTERS_EX,
        },
        SystemInformation::{GetSystemTimePreciseAsFileTime, GetWindowsDirectoryW},
        Threading::{GetCurrentProcess, GetCurrentProcessId},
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

pub fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

/// Appends a line to `%TEMP%\nookery-desk-log.txt`, stamped with the seconds since start.
pub fn log(line: &str) {
    let t = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(temp("nookery-desk-log.txt")) {
        // One write per line: helper processes log here too.
        let _ = f.write_all(format!("[{t:7.3}s] {line}\n").as_bytes());
    }
}

fn counters() -> PROCESS_MEMORY_COUNTERS_EX {
    let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) };
    if ok == 0 { PROCESS_MEMORY_COUNTERS_EX::default() } else { c }
}

/// Private bytes (what `Get-Process` calls PrivateMemorySize64) and the working set, in bytes.
pub fn memory() -> (usize, usize) {
    let c = counters();
    (c.PrivateUsage, c.WorkingSetSize)
}

/// The peak of private bytes over the process's life (`PeakPagefileUsage`), in bytes.
pub fn peak_private() -> usize {
    counters().PeakPagefileUsage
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

/// The loaded modules, the exe first.
fn modules() -> Vec<HMODULE> {
    let process = unsafe { GetCurrentProcess() };
    let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
    let mut needed = 0u32;
    let bytes = (modules.len() * size_of::<HMODULE>()) as u32;
    if unsafe { K32EnumProcessModules(process, modules.as_mut_ptr(), bytes, &mut needed) } == 0 {
        return Vec::new();
    }
    modules.truncate(needed as usize / size_of::<HMODULE>());
    modules
}

/// How many modules are loaded, and how many of them (the exe aside) come from outside the Windows folder: other
/// apps' shell add-ons and their libraries. Counts only; never names.
pub fn module_counts() -> (usize, usize) {
    let mut buf = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let windows = format!("{}\\", String::from_utf16_lossy(&buf[..n.min(buf.len())]).to_lowercase());
    let process = unsafe { GetCurrentProcess() };
    let all = modules();
    let outside = all
        .iter()
        .skip(1)
        .filter(|&&m| {
            let mut name = [0u16; 1024];
            let n = unsafe { K32GetModuleFileNameExW(process, m, name.as_mut_ptr(), name.len() as u32) } as usize;
            n > 0 && !String::from_utf16_lossy(&name[..n]).to_lowercase().starts_with(&windows)
        })
        .count();
    (all.len(), outside)
}

fn module_names() -> Vec<String> {
    let process = unsafe { GetCurrentProcess() };
    modules()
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

// ---- the shell helper's CSV ---------------------------------------------------------------------------------------

/// `GetSystemTimePreciseAsFileTime`, in 100 ns units. Both processes read the same clock, so `t1 - t0` spans them.
pub fn filetime_now() -> u64 {
    let mut ft = windows_sys::Win32::Foundation::FILETIME::default();
    unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Who a row of `%TEMP%\nookery-helper.csv` belongs to: the window process's run (its PID), the operation, and a
/// label for the step of a measured run ("a1", "c3", "copy", …, or "interactive").
#[derive(Clone)]
pub struct Tag {
    pub run: u32,
    pub op: String,
    pub label: String,
}

pub const HELPER_CSV: &str = "nookery-helper.csv";

/// Appends `run,pid,op,label,metric,value` to `%TEMP%\nookery-helper.csv`, with a header if the file is new.
pub fn record(tag: &Tag, metric: &str, value: f64) {
    let path = temp(HELPER_CSV);
    let new = std::fs::metadata(&path).map_or(true, |m| m.len() == 0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let header = if new { "run,pid,op,label,metric,value\n" } else { "" };
        let pid = unsafe { GetCurrentProcessId() };
        // One write per row, so rows from helpers that exit together don't interleave.
        let row = format!("{header}{},{pid},{},{},{metric},{value:.3}\n", tag.run, tag.op, tag.label);
        let _ = f.write_all(row.as_bytes());
    }
}

/// One row of the helper CSV.
pub struct Row {
    pub op: String,
    pub label: String,
    pub metric: String,
    pub value: f64,
}

/// The rows of `run`.
pub fn read_rows(run: u32) -> Vec<Row> {
    let Ok(text) = std::fs::read_to_string(temp(HELPER_CSV)) else { return Vec::new() };
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            (f.len() == 6 && f[0].parse() == Ok(run)).then(|| Row {
                op: f[2].to_string(),
                label: f[3].to_string(),
                metric: f[4].to_string(),
                value: f[5].parse().unwrap_or(f64::NAN),
            })
        })
        .collect()
}
