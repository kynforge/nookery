//! The helper's side of the shell lane: its hidden owner window, Explorer's right-click menu
//! and the verbs Nookery's own menu lines run. Ported from 0.1.4's `ShellContextMenu.cs` and
//! `ShellFileOps.cs` (`OpenWith`, `Properties`, `ShortcutTarget`), and the spike's `shell.rs`.
//!
//! Everything here runs in the helper process only, on its one STA thread (OLE initialised),
//! never in the main process: Explorer's menu loads other apps' shell add-ons.

use super::protocol::{Extra, MAX_EXTRA_ID, MenuOutcome, Verb};
use std::cell::{Cell, RefCell};
use std::iter;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use windows::Win32::Foundation::{HWND as WinHwnd, LPARAM as WinLparam, POINT as WinPoint};
use windows::Win32::Foundation::{LRESULT as WinLresult, WPARAM as WinWparam};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IBindCtx, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_CANRENAME, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3, ILFree,
    IShellFolder, IShellLinkW, SHBindToParent, SHOpenFolderAndSelectItems, SHParseDisplayName,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::HMENU as WinHmenu;
use windows::core::{HSTRING, Interface, PCSTR, PCWSTR, PSTR};
use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
    GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOP_FILEPATH, SHObjectProperties,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    EndMenu, EnumWindows, GetWindowThreadProcessId, InsertMenuW, IsWindowVisible, MF_BYPOSITION,
    MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, SW_SHOWNORMAL, SetForegroundWindow,
    SetMenuDefaultItem, TPM_NOANIMATION, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    WM_DRAWITEM, WM_ENDSESSION, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// Explorer's commands get ids from here up; Nookery's own lines are below.
const FIRST_SHELL_ID: u32 = 1000;
const LAST_SHELL_ID: u32 = 0x7FFF;
/// `CMIC_MASK_UNICODE`: the `…W` members of `CMINVOKECOMMANDINFOEX` are filled in.
const CMIC_MASK_UNICODE: u32 = 0x4000;
/// `ERROR_CANCELLED` as an HRESULT.
const CANCELLED_HR: u32 = 0x8007_04C7;

/// The main process, which may take the focus when a menu hands back a choice that needs it.
static PARENT: AtomicU32 = AtomicU32::new(0);

/// Records the main process's id (`--parent <pid>`).
pub(super) fn set_parent(pid: u32) {
    PARENT.store(pid, Ordering::Relaxed);
}

/// Lets the main process take the focus, before a reply that needs it (Rename, an extra).
fn hand_focus_back() {
    let pid = PARENT.load(Ordering::Relaxed);
    if pid != 0 {
        // SAFETY: no preconditions.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}

// ---- the owner window ----------------------------------------------------------------------

/// The menu being shown on this thread: the interfaces its messages go to.
struct Active {
    menu2: Option<IContextMenu2>,
    menu3: Option<IContextMenu3>,
    shown: bool,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    extras: usize,
}

thread_local! {
    static OWNER: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

const OWNER_CLASS: &str = "NookeryShellHostOwner";

/// Set when Windows ends the session, or closes the app to update or restart it (Restart
/// Manager's `WM_ENDSESSION`): the helper stops serving and exits, whatever it has open.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Whether Windows has asked the helper to end (see [`ENDING`]).
pub(super) fn ending() -> bool {
    ENDING.load(Ordering::SeqCst)
}

/// This thread's hidden owner window (`WS_POPUP`, `WS_EX_TOOLWINDOW`, never shown), made when
/// the helper starts. Explorer's menus, dialogs and Properties sheets are owned by it, and it
/// answers Windows' request to end (`WM_ENDSESSION`).
pub(super) fn owner() -> HWND {
    let existing = OWNER.with(Cell::get);
    if !existing.is_null() {
        return existing;
    }
    let class = wide(OWNER_CLASS);
    // SAFETY: the class and window are this module's; the strings live for the calls.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let info = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(owner_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        // Fails harmlessly when already registered (a second thread, in tests).
        RegisterClassExW(&info);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        )
    };
    OWNER.with(|o| o.set(hwnd));
    hwnd
}

unsafe extern "system" fn owner_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Windows is signing out, or closing the app for an update or a restart, and waits for the
    // process to go: the helper's loop sees the flag and returns. A menu open now ends first.
    if msg == WM_ENDSESSION && wparam != 0 {
        ENDING.store(true, Ordering::SeqCst);
        // SAFETY: ends this thread's menu, if one is open.
        unsafe { EndMenu() };
        return 0;
    }
    #[cfg(feature = "measure")]
    if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_TIMER
        && wparam == crate::measure::MENU_CLOSE_TIMER
    {
        // SAFETY: this thread's own window; ending a menu that has gone is no matter.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, wparam);
            windows_sys::Win32::UI::WindowsAndMessaging::EndMenu();
        }
        return 0;
    }
    #[cfg(debug_assertions)]
    if let Some(result) = test::on_message(hwnd, msg, wparam)
        .or_else(|| super::file_ops::test::on_message(msg, wparam))
    {
        return result;
    }
    if let Some(result) = forward(hwnd, msg, wparam, lparam) {
        return result;
    }
    // SAFETY: the default procedure, for this window's own message.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Passes the open menu's owner-drawn and submenu messages to Explorer's handler
