//! Monitors, the system DPI scale and each monitor's own DPI.
//!
//! Layout units are 0.1.4's: physical pixels divided by the **system** DPI scale, so an
//! imported 0.1.4 layout lands where it was. Nookery runs Per-Monitor v2 (from its manifest),
//! so the OS reports physical pixels; windows then draw at their own monitor's DPI.

use nookery_core::model::{Display, Rect};
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromRect,
};
use windows_sys::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor,
    GetDpiForSystem, GetThreadDpiAwarenessContext, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows_sys::core::BOOL;

/// The DPI Windows means by 100%.
const BASE_DPI: f64 = 96.0;

/// Physical pixels per layout unit: the system DPI over 96, at least 1.
pub fn system_scale() -> f64 {
    (f64::from(unsafe { GetDpiForSystem() }) / BASE_DPI).max(1.0)
}

/// Every monitor, in layout units (`scale` physical pixels each). Empty while Windows
/// reports none, as it briefly can during a display change: callers keep their rectangles.
pub fn current(scale: f64) -> Vec<Display> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<MONITORINFOEXW>` passed below, alive for the call.
        let found = unsafe { &mut *(data as *mut Vec<MONITORINFOEXW>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe {
            GetMonitorInfoW(
                monitor,
                &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
            )
        } != 0
        {
            found.push(info);
        }
        1
    }

    let mut found: Vec<MONITORINFOEXW> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(each),
            &mut found as *mut Vec<MONITORINFOEXW> as LPARAM,
        );
    }
    found
        .iter()
        .map(|info| {
            let len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            Display {
                id: String::from_utf16_lossy(&info.szDevice[..len]),
                bounds: from_px(info.monitorInfo.rcMonitor, scale),
                work_area: from_px(info.monitorInfo.rcWork, scale),
                is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            }
        })
        .collect()
}

/// The DPI of the monitor a rectangle (in physical pixels) is mostly on, or the nearest one
/// if it is on none. 96 if Windows can't say.
pub fn monitor_dpi(rect_px: RECT) -> u32 {
    let monitor = unsafe { MonitorFromRect(&rect_px, MONITOR_DEFAULTTONEAREST) };
    let (mut x, mut y) = (0u32, 0u32);
    let hr = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    if hr < 0 || x == 0 { BASE_DPI as u32 } else { x }
}

/// Whether this thread runs Per-Monitor v2, as Nookery's manifest asks.
pub fn is_per_monitor_v2() -> bool {
    unsafe {
        AreDpiAwarenessContextsEqual(
            GetThreadDpiAwarenessContext(),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        ) != 0
    }
}

/// A layout rectangle in physical pixels, each edge rounded to the nearest pixel, halves
/// upwards on both sides of zero so a rectangle keeps its size wherever it is.
pub fn to_px(r: Rect, scale: f64) -> RECT {
    let px = |v: f64| (v * scale + 0.5).floor() as i32;
    RECT {
        left: px(r.x),
        top: px(r.y),
        right: px(r.right()),
        bottom: px(r.bottom()),
    }
}

/// A physical-pixel rectangle in layout units.
pub fn from_px(r: RECT, scale: f64) -> Rect {
    Rect {
        x: f64::from(r.left) / scale,
        y: f64::from(r.top) / scale,
        width: f64::from(r.right - r.left) / scale,
        height: f64::from(r.bottom - r.top) / scale,
    }
}
