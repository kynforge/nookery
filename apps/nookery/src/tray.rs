//! The notification-area icon (0.1.4's `TrayIcon`): a small built-in icon for now. Its clicks
//! arrive at the app's hidden window as `message`; the app shows the menu (see `menus`). One-off
//! failures appear as its notifications ([`Tray::notify`]), never as dialogs.
//!
//! The one dialog is "Tidy my desktop…" from the tray or a nook's menu: a task dialog
//! ([`ask`]) until the UI plan's Tidy window replaces it.

use crate::commands::{Ask, TidyChoice};
use std::cell::Cell;
use windows_sys::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows_sys::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TDF_ALLOW_DIALOG_CANCELLATION, TDN_CREATED, TDN_DESTROYED,
    TaskDialogIndirect,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_NONE, NIIF_RESPECT_QUIET_TIME, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDI_APPLICATION, LoadIconW, PostMessageW, SetForegroundWindow, WM_CLOSE,
};
use windows_sys::core::HRESULT;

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
        fill(&mut data.szTip, &self.tip);
        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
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

thread_local! {
    /// The task dialog [`ask`] shows, while it's open.
    static OPEN_DIALOG: Cell<usize> = const { Cell::new(0) };
}

/// The task dialog [`ask`] shows, while it's open.
pub fn open_dialog() -> Option<HWND> {
    match OPEN_DIALOG.with(Cell::get) {
        0 => None,
        h => Some(h as HWND),
    }
}

/// Closes the open task dialog, if any, as its Close button would.
pub fn close_dialog() {
    if let Some(dialog) = open_dialog() {
        // SAFETY: posting to a window that has gone fails harmlessly.
        unsafe { PostMessageW(dialog, WM_CLOSE, 0, 0) };
    }
}

/// Shows a task dialog owned by `owner` (never shown, so the dialog centres on the screen)
/// and waits for a button: its own modal loop, so call it with the app not borrowed. None
/// when it was closed some other way.
pub fn ask(owner: HWND, ask: &Ask) -> Option<TidyChoice> {
    unsafe extern "system" fn callback(
        hwnd: HWND,
        msg: u32,
        _: WPARAM,
        _: LPARAM,
        _: isize,
    ) -> HRESULT {
        match msg as i32 {
            TDN_CREATED => {
                OPEN_DIALOG.with(|d| d.set(hwnd as usize));
                // Chosen from the tray or a nook's menu, so this process may take the front.
                unsafe { SetForegroundWindow(hwnd) };
            }
            TDN_DESTROYED => OPEN_DIALOG.with(|d| d.set(0)),
            _ => {}
        }
        S_OK
    }

    let title = wide("Nookery");
    let heading = wide(&ask.heading);
    let body = wide(&ask.body);
    let labels: Vec<Vec<u16>> = ask.buttons.iter().map(|(_, l)| wide(l)).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> = ask
        .buttons
        .iter()
        .zip(&labels)
        .map(|((choice, _), label)| TASKDIALOG_BUTTON {
            nButtonID: choice.id(),
            pszButtonText: label.as_ptr(),
        })
        .collect();
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: title.as_ptr(),
        pszMainInstruction: heading.as_ptr(),
        pszContent: body.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ask.buttons.first().map_or(0, |(c, _)| c.id()),
        pfCallback: Some(callback),
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: every pointer in `config` outlives the call.
    let hr = unsafe {
        TaskDialogIndirect(
            &config,
            &mut pressed,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    OPEN_DIALOG.with(|d| d.set(0));
    if hr != S_OK {
        crate::log::report("Couldn't show the Tidy dialog.", Some(hr as u32));
        return None;
    }
    TidyChoice::from_id(pressed)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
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