/// (`IContextMenu3`, else `IContextMenu2`), as `ShellContextMenu.HandleMessage` did. `Some`
/// when handled.
#[cfg_attr(
    not(any(debug_assertions, feature = "measure")),
    allow(unused_variables)
)]
fn forward(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        return None;
    }
    // Take what's needed out first: the handlers may send messages back to this window.
    let (menu2, menu3) = ACTIVE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let active = guard.as_mut()?;
        if msg == WM_INITMENUPOPUP && !active.shown {
            active.shown = true;
            #[cfg(feature = "measure")]
            {
                crate::measure::stamp("menu shown");
                if let Some(ms) = crate::measure::menu_close_ms() {
                    // SAFETY: the owner window is this thread's.
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(
                            hwnd,
                            crate::measure::MENU_CLOSE_TIMER,
                            ms,
                            None,
                        )
                    };
                }
            }
            #[cfg(debug_assertions)]
            test::menu_shown(hwnd, active.extras);
        }
        Some((active.menu2.clone(), active.menu3.clone()))
    })?;
    let (w, l) = (WinWparam(wparam), WinLparam(lparam));
    if let Some(m3) = menu3 {
        let mut result = WinLresult(0);
        // SAFETY: forwards this window's message as received.
        return unsafe { m3.HandleMenuMsg2(msg, w, l, Some(&mut result)) }
            .ok()
            .map(|()| result.0);
    }
    // SAFETY: as above.
    // IContextMenu2 has no way to return WM_MENUCHAR's result: leave that one to the default.
    if msg == WM_MENUCHAR {
        return None;
    }
    let handled = menu2.is_some_and(|m2| unsafe { m2.HandleMenuMsg(msg, w, l) }.is_ok());
    handled.then_some(if msg == WM_INITMENUPOPUP { 0 } else { 1 })
}

/// Whether any top-level window of this process is visible (a Properties sheet, a dialog):
/// the helper doesn't exit while one is.
pub(super) fn has_visible_window() -> bool {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> i32 {
        let mut pid = 0;
        // SAFETY: `hwnd` comes from EnumWindows; `found` points at the caller's bool.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
                *(found as *mut bool) = true;
                return 0;
            }
        }
        1
    }
    let mut found = false;
    // SAFETY: `found` outlives the call.
    unsafe { EnumWindows(Some(each), (&raw mut found) as LPARAM) };
    found
}

