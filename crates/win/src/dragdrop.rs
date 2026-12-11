//! OLE drag and drop for the nook windows, ported from 0.1.4's `NookWindow` (`OnDragEnter`,
//! `OnDragOver`, `OnDragLeave`, `OnDrop`, `OnListMouseMove`) and `NookManager.ReadDrop`.
//!
//! This runs in the **main process**, on the UI thread, which `OleInitialize`s at start: the
//! design keeps OLE drag and drop there (it loads no shell add-on), and only the copy or move
//! a drop leads to runs in the shell helper. To keep it that way, nothing here builds a shell
//! data object (`SHCreateDataObject`, `IShellItemArray`'s data object), which could load
//! other apps' handlers: Nookery's [`DataObject`] is its own, holding `CF_HDROP` (a
//! `DROPFILES` of wide strings) and [`INTERNAL_FORMAT`] (the paths as UTF-8 lines, ended by
//! a NUL), plus anything given to it with `SetData` (the drag image helper's formats). The
//! drag image comes from `CLSID_DragDropHelper` (`IDragSourceHelper`, `IDropTargetHelper`),
//! Windows' own in-process helper.
//!
//! - [`register`] makes a window a drop target; its [`DropHandler`] decides the effect.
//!   `Drop` always reports `DROPEFFECT_NONE`, set before anything else, so a source never
//!   deletes an original: Nookery does the file work itself, after `Drop` has returned.
//! - [`drag_out`] runs `DoDragDrop` with Nookery's data object and drop source. Its caller
//!   must hold nothing borrowed: `DoDragDrop` pumps messages, so anything may run meanwhile
//!   (another nook's `DragOver`, icon replies, watcher changes).

use crate::render::IconPixels;
use std::cell::OnceCell;
#[cfg(debug_assertions)]
use std::cell::RefCell;
use std::io;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use windows::Win32::Foundation::{
    COLORREF, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, DV_E_TYMED, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    GlobalFree, HGLOBAL, HWND as WinHwnd, OLE_E_ADVISENOTSUPPORTED, POINT as WinPoint, POINTL,
    RPC_E_WRONG_THREAD, S_FALSE, S_OK, SIZE,
};
use windows::Win32::Graphics::Gdi::HBITMAP as WinHbitmap;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM,
    STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize,
    OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, DROPFILES, IDragSourceHelper, IDropTargetHelper, SHDRAGIMAGE,
};
use windows::core::{BOOL, HRESULT, Ref, implement, w};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// Nookery's own drag format: the dragged paths, so a drop on another nook knows the drag
/// started in a nook (and works for shared items, which never carry `CF_HDROP`).
pub const INTERNAL_FORMAT: &str = "Nookery.Items";

/// `CF_HDROP`'s `DROPFILES` header: `pFiles`, `pt`, `fNC`, `fWide`.
const DROPFILES_SIZE: usize = size_of::<DROPFILES>();

/// `CLR_NONE`: the drag image has no colour key (it has alpha).
const CLR_NONE: u32 = 0xFFFF_FFFF;

/// The registered clipboard format of [`INTERNAL_FORMAT`].
pub fn internal_format() -> u16 {
    static FORMAT: OnceLock<u16> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe { RegisterClipboardFormatW(w!("Nookery.Items")) } as u16)
}

/// What a drag carries, as 0.1.4's `ReadDrop` read it: Nookery's own format first (the drag
/// started in a nook), then `CF_HDROP`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DropData {
    pub paths: Vec<String>,
    /// The drag started in a nook.
    pub internal: bool,
}

impl DropData {
    /// Reads `data`. Nothing readable gives no paths.
    pub fn read(data: &IDataObject) -> DropData {
        if let Some(bytes) = get_bytes(data, internal_format()) {
            return DropData {
                paths: read_lines(&bytes),
                internal: true,
            };
        }
        if let Some(bytes) = get_bytes(data, CF_HDROP.0) {
            return DropData {
                paths: read_drop_files(&bytes),
                internal: false,
            };
        }
        DropData::default()
    }
}

/// The nook window's side of a drop. Called on the UI thread, from inside OLE's calls: no
/// file work here (see [`drop`](DropHandler::drop)).
pub trait DropHandler {
    /// A drag came over the window: the `DROPEFFECT` to show. `keys` are the `MK_` flags.
    fn enter(&self, data: &DropData, pt: POINT, keys: u32) -> u32;
    /// It moved over the window, or a key changed.
    fn over(&self, pt: POINT, keys: u32) -> u32;
    /// It left, or was cancelled.
    fn leave(&self);
    /// It was dropped. The target has already answered `DROPEFFECT_NONE`; the handler must
    /// leave any file work until this call has returned.
    fn drop(&self, data: DropData, pt: POINT, keys: u32);
}

