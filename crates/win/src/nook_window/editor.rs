//! The rename editor: a small popup owned by the nook, holding one `EDIT` control, placed over
//! an item's label or the title, as Explorer does (a layered window can't show child windows).
//!
//! The editor never finishes itself: Enter, Esc and losing the focus each post
//! [`WM_NOOK_EDIT`] to the nook (`wParam` 1 to save, 0 to cancel; `lParam` the editor's serial),
//! once, and the nook reads the text and destroys the editor from its own message loop. So the
//! edit control is never destroyed from inside one of its own messages, and a message from an
//! editor that has already gone (its serial no longer matches) is ignored.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor,
    SetTextColor,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_REPLACESEL, EM_SETLIMITTEXT, EM_SETSEL};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EN_KILLFOCUS, ES_AUTOHSCROLL, ES_AUTOVSCROLL,
    ES_CENTER, ES_LEFT, ES_MULTILINE, GW_OWNER, GWLP_USERDATA, GetClientRect, GetForegroundWindow,
    GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HWND_TOPMOST, IsWindow,
    IsWindowVisible, MoveWindow, PostMessageW, RegisterClassExW, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT, WM_KEYDOWN,
    WM_NCDESTROY, WM_SETFONT, WM_USER, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows_sys::core::w;

/// Sent (posted) to the nook when its editor is done: `wParam` 1 saves, 0 cancels; `lParam`
/// is the editor's serial.
pub(super) const WM_NOOK_EDIT: u32 = WM_USER + 4;

const CLASS: windows_sys::core::PCWSTR = w!("Nookery.NookEditor");
const EDIT_ID: usize = 1;
const SUBCLASS_ID: usize = 1;
const VK_RETURN: WPARAM = 0x0D;
const VK_ESCAPE: WPARAM = 0x1B;
/// The most a name may hold (a file name's 255), and a title.
pub(super) const NAME_LIMIT: usize = 255;
pub(super) const TITLE_LIMIT: usize = 128;

/// What is being renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// The item at this path, whose label showed `shown`.
    Item {
        path: String,
        shown: String,
    },
    Title,
}

/// One open editor. It has no `Drop`: the nook closes it with [`Editor::close`], and a nook
/// destroyed meanwhile takes its owned popup with it.
pub(super) struct Editor {
    pub popup: HWND,
    pub edit: HWND,
    pub target: Target,
    pub serial: usize,
}

/// What the popup keeps, behind `GWLP_USERDATA`; freed on `WM_NCDESTROY`.
struct Data {
    serial: usize,
    /// Done (or being closed): nothing more is posted.
    closing: bool,
    font: HFONT,
    brush: HBRUSH,
    text: COLORREF,
    back: COLORREF,
}

fn register_class() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_proc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class) != 0
    })
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16
}