/// The count behind the helper's process reference (`SHCreateThreadRef`), which shell add-ons
/// take to keep the process alive while they finish work (a copy started from the menu, a
/// Properties sheet's thread).
static PROCESS_REFS: AtomicI32 = AtomicI32::new(0);
/// The count with only the helper's own references on it.
static OWN_REFS: AtomicI32 = AtomicI32::new(i32::MAX);

/// Makes the process reference shell add-ons take (`SHCreateThreadRef`, then
/// `SHSetInstanceExplorer`), as Explorer and other hosts of them do. Keep what it returns
/// for the life of the helper.
pub(super) fn process_ref() -> Option<windows::core::IUnknown> {
    use windows::Win32::UI::Shell::{SHCreateThreadRef, SHSetInstanceExplorer};
    let mut unknown = None;
    // SAFETY: the count is a static, so it outlives the object that counts on it.
    unsafe { SHCreateThreadRef(PROCESS_REFS.as_ptr(), &mut unknown) }.ok()?;
    let unknown: windows::core::IUnknown = unknown?;
    // SAFETY: a live object; the shell keeps it as the process reference.
    unsafe { SHSetInstanceExplorer(&unknown) };
    OWN_REFS.store(PROCESS_REFS.load(Ordering::SeqCst), Ordering::SeqCst);
    Some(unknown)
}

/// Whether the helper should stay past its idle time or its input's end: a top-level window
/// of its own is visible, or a shell add-on holds the process reference. Never once Windows
/// has asked it to end.
pub(super) fn should_stay() -> bool {
    !ending()
        && (PROCESS_REFS.load(Ordering::SeqCst) > OWN_REFS.load(Ordering::SeqCst)
            || has_visible_window())
}

// ---- Explorer's menu -----------------------------------------------------------------------

/// Items parsed for the shell, with their parent folder's `IContextMenu`.
struct Items {
    pidls: Vec<*mut ITEMIDLIST>,
    menu: Option<IContextMenu>,
}

impl Drop for Items {
    fn drop(&mut self) {
        self.menu = None;
        for &pidl in &self.pidls {
            // SAFETY: each came from SHParseDisplayName and is freed once.
            unsafe { ILFree(Some(pidl)) };
        }
    }
}