/// A window registered as a drop target; revoked when dropped, unless
/// [`disarm`](Registration::disarm)ed.
pub struct Registration {
    hwnd: HWND,
    target: IDropTarget,
    armed: bool,
}

impl Registration {
    /// The window was destroyed (which revoked it): dropping this mustn't revoke again, as
    /// the handle may already belong to another window.
    pub fn disarm(&mut self) {
        self.armed = false;
    }

    /// The registered target, so tests can drive its `IDropTarget` methods directly
    /// (development builds only).
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn target(&self) -> IDropTarget {
        self.target.clone()
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if self.armed {
            let _ = unsafe { RevokeDragDrop(WinHwnd(self.hwnd)) };
        }
        let _ = &self.target;
    }
}

/// OLE on this thread, until dropped: the UI thread's, for drag and drop and the clipboard.
pub struct Ole(());

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: balances the successful OleInitialize in `ole`, on the same thread.
        unsafe { OleUninitialize() };
    }
}

/// `OleInitialize` on this thread (an STA). Call it on the UI thread before any nook window
/// is made, and keep the guard while the windows live.
pub fn ole() -> io::Result<Ole> {
    unsafe { OleInitialize(None) }
        .map(|()| Ole(()))
        .map_err(|e| io::Error::from_raw_os_error(e.code().0))
}

/// Makes `hwnd` a drop target handled by `handler`. The thread must have called
/// `OleInitialize`.
pub fn register(hwnd: HWND, handler: Rc<dyn DropHandler>) -> io::Result<Registration> {
    let target: IDropTarget = Target {
        hwnd: hwnd as isize,
        handler: ThreadBound::new(handler),
        helper: ThreadBound::new(OnceCell::new()),
    }
    .into();
    unsafe { RegisterDragDrop(WinHwnd(hwnd), &target) }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
    Ok(Registration {
        hwnd,
        target,
        armed: true,
    })
}

// ---- the drop target ---------------------------------------------------------------------------

/// A value only the thread that made it may touch. COM objects must be `Send + Sync`, but a
/// nook's drop target lives on the UI thread (OLE calls an STA's targets on that thread), and
/// its handler is the window's. Used from another thread, it is refused; dropped on another
/// thread, it is leaked rather than touched.
struct ThreadBound<T> {
    thread: ThreadId,
    value: ManuallyDrop<T>,
}

// SAFETY: the value is only reached, and only dropped, on the thread that made it.
unsafe impl<T> Send for ThreadBound<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for ThreadBound<T> {}

impl<T> ThreadBound<T> {
    fn new(value: T) -> Self {
        ThreadBound {
            thread: std::thread::current().id(),
            value: ManuallyDrop::new(value),
        }
    }

    fn get(&self) -> Option<&T> {
        (std::thread::current().id() == self.thread).then_some(&*self.value)
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        if std::thread::current().id() == self.thread {
            // SAFETY: dropped once, here, on its own thread.
            unsafe { ManuallyDrop::drop(&mut self.value) };
        }
    }
}

#[implement(IDropTarget)]
struct Target {
    hwnd: isize,
    handler: ThreadBound<Rc<dyn DropHandler>>,
    /// The drag image helper, made on the first `DragEnter` (not for every nook at start).
    /// Optional: without it the drag image just doesn't show over the nook.
    helper: ThreadBound<OnceCell<Option<IDropTargetHelper>>>,
}

impl Target {
    fn parts(&self) -> windows::core::Result<(&Rc<dyn DropHandler>, Option<&IDropTargetHelper>)> {
        match (self.handler.get(), self.helper.get()) {
            (Some(handler), Some(helper)) => Ok((
                handler,
                helper
                    .get_or_init(|| unsafe {
                        CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok()
                    })
                    .as_ref(),
            )),
            _ => Err(RPC_E_WRONG_THREAD.into()),
        }
    }
}

