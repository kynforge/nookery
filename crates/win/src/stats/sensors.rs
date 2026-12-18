//! The stats nook's readings other than frame rates: CPU and RAM from Windows, and the GPU
//! from NVIDIA's own library (NVML, which every NVIDIA driver installs) or, on other GPUs,
//! Windows' GPU performance counters. Nothing needs admin.

use nookery_core::stats::{SystemTimes, Usage, cpu_load};
use windows_sys::Win32::Foundation::{FILETIME, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

/// What the GPU reports.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuReading {
    pub load: Option<f64>,
    pub temp: Option<f64>,
    pub vram: Option<Usage>,
}

pub struct Sensors {
    last_cpu: Option<SystemTimes>,
    nvml: Option<Nvml>,
    pdh: Option<GpuCounters>,
}

impl Default for Sensors {
    fn default() -> Self {
        Self::new()
    }
}

impl Sensors {
    pub fn new() -> Sensors {
        let nvml = Nvml::load();
        let pdh = if nvml.is_none() {
            GpuCounters::open()
        } else {
            None
        };
        Sensors {
            last_cpu: system_times(),
            nvml,
            pdh,
        }
    }

    /// CPU load since the last call, 0..=1.
    pub fn cpu(&mut self) -> Option<f64> {
        let now = system_times()?;
        let load = self.last_cpu.and_then(|before| cpu_load(before, now));
        self.last_cpu = Some(now);
        load
    }

    pub fn ram(&self) -> Option<Usage> {
        let mut m = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        // SAFETY: dwLength set as the call requires.
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
            return None;
        }
        Some(Usage {
            used: m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
            total: m.ullTotalPhys,
        })
    }

    pub fn gpu(&mut self) -> GpuReading {
        if let Some(n) = &self.nvml {
            return n.read();
        }
        GpuReading {
            load: self.pdh.as_mut().and_then(GpuCounters::load),
            ..GpuReading::default()
        }
    }
}

fn ticks(f: FILETIME) -> u64 {
    (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
}

fn system_times() -> Option<SystemTimes> {
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut idle, mut kernel, mut user) = (z, z, z);
    // SAFETY: plain out-parameters.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some(SystemTimes {
        idle: ticks(idle),
        kernel: ticks(kernel),
        user: ticks(user),
    })
}

// ---- NVML ----------------------------------------------------------------------------------

type NvmlDevice = *mut std::ffi::c_void;

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type Init = unsafe extern "C" fn() -> i32;
type HandleByIndex = unsafe extern "C" fn(u32, *mut NvmlDevice) -> i32;
type Utilization = unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> i32;
type Temperature = unsafe extern "C" fn(NvmlDevice, i32, *mut u32) -> i32;
type MemoryInfo = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;

/// NVIDIA's management library, loaded from System32 at run time (it is there with every
/// NVIDIA driver), for the first NVIDIA GPU.
struct Nvml {
    module: HMODULE,
    device: NvmlDevice,
    utilization: Utilization,
    temperature: Temperature,
    memory: MemoryInfo,
    shutdown: Shutdown,
}

macro_rules! proc {
    ($m:expr, $name:literal, $t:ty) => {{
        // SAFETY: the name is NUL-terminated; the address is that export, whose C signature
        // is `$t` in NVML's header.
        let p = unsafe { GetProcAddress($m, concat!($name, "\0").as_ptr()) }?;
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(p) }
    }};
}

impl Nvml {
    fn load() -> Option<Nvml> {
        let name: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        // SAFETY: System32 only, so no planted copy beside the exe is loaded.
        let module = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return None;
        }
        let make = || -> Option<Nvml> {
            let init = proc!(module, "nvmlInit_v2", Init);
            let by_index = proc!(module, "nvmlDeviceGetHandleByIndex_v2", HandleByIndex);
            let utilization = proc!(module, "nvmlDeviceGetUtilizationRates", Utilization);
            let temperature = proc!(module, "nvmlDeviceGetTemperature", Temperature);
            let memory = proc!(module, "nvmlDeviceGetMemoryInfo", MemoryInfo);
            let shutdown = proc!(module, "nvmlShutdown", Shutdown);
            // SAFETY: NVML's documented calls.
            unsafe {
                if init() != 0 {
                    return None;
                }
                let mut device = std::ptr::null_mut();
                if by_index(0, &mut device) != 0 {
                    shutdown();
                    return None;
                }
                Some(Nvml {
                    module,
                    device,
                    utilization,
                    temperature,
                    memory,
                    shutdown,
                })
            }
        };
        let nvml = make();
        if nvml.is_none() {
            // SAFETY: loaded above, nothing of it kept.
            unsafe { windows_sys::Win32::Foundation::FreeLibrary(module) };
        }
        nvml
    }

    fn read(&self) -> GpuReading {
        // SAFETY: NVML's documented calls on the device it gave.
        unsafe {
            let mut u = NvmlUtilization::default();
            let load = ((self.utilization)(self.device, &mut u) == 0)
                .then(|| f64::from(u.gpu.min(100)) / 100.0);
            let mut t = 0u32;
            // NVML_TEMPERATURE_GPU = 0.
            let temp = ((self.temperature)(self.device, 0, &mut t) == 0).then_some(f64::from(t));
            let mut m = NvmlMemory::default();
            let vram = ((self.memory)(self.device, &mut m) == 0 && m.total > 0).then_some(Usage {
                used: m.used,
                total: m.total,
            });
            GpuReading { load, temp, vram }
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: initialised in `load`.
        unsafe {
            (self.shutdown)();
            windows_sys::Win32::Foundation::FreeLibrary(self.module);
        }
    }
}

// ---- PDH -----------------------------------------------------------------------------------

/// Windows' GPU counters: the 3D engines' utilization, summed per GPU as Task Manager does.
struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl GpuCounters {
    fn open() -> Option<GpuCounters> {
        let path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage\0"
            .encode_utf16()
            .collect();
        let mut query = std::ptr::null_mut();
        let mut counter = std::ptr::null_mut();
        // SAFETY: PDH's documented calls; handles are closed in Drop.
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query);
        }
        Some(GpuCounters { query, counter })
    }

    fn load(&mut self) -> Option<f64> {
        // SAFETY: PDH's two-call pattern for a counter array.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            );
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                items,
            ) != 0
            {
                return None;
            }
            let items = std::slice::from_raw_parts(items, count as usize);
            // Per process and engine: sum them all, per GPU it would be the same for one GPU.
            let sum: f64 = items
                .iter()
                .map(|i| i.FmtValue.Anonymous.doubleValue)
                .filter(|v| v.is_finite())
                .sum();
            Some((sum / 100.0).clamp(0.0, 1.0))
        }
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        // SAFETY: opened in `open`.
        unsafe { PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_ram_read_on_any_pc() {
        let mut s = Sensors::new();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let cpu = s.cpu();
        assert!(cpu.is_none_or(|c| (0.0..=1.0).contains(&c)));
        let ram = s.ram().unwrap();
        assert!(ram.total > 0 && ram.used <= ram.total);
    }

    #[test]
    fn gpu_readings_are_in_range_when_present() {
        let g = Sensors::new().gpu();
        assert!(g.load.is_none_or(|l| (0.0..=1.0).contains(&l)));
        assert!(g.temp.is_none_or(|t| (0.0..=130.0).contains(&t)));
    }
}
