//! The desktop layer, as 0.1.4's `DesktopWindows` and `DesktopLayer`: Explorer's desktop
//! windows (Progman and the icon list), and putting a window on the desktop: no taskbar
//! button, owned by Progman so it always sits just above the desktop, kept at the bottom, and
//! frosted with the accent blur the taskbar uses (Windows 11's own backdrops go solid when a
//! window isn't active, and a nook rarely is).

// An `HWND` is a handle that Windows checks, not memory this code reads.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use nookery_core::appearance::AccentMode;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetParent, GetWindowLongPtrW, HWND_BOTTOM,
    RegisterWindowMessageW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOWPOS, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    WindowFromPoint,
};
use windows_sys::core::{BOOL, w};

/// Explorer's desktop window, found again on every call (Explorer may have restarted).
pub fn progman() -> HWND {
    unsafe { FindWindowW(w!("Progman"), std::ptr::null()) }
}

/// The desktop's icon list view (`SysListView32` under `SHELLDLL_DefView`). It lives under
/// Progman, or under a `WorkerW` once a wallpaper slideshow has run. Null if not found.
pub fn icon_list() -> HWND {
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        if class_of(hwnd) != "WorkerW" {
            return 1;
        }
        // SAFETY: `data` is the `&mut HWND` passed below, alive for the enumeration.
        let found = unsafe { &mut *(data as *mut HWND) };
        *found = unsafe {
            FindWindowExW(
                hwnd,
                std::ptr::null_mut(),
                w!("SHELLDLL_DefView"),
                std::ptr::null(),
            )
        };
        BOOL::from(found.is_null())
    }

    unsafe {
        let mut def_view = FindWindowExW(
            progman(),
            std::ptr::null_mut(),
            w!("SHELLDLL_DefView"),
            std::ptr::null(),
        );
        if def_view.is_null() {
            EnumWindows(Some(each), &mut def_view as *mut HWND as LPARAM);
        }
        if def_view.is_null() {
            return std::ptr::null_mut();
        }
        FindWindowExW(
            def_view,
            std::ptr::null_mut(),
            w!("SysListView32"),
            std::ptr::null(),
        )
    }
}

/// Hides or shows the desktop's icons. Not persistent: restarting Explorer always brings them
/// back. False when the icon list wasn't found.
pub fn set_icons_visible(visible: bool) -> bool {
    let list = icon_list();
    if list.is_null() {
        return false;
    }
    unsafe { ShowWindow(list, if visible { SW_SHOW } else { SW_HIDE }) };
    true
}

/// True for the desktop's icon list: a `SysListView32` whose parent is `SHELLDLL_DefView`.
pub fn is_icon_list(hwnd: HWND) -> bool {
    !hwnd.is_null()
        && class_of(hwnd) == "SysListView32"
        && class_of(unsafe { GetParent(hwnd) }) == "SHELLDLL_DefView"
}

/// True for the desktop itself: its icon list, or, while quick-hide has hidden that list, the
/// windows behind it (`SHELLDLL_DefView`, Progman, or a `WorkerW`). False for any app window,
/// the taskbar or a nook.
pub fn is_desktop_surface(hwnd: HWND) -> bool {
    !hwnd.is_null()
        && (is_icon_list(hwnd)
            || matches!(
                class_of(hwnd).as_str(),
                "SHELLDLL_DefView" | "Progman" | "WorkerW"
            ))
}

/// True when the desktop (rather than an app) has the focus.
pub fn desktop_has_focus() -> bool {
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_null() && matches!(class_of(fg).as_str(), "Progman" | "WorkerW")
}

/// True when the pointer is over the desktop's icons or background (not a window or a nook).
pub fn pointer_over_desktop() -> bool {
    let mut p = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return false;
    }
    is_icon_list(unsafe { WindowFromPoint(p) })
}

pub(crate) fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Broadcast when Explorer (re)starts; windows owned by the old desktop must be attached again.
pub fn taskbar_created_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// No taskbar button; owned by the desktop (owned windows always sit above their owner, so
/// this keeps the window just above the desktop); then to the bottom.
pub fn attach(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (ex | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize),
        );
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, progman() as isize);
    }
    send_to_bottom(hwnd);
}

pub fn send_to_bottom(hwnd: HWND) {
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
}

/// For `WM_WINDOWPOSCHANGING`: any z-order change becomes "bottom", so focus never lifts the
/// window over apps. A change that leaves the z-order alone (`SWP_NOZORDER`) stays as it is.
pub fn keep_at_bottom(pos: &mut WINDOWPOS) {
    if pos.flags & SWP_NOZORDER == 0 {
        pos.hwndInsertAfter = HWND_BOTTOM;
    }
}

/// True when apps use the dark theme (`AppsUseLightTheme` is 0), as 0.1.4 read it.
pub fn is_dark() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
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

/// The tint 0.1.4 lays over the blur: almost-transparent black. The nook draws its own tint.
pub const GLASS_TINT: u32 = 0x0100_0000;

/// DWM's corner for a nook whose look rounds by `radius` DIPs: the small one (4 px) for a
/// look sharper than 6, else the usual (8 px). DWM clips the blur to its corner, so a look
/// rounder than it (Glass, 12) shows a sliver of blur past its corners, and one a little
/// sharper (Minimal, 6) a sliver of unblurred wallpaper inside them.
pub fn corner_for(radius: f32) -> DWM_WINDOW_CORNER_PREFERENCE {
    if radius < 6.0 {
        DWMWCP_ROUNDSMALL
    } else {
        DWMWCP_ROUND
    }
}

/// Frosted glass, rounded corners and a frame that matches light or dark mode (0.1.4's
/// `ApplyGlass`): the look's `accent`, or the plain blur while the window is `moving` (acrylic
/// makes a dragged window trail behind the pointer), with DWM's `corner` (see
/// [`corner_for`]). `tint` (ARGB) is laid over the blur.
pub fn apply_glass(
    hwnd: HWND,
    dark: bool,
    tint: u32,
    accent: AccentMode,
    corner: DWM_WINDOW_CORNER_PREFERENCE,
    moving: bool,
) {
    let acrylic = accent == AccentMode::Acrylic && !moving;
    unsafe {
        let d = i32::from(dark);
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const d).cast(),
            4,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corner).cast(),
            4,
        );
        let none = DWMSBT_NONE; // no system backdrop competing with the accent blur
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            (&raw const none).cast(),
            4,
        );

        // AccentPolicy.GradientColor is AABBGGRR.
        let abgr =
            (tint & 0xFF00_0000) | ((tint & 0xFF) << 16) | (tint & 0xFF00) | ((tint >> 16) & 0xFF);
        let mut policy = AccentPolicy {
            accent_state: if acrylic {
                ACCENT_ENABLE_ACRYLICBLURBEHIND
            } else {
                ACCENT_ENABLE_BLURBEHIND
            },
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