impl Items {
    /// `paths`, which must exist and share a folder, as their folder's `IContextMenu`.
    fn new(owner: HWND, paths: &[String]) -> Result<(Items, IContextMenu), u32> {
        let first = paths.first().ok_or(ERROR_INVALID_PARAMETER)?;
        let folder_of = |p: &str| {
            Path::new(p)
                .parent()
                .map(|f| f.to_string_lossy().to_lowercase())
        };
        for p in paths {
            check(p)?;
            if folder_of(p) != folder_of(first) {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        let mut items = Items {
            pidls: Vec::with_capacity(paths.len()),
            menu: None,
        };
        for p in paths {
            let mut pidl: *mut ITEMIDLIST = ptr::null_mut();
            // SAFETY: `pidl` is live; freed by `items`.
            unsafe {
                SHParseDisplayName(
                    &HSTRING::from(p.as_str()),
                    None::<&IBindCtx>,
                    &mut pidl,
                    0,
                    None,
                )
            }
            .map_err(|e| code(&e))?;
            items.pidls.push(pidl);
        }
        let mut children = Vec::with_capacity(paths.len());
        let mut parent: Option<IShellFolder> = None;
        for &pidl in &items.pidls {
            let mut child: *mut ITEMIDLIST = ptr::null_mut();
            // SAFETY: `pidl` is live; `child` points into it and isn't freed on its own.
            let folder: IShellFolder =
                unsafe { SHBindToParent(pidl, Some(&mut child)) }.map_err(|e| code(&e))?;
            children.push(child.cast_const());
            parent.get_or_insert(folder);
        }
        let parent = parent.ok_or(ERROR_INVALID_PARAMETER)?;
        // SAFETY: the children are live while `items` is.
        let menu: IContextMenu = unsafe { parent.GetUIObjectOf(WinHwnd(owner), &children, None) }
            .map_err(|e| code(&e))?;
        items.menu = Some(menu.clone());
        Ok((items, menu))
    }
}

/// A popup menu, destroyed when dropped.
struct Popup(windows_sys::Win32::UI::WindowsAndMessaging::HMENU);

impl Popup {
    fn new() -> Result<Popup, u32> {
        // SAFETY: no preconditions.
        let h = unsafe { CreatePopupMenu() };
        if h.is_null() {
            Err(last_error())
        } else {
            Ok(Popup(h))
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: the menu is ours.
        unsafe { DestroyMenu(self.0) };
    }
}

fn query(menu: &IContextMenu, popup: &Popup, pos: u32, flags: u32) -> Result<(), u32> {
    // SAFETY: the popup is live.
    let hr = unsafe {
        menu.QueryContextMenu(WinHmenu(popup.0), pos, FIRST_SHELL_ID, LAST_SHELL_ID, flags)
    };
    if hr.is_err() {
        Err(hr.0 as u32)
    } else {
        Ok(())
    }
}

/// Explorer's menu for `paths` at `at` (physical screen pixels), with `extras` on top and
/// then a separator: `ShellContextMenu.Show`. Explorer's own commands are run here, except
/// Rename, which Nookery does itself.
pub(super) fn show(
    paths: &[String],
    at: (i32, i32),
    extended: bool,
    extras: &[Extra],
) -> Result<MenuOutcome, u32> {
    let owner = owner();
    let (_items, menu) = Items::new(owner, paths)?;
    let popup = Popup::new()?;
    let mut pos = 0u32;
    for extra in extras.iter().filter(|e| (1..=MAX_EXTRA_ID).contains(&e.id)) {
        let text = wide(&extra.text);
        // SAFETY: the popup is live; `text` lives for the call.
        unsafe {
            InsertMenuW(
                popup.0,
                pos,
                MF_BYPOSITION | MF_STRING,
                usize::from(extra.id),
                text.as_ptr(),
            );
            if extra.default {
                SetMenuDefaultItem(popup.0, u32::from(extra.id), 0);
            }
        }
        pos += 1;
    }
    let shown_extras = pos as usize;
    if pos > 0 {
        // SAFETY: the popup is live.
        unsafe { InsertMenuW(popup.0, pos, MF_BYPOSITION | MF_SEPARATOR, 0, ptr::null()) };
        pos += 1;
    }
    let flags = CMF_NORMAL | CMF_CANRENAME | if extended { CMF_EXTENDEDVERBS } else { 0 };
    query(&menu, &popup, pos, flags)?;

    let menu3 = menu.cast::<IContextMenu3>().ok();
    let menu2 = if menu3.is_none() {
        menu.cast::<IContextMenu2>().ok()
    } else {
        None
    };
    ACTIVE.with(|cell| {
        *cell.borrow_mut() = Some(Active {
            menu2,
            menu3,
            shown: false,
            extras: shown_extras,
        })
    });
    // SAFETY: the owner window and the popup are live. Coming to the front first is what
    // makes the menu close on a click elsewhere; posting WM_NULL after is the documented
    // companion to that.
    // Submenus still fade in, which can leave them blank: see `menu_repaint`.
    let repaint = crate::menu_repaint::MenuRepaint::new();
    let chosen = unsafe {
        SetForegroundWindow(owner);
        let chosen = TrackPopupMenuEx(
            popup.0,
            // No fade-in: it could leave the menu blank until each item was hovered.
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION,
            at.0,
            at.1,
            owner,
            ptr::null(),
        ) as u32;
        PostMessageW(owner, WM_NULL, 0, 0);
        chosen
    };
    drop(repaint);
    ACTIVE.with(|cell| cell.borrow_mut().take());
    #[cfg(debug_assertions)]
    test::menu_closed(owner);

    if chosen == 0 {
        return Ok(MenuOutcome::Dismissed);
    }
    if chosen < FIRST_SHELL_ID {
        hand_focus_back();
        return Ok(MenuOutcome::Extra(chosen as u16));
    }
    let offset = chosen - FIRST_SHELL_ID;
    let folder = paths
        .first()
        .and_then(|p| Path::new(p).parent())
        .and_then(Path::to_str)
        .map(wide)
        .unwrap_or_else(|| vec![0]);
    if verb_of(&menu, offset).is_some_and(|v| v.eq_ignore_ascii_case("rename")) {
        hand_focus_back();
        return Ok(MenuOutcome::Rename);
    }
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE | modifier_keys(),
        hwnd: WinHwnd(owner),
        lpDirectoryW: PCWSTR(folder.as_ptr()),
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL,
        ptInvoke: WinPoint { x: at.0, y: at.1 },
        ..Default::default()
    };
    // SAFETY: `info` is live for the call and sized as the EX form its cbSize says.
    match unsafe { menu.InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>()) } {
        Ok(()) => Ok(MenuOutcome::Ran),
        Err(e) if e.code().0 as u32 == CANCELLED_HR => Ok(MenuOutcome::Ran),
        Err(e) => Err(code(&e)),
    }
}

/// `CMIC_MASK_SHIFT_DOWN` and `CMIC_MASK_CONTROL_DOWN` for the keys held as the command was
/// picked, as Explorer passes them.
fn modifier_keys() -> u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
    const CMIC_MASK_SHIFT_DOWN: u32 = 0x1000_0000;
    const CMIC_MASK_CONTROL_DOWN: u32 = 0x4000_0000;
    // SAFETY: no preconditions; the key state as of the message just handled.
    let down = |vk| unsafe { GetKeyState(i32::from(vk)) } < 0;
    let mut mask = 0;
    if down(VK_SHIFT) {
        mask |= CMIC_MASK_SHIFT_DOWN;
    }
    if down(VK_CONTROL) {
        mask |= CMIC_MASK_CONTROL_DOWN;
    }
    mask
}

