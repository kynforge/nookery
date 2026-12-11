//! The notification-area icon (0.1.4's `TrayIcon`): Nookery's flat glyph, white on a dark
//! taskbar and near-black on a light one (`nookery.rc`'s [`IDI_TRAY_DARK`] and
//! [`IDI_TRAY_LIGHT`]), sized for the tray's DPI, and swapped when the taskbar's theme
//! changes ([`Tray::theme_changed`]). Its clicks
//! arrive at the app's hidden window as `message`; the app shows the menu (see `menus`). One-off
//! failures appear as its notifications ([`Tray::notify`]), never as dialogs: the main
//! process shows none. Its windows (Settings, Welcome, Tidy) are the UI process's.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_NONE, NIIF_RESPECT_QUIET_TIME, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON, IDI_APPLICATION, LoadIconW};

const ID: u32 = 1;
/// `nookery.rc`'s tray glyphs: near-black, for a light taskbar, and white, for a dark one.
pub const IDI_TRAY_LIGHT: u16 = 2;
pub const IDI_TRAY_DARK: u16 = 3;

/// Whether the taskbar is light: `SystemUsesLightTheme`, the taskbar's own theme (not the
/// apps' theme). Dark, Windows 11's default, if it can't be read.
pub fn taskbar_is_light() -> bool {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: NUL-terminated names and a DWORD-sized out value.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    read == 0 && value != 0
}

/// Development builds: an icon's colour bitmap (its size and bits) hashed (FNV-1a) into a
/// positive number, never 0 or -1. 1 if it can't be read. `tests/app.rs` hashes the same way.
#[cfg(debug_assertions)]
pub fn icon_fingerprint(icon: HICON) -> isize {
    use windows_sys::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetBitmapBits, GetObjectW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};
    let mut info: ICONINFO = unsafe { std::mem::zeroed() };
    // SAFETY: an icon handle and an out struct; the bitmaps it makes are deleted below.
    if unsafe { GetIconInfo(icon, &mut info) } == 0 {
        return 1;
    }
    let mut bitmap: BITMAP = unsafe { std::mem::zeroed() };
    let mut bits = Vec::new();
    // SAFETY: the icon's own bitmaps, read into buffers of their size.
    unsafe {
        let got = GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as i32,
            (&mut bitmap as *mut BITMAP).cast(),
        );
        if got != 0 {
            bits = vec![0u8; (bitmap.bmWidthBytes * bitmap.bmHeight).max(0) as usize];
            GetBitmapBits(info.hbmColor, bits.len() as i32, bits.as_mut_ptr().cast());
        }
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let size = [bitmap.bmWidth.to_le_bytes(), bitmap.bmHeight.to_le_bytes()].concat();
    for b in size.iter().chain(&bits) {
        hash = (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    ((hash >> 2) as isize).max(2)
}

/// The tray glyph for the taskbar's theme, at the tray's size for the system DPI. Windows'
/// own application icon (not to be destroyed) if it can't be loaded.
fn load_glyph(light: bool) -> (HICON, bool) {
    let id = if light { IDI_TRAY_LIGHT } else { IDI_TRAY_DARK };
    let mut icon: HICON = std::ptr::null_mut();
    // SAFETY: this exe's module, an integer resource id, an out handle.
    let loaded = unsafe {
        LoadIconMetric(
            GetModuleHandleW(std::ptr::null()),
            id as usize as *const u16,
            LIM_SMALL,
            &mut icon,
        )
    };
    if loaded >= 0 && !icon.is_null() {
        (icon, true)
    } else {
        (
            unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
            false,
        )
    }
}

/// Whether this process has an icon in the notification area (for the test messages).
static ADDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this process has an icon in the notification area now.
#[cfg(debug_assertions)]
pub fn any_added() -> bool {
    ADDED.load(std::sync::atomic::Ordering::SeqCst)
}

pub struct Tray {
    hwnd: HWND,
    message: u32,
    tip: String,
    added: bool,
    /// The glyph shown, whether it's ours to destroy, and whether it's the light taskbar's.
    icon: HICON,
    owned: bool,
    light: bool,
}

impl Tray {
    /// Adds the icon. If the taskbar isn't there yet, [`add`](Self::add) again when Explorer
    /// broadcasts `TaskbarCreated`.
    pub fn new(hwnd: HWND, message: u32, tip: &str) -> Tray {
        let light = taskbar_is_light();
        let (icon, owned) = load_glyph(light);
        let mut tray = Tray {
            hwnd,
            message,
            tip: tip.to_owned(),
            added: false,
            icon,
            owned,
            light,
        };
        tray.add();
        tray
    }

    /// Adds the icon (again, after Explorer restarted: the new taskbar has none).
    pub fn add(&mut self) {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = self.message;
        data.hIcon = self.icon;
        fill(&mut data.szTip, &self.tip);
        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
        ADDED.store(self.added, std::sync::atomic::Ordering::SeqCst);
    }

    /// A notification from the icon (0.1.4's `Notify`), quiet while Windows' quiet time or
    /// Focus asks for it. Nothing shows if the icon couldn't be added.
    pub fn notify(&self, title: &str, body: &str) {
        if !self.added {
            return;
        }
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_NONE | NIIF_RESPECT_QUIET_TIME;
        fill(&mut data.szInfoTitle, title);
        fill(&mut data.szInfo, body);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// `WM_SETTINGCHANGE`: the glyph follows the taskbar's theme.
    pub fn theme_changed(&mut self) {
        self.set_taskbar_light(taskbar_is_light());
    }

    /// Shows the glyph for a light (`true`) or dark taskbar.
    pub fn set_taskbar_light(&mut self, light: bool) {
        if light == self.light {
            return;
        }
        let (icon, owned) = load_glyph(light);
        let old = std::mem::replace(&mut self.icon, icon);
        let old_owned = std::mem::replace(&mut self.owned, owned);
        self.light = light;
        if self.added {
            let mut data = self.data();
            data.uFlags = NIF_ICON;
            data.hIcon = self.icon;
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
        if old_owned {
            unsafe { DestroyIcon(old) };
        }
    }

    /// A fingerprint of the glyph shown now (for the test messages: an icon handle can't be
    /// read from another process).
    #[cfg(debug_assertions)]
    pub fn icon_fingerprint(&self) -> isize {
        icon_fingerprint(self.icon)
    }

    pub fn remove(&mut self) {
        if self.added {
            let data = self.data();
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            self.added = false;
            ADDED.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ID,
            ..Default::default()
        }
    }
}

/// Copies `text` into a fixed field, cut short to leave its terminating zero.
fn fill(field: &mut [u16], text: &str) {
    let room = field.len().saturating_sub(1);
    for (slot, c) in field.iter_mut().zip(text.encode_utf16().take(room)) {
        *slot = c;
    }
}

/// Windows' own words for a Win32 error code (`FormatMessageW`, as `std` asks for them), for a
/// notification's body.
pub fn error_text(code: u32) -> String {
    let text = std::io::Error::from_raw_os_error(code as i32).to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].trim_end().to_owned(),
        None => text,
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
        if self.owned {
            unsafe { DestroyIcon(self.icon) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_text_is_windows_words_without_the_code() {
        let text = error_text(2);
        assert!(!text.is_empty());
        assert!(!text.contains("os error"), "{text}");
    }

    #[test]
    fn fill_leaves_room_for_the_terminating_zero() {
        let mut field = [0u16; 4];
        fill(&mut field, "abcdef");
        assert_eq!(field, [b'a' as u16, b'b' as u16, b'c' as u16, 0]);
    }
}
