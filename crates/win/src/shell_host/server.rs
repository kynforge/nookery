//! The helper's side: `nookery.exe --shell-host` reads requests on stdin and answers on
//! stdout. Shell imaging and opening files happen here, never in the main process, which
//! keeps the shell's imaging code, thumbnail providers and other apps' shell add-ons out of
//! the process that stays running.

use super::protocol::{Reply, Request, read_request, write_reply};
use crate::render::IconPixels;
use std::io::{self, BufWriter, Read, Write};
use std::iter;
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::SIZE;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT,
};
use windows::core::HSTRING;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, SW_SHOWNORMAL, TranslateMessage, WM_QUIT,
};

/// The helper exits this long after its last request.
pub const IDLE: Duration = Duration::from_secs(60);

/// `E_PENDING`: the data isn't ready yet.
const E_PENDING: windows::core::HRESULT = windows::core::HRESULT(0x8000_000A_u32 as i32);

/// How often, and how far apart, an icon the shell is still making is asked for again.
const PENDING_TRIES: u32 = 40;
const PENDING_WAIT: Duration = Duration::from_millis(25);

/// The largest icon the helper makes.
pub const MAX_ICON_PX: u32 = 1024;

/// `nookery.exe --shell-host`: an STA thread serving stdin and stdout until stdin closes or
/// [`IDLE`] passes with no request. Returns the exit code. It writes no log: its client logs
/// what goes wrong.
pub fn host_main() -> i32 {
    let _com = Com::init();
    match serve(io::stdin(), io::stdout().lock(), IDLE) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// The helper's loop: answers each request on `input` with one reply on `output`, in order.
/// Returns when `input` ends, or when `idle` passes after the last request (or the start)
/// with none arriving. A frame that can't be read, or a reply that can't be written, ends it
/// with the error.
///
/// `input` is read on a thread of its own, so the wait for requests can time out and pump
/// this thread's messages (the shell's objects live in this thread's apartment). After an idle
/// return that thread may still be blocked in a read; the helper process exits right after.
pub fn serve(
    input: impl Read + Send + 'static,
    output: impl Write,
    idle: Duration,
) -> io::Result<()> {
    let arrived = Arc::new(Event::new()?);
    let (send, requests) = mpsc::channel::<io::Result<Option<Request>>>();
    let signal = arrived.clone();
    thread::Builder::new()
        .name("nookery-shell-host-input".into())
        .spawn(move || {
            let mut input = input;
            loop {
                let next = read_request(&mut input);
                let last = !matches!(next, Ok(Some(_)));
                let gone = send.send(next).is_err();
                signal.set();
                if last || gone {
                    return;
                }
            }
        })?;

    let mut output = BufWriter::new(output);
    let mut deadline = Instant::now() + idle;
    loop {
        match requests.try_recv() {
            Ok(Ok(Some(request))) => {
                let reply = answer(request);
                write_reply(&mut output, &reply)?;
                deadline = Instant::now() + idle;
            }
            Ok(Ok(None)) | Err(TryRecvError::Disconnected) => return Ok(()),
            Ok(Err(e)) => return Err(e),
            Err(TryRecvError::Empty) => {
                if !arrived.wait_pumping(deadline) {
                    return Ok(());
                }
            }
        }
    }
}

fn answer(request: Request) -> Reply {
    match request {
        Request::Icon { path, px } => Reply::Icon(load_icon(&path, px)),
        Request::Open { path } => Reply::Opened(open(&path)),
    }
}

/// The icon or thumbnail for `path` fitting in `px` by `px` pixels, as Explorer shows it:
/// `IShellItemImageFactory::GetImage` with `SIIGBF_RESIZETOFIT`. None for a missing item, a
/// size of 0 or over [`MAX_ICON_PX`], or when the shell has none. Runs in the helper only.
/// Ported from 0.1.4's `ShellIcons.cs`.
pub fn load_icon(path: &str, px: u32) -> Option<IconPixels> {
    if px == 0 || px > MAX_ICON_PX || path.contains('\0') {
        return None;
    }
    std::fs::symlink_metadata(path).ok()?;
    let _com = Com::init();
    let size = SIZE {
        cx: px as i32,
        cy: px as i32,
    };
    // SAFETY: plain COM calls on this thread, which has COM initialised; the bitmap the
    // factory returns is ours to delete.
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None::<&IBindCtx>).ok()?;
        // The shell may still be extracting the icon on another thread (E_PENDING when two
        // ask at once): pump this apartment's messages a little and ask again.
        let mut tries = 0;
        let bitmap = loop {
            match factory.GetImage(size, SIIGBF_RESIZETOFIT) {
                Ok(bitmap) => break bitmap,
                Err(e) if e.code() == E_PENDING && tries < PENDING_TRIES => {
                    tries += 1;
                    pump_for(PENDING_WAIT);
                }
                Err(_) => return None,
            }
        };
        let handle = bitmap.0;
        if handle.is_null() {
            return None;
        }
        let pixels = to_pixels(handle);
        DeleteObject(handle);
        pixels
    }
}