/// The canonical verb of Explorer's command at `offset`, if it has one.
fn verb_of(menu: &IContextMenu, offset: u32) -> Option<String> {
    let mut buffer = [0u16; 128];
    // SAFETY: GCS_VERBW writes at most `buffer.len()` UTF-16 units.
    unsafe {
        menu.GetCommandString(
            offset as usize,
            GCS_VERBW,
            None,
            PSTR(buffer.as_mut_ptr().cast()),
            buffer.len() as u32,
        )
    }
    .ok()?;
    let len = buffer.iter().position(|&u| u == 0).unwrap_or(buffer.len());
    let verb = String::from_utf16_lossy(&buffer[..len]);
    (!verb.is_empty()).then_some(verb)
}

/// Builds Explorer's menu for `paths` into a fresh menu and throws it away, so the shell
/// add-ons it loads stay loaded and the next menu is quick.
pub(super) fn prepare(paths: &[String]) {
    let Ok((_items, menu)) = Items::new(owner(), paths) else {
        return;
    };
    if let Ok(popup) = Popup::new() {
        let _ = query(&menu, &popup, 0, CMF_NORMAL | CMF_CANRENAME);
    }
}

/// Development builds only, for tests: the canonical verbs on the top level of Explorer's
/// menu for `paths`.
#[cfg(debug_assertions)]
pub(super) fn verbs(paths: &[String]) -> Result<Vec<String>, u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};
    let (_items, menu) = Items::new(owner(), paths)?;
    let popup = Popup::new()?;
    query(&menu, &popup, 0, CMF_NORMAL)?;
    // SAFETY: the popup is live.
    let count = unsafe { GetMenuItemCount(popup.0) };
    let mut verbs = Vec::new();
    for i in 0..count.max(0) {
        // SAFETY: as above; a submenu's id is u32::MAX and falls outside the range.
        let id = unsafe { GetMenuItemID(popup.0, i) };
        if (FIRST_SHELL_ID..=LAST_SHELL_ID).contains(&id)
            && let Some(verb) = verb_of(&menu, id - FIRST_SHELL_ID)
        {
            verbs.push(verb);
        }
    }
    Ok(verbs)
}

