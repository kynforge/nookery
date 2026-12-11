//! The helper's side of the shell lane's file work: copies and moves with `IFileOperation`,
//! the Recycle Bin, and Windows' folder picker. Ported from 0.1.4's `ShellFileOps.cs`
//! (`Transfer`, `Recycle`) and `NookManager.CreateFolderView`, and the spike's `shell.rs`.
//!
//! Everything here runs in the helper process only, on its one STA thread, never in the main
//! process: `IFileOperation` and the picker load other apps' shell add-ons (copy hooks,
//! namespace extensions). Their dialogs are owned by the helper's hidden window.
//!
//! A delete never skips the Recycle Bin: no build passes `FOF_NOCONFIRMATION` or `FOF_NO_UI`
//! to one, except the development-build test switch, and that only for paths inside the
//! sandbox.

use super::menu::{check, code, owner};
use nookery_core::drops::parent_is;
use nookery_core::paths::same;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::HWND as WinHwnd;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IBindCtx,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_WANTNUKEWARNING, FOFX_NOMINIMIZEBOX,
    FOFX_RECYCLEONDELETE, FOFX_SHOWELEVATIONPROMPT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    FileOpenDialog, FileOperation, IFileOpenDialog, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, ILFree, IShellItem, SHCreateItemFromParsingName,
    SHCreateShellItemArrayFromIDLists, SHParseDisplayName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, implement};