/// A bitmap's pixels as 32-bit top-down BGRA. A bitmap with no alpha at all (photo
/// thumbnails often come so) is opaque, not invisible.
///
/// # Safety
/// `bitmap` must be a live GDI bitmap not selected into a DC.
unsafe fn to_pixels(bitmap: *mut std::ffi::c_void) -> Option<IconPixels> {
    // SAFETY: BITMAP is plain data.
    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<BITMAP>() as i32;
    // SAFETY: `bmp` is live and as large as said.
    if unsafe { GetObjectW(bitmap, size, (&raw mut bmp).cast()) } == 0 {
        return None;
    }
    let (w, h) = (bmp.bmWidth, bmp.bmHeight.abs());
    if w <= 0 || h <= 0 || w > MAX_ICON_PX as i32 * 2 || h > MAX_ICON_PX as i32 * 2 {
        return None;
    }
    // SAFETY: BITMAPINFO is plain data.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { std::mem::zeroed() }
    };
    let mut bits = vec![0u8; w as usize * h as usize * 4];
    // SAFETY: the screen DC is released below; `bits` holds `h` rows of 32-bit pixels.
    let copied = unsafe {
        let dc = GetDC(ptr::null_mut());
        let copied = GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            bits.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(ptr::null_mut(), dc);
        copied
    };
    if copied == 0 {
        return None;
    }
    if bits.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        for p in bits.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    } else if bits
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3])
    {
        // Straight alpha: icons come so (measured with notepad.exe; 0.1.4 handed them to
        // WPF as premultiplied, which brightened their soft edges). A premultiplied bitmap
        // never has a channel above its alpha, so thumbnails that are already
        // premultiplied are left as they are.
        for p in bits.as_chunks_mut::<4>().0 {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    Some(IconPixels {
        width: w as u32,
        height: h as u32,
        pixels: bits,
    })
}

/// Opens `path` as a double-click in Explorer does: `ShellExecuteExW` with the item's default
/// verb, in its own folder, as 0.1.4's `Process.Start(UseShellExecute)` did. No error UI: a
/// failure is a Win32 error code for the client to log. Only an item that exists is opened,
/// so a missing path never turns into a search of `PATH` or a web address.
fn open(path: &str) -> Result<(), u32> {
    if path.contains('\0') {
        return Err(ERROR_INVALID_NAME);
    }
    if std::fs::symlink_metadata(path).is_err() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let _com = Com::init();
    let file = wide(path);
    let folder = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .map(wide)
        .unwrap_or_else(|| vec![0]);
    // SAFETY: SHELLEXECUTEINFOW is plain data; all zeros is a valid value.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpFile = file.as_ptr();
    info.lpDirectory = folder.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info` and the strings it points to are live for the call.
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Ok(())
    } else {
        // SAFETY: no preconditions.
        Err(unsafe { GetLastError() })
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(iter::once(0)).collect()
}

/// COM on this thread as a single-threaded apartment, for the shell, while held. Initialising
/// can fail if the thread already chose another model; the shell calls still work then.
struct Com(bool);

impl Com {
    fn init() -> Com {
        // SAFETY: no reserved pointer; balanced in drop only when it succeeded.
        let hr = unsafe {
            CoInitializeEx(
                ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Com(hr >= 0)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// An auto-reset event.
struct Event(HANDLE);

// SAFETY: an event handle may be used from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> io::Result<Event> {
        // SAFETY: no security attributes, no name.
        let h = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if h.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Event(h))
        }
    }

    fn set(&self) {
        // SAFETY: the handle is open.
        unsafe { SetEvent(self.0) };
    }

    /// Waits for the event until `deadline`, pumping this thread's messages meanwhile.
    /// Whether the event was set.
    fn wait_pumping(&self, deadline: Instant) -> bool {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let ms = u32::try_from(left.as_millis().max(1)).unwrap_or(u32::MAX - 1);
            // SAFETY: one open handle.
            let woke = unsafe {
                MsgWaitForMultipleObjectsEx(1, &self.0, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            if woke == WAIT_OBJECT_0 {
                return true;
            }
            if woke == WAIT_OBJECT_0 + 1 {
                pump();
            }
            // A timeout loops round to the deadline check.
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned.
        unsafe { CloseHandle(self.0) };
    }
}

/// Pumps this thread's messages for `wait`.
fn pump_for(wait: Duration) {
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let ms = u32::try_from(left.as_millis().max(1)).unwrap_or(u32::MAX - 1);
        // SAFETY: no handles; waits for this thread's messages or the timeout.
        let woke = unsafe {
            MsgWaitForMultipleObjectsEx(0, ptr::null(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if woke == WAIT_OBJECT_0 {
            pump();
        }
    }
}

fn pump() {
    // SAFETY: MSG is plain data.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: `msg` is live; messages for this thread only.
    unsafe {
        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_QUIT {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
