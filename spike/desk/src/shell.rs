//! The shell work the helper does: the Explorer right-click menu, an Explorer copy and the folder picker. The window
//! process uses the menu code too, but only with `--in-process-menu`, for the comparison in Step 3.
//!
//! The thread that calls these must be an STA, and its owner window's procedure must call [`on_message`] first, so the
//! menu's owner-drawn items, submenus and the automatic closing work.

use crate::measure::{self, Tag, log};
use std::{cell::RefCell, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::{HWND as WinHwnd, POINT as WinPoint},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IBindCtx},
            Ole::IOleWindow,
        },
        UI::{
            Shell::{
                CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, Common::ITEMIDLIST, FOF_ALLOWUNDO,
                FOF_NOCONFIRMMKDIR, FOS_PICKFOLDERS, FileOpenDialog, FileOperation, IContextMenu, IContextMenu2, IContextMenu3,
                IFileDialog, IFileOpenDialog, IFileOperation, IFileOperationProgressSink, IShellFolder, IShellItem, ILFree,
                SHBindToParent, SHCreateItemFromParsingName, SHParseDisplayName,
            },
            WindowsAndMessaging::HMENU as WinHmenu,
        },
    },
    core::{HRESULT, Interface, PCSTR, PCWSTR},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, EndMenu, GetMenuItemCount, IsWindowVisible, KillTimer, PostMessageW, SW_SHOWNORMAL,
        SetForegroundWindow, SetTimer, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP,
        WM_CLOSE, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL, WM_TIMER,
    },
};

/// Closes the menu this long after it first shows, in automatic runs (in place of a person pressing Esc).
const MENU_SHOWN_MS: u32 = 1_000;
/// Closes the picker once it has been visible this many checks in a row (3 s), in automatic runs.
const PICK_CHECK_MS: u32 = 250;
const PICK_VISIBLE_CHECKS: u32 = 12;
/// Gives up waiting for the picker to show after this many checks.
const PICK_MAX_CHECKS: u32 = 80;
const TIMER_END_MENU: usize = 0x4E01;
const TIMER_PICK: usize = 0x4E02;
/// `SEE_MASK_UNICODE`: the `…W` members of `CMINVOKECOMMANDINFOEX` are filled in.
const CMIC_MASK_UNICODE: u32 = 0x4000;
const ERROR_CANCELLED_HR: HRESULT = HRESULT(0x8007_04C7_u32 as i32);

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The menu being shown on this thread.
struct ActiveMenu {
    menu2: Option<IContextMenu2>,
    menu3: Option<IContextMenu3>,
    owner: HWND,
    t0: u64,
    auto: bool,
    tag: Tag,
    shown: bool,
}

/// The picker being shown on this thread, in an automatic run.
struct ActivePick {
    dialog: IFileDialog,
    checks: u32,
    visible: u32,
    shown: bool,
    closes: u32,
}

thread_local! {
    static MENU: RefCell<Option<ActiveMenu>> = const { RefCell::new(None) };
    static PICK: RefCell<Option<ActivePick>> = const { RefCell::new(None) };
}

/// Call first from the owner window's procedure. Forwards the menu's messages to the shell's handler
/// (`IContextMenu3`, else `IContextMenu2`), records `t1` at the first `WM_INITMENUPOPUP`, and runs the automatic
/// closing of the menu and the picker. `Some` means the message was handled.
pub fn on_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_TIMER if wparam == TIMER_END_MENU => {
            unsafe {
                KillTimer(hwnd, TIMER_END_MENU);
                EndMenu();
            }
            Some(0)
        }
        WM_TIMER if wparam == TIMER_PICK => {
            pick_check();
            Some(0)
        }
        WM_INITMENUPOPUP | WM_MENUCHAR => forward(msg, wparam, lparam),
        WM_DRAWITEM | WM_MEASUREITEM if wparam == 0 => forward(msg, wparam, lparam),
        _ => None,
    }
}

