//! The notification-area icon (0.1.4's `TrayIcon`): a small built-in icon for now. Its clicks
//! arrive at the app's hidden window as `message`; the app shows the menu (see `menus`). One-off
//! failures appear as its notifications ([`Tray::notify`]), never as dialogs: the main
//! process shows none. Its windows (Settings, Welcome, Tidy) are the UI process's.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_NONE, NIIF_RESPECT_QUIET_TIME, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

const ID: u32 = 1;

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
}

impl Tray {
    /// Adds the icon. If the taskbar isn't there yet, [`add`](Self::add) again when Explorer
    /// broadcasts `TaskbarCreated`.
    pub fn new(hwnd: HWND, message: u32, tip: &str) -> Tray {
        let mut tray = Tray {
            hwnd,
            message,
            tip: tip.to_owned(),
            added: false,
        };
        tray.add();
        tray
    }

    /// Adds the icon (again, after Explorer restarted: the new taskbar has none).
    pub fn add(&mut self) {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = self.message;
        data.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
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