// ---- verbs ---------------------------------------------------------------------------------

/// Runs `verb` on `path`, which must be absolute and exist.
///
/// - `RunAs` and `OpenWith`: `ShellExecuteExW` with `runas` or `openas`, in the item's own
///   folder. Cancelling at the admin prompt counts as success.
/// - `Properties`: Explorer's Properties sheet, owned by the helper's window.
/// - `ShowTarget`: a shortcut's target, selected in Explorer. The shortcut is read, never
///   resolved; a target that doesn't exist is `ERROR_FILE_NOT_FOUND`.
///
/// Runs in the helper process only.
#[doc(hidden)]
pub fn run_verb(path: &str, verb: Verb) -> Result<(), u32> {
    check(path)?;
    match verb {
        Verb::RunAs => execute(path, "runas"),
        Verb::OpenWith => execute(path, "openas"),
        Verb::Properties => {
            let (file, owner) = (wide(path), owner());
            // SAFETY: `file` lives for the call; no particular page.
            let ok = unsafe {
                SHObjectProperties(owner, SHOP_FILEPATH as u32, file.as_ptr(), ptr::null())
            };
            if ok != 0 {
                Ok(())
            } else {
                Err(nonzero(last_error(), ERROR_FILE_NOT_FOUND))
            }
        }
        Verb::ShowTarget => {
            let target = shortcut_target(path)?;
            if target.is_empty() || std::fs::symlink_metadata(&target).is_err() {
                return Err(ERROR_FILE_NOT_FOUND);
            }
            let mut pidl: *mut ITEMIDLIST = ptr::null_mut();
            // SAFETY: `pidl` is live and freed below.
            unsafe {
                SHParseDisplayName(
                    &HSTRING::from(target),
                    None::<&IBindCtx>,
                    &mut pidl,
                    0,
                    None,
                )
            }
            .map_err(|e| code(&e))?;
            // SAFETY: `pidl` is a full item id list; freed once.
            let shown = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
            unsafe { ILFree(Some(pidl)) };
            shown.map_err(|e| code(&e))
        }
    }
}

/// A shortcut's target path as stored, read with `IShellLinkW` and `IPersistFile::Load`,
/// without resolving it (resolving can search drives and show UI).
fn shortcut_target(path: &str) -> Result<String, u32> {
    // SAFETY: plain COM calls on this thread, which has COM (OLE) initialised.
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| code(&e))?;
        let file: IPersistFile = link.cast().map_err(|e| code(&e))?;
        file.Load(&HSTRING::from(path), STGM_READ)
            .map_err(|e| code(&e))?;
        let mut buffer = vec![0u16; 32_768];
        link.GetPath(&mut buffer, ptr::null_mut(), 0)
            .map_err(|e| code(&e))?;
        let len = buffer.iter().position(|&u| u == 0).unwrap_or(buffer.len());
        Ok(String::from_utf16_lossy(&buffer[..len]))
    }
}