fn forward(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    // Take what's needed out of the state first: the handlers may send messages back to this window.
    let (menu2, menu3) = MENU.with(|cell| {
        let mut guard = cell.borrow_mut();
        let menu = guard.as_mut()?;
        if msg == WM_INITMENUPOPUP && !menu.shown {
            menu.shown = true;
            let delay_ms = measure::filetime_now().saturating_sub(menu.t0) as f64 / 10_000.0;
            measure::record(&menu.tag, "delay_ms", delay_ms);
            log(&format!("{} {}: menu shown {delay_ms:.1} ms after the right-click", menu.tag.op, menu.tag.label));
            if menu.auto {
                unsafe { SetTimer(menu.owner, TIMER_END_MENU, MENU_SHOWN_MS, None) };
            }
        }
        Some((menu.menu2.clone(), menu.menu3.clone()))
    })?;
    let (w, l) = (windows::Win32::Foundation::WPARAM(wparam), windows::Win32::Foundation::LPARAM(lparam));
    if let Some(m3) = menu3 {
        let mut result = windows::Win32::Foundation::LRESULT(0);
        return unsafe { m3.HandleMenuMsg2(msg, w, l, Some(&mut result)) }.ok().map(|()| result.0);
    }
    let handled = menu2.is_some_and(|m2| unsafe { m2.HandleMenuMsg(msg, w, l) }.is_ok());
    handled.then_some(if msg == WM_INITMENUPOPUP { 0 } else { 1 })
}

/// What a menu did.
pub struct MenuOutcome {
    /// Top-level entries.
    pub items: i32,
    /// The command picked (0 for none).
    pub command: u32,
    /// Whether this process could come to the front before the menu.
    pub foreground: bool,
    /// The invoked command's result, when one was invoked (never in automatic runs).
    pub invoked: Option<windows::core::Result<()>>,
}

/// Shows Explorer's menu for `path` at screen point `pt`, owned by `owner`: `SHParseDisplayName`, then the parent
/// folder's `IShellFolder::GetUIObjectOf` for an `IContextMenu`, `QueryContextMenu(CMF_NORMAL)` and
/// `TrackPopupMenuEx(TPM_RETURNCMD)`. `t0` is the right-click's `GetSystemTimePreciseAsFileTime`.
///
/// With `auto` the menu closes itself a second after it shows, and whatever comes back is ignored: no command is ever
/// invoked. Otherwise the picked command is invoked.
pub fn show_menu(owner: HWND, path: &Path, pt: POINT, t0: u64, auto: bool, tag: Tag) -> windows::core::Result<MenuOutcome> {
    let path = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(path.as_ptr()), None::<&IBindCtx>, &mut pidl, 0, None) }?;
    let result = menu_for(owner, pidl, pt, t0, auto, tag);
    unsafe { ILFree(Some(pidl)) };
    result
}

fn menu_for(owner: HWND, pidl: *mut ITEMIDLIST, pt: POINT, t0: u64, auto: bool, tag: Tag) -> windows::core::Result<MenuOutcome> {
    let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
    let folder: IShellFolder = unsafe { SHBindToParent(pidl, Some(&mut child)) }?;
    let menu: IContextMenu = unsafe { folder.GetUIObjectOf(WinHwnd(owner), &[child.cast_const()], None) }?;
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return Err(windows::core::Error::from_thread());
    }
    let queried = unsafe { menu.QueryContextMenu(WinHmenu(hmenu), 0, 1, 0x7FFF, CMF_NORMAL) }.ok();
    if let Err(e) = queried {
        unsafe { DestroyMenu(hmenu) };
        return Err(e);
    }
    measure::record(&tag, "at_query_ms", measure::filetime_now().saturating_sub(t0) as f64 / 10_000.0);
    let items = unsafe { GetMenuItemCount(hmenu) };
    let menu3 = menu.cast::<IContextMenu3>().ok();
    let menu2 = if menu3.is_none() { menu.cast::<IContextMenu2>().ok() } else { None };
    MENU.with(|cell| *cell.borrow_mut() = Some(ActiveMenu { menu2, menu3, owner, t0, auto, tag, shown: false }));

    let foreground = unsafe { SetForegroundWindow(owner) } != 0;
    let command = unsafe { TrackPopupMenuEx(hmenu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, owner, std::ptr::null()) } as u32;
    unsafe {
        PostMessageW(owner, WM_NULL, 0, 0);
        KillTimer(owner, TIMER_END_MENU);
    }
    MENU.with(|cell| cell.borrow_mut().take());

    let invoked = (!auto && command > 0).then(|| invoke(&menu, owner, command - 1, pt));
    unsafe { DestroyMenu(hmenu) };
    Ok(MenuOutcome { items, command, foreground, invoked })
}