fn point(pt: &POINTL) -> POINT {
    POINT { x: pt.x, y: pt.y }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let (handler, helper) = self.parts()?;
        if effect.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let read = data.as_ref().map(DropData::read).unwrap_or_default();
        // SAFETY: checked above; OLE passes the allowed effects in and takes ours back.
        let allowed = unsafe { *effect };
        let chosen = DROPEFFECT(handler.enter(&read, point(pt), keys.0) & allowed.0);
        unsafe { *effect = chosen };
        if let (Some(helper), Some(data)) = (helper, data.as_ref()) {
            let p = WinPoint { x: pt.x, y: pt.y };
            let hwnd = WinHwnd(self.hwnd as *mut core::ffi::c_void);
            let _ = unsafe { helper.DragEnter(hwnd, data, &p, chosen) };
        }
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let (handler, helper) = self.parts()?;
        if effect.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: checked above.
        let allowed = unsafe { *effect };
        let chosen = DROPEFFECT(handler.over(point(pt), keys.0) & allowed.0);
        unsafe { *effect = chosen };
        if let Some(helper) = helper {
            let p = WinPoint { x: pt.x, y: pt.y };
            let _ = unsafe { helper.DragOver(&p, chosen) };
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        let (handler, helper) = self.parts()?;
        handler.leave();
        if let Some(helper) = helper {
            let _ = unsafe { helper.DragLeave() };
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // First, so nothing below can skip it: the source is always told nothing was moved,
        // so it never deletes an original.
        if !effect.is_null() {
            // SAFETY: checked.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        let (handler, helper) = self.parts()?;
        if let (Some(helper), Some(data)) = (helper, data.as_ref()) {
            let p = WinPoint { x: pt.x, y: pt.y };
            let _ = unsafe { helper.Drop(data, &p, DROPEFFECT_NONE) };
        }
        let read = data.as_ref().map(DropData::read).unwrap_or_default();
        DROPPED_ON_NOOK.with(|d| d.set(true));
        DropHandler::drop(&**handler, read, point(pt), keys.0);
        Ok(())
    }
}

// ---- the data object ---------------------------------------------------------------------------

struct Entry {
    format: u16,
    aspect: u32,
    bytes: Vec<u8>,
}

#[implement(IDataObject)]
struct DataObject {
    entries: Mutex<Vec<Entry>>,
}

impl DataObject {
    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An empty data object of Nookery's own, which keeps whatever `SetData` gives it.
pub fn new_data_object() -> IDataObject {
    DataObject {
        entries: Mutex::new(Vec::new()),
    }
    .into()
}

/// The data object a drag out of a nook carries: `paths` in Nookery's own format, and as
/// `CF_HDROP` too when `with_files` (the drag may carry real files to other apps).
pub fn data_object(paths: &[String], with_files: bool) -> IDataObject {
    let mut entries = vec![Entry {
        format: internal_format(),
        aspect: DVASPECT_CONTENT.0,
        bytes: lines(paths),
    }];
    if with_files {
        entries.push(Entry {
            format: CF_HDROP.0,
            aspect: DVASPECT_CONTENT.0,
            bytes: drop_files(paths),
        });
    }
    DataObject {
        entries: Mutex::new(entries),
    }
    .into()
}

/// `paths` as a `CF_HDROP` block: a `DROPFILES` header, then each path as a NUL-ended wide
/// string, then one more NUL.
pub fn drop_files(paths: &[String]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(DROPFILES_SIZE + 64 * paths.len());
    bytes.extend((DROPFILES_SIZE as u32).to_le_bytes()); // pFiles
    bytes.extend([0u8; 8]); // pt
    bytes.extend(0u32.to_le_bytes()); // fNC
    bytes.extend(1u32.to_le_bytes()); // fWide
    for p in paths {
        for unit in p.encode_utf16().chain(Some(0)) {
            bytes.extend(unit.to_le_bytes());
        }
    }
    bytes.extend([0u8; 2]);
    bytes
}

/// The paths in a `CF_HDROP` block, wide or ANSI.
fn read_drop_files(bytes: &[u8]) -> Vec<String> {
    let u32_at = |i: usize| {
        bytes
            .get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(offset), Some(wide)) = (u32_at(0), u32_at(16)) else {
        return Vec::new();
    };
    let Some(rest) = bytes.get(offset as usize..) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    if wide != 0 {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        for s in units.split(|&u| u == 0) {
            if s.is_empty() {
                break;
            }
            paths.push(String::from_utf16_lossy(s));
        }
    } else {
        for s in rest.split(|&b| b == 0) {
            if s.is_empty() {
                break;
            }
            paths.push(ansi_to_string(s));
        }
    }
    paths
}

fn ansi_to_string(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
    let len = bytes.len().min(i32::MAX as usize) as i32;
    // SAFETY: lengths as given; the first call only measures.
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return String::new();
    }
    let mut wide = vec![0u16; n as usize];
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), n) };
    String::from_utf16_lossy(&wide[..n.max(0) as usize])
}

