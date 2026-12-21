//! The helper's side: `nookery.exe --shell-host` reads requests on stdin and answers on
//! stdout. Shell imaging, opening files, Explorer's menus and verbs, copies, moves, the
//! Recycle Bin and the folder picker happen here, never in the
//! main process, which keeps the shell's imaging code, thumbnail providers and other apps'
//! shell add-ons out of the process that stays running.

use super::protocol::{Reply, Request, read_request, write_reply};
use super::{file_ops, menu};
use crate::render::IconPixels;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::iter;
use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::SIZE;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT,
};
use windows::core::HSTRING;
use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, SetEvent};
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

/// `nookery.exe --shell-host [--parent <pid>]`: an OLE STA thread serving stdin and stdout
/// until stdin closes or [`IDLE`] passes with no request (and then once no window of its own
/// is visible). Returns the exit code. `args` are those after `--shell-host`; `--parent`
/// names the main process, which may take the focus when a menu hands back a choice. It
/// writes no log: its client logs what goes wrong. Runs in the helper process only.
///
/// OLE rather than plain COM, because the clipboard and drag verbs in Explorer's menu need
/// it; before it exits the helper flushes the clipboard, so "Copy" still pastes after it.
///
/// The protocol runs over private duplicates of the pipe handles, and the process's standard
/// handles are pointed at `NUL`, so a shell add-on that writes to stdout (through
/// `GetStdHandle`) can't corrupt a frame. Writes through the C runtime's own descriptors,
/// fixed at start-up, aren't covered.
#[doc(hidden)]
pub fn host_main(args: &[String]) -> i32 {
    // Development builds, for tests: a helper that ends at once, as one crashing at start.
    #[cfg(debug_assertions)]
    if std::env::var("NOOKERY_TEST_EXIT_AT_ONCE").is_ok_and(|v| v == "1") {
        return 3;
    }
    if let Some(pid) = args
        .iter()
        .position(|a| a == "--parent")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
    {
        menu::set_parent(pid);
    }
    #[cfg(feature = "measure")]
    crate::measure::stamp("helper started");
    let _ole = Ole::init();
    // Made now, not at the first menu, so a sign-out or an update's close (which asks each
    // top-level window) always finds the window that ends the helper.
    menu::owner();
    // Dropped before OLE is.
    let _process_ref = menu::process_ref();
    let Some((input, output)) = private_pipes() else {
        return 1;
    };
    match serve(input, output, idle()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// [`IDLE`], or in development builds `NOOKERY_TEST_IDLE_MS` when set, for tests.
fn idle() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("NOOKERY_TEST_IDLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    IDLE
}

/// How often a helper past its idle time looks again for a window of its own.
const LINGER_CHECK: Duration = Duration::from_millis(250);

/// Duplicates of stdin and stdout for this process alone, with the standard handles then
/// pointed at `NUL`.
fn private_pipes() -> Option<(File, File)> {
    let dup = |which| -> Option<File> {
        // SAFETY: reads this process's standard handle table.
        let h = unsafe { GetStdHandle(which) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut copy: HANDLE = ptr::null_mut();
        // SAFETY: both process handles are this process's pseudo-handle; `copy` is live.
        let ok = unsafe {
            let me = GetCurrentProcess();
            DuplicateHandle(me, h, me, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        // SAFETY: a new handle, ours.
        (ok != 0).then(|| File::from(unsafe { OwnedHandle::from_raw_handle(copy) }))
    };
    let (input, output) = (dup(STD_INPUT_HANDLE)?, dup(STD_OUTPUT_HANDLE)?);
    if let Ok(nul) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")
    {
        // Kept open for the life of the process, as a standard handle must be.
        let nul = nul.into_raw_handle();
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: `nul` is an open handle.
            unsafe { SetStdHandle(which, nul) };
        }
    }
    Some((input, output))
}

/// The helper's loop: answers each request on `input` with one reply on `output`, in order.
/// Returns when `input` ends, or when `idle` passes after the last request (or the start)
/// with none arriving; either way, only once no top-level window of this process is visible
/// (a Properties sheet, say) and no shell add-on holds the process. A frame that can't be
/// read ends it with the error, after the same wait; a reply that can't be written ends it
/// with the error at once. When Windows asks the helper to end (`WM_ENDSESSION`), it returns
/// at once, without answering what is still waiting.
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
        if menu::ending() {
            return Ok(());
        }
        match requests.try_recv() {
            Ok(Ok(Some(request))) => {
                let reply = answer(request);
                match write_reply(&mut output, &reply) {
                    // Too big to send (refused before anything is written): no icon.
                    Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                        write_reply(&mut output, &Reply::Icon(None))?
                    }
                    other => other?,
                }
                deadline = Instant::now() + idle;
            }
            Ok(Ok(None)) | Err(TryRecvError::Disconnected) => {
                linger();
                return Ok(());
            }
            Ok(Err(e)) => {
                linger();
                return Err(e);
            }
            Err(TryRecvError::Empty) => {
                if !arrived.wait_pumping(deadline) {
                    if !menu::should_stay() {
                        return Ok(());
                    }
                    deadline = Instant::now() + LINGER_CHECK;
                }
            }
        }
    }
}

/// Waits, pumping messages, while the helper should stay (a window of its own, a shell
/// add-on's reference).
fn linger() {
    while menu::should_stay() {
        pump_for(LINGER_CHECK);
    }
}

/// Development builds only, for tests: an icon request for this path never gets an answer,
/// as if the shell had hung.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub const TEST_HANG_PATH: &str = "nookery-test:hang";

fn answer(request: Request) -> Reply {
    #[cfg(debug_assertions)]
    if matches!(&request, Request::Icon { path, .. } if path == TEST_HANG_PATH) {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    match request {
        Request::Icon { path, px } => Reply::Icon(load_icon(&path, px)),
        Request::Open { path } => Reply::Opened(open(&path)),
        Request::Prepare { paths } => {
            menu::prepare(&paths);
            #[cfg(feature = "measure")]
            crate::measure::stamp("prepared");
            Reply::Prepared
        }
        Request::Menu {
            paths,
            at,
            extended,
            extras,
        } => Reply::Menu(menu::show(&paths, at, extended, &extras)),
        Request::Verb { path, verb } => Reply::Verb(menu::run_verb(&path, verb)),
        #[cfg(debug_assertions)]
        Request::Verbs { paths } => Reply::Verbs(menu::verbs(&paths)),
        #[cfg(debug_assertions)]
        Request::TestWindow { ms } => {
            menu::test::test_window(ms);
            Reply::TestWindow
        }
        Request::Transfer {
            sources,
            folder,
            copy,
        } => Reply::Transferred(file_ops::transfer(&sources, &folder, copy)),
        Request::Recycle { paths } => Reply::Recycled(file_ops::recycle(&paths)),
        Request::PickFolder { title } => Reply::Picked(file_ops::pick_folder(&title)),
    }
}

/// The icon or thumbnail for `path` fitting in `px` by `px` pixels, as Explorer shows it:
/// `IShellItemImageFactory::GetImage` with `SIIGBF_RESIZETOFIT`. None for a missing item, a
/// size of 0 or over [`MAX_ICON_PX`], a path that isn't absolute, or when the shell has
/// none. Ported from 0.1.4's `ShellIcons.cs`.
///
/// Runs in the helper process only: shell imaging must never load in the main process.
#[doc(hidden)]
pub fn load_icon(path: &str, px: u32) -> Option<IconPixels> {
    if px == 0 || px > MAX_ICON_PX || path.contains('\0') || !Path::new(path).is_absolute() {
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
        // RESIZETOFIT never makes it bigger than asked; if the shell did, no icon.
        pixels.filter(|p| p.width <= px && p.height <= px)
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
    premultiply(&mut bits);
    Some(IconPixels {
        width: w as u32,
        height: h as u32,
        pixels: bits,
    })
}

/// BGRA pixels as the shell gives them, made premultiplied. No alpha at all (photo
/// thumbnails often come so) means opaque, not invisible. Straight alpha (icons come so,
/// measured with notepad.exe; 0.1.4 handed them to WPF as premultiplied, which brightened
/// their soft edges) is multiplied out. A premultiplied bitmap never has a channel above its
/// alpha, so one that already is premultiplied is left as it is.
fn premultiply(bits: &mut [u8]) {
    let (pixels, _) = bits.as_chunks_mut::<4>();
    if pixels.iter().all(|p| p[3] == 0) {
        for p in pixels {
            p[3] = 255;
        }
    } else if pixels
        .iter()
        .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3])
    {
        for p in pixels {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
}

/// Opens `path` as a double-click in Explorer does: `ShellExecuteExW` with the item's default
/// verb, in its own folder, as 0.1.4's `Process.Start(UseShellExecute)` did. No error UI: a
/// failure is a Win32 error code for the client to log. Only an item that exists is opened,
/// so a missing path never turns into a search of `PATH` or a web address, and only an
/// absolute path.
///
/// Runs in the helper process only.
#[doc(hidden)]
pub fn open(path: &str) -> Result<(), u32> {
    if path.contains('\0') || !Path::new(path).is_absolute() {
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

/// OLE on this thread (an STA), for the shell and its menus, while held. Before uninitialising
/// it flushes the clipboard, so data Explorer's "Copy" put there outlives the helper.
struct Ole(bool);

impl Ole {
    fn init() -> Ole {
        // SAFETY: no reserved pointer; balanced in drop only when it succeeded.
        Ole(unsafe { OleInitialize(None) }.is_ok())
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful OleInitialize above, on the same thread.
            unsafe {
                let _ = OleFlushClipboard();
                OleUninitialize();
            }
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
    /// Whether the event was set. Gives up early once Windows has asked the helper to end.
    fn wait_pumping(&self, deadline: Instant) -> bool {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || menu::ending() {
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

#[cfg(test)]
mod tests {
    use super::premultiply;

    #[test]
    fn straight_alpha_is_multiplied_out() {
        let mut bits = vec![
            255, 255, 255, 255, // opaque white
            255, 128, 0, 128, // half-transparent: blue 255, green 128, red 0
            200, 100, 50, 0, // fully transparent
        ];
        premultiply(&mut bits);
        assert_eq!(bits, [255, 255, 255, 255, 128, 64, 0, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn premultiplied_pixels_are_left_alone() {
        let before = vec![255, 255, 255, 255, 100, 64, 0, 128, 0, 0, 0, 0];
        let mut bits = before.clone();
        premultiply(&mut bits);
        assert_eq!(bits, before);
    }

    #[test]
    fn no_alpha_at_all_is_opaque() {
        let mut bits = vec![10, 20, 30, 0, 40, 50, 60, 0];
        premultiply(&mut bits);
        assert_eq!(bits, [10, 20, 30, 255, 40, 50, 60, 255]);
    }
}
