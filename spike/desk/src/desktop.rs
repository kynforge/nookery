//! The desktop layer, as 0.1.4's `DesktopLayer`: no taskbar button, owned by `Progman`, kept at the bottom, and
//! frosted with the accent blur the taskbar uses (Windows 11's own backdrops go solid when a window isn't active).

use std::ffi::c_void;
use windows::core::w;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    Graphics::Dwm::{
        DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    },
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    UI::WindowsAndMessaging::{
        FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, HWND_BOTTOM, RegisterWindowMessageW, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WINDOWPOS, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    },
};

/// Explorer's desktop window.
pub fn progman() -> HWND {
    unsafe { FindWindowW(w!("Progman").0, std::ptr::null()) }
}

/// Broadcast when Explorer (re)starts; windows owned by the old desktop must be attached again.
pub fn taskbar_created_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated").0) }
}

/// No taskbar button; owned by the desktop, so it always sits just above it; then to the bottom.
pub fn attach(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize));
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, progman() as isize);
    }
    send_to_bottom(hwnd);
}

pub fn send_to_bottom(hwnd: HWND) {
    unsafe { SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

/// Call from `WM_WINDOWPOSCHANGING`: any z-order change becomes "bottom", so focus never lifts the window over apps.
///
/// # Safety
/// `lparam` must be the `WINDOWPOS` pointer of a `WM_WINDOWPOSCHANGING` message.
pub unsafe fn keep_at_bottom(lparam: LPARAM) {
    let pos = unsafe { &mut *(lparam as *mut WINDOWPOS) };
    if pos.flags & SWP_NOZORDER == 0 {
        pos.hwndInsertAfter = HWND_BOTTOM;
    }
}

/// True when apps use the dark theme (0.1.4 reads the same value).
pub fn is_dark() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").0,
            w!("AppsUseLightTheme").0,
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    err == 0 && value == 0
}

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: i32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct CompositionData {
    attribute: i32,
    data: *mut c_void,
    size_of_data: usize,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetWindowCompositionAttribute(hwnd: HWND, data: *mut CompositionData) -> i32;
}

const WCA_ACCENT_POLICY: i32 = 19;
const ACCENT_ENABLE_BLURBEHIND: i32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;

/// Frosted glass, rounded corners and a frame that matches light or dark mode, as 0.1.4's `ApplyGlass`: acrylic, or the
/// plain blur while the window is dragged. `tint` (ARGB) is laid over the blur; 0.1.4 passes almost-transparent black
/// and draws the tint itself, and so does this.
pub fn apply_glass(hwnd: HWND, dark: bool, tint: u32, acrylic: bool) {
    unsafe {
        let d = i32::from(dark);
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&raw const d).cast(), 4);
        let corner = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const corner).cast(), 4);
        let none = DWMSBT_NONE; // no system backdrop competing with the accent blur
        DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, (&raw const none).cast(), 4);

        // AccentPolicy.GradientColor is AABBGGRR.
        let abgr = (tint & 0xFF00_0000) | ((tint & 0xFF) << 16) | (tint & 0xFF00) | ((tint >> 16) & 0xFF);
        let mut policy = AccentPolicy {
            accent_state: if acrylic { ACCENT_ENABLE_ACRYLICBLURBEHIND } else { ACCENT_ENABLE_BLURBEHIND },
            accent_flags: 0,
            gradient_color: abgr,
            animation_id: 0,
        };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: (&raw mut policy).cast(),
            size_of_data: size_of::<AccentPolicy>(),
        };
        SetWindowCompositionAttribute(hwnd, &mut data);
    }
}