impl Editor {
    /// Makes the editor over `at` (screen pixels), owned by `owner`, holding `text` all
    /// selected. Shown only if `show` (a hidden nook's editor stays hidden); the caller gives
    /// it the focus with [`focus`](Self::focus). The font is Segoe UI 12, or 13 SemiBold for a
    /// title, at `dpi`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        owner: HWND,
        target: Target,
        text: &str,
        at: RECT,
        dpi: u32,
        dark: bool,
        serial: usize,
        show: bool,
    ) -> Option<Editor> {
        if !register_class() {
            return None;
        }
        let title = target == Target::Title;
        let popup = unsafe {
            CreateWindowExW(
                // Above everything, so the nook pinned to the bottom can't pull it down.
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                std::ptr::null(),
                WS_POPUP | WS_BORDER,
                at.left,
                at.top,
                (at.right - at.left).max(1),
                (at.bottom - at.top).max(1),
                owner,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if popup.is_null() {
            return None;
        }
        let s = f64::from(dpi.max(1)) / 96.0;
        let (size, weight) = if title {
            (13.0, FW_SEMIBOLD)
        } else {
            (12.0, FW_NORMAL)
        };
        let font = unsafe {
            CreateFontW(
                -((size * s).round() as i32),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Segoe UI"),
            )
        };
        let (fore, back) = if dark {
            (rgb(0xFF, 0xFF, 0xFF), rgb(0x2B, 0x2B, 0x2B))
        } else {
            (rgb(0x1A, 0x1A, 0x1A), rgb(0xFF, 0xFF, 0xFF))
        };
        let data = Box::new(Data {
            serial,
            closing: false,
            font,
            brush: unsafe { CreateSolidBrush(back) },
            text: fore,
            back,
        });
        unsafe { SetWindowLongPtrW(popup, GWLP_USERDATA, Box::into_raw(data) as isize) };

        let style = if title {
            ES_LEFT | ES_AUTOHSCROLL
        } else {
            ES_MULTILINE | ES_CENTER | ES_AUTOVSCROLL
        };
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { GetClientRect(popup, &mut client) };
        let edit = unsafe {
            CreateWindowExW(
                0,
                w!("EDIT"),
                wide.as_ptr(),
                WS_CHILD | WS_VISIBLE | style as u32,
                0,
                0,
                client.right.max(1),
                client.bottom.max(1),
                popup,
                EDIT_ID as _,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if edit.is_null() {
            unsafe { DestroyWindow(popup) };
            return None;
        }
        unsafe {
            SetWindowSubclass(edit, Some(edit_proc), SUBCLASS_ID, 0);
            SendMessageW(edit, WM_SETFONT, font as WPARAM, 0);
            let limit = if title { TITLE_LIMIT } else { NAME_LIMIT };
            SendMessageW(edit, EM_SETLIMITTEXT, limit, 0);
            SendMessageW(edit, EM_SETSEL, 0, -1);
            if show {
                ShowWindow(popup, SW_SHOW);
            }
        }
        Some(Editor {
            popup,
            edit,
            target,
            serial,
        })
    }

    /// Brings the editor forward and gives it the keyboard focus (only one on screen). False
    /// when Windows wouldn't make it the foreground window: an editor that can't be typed in
    /// should go, unsaved.
    pub(super) fn focus(&self) -> bool {
        focus(self.popup, self.edit)
    }

    pub(super) fn has_focus(&self) -> bool {
        unsafe { GetFocus() == self.edit }
    }

    pub(super) fn text(&self) -> String {
        let n = unsafe { GetWindowTextLengthW(self.edit) }.max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = unsafe { GetWindowTextW(self.edit, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }

    /// The selection, as UTF-16 offsets.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub(super) fn selection(&self) -> (u32, u32) {
        let (mut from, mut to) = (0u32, 0u32);
        unsafe {
            SendMessageW(
                self.edit,
                EM_GETSEL,
                &mut from as *mut u32 as WPARAM,
                &mut to as *mut u32 as LPARAM,
            )
        };
        (from, to)
    }

    /// Puts the editor over `at` (screen pixels).
    pub(super) fn place(&self, at: RECT) {
        unsafe {
            SetWindowPos(
                self.popup,
                std::ptr::null_mut(),
                at.left,
                at.top,
                (at.right - at.left).max(1),
                (at.bottom - at.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(self.popup, &mut client);
            MoveWindow(
                self.edit,
                0,
                0,
                client.right.max(1),
                client.bottom.max(1),
                1,
            );
        }
    }

    /// Destroys the editor, posting nothing more.
    pub(super) fn close(self) {
        if unsafe { IsWindow(self.popup) } == 0 {
            return;
        }
        if let Some(data) = data_of(self.popup) {
            data.closing = true;
        }
        unsafe { DestroyWindow(self.popup) };
    }
}

/// See [`Editor::focus`]: true for a hidden editor, which has nothing to focus.
pub(super) fn focus(popup: HWND, edit: HWND) -> bool {
    #[cfg(debug_assertions)]
    let mode = FOCUS_FOR_TESTS.with(std::cell::Cell::get);
    #[cfg(debug_assertions)]
    if mode == FocusForTests::Refuse {
        return false;
    }
    if unsafe { IsWindowVisible(popup) } == 0 {
        return true;
    }
    #[cfg(debug_assertions)]
    if mode == FocusForTests::Lenient {
        unsafe {
            SetWindowPos(
                popup,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            SetForegroundWindow(popup);
            // Refused or not (the user is busy elsewhere), the editor stays and holds the
            // focus within this thread.
            SetFocus(edit);
        }
        return true;
    }
    unsafe {
        SetWindowPos(
            popup,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        SetForegroundWindow(popup);
        SetFocus(edit);
        GetForegroundWindow() == popup
    }
}

/// How [`focus`] treats Windows' answer, for tests (development builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusForTests {
    /// As in use: an editor Windows won't bring forward goes, unsaved.
    Real,
    /// An editor Windows won't bring forward stays, its edit control focused within the
    /// thread: for sandbox runs while the user works in another app.
    Lenient,
    /// Windows refuses every time, even for a hidden editor.
    Refuse,
}

#[cfg(debug_assertions)]
thread_local! {
    pub(super) static FOCUS_FOR_TESTS: std::cell::Cell<FocusForTests> =
        const { std::cell::Cell::new(FocusForTests::Real) };
}

fn data_of<'a>(popup: HWND) -> Option<&'a mut Data> {
    let p = unsafe { GetWindowLongPtrW(popup, GWLP_USERDATA) } as *mut Data;
    // SAFETY: set in `open` to a leaked `Box<Data>`, cleared and freed on `WM_NCDESTROY`; only
    // this thread's window procedures and the nook (same thread) touch it.
    unsafe { p.as_mut() }
}

/// Tells the nook the editor is done, once.
fn done(popup: HWND, save: bool) {
    let Some(data) = data_of(popup) else {
        return;
    };
    if data.closing {
        return;
    }
    data.closing = true;
    let owner = unsafe { GetWindow(popup, GW_OWNER) };
    unsafe {
        PostMessageW(
            owner,
            WM_NOOK_EDIT,
            WPARAM::from(save),
            data.serial as LPARAM,
        )
    };
}

unsafe extern "system" fn popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND if (wparam >> 16) as u32 == EN_KILLFOCUS => {
            done(hwnd, true);
            return 0;
        }
        WM_CTLCOLOREDIT => {
            if let Some(data) = data_of(hwnd) {
                let hdc = wparam as HDC;
                unsafe {
                    SetTextColor(hdc, data.text);
                    SetBkColor(hdc, data.back);
                }
                return data.brush as LRESULT;
            }
        }
        WM_NCDESTROY => {
            let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut Data;
            if !p.is_null() {
                // SAFETY: the `Box<Data>` leaked in `open`, taken back once.
                let data = unsafe { Box::from_raw(p) };
                unsafe {
                    DeleteObject(data.font);
                    DeleteObject(data.brush);
                }
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Enter saves and Esc cancels; their characters (and Ctrl+Enter's) never reach the control.
unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_KEYDOWN if wparam == VK_RETURN || wparam == VK_ESCAPE => {
            let popup = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetParent(hwnd) };
            done(popup, wparam == VK_RETURN);
            return 0;
        }
        WM_CHAR if matches!(wparam, 0x0A | 0x0D | 0x1B) => return 0,
        // Ctrl+A selects everything (a multi-line edit control only beeps).
        WM_CHAR if wparam == 0x01 => {
            unsafe { SendMessageW(hwnd, EM_SETSEL, 0, -1) };
            return 0;
        }
        // Ctrl+Backspace deletes the word before the caret, as in Explorer.
        WM_CHAR if wparam == 0x7F => {
            delete_word_before(hwnd);
            return 0;
        }
        WM_NCDESTROY => {
            unsafe { RemoveWindowSubclass(hwnd, Some(edit_proc), id) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Deletes the selection, or else the word before the caret with the spaces after it.
fn delete_word_before(edit: HWND) {
    let (mut from, mut to) = (0u32, 0u32);
    unsafe {
        SendMessageW(
            edit,
            EM_GETSEL,
            &mut from as *mut u32 as WPARAM,
            &mut to as *mut u32 as LPARAM,
        )
    };
    if from == to {
        let n = unsafe { GetWindowTextLengthW(edit) }.max(0) as usize;
        let mut text = vec![0u16; n + 1];
        let got = unsafe { GetWindowTextW(edit, text.as_mut_ptr(), text.len() as i32) };
        text.truncate(got.max(0) as usize);
        let caret = (to as usize).min(text.len());
        let space = |c: u16| char::from_u32(u32::from(c)).is_some_and(char::is_whitespace);
        let mut start = caret;
        while start > 0 && space(text[start - 1]) {
            start -= 1;
        }
        while start > 0 && !space(text[start - 1]) {
            start -= 1;
        }
        unsafe { SendMessageW(edit, EM_SETSEL, start, caret as LPARAM) };
    }
    let nothing = [0u16];
    unsafe { SendMessageW(edit, EM_REPLACESEL, 1, nothing.as_ptr() as LPARAM) };
}