fn execute(path: &str, verb: &str) -> Result<(), u32> {
    let (file, verb) = (wide(path), wide(verb));
    let folder = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .map(wide)
        .unwrap_or_else(|| vec![0]);
    // SAFETY: SHELLEXECUTEINFOW is plain data; all zeros is a valid value.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.hwnd = owner();
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpDirectory = folder.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info` and the strings it points to are live for the call.
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        return Ok(());
    }
    match last_error() {
        ERROR_CANCELLED => Ok(()), // "No" at the admin prompt
        code => Err(nonzero(code, ERROR_FILE_NOT_FOUND)),
    }
}

/// An absolute path that exists, or why not.
pub(super) fn check(path: &str) -> Result<(), u32> {
    if path.contains('\0') || !Path::new(path).is_absolute() {
        return Err(ERROR_INVALID_NAME);
    }
    if std::fs::symlink_metadata(path).is_err() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    Ok(())
}

/// A COM error as a Win32 error code where it wraps one, else the HRESULT's bits.
pub(super) fn code(e: &windows::core::Error) -> u32 {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

fn nonzero(code: u32, otherwise: u32) -> u32 {
    if code == 0 { otherwise } else { code }
}

fn last_error() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetLastError() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(iter::once(0)).collect()
}

// ---- test switches -------------------------------------------------------------------------

/// Development builds only: the switches the client's tests use.
///
/// - `NOOKERY_TEST_MENU_CLOSE_MS`: a menu ends itself (`EndMenu`) this long after it shows.
/// - `NOOKERY_TEST_LOG`: a folder; the helper appends lines (never paths or names) to
///   `shell-host-<pid>.log` in it.
/// - [`test_window`]: a plain visible window of the helper's own, for the exit rule.
#[cfg(debug_assertions)]
pub(super) mod test {
    use super::*;
    use std::io::Write;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, EndMenu, KillTimer, SetTimer, WM_TIMER, WS_EX_NOACTIVATE, WS_VISIBLE,
    };

    const TIMER_END_MENU: usize = 0x4E01;
    const TIMER_CLOSE_WINDOW: usize = 0x4E02;
    const WINDOW_CLASS: &str = "NookeryShellHostTestWindow";

    /// Appends `line` to this helper's test log, if there is one.
    pub fn log(line: &str) {
        let Some(folder) = std::env::var_os("NOOKERY_TEST_LOG") else {
            return;
        };
        // SAFETY: no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let path = Path::new(&folder).join(format!("shell-host-{pid}.log"));
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    pub fn menu_shown(owner: HWND, extras: usize) {
        log(&format!("menu shown with {extras} extras"));
        let ms = std::env::var("NOOKERY_TEST_MENU_CLOSE_MS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok());
        if let Some(ms) = ms {
            // SAFETY: the owner window is this thread's.
            unsafe { SetTimer(owner, TIMER_END_MENU, ms, None) };
        }
    }

    pub fn menu_closed(owner: HWND) {
        // SAFETY: as above; a timer that isn't set is no matter.
        unsafe { KillTimer(owner, TIMER_END_MENU) };
        log("menu closed");
    }

    pub fn on_message(hwnd: HWND, msg: u32, wparam: WPARAM) -> Option<LRESULT> {
        if msg == WM_TIMER && wparam == TIMER_END_MENU {
            // SAFETY: as above.
            unsafe {
                KillTimer(hwnd, TIMER_END_MENU);
                EndMenu();
            }
            return Some(0);
        }
        None
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TIMER && wparam == TIMER_CLOSE_WINDOW {
            // SAFETY: the window is this thread's own.
            unsafe {
                KillTimer(hwnd, TIMER_CLOSE_WINDOW);
                DestroyWindow(hwnd);
            }
            log("test window closed");
            return 0;
        }
        // SAFETY: the default procedure, for this window's own message.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Opens a plain visible window, 1 by 1 pixel and off screen, that never takes the focus
    /// and closes itself after `ms`.
    pub fn test_window(ms: u32) {
        let class = wide(WINDOW_CLASS);
        // SAFETY: the class and window are this module's; the strings live for the calls.
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let info = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassExW(&info);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                -32_000,
                -32_000,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if !hwnd.is_null() {
                SetTimer(hwnd, TIMER_CLOSE_WINDOW, ms, None);
                log("test window shown");
            }
        }
    }
}
