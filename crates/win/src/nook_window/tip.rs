//! The tooltip: one tracked `TOOLTIPS_CLASS` window per nook, made the first time it shows.
//! The nook decides when (900 ms resting on an item, as 0.1.4's `InitialShowDelay`) and what.

use std::sync::Once;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::UI::Controls::{
    ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TOOLTIPS_CLASSW, TTF_ABSOLUTE,
    TTF_TRACK, TTM_ADDTOOLW, TTM_SETMAXTIPWIDTH, TTM_TRACKACTIVATE, TTM_TRACKPOSITION,
    TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, SendMessageW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// How long the pointer rests before a tooltip shows.
pub const DELAY_MS: u32 = 900;
const MAX_WIDTH_PX: isize = 640;

#[derive(Default)]
pub(super) struct Tip {
    hwnd: Option<HWND>,
    shown: bool,
    /// The text the tool points at; kept alive while the tooltip may read it.
    text: Vec<u16>,
}

impl Tip {
    fn info(&mut self, owner: HWND) -> TTTOOLINFOW {
        TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_TRACK | TTF_ABSOLUTE,
            hwnd: owner,
            uId: 1,
            lpszText: self.text.as_mut_ptr(),
            ..Default::default()
        }
    }

    fn window(&mut self, owner: HWND) -> Option<HWND> {
        if let Some(h) = self.hwnd {
            return Some(h);
        }
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_WIN95_CLASSES,
            };
            InitCommonControlsEx(&icc);
        });
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                TOOLTIPS_CLASSW,
                std::ptr::null(),
                WS_POPUP | TTS_NOPREFIX | TTS_ALWAYSTIP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                owner, // owned by the nook, so it goes when the nook does
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        self.text = vec![0];
        let info = self.info(owner);
        unsafe {
            SendMessageW(hwnd, TTM_ADDTOOLW, 0, &info as *const TTTOOLINFOW as LPARAM);
            SendMessageW(hwnd, TTM_SETMAXTIPWIDTH, 0, MAX_WIDTH_PX);
        }
        self.hwnd = Some(hwnd);
        Some(hwnd)
    }

    /// Shows `text` with its top-left at `at` (screen pixels).
    pub(super) fn show(&mut self, owner: HWND, text: &str, at: POINT) {
        let Some(hwnd) = self.window(owner) else {
            return;
        };
        self.text = text.encode_utf16().chain(std::iter::once(0)).collect();
        let info = self.info(owner);
        let pos = ((at.y as u16 as u32) << 16 | at.x as u16 as u32) as LPARAM;
        unsafe {
            SendMessageW(
                hwnd,
                TTM_UPDATETIPTEXTW,
                0,
                &info as *const TTTOOLINFOW as LPARAM,
            );
            SendMessageW(hwnd, TTM_TRACKPOSITION, 0, pos);
            SendMessageW(
                hwnd,
                TTM_TRACKACTIVATE,
                1,
                &info as *const TTTOOLINFOW as LPARAM,
            );
        }
        self.shown = true;
    }

    pub(super) fn hide(&mut self, owner: HWND) {
        if !self.shown {
            return;
        }
        self.shown = false;
        if let Some(hwnd) = self.hwnd {
            let info = self.info(owner);
            unsafe {
                SendMessageW(
                    hwnd,
                    TTM_TRACKACTIVATE,
                    0,
                    &info as *const TTTOOLINFOW as LPARAM,
                )
            };
        }
    }
}