use windows_sys::Win32::Foundation::ERROR_DIRECTORY;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`: the user cancelled.
const CANCELLED: u32 = 0x8007_04C7;
/// `COPYENGINE_E_USER_CANCELLED`: the user cancelled in Explorer's copy engine.
const USER_CANCELLED: u32 = 0x8027_0000;

fn cancelled(hr: u32) -> bool {
    hr == CANCELLED || hr == USER_CANCELLED
}

// ---- copies and moves ----------------------------------------------------------------------

/// Copies (`copy`) or moves `sources` into `folder`, as `ShellFileOps.Transfer` did, with one
/// `IFileOperation` owned by the helper's window: Explorer's progress, conflict and elevation
/// dialogs, and undo. A source already in `folder` is skipped, and so is one that's missing.
///
/// Returns what arrived directly in `folder`, under its final name: each item the operation
/// reports created there (`PostCopyItem` and `PostMoveItem` with success), which keeps "Keep
/// both" renames and skipped items right. A cancel or a failure part way returns what arrived
/// before it; an error comes back only when nothing arrived and the operation failed.
pub(super) fn transfer(sources: &[String], folder: &str, copy: bool) -> Result<Vec<String>, u32> {
    check(folder)?;
    if !std::path::Path::new(folder).is_dir() {
        return Err(ERROR_DIRECTORY);
    }
    let sources: Vec<&String> = sources
        .iter()
        .filter(|s| check(s).is_ok() && !parent_is(s, folder))
        .collect();
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    #[allow(unused_mut)]
    let mut flags = FOF_ALLOWUNDO | FOFX_SHOWELEVATIONPROMPT | FOFX_NOMINIMIZEBOX;
    #[cfg(debug_assertions)]
    if test::no_ui() {
        test::all_in_sandbox(&sources, std::slice::from_ref(&folder))?;
        flags |=
            windows::Win32::UI::Shell::FOF_NO_UI | windows::Win32::UI::Shell::FOF_RENAMEONCOLLISION;
    }

    let arrived = Arc::new(Mutex::new(Vec::new()));
    let sink: IFileOperationProgressSink = Arrivals {
        folder: folder.to_owned(),
        arrived: arrived.clone(),
    }
    .into();
    // SAFETY: plain COM calls on this thread, which has OLE initialised; every string and
    // item lives for its call.
    let result = unsafe {
        let op = operation(flags)?;
        let cookie = op.Advise(&sink).map_err(|e| code(&e))?;
        let destination = item(folder)?;
        for source in &sources {
            let source = item(source)?;
            let queued = if copy {
                op.CopyItem(&source, &destination, PCWSTR::null(), None)
            } else {
                op.MoveItem(&source, &destination, PCWSTR::null(), None)
            };
            queued.map_err(|e| code(&e))?;
        }
        #[cfg(debug_assertions)]
        test::transfer_started();
        let done = op.PerformOperations();
        let _ = op.Unadvise(cookie);
        done
    };
    let arrived = std::mem::take(&mut *arrived.lock().unwrap_or_else(|e| e.into_inner()));
    match result {
        Err(e) if cancelled(e.code().0 as u32) => Ok(arrived),
        Err(e) if arrived.is_empty() => Err(code(&e)),
        Err(_e) => {
            // Part of it arrived: the app claims that. The helper keeps no log of its own
            // (its client logs replies), so only development builds note the code.
            #[cfg(debug_assertions)]
            menu_log(&format!("transfer failed part way: 0x{:08X}", code(&_e)));
            Ok(arrived)
        }
        Ok(()) => Ok(arrived),
    }
}

#[cfg(debug_assertions)]
fn menu_log(line: &str) {
    super::menu::test::log(line);
}

/// A new `IFileOperation` owned by the helper's window, with `flags`.
///
/// # Safety
/// OLE must be initialised on this thread.
unsafe fn operation(flags: FILEOPERATION_FLAGS) -> Result<IFileOperation, u32> {
    // SAFETY: as the caller promises.
    unsafe {
        let op: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER).map_err(|e| code(&e))?;
        op.SetOwnerWindow(WinHwnd(owner())).map_err(|e| code(&e))?;
        op.SetOperationFlags(flags).map_err(|e| code(&e))?;
        Ok(op)
    }
}

/// `path` as a shell item.
fn item(path: &str) -> Result<IShellItem, u32> {
    // SAFETY: the string lives for the call.
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None::<&IBindCtx>) }
        .map_err(|e| code(&e))
}

/// A shell item's file system path.
fn path_of(item: &IShellItem) -> Option<String> {
    // SAFETY: the name is the shell's allocation, freed once here.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        path
    }
}

/// `COPYENGINE_S_MERGE`: a folder was merged into one of the same name.
const S_MERGE: i32 = 0x0027_0006;
/// `COPYENGINE_S_KEEP_BOTH`: the newcomer was kept under a new name.
const S_KEEP_BOTH: i32 = 0x0027_000C;
/// `COPYENGINE_S_DONT_PROCESS_CHILDREN`: the item was handled whole (a move on one drive,
/// which is a rename), so its contents needn't be.
const S_WHOLE: i32 = 0x0027_0008;

/// Whether a `PostCopyItem` or `PostMoveItem` result means the item is in the folder now:
/// `S_OK`, "Keep both", a folder merge, or an item moved whole (measured: a move on one drive
/// reports `S_DONT_PROCESS_CHILDREN`). Every other success code is a skip of some kind
/// (`COPYENGINE_S_USER_IGNORED`, `S_ALREADY_DONE`, `S_NOT_HANDLED` and so on), so the item
/// reported is one that was already there, never claimed as arrived.
fn counts_as_arrived(hr: HRESULT) -> bool {
    matches!(hr.0, 0 | S_MERGE | S_KEEP_BOTH | S_WHOLE)
}

/// Listens to an `IFileOperation` for items created directly in `folder`.
#[implement(IFileOperationProgressSink)]
struct Arrivals {
    folder: String,
    arrived: Arc<Mutex<Vec<String>>>,
}

impl Arrivals {
    fn note(&self, hr: HRESULT, created: Ref<IShellItem>) {
        if !counts_as_arrived(hr) {
            return;
        }
        let Some(path) = created.as_ref().and_then(path_of) else {
            return;
        };
        // Only what's directly in the folder (not a copied folder's contents), and still
        // there (a skipped item can be reported with the existing one).
        if !parent_is(&path, &self.folder) || std::fs::symlink_metadata(&path).is_err() {
            return;
        }
        let mut arrived = self.arrived.lock().unwrap_or_else(|e| e.into_inner());
        if !arrived.iter().any(|a| same(a, &path)) {
            arrived.push(path);
        }
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Arrivals_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _hr: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _name: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _name: &PCWSTR,
        _hr: HRESULT,
        _created: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        self.note(hr, created);
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        self.note(hr, created);
        Ok(())
    }
    fn PreDeleteItem(&self, _flags: u32, _item: Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _flags: u32,
        _item: Ref<IShellItem>,
        _hr: HRESULT,
        _created: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(
        &self,
        _flags: u32,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _flags: u32,
        _folder: Ref<IShellItem>,
        _name: &PCWSTR,
        _template: &PCWSTR,
        _attributes: u32,
        _hr: HRESULT,
        _item: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _total: u32, _so_far: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

// ---- the Recycle Bin -----------------------------------------------------------------------

/// Sends `paths` to the Recycle Bin, as `ShellFileOps.Recycle` did: one `DeleteItems` with
/// `FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO`, Windows' confirmation shown, and its warning before
/// anything the bin can't take would be deleted outright. Missing paths are left out.
///
/// `Ok(false)` when the user said no (which stops the whole operation, as in Explorer) or
/// cancelled part way; `Ok(true)` otherwise.
pub(super) fn recycle(paths: &[String]) -> Result<bool, u32> {
    #[allow(unused_mut)]
    let mut flags = FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING;
    #[cfg(debug_assertions)]
    {
        if test::recycle_cancels() {
            return Ok(false);
        }
        if test::recycle_holds() {
            menu_log("recycle held");
            std::thread::sleep(test::RECYCLE_HOLD);
        }
    }
    let paths: Vec<&String> = paths.iter().filter(|p| check(p).is_ok()).collect();
    #[cfg(debug_assertions)]
    if test::no_ui() {
        test::all_in_sandbox(&paths, &[])?;
        flags |= windows::Win32::UI::Shell::FOF_NO_UI;
    }
    if paths.is_empty() {
        return Ok(true);
    }
    let pidls = Pidls::parse(&paths)?;
    // SAFETY: plain COM calls on this thread, which has OLE initialised; the id lists live
    // while `pidls` does.
    let result = unsafe {
        let op = operation(flags)?;
        let items = SHCreateShellItemArrayFromIDLists(&pidls.as_const()).map_err(|e| code(&e))?;
        op.DeleteItems(&items).map_err(|e| code(&e))?;
        op.PerformOperations()
            .and_then(|()| op.GetAnyOperationsAborted())
    };
    match result {
        Ok(aborted) => Ok(!aborted.as_bool()),
        Err(e) if cancelled(e.code().0 as u32) => Ok(false),
        Err(e) => Err(code(&e)),
    }
}

/// Item id lists, freed when dropped.
struct Pidls(Vec<*mut ITEMIDLIST>);

impl Pidls {
    fn parse(paths: &[&String]) -> Result<Pidls, u32> {
        let mut pidls = Pidls(Vec::with_capacity(paths.len()));
        for path in paths {
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            // SAFETY: `pidl` is live; freed by `pidls`.
            unsafe {
                SHParseDisplayName(
                    &HSTRING::from(path.as_str()),
                    None::<&IBindCtx>,
                    &mut pidl,
                    0,
                    None,
                )
            }
            .map_err(|e| code(&e))?;
            pidls.0.push(pidl);
        }
        Ok(pidls)
    }

    fn as_const(&self) -> Vec<*const ITEMIDLIST> {
        self.0.iter().map(|&p| p.cast_const()).collect()
    }
}

impl Drop for Pidls {
    fn drop(&mut self) {
        for &pidl in &self.0 {
            // SAFETY: each came from SHParseDisplayName and is freed once.
            unsafe { ILFree(Some(pidl)) };
        }
    }
}

// ---- the folder picker ---------------------------------------------------------------------

/// Windows' folder picker (`IFileOpenDialog` with `FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM`)
/// with `title`, owned by the helper's window, as `NookManager.CreateFolderView` asked for a
/// folder. None when cancelled or when it fails.
pub(super) fn pick_folder(title: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    if let Some(folder) = test::picked() {
        return Some(folder);
    }
    if title.contains('\0') {
        return None;
    }
    // SAFETY: plain COM calls on this thread, which has OLE initialised; the title lives for
    // its call.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        let title = HSTRING::from(title);
        dialog.SetTitle(&title).ok()?;
        #[cfg(debug_assertions)]
        let _closer = test::close_picker_when_shown(&dialog);
        dialog.Show(Some(WinHwnd(owner()))).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}

// ---- test switches -------------------------------------------------------------------------

/// Development builds only: the switches the client's tests use.
///
/// - `NOOKERY_TEST_NO_UI`: transfers add `FOF_NO_UI | FOF_RENAMEONCOLLISION` (standing in for
///   "Keep both"); recycles add `FOF_NO_UI`. Either is refused, touching nothing, unless
///   every item (and a transfer's folder) resolves, through any junction or link, to a
///   place inside `NOOKERY_SANDBOX`.
/// - `NOOKERY_TEST_RECYCLE=cancel`: a recycle answers `Ok(false)` without deleting.
/// - `NOOKERY_TEST_RECYCLE=hold`: a recycle waits [`RECYCLE_HOLD`](test::RECYCLE_HOLD)
///   (after logging "recycle held") before it starts, so a test can act mid-request.
/// - `NOOKERY_TEST_PICK=<folder>`: the picker returns that folder without showing.
/// - `NOOKERY_TEST_PICK_CLOSE`: the real picker is closed (as Cancel) as soon as it shows.
/// - `NOOKERY_TEST_TRANSFER_PAUSE_MS`: a transfer waits this long before it starts (after
///   logging "transfer started"), so a test can end the helper mid-transfer.
#[cfg(debug_assertions)]
pub(super) mod test {
    use super::super::menu;
    use super::*;
    use nookery_core::drops::is_same_or_inside;
    use std::cell::RefCell;
    use windows::Win32::System::Ole::IOleWindow;
    use windows::core::Interface;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, HWND, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, KillTimer, PostMessageW, SetTimer, WM_CLOSE, WM_TIMER,
    };

    const TIMER_PICK: usize = 0x4E03;
    const PICK_CHECK_MS: u32 = 50;
    /// Gives up waiting for the picker to show after this many checks (10 s), and closes it.
    const PICK_MAX_CHECKS: u32 = 200;

    struct Watch {
        dialog: IFileOpenDialog,
        checks: u32,
        shown: bool,
    }

    thread_local! {
        static PICK: RefCell<Option<Watch>> = const { RefCell::new(None) };
    }

    fn set(name: &str) -> bool {
        std::env::var_os(name).is_some_and(|v| !v.is_empty())
    }

    pub fn no_ui() -> bool {
        set("NOOKERY_TEST_NO_UI")
    }

    pub fn recycle_cancels() -> bool {
        std::env::var("NOOKERY_TEST_RECYCLE").is_ok_and(|v| v == "cancel")
    }

    pub const RECYCLE_HOLD: std::time::Duration = std::time::Duration::from_secs(2);

    pub fn recycle_holds() -> bool {
        std::env::var("NOOKERY_TEST_RECYCLE").is_ok_and(|v| v == "hold")
    }

    /// Every one of `items` strictly inside `NOOKERY_SANDBOX`, and every one of `folders`
    /// the sandbox or inside it; else `ERROR_ACCESS_DENIED`. Each path, and the sandbox, is
    /// first resolved to its final path (`GetFinalPathNameByHandleW`), so a junction or
    /// symbolic link can't lead out of the sandbox, and `.` and `..` don't matter. A path that
    /// can't be resolved, or no sandbox set, is refused.
    pub fn all_in_sandbox(items: &[&String], folders: &[&str]) -> Result<(), u32> {
        let sandbox = std::env::var("NOOKERY_SANDBOX")
            .ok()
            .filter(|s| !s.is_empty())
            .and_then(|s| final_path(&s));
        let fine = sandbox.is_some_and(|sandbox| {
            let resolved = |p: &str| final_path(p);
            items.iter().all(|p| {
                resolved(p).is_some_and(|p| {
                    is_same_or_inside(&p, &sandbox) && !is_same_or_inside(&sandbox, &p)
                })
            }) && folders
                .iter()
                .all(|f| resolved(f).is_some_and(|f| is_same_or_inside(&f, &sandbox)))
        });
        if fine {
            Ok(())
        } else {
            menu::test::log("refused outside the sandbox");
            Err(ERROR_ACCESS_DENIED)
        }
    }

    /// `path` as the file system finally resolves it, through every junction and link, in
    /// its plain `C:\...` or `\\server\share\...` form.
    fn final_path(path: &str) -> Option<String> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING,
        };
        if path.contains('\0') {
            return None;
        }
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` lives for the call; no access asked, only the handle; closed below.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut buffer = vec![0u16; 32_768];
        // SAFETY: the handle is open; the buffer is as long as said. 0: normalized, DOS name.
        let len = unsafe {
            let len =
                GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0);
            CloseHandle(handle);
            len as usize
        };
        if len == 0 || len >= buffer.len() {
            return None;
        }
        let full = String::from_utf16(&buffer[..len]).ok()?;
        Some(match full.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => full.strip_prefix(r"\\?\").unwrap_or(&full).to_owned(),
        })
    }

    pub fn picked() -> Option<String> {
        std::env::var("NOOKERY_TEST_PICK")
            .ok()
            .filter(|v| !v.is_empty())
    }

    pub fn transfer_started() {
        menu::test::log("transfer started");
        if let Some(ms) = std::env::var("NOOKERY_TEST_TRANSFER_PAUSE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
    }

    /// Stops watching the picker when dropped.
    pub struct Closer(bool);

    impl Drop for Closer {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: the owner window is this thread's; a timer that isn't set is no
                // matter.
                unsafe { KillTimer(owner(), TIMER_PICK) };
                PICK.with(|cell| cell.borrow_mut().take());
            }
        }
    }

    /// With `NOOKERY_TEST_PICK_CLOSE`, watches `dialog` and closes it, as a person pressing
    /// Cancel would (`WM_CLOSE`; `IFileDialog::Close` from a timer left it open, in the
    /// spike), as soon as it is seen on screen.
    pub fn close_picker_when_shown(dialog: &IFileOpenDialog) -> Closer {
        if !set("NOOKERY_TEST_PICK_CLOSE") {
            return Closer(false);
        }
        PICK.with(|cell| {
            *cell.borrow_mut() = Some(Watch {
                dialog: dialog.clone(),
                checks: 0,
                shown: false,
            })
        });
        // SAFETY: the owner window is this thread's.
        unsafe { SetTimer(owner(), TIMER_PICK, PICK_CHECK_MS, None) };
        Closer(true)
    }

    /// The owner window's timer for the picker watch.
    pub fn on_message(msg: u32, wparam: WPARAM) -> Option<LRESULT> {
        if msg != WM_TIMER || wparam != TIMER_PICK {
            return None;
        }
        let window = PICK.with(|cell| {
            let mut guard = cell.borrow_mut();
            let watch = guard.as_mut()?;
            watch.checks += 1;
            // SAFETY: a live dialog; GetWindow fails until it has one.
            let window: Option<HWND> = watch
                .dialog
                .cast::<IOleWindow>()
                .and_then(|w| unsafe { w.GetWindow() })
                .ok()
                .map(|h| h.0)
                .filter(|h| !h.is_null());
            // SAFETY: any window handle may be asked.
            let visible = window.is_some_and(|h| unsafe { IsWindowVisible(h) } != 0);
            if visible && !watch.shown {
                watch.shown = true;
                menu::test::log("picker shown");
            }
            (visible || watch.checks >= PICK_MAX_CHECKS).then_some(window)
        });
        if let Some(window) = window {
            // One close is enough: stop watching.
            // SAFETY: the owner window is this thread's.
            unsafe { KillTimer(owner(), TIMER_PICK) };
            match window {
                // SAFETY: posting to a window that has gone fails harmlessly.
                Some(h) => unsafe {
                    PostMessageW(h, WM_CLOSE, 0, 0);
                },
                None => PICK.with(|cell| {
                    if let Some(watch) = cell.borrow().as_ref() {
                        // SAFETY: a live dialog.
                        let _ = unsafe { watch.dialog.Close(HRESULT(CANCELLED as i32)) };
                    }
                }),
            }
        }
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::{S_KEEP_BOTH, S_MERGE, S_WHOLE, counts_as_arrived};
    use windows::core::HRESULT;

    #[test]
    fn only_a_real_arrival_counts() {
        for hr in [0, S_MERGE, S_KEEP_BOTH, S_WHOLE] {
            assert!(counts_as_arrived(HRESULT(hr)), "{hr:#x}");
        }
        // COPYENGINE_S_YES, _NOT_HANDLED, _USER_RETRY, _USER_IGNORED, _ALREADY_DONE,
        // _PENDING; then a failure.
        for hr in [
            0x0027_0001,
            0x0027_0003,
            0x0027_0004,
            0x0027_0005,
            0x0027_000A,
            0x0027_000B,
            0x8027_0000_u32 as i32,
        ] {
            assert!(!counts_as_arrived(HRESULT(hr)), "{hr:#x}");
        }
    }
}