/// Runs the picked command (its offset from `idCmdFirst`), as Explorer does.
fn invoke(menu: &IContextMenu, owner: HWND, offset: u32, pt: POINT) -> windows::core::Result<()> {
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
        hwnd: WinHwnd(owner),
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL,
        ptInvoke: WinPoint { x: pt.x, y: pt.y },
        ..Default::default()
    };
    unsafe { menu.InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>()) }
}

/// Copies `source` into `folder` (made if missing) with `IFileOperation::CopyItem` and `PerformOperations`, with
/// Explorer's progress window. Returns whether any operation was aborted.
pub fn copy(owner: HWND, source: &Path, folder: &Path) -> windows::core::Result<bool> {
    std::fs::create_dir_all(folder)?;
    let (source, folder) = (wide(source), wide(folder));
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOwnerWindow(WinHwnd(owner))?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR)?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(source.as_ptr()), None::<&IBindCtx>)?;
        let destination: IShellItem = SHCreateItemFromParsingName(PCWSTR(folder.as_ptr()), None::<&IBindCtx>)?;
        op.CopyItem(&item, &destination, PCWSTR::null(), None::<&IFileOperationProgressSink>)?;
        op.PerformOperations()?;
        Ok(op.GetAnyOperationsAborted()?.as_bool())
    }
}

/// What the picker did.
pub struct PickOutcome {
    /// In automatic runs: whether the dialog was seen visible before it was closed.
    pub shown: bool,
    /// What `Show` returned (`ERROR_CANCELLED` as an HRESULT when closed without a pick).
    pub hr: i32,
    /// In automatic runs: how many times `WM_CLOSE` was posted before `Show` returned.
    pub closes: u32,
}

/// Windows' folder picker, `IFileOpenDialog` with `FOS_PICKFOLDERS`. With `auto`, it closes itself once it has been
/// visible for three seconds.
pub fn pick(owner: HWND, auto: bool) -> windows::core::Result<PickOutcome> {
    let dialog: IFileOpenDialog = unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }?;
    unsafe { dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS) }?;
    if auto {
        let watch = ActivePick { dialog: dialog.cast()?, checks: 0, visible: 0, shown: false, closes: 0 };
        PICK.with(|cell| *cell.borrow_mut() = Some(watch));
        unsafe { SetTimer(owner, TIMER_PICK, PICK_CHECK_MS, None) };
    }
    let hr = match unsafe { dialog.Show(Some(WinHwnd(owner))) } {
        Ok(()) => 0,
        Err(e) => e.code().0,
    };
    unsafe { KillTimer(owner, TIMER_PICK) };
    let watch = PICK.with(|cell| cell.borrow_mut().take());
    let (shown, closes) = watch.map_or((false, 0), |w| (w.shown, w.closes));
    Ok(PickOutcome { shown, hr, closes })
}

/// A tick of the automatic picker: once its window has been visible for 3 s (or never shows), close it as a
/// person would, with `WM_CLOSE` (Cancel), again on each tick until `Show` returns. (`IFileDialog::Close` from a timer
/// returned S_OK but left the dialog open.)
fn pick_check() {
    PICK.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(watch) = guard.as_mut() else { return };
        watch.checks += 1;
        let window = watch.dialog.cast::<IOleWindow>().and_then(|w| unsafe { w.GetWindow() }).ok().filter(|h| !h.0.is_null());
        let visible = window.is_some_and(|h| unsafe { IsWindowVisible(h.0) } != 0);
        watch.visible = if visible { watch.visible + 1 } else { 0 };
        if watch.visible >= PICK_VISIBLE_CHECKS {
            watch.shown = true;
        }
        if watch.shown || watch.checks >= PICK_MAX_CHECKS {
            watch.closes += 1;
            match window {
                Some(h) => unsafe {
                    PostMessageW(h.0, WM_CLOSE, 0, 0);
                },
                None => {
                    let _ = unsafe { watch.dialog.Close(ERROR_CANCELLED_HR) };
                }
            }
        }
    });
}
