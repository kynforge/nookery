//! The notification-area icon (0.1.4's `TrayIcon`): a small built-in icon for now. Its clicks
//! arrive at the app's hidden window as `message`; the app shows the menu (see `menus`).

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

const ID: u32 = 1;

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
        for (slot, c) in data.szTip.iter_mut().zip(self.tip.encode_utf16().take(127)) {
            *slot = c;
        }
        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
    }

    pub fn remove(&mut self) {
        if self.added {
            let data = self.data();
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            self.added = false;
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

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
    }
}