/// Nookery's own format: the paths as UTF-8 lines, ended by a NUL (an `HGLOBAL` may be
/// bigger than what was put in it).
fn lines(paths: &[String]) -> Vec<u8> {
    let mut bytes = paths.join("\n").into_bytes();
    bytes.push(0);
    bytes
}

fn read_lines(bytes: &[u8]) -> Vec<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end])
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The bytes `data` gives for `format` as an `HGLOBAL`, if any.
fn get_bytes(data: &IDataObject, format: u16) -> Option<Vec<u8>> {
    let fmt = formatetc(format);
    // SAFETY: plain COM calls; the medium is released below.
    let mut medium = unsafe { data.GetData(&fmt) }.ok()?;
    let bytes = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
        // SAFETY: an HGLOBAL medium, as its tymed says.
        unsafe { global_bytes(medium.u.hGlobal) }
    } else {
        None
    };
    unsafe { ReleaseStgMedium(&mut medium) };
    bytes
}

fn formatetc(format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// A copy of what an `HGLOBAL` holds.
///
/// # Safety
/// `h` must be a valid global memory handle (or null).
unsafe fn global_bytes(h: HGLOBAL) -> Option<Vec<u8>> {
    if h.is_invalid() {
        return None;
    }
    unsafe {
        let size = GlobalSize(h);
        let p = GlobalLock(h) as *const u8;
        if p.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(h);
        Some(bytes)
    }
}

/// A new movable `HGLOBAL` holding `bytes`, for the caller to own.
fn new_global(bytes: &[u8]) -> windows::core::Result<HGLOBAL> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(E_POINTER.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

impl DataObject {
    fn find(&self, fmt: *const FORMATETC) -> Result<usize, HRESULT> {
        if fmt.is_null() {
            return Err(E_POINTER);
        }
        // SAFETY: checked; the caller's FORMATETC lives for the call.
        let fmt = unsafe { &*fmt };
        let entries = self.entries();
        let i = entries
            .iter()
            .position(|e| e.format == fmt.cfFormat && e.aspect == fmt.dwAspect)
            .ok_or(DV_E_FORMATETC)?;
        if fmt.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
            return Err(DV_E_TYMED);
        }
        Ok(i)
    }
}

impl IDataObject_Impl for DataObject_Impl {
    fn GetData(&self, fmt: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let i = self.find(fmt)?;
        let global = new_global(&self.entries()[i].bytes)?;
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: global },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(
        &self,
        _fmt: *const FORMATETC,
        _medium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, fmt: *const FORMATETC) -> HRESULT {
        match self.find(fmt) {
            Ok(_) => S_OK,
            Err(hr) => hr,
        }
    }

    fn GetCanonicalFormatEtc(&self, _in: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        if !out.is_null() {
            // SAFETY: checked; the caller's FORMATETC.
            unsafe { (*out).ptd = std::ptr::null_mut() };
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        fmt: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> windows::core::Result<()> {
        if fmt.is_null() || medium.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked; both live for the call.
        let (fmt, m) = unsafe { (&*fmt, &*medium) };
        if m.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(DV_E_TYMED.into());
        }
        // SAFETY: an HGLOBAL medium, as its tymed says.
        let bytes = unsafe { global_bytes(m.u.hGlobal) }.ok_or(E_INVALIDARG)?;
        {
            let mut entries = self.entries();
            entries.retain(|e| !(e.format == fmt.cfFormat && e.aspect == fmt.dwAspect));
            entries.push(Entry {
                format: fmt.cfFormat,
                aspect: fmt.dwAspect,
                bytes,
            });
        }
        if release.as_bool() {
            // SAFETY: the medium is ours to release when `release` is set.
            unsafe { ReleaseStgMedium(medium as *mut STGMEDIUM) };
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let formats = self
            .entries()
            .iter()
            .map(|e| (e.format, e.aspect))
            .collect();
        Ok(Formats {
            formats,
            at: AtomicUsize::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _fmt: *const FORMATETC,
        _advf: u32,
        _sink: Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[implement(IEnumFORMATETC)]
struct Formats {
    /// (format, aspect)
    formats: Vec<(u16, u32)>,
    at: AtomicUsize,
}

impl IEnumFORMATETC_Impl for Formats_Impl {
    fn Next(&self, celt: u32, out: *mut FORMATETC, fetched: *mut u32) -> HRESULT {
        if out.is_null() || (celt > 1 && fetched.is_null()) {
            return E_POINTER;
        }
        let at = self.at.load(Ordering::Relaxed);
        let n = (celt as usize).min(self.formats.len().saturating_sub(at));
        for i in 0..n {
            let (format, aspect) = self.formats[at + i];
            let fmt = FORMATETC {
                dwAspect: aspect,
                ..formatetc(format)
            };
            // SAFETY: the caller gave room for `celt` entries.
            unsafe { *out.add(i) = fmt };
        }
        self.at.store(at + n, Ordering::Relaxed);
        if !fetched.is_null() {
            // SAFETY: checked.
            unsafe { *fetched = n as u32 };
        }
        if n == celt as usize { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> windows::core::Result<()> {
        let at = self.at.load(Ordering::Relaxed) + celt as usize;
        self.at.store(at.min(self.formats.len()), Ordering::Relaxed);
        if at <= self.formats.len() {
            Ok(())
        } else {
            Err(S_FALSE.into())
        }
    }

    fn Reset(&self) -> windows::core::Result<()> {
        self.at.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IEnumFORMATETC> {
        Ok(Formats {
            formats: self.formats.clone(),
            at: AtomicUsize::new(self.at.load(Ordering::Relaxed)),
        }
        .into())
    }
}

// ---- dragging out ------------------------------------------------------------------------------

#[implement(IDropSource)]
struct Source {
    cancel_over: Box<dyn Fn(POINT) -> bool + Send + Sync>,
}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 {
            return S_OK;
        }
        // Released: dropped, unless it's over somewhere it mustn't land.
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        if (self.cancel_over)(p) {
            DRAGDROP_S_CANCEL
        } else {
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// True when a drag released over `under` must cancel itself: in a sandbox, over the real
/// desktop (its icon list, or the windows behind it).
pub fn release_cancelled(sandboxed: bool, under: HWND) -> bool {
    sandboxed && crate::desktop_layer::is_desktop_surface(under)
}

thread_local! {
    /// Set by a nook's `Drop`, so a drag out can tell a drop on a nook from one elsewhere.
    static DROPPED_ON_NOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How a drag out ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DragOutcome {
    /// Released over a target (not cancelled with Esc, or by `cancel_over`).
    pub dropped: bool,
    /// Dropped on one of Nookery's own nooks (which does its own file work).
    pub on_nook: bool,
    /// The effect `DoDragDrop` reported, with any performed effect the target set on the
    /// data object (`Performed DropEffect`, `Logical Performed DropEffect`).
    pub effect: u32,
}

impl DragOutcome {
    /// The items were handed to something other than a nook, which may still be copying or
    /// moving them after the drag has ended (Explorer can finish on a thread of its own, and
    /// an optimised move reports no effect at all): they must stay shown a while. Decided on
    /// "dropped elsewhere" rather than on the effect, which can't be trusted for that.
    pub fn handed_off(&self) -> bool {
        self.dropped && !self.on_nook
    }
}

/// The test seam for [`drag_out`]: called in place of `DoDragDrop` with the data object and
/// the drop source's `cancel_over`. `Some(effect)` for a drop, `None` for a cancel.
#[cfg(debug_assertions)]
pub type DragHook = Box<dyn FnMut(&IDataObject, &dyn Fn(POINT) -> bool) -> Option<u32>>;

#[cfg(debug_assertions)]
thread_local! {
    static DRAG_HOOK: RefCell<Option<DragHook>> = const { RefCell::new(None) };
}

/// Replaces `DoDragDrop` on this thread with `hook` (or, with `None`, puts it back), so tests
/// can run what happens during a drag without the real mouse (development builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_drag_hook(hook: Option<DragHook>) {
    DRAG_HOOK.with(|h| *h.borrow_mut() = hook);
}

/// Drags `paths` out of a nook with `DoDragDrop` (0.1.4's `OnListMouseMove`): Nookery's own
/// format always, `CF_HDROP` when `with_files`, and Move, Copy and Link allowed. `image` (the
/// item's icon) is the drag image. A release where `cancel_over` says so cancels the drag.
/// Returns how it ended (a nook always reports no effect).
///
/// `DoDragDrop` pumps messages until the drag ends: the caller must hold nothing borrowed.
pub fn drag_out(
    paths: &[String],
    with_files: bool,
    image: Option<&IconPixels>,
    cancel_over: Box<dyn Fn(POINT) -> bool + Send + Sync>,
) -> DragOutcome {
    let data = data_object(paths, with_files);
    if let Some(image) = image {
        set_drag_image(&data, image);
    }
    DROPPED_ON_NOOK.with(|d| d.set(false));
    let (dropped, effect) = run_drag(&data, cancel_over);
    DragOutcome {
        dropped,
        on_nook: DROPPED_ON_NOOK.with(|d| d.replace(false)),
        effect: effect | performed(&data),
    }
}

/// `DoDragDrop` (or, in tests, the hook): whether it dropped, and the effect.
fn run_drag(
    data: &IDataObject,
    cancel_over: Box<dyn Fn(POINT) -> bool + Send + Sync>,
) -> (bool, u32) {
    #[cfg(debug_assertions)]
    {
        let hook = DRAG_HOOK.with(|h| h.borrow_mut().take());
        if let Some(mut hook) = hook {
            let result = hook(data, &*cancel_over);
            DRAG_HOOK.with(|h| {
                let mut h = h.borrow_mut();
                if h.is_none() {
                    *h = Some(hook);
                }
            });
            return (result.is_some(), result.unwrap_or(0));
        }
    }

    let source: IDropSource = Source { cancel_over }.into();
    let mut effect = DROPEFFECT_NONE;
    let allowed = DROPEFFECT(DROPEFFECT_MOVE.0 | DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
    // SAFETY: plain OLE call on this thread, which has called OleInitialize.
    let hr = unsafe { DoDragDrop(data, &source, allowed, &mut effect) };
    (hr == DRAGDROP_S_DROP, effect.0)
}

/// The effects a target wrote back on the data object (`CFSTR_PERFORMEDDROPEFFECT`,
/// `CFSTR_LOGICALPERFORMEDDROPEFFECT`), OR'd; 0 if none.
fn performed(data: &IDataObject) -> u32 {
    let read = |name: windows::core::PCWSTR| {
        let format = unsafe { RegisterClipboardFormatW(name) } as u16;
        get_bytes(data, format)
            .and_then(|b| {
                b.get(..4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            })
            .unwrap_or(0)
    };
    read(w!("Performed DropEffect")) | read(w!("Logical Performed DropEffect"))
}

/// The paths a data object carries as `CF_HDROP` only, as another app's drop target reads
/// them.
pub fn files(data: &IDataObject) -> Vec<String> {
    get_bytes(data, CF_HDROP.0)
        .map(|b| read_drop_files(&b))
        .unwrap_or_default()
}

/// Puts `image` on `data` as the drag image, with `IDragSourceHelper`. Without it the drag
/// just has no picture.
fn set_drag_image(data: &IDataObject, image: &IconPixels) {
    let (w, h) = (image.width as i32, image.height as i32);
    if w <= 0 || h <= 0 || image.pixels.len() < (w * h * 4) as usize {
        return;
    }
    let Ok(helper) = (unsafe {
        CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)
    }) else {
        return;
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: h, // bottom-up, as the helper expects
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { std::mem::zeroed() }
        },
        ..unsafe { std::mem::zeroed() }
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: a plain DIB section of the size described; `bits` receives its memory.
    let bitmap = unsafe {
        CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if bitmap.is_null() || bits.is_null() {
        return;
    }
    let stride = (w * 4) as usize;
    for row in 0..h as usize {
        let from = &image.pixels[row * stride..(row + 1) * stride];
        // SAFETY: the DIB holds `h` rows of `stride` bytes; bottom-up, so row 0 is last.
        unsafe {
            std::ptr::copy_nonoverlapping(
                from.as_ptr(),
                (bits as *mut u8).add((h as usize - 1 - row) * stride),
                stride,
            )
        };
    }
    let drag = SHDRAGIMAGE {
        sizeDragImage: SIZE { cx: w, cy: h },
        ptOffset: WinPoint { x: w / 2, y: h / 2 },
        hbmpDragImage: WinHbitmap(bitmap),
        crColorKey: COLORREF(CLR_NONE),
    };
    // On success the helper owns the bitmap.
    if unsafe { helper.InitializeFromBitmap(&drag, data) }.is_err() {
        unsafe { DeleteObject(bitmap) };
    }
}
