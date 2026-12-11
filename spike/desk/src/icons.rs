//! Desktop icons through `IShellItemImageFactory` on one background STA thread, as 0.1.4's `ShellIcons`.
//! **Read only:** this lists the Desktop folders and asks the shell for pictures; it never changes anything in them.

use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::SIZE,
        System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize, IBindCtx},
        UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT},
    },
    core::PCWSTR,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Gdi::{BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC},
    System::Com::CoTaskMemFree,
    UI::{
        Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        WindowsAndMessaging::PostMessageW,
    },
};

/// An icon as premultiplied BGRA pixels, top row first.
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// What the worker sends back: one entry per requested path (an HRESULT on failure), and how long it took.
pub struct Batch {
    pub icons: Vec<Result<IconPixels, i32>>,
    pub elapsed_ms: f64,
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut raw = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut raw) };
    let path = (hr >= 0).then(|| {
        let len = (0..).take_while(|&i| unsafe { *raw.add(i) } != 0).count();
        PathBuf::from(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw, len) }))
    });
    unsafe { CoTaskMemFree(raw.cast()) };
    path
}

/// The first `limit` entries of the user's Desktop folder (`FOLDERID_Desktop`), hidden ones included, then of the
/// public Desktop when the user's has fewer. `desktop.ini` is skipped: it's folder settings, never shown as an item.
pub fn desktop_items(limit: usize) -> Vec<PathBuf> {
    let mut items = Vec::new();
    for folder in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop].into_iter().filter_map(known_folder) {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            if items.len() == limit {
                return items;
            }
            if !entry.file_name().eq_ignore_ascii_case("desktop.ini") {
                items.push(entry.path());
            }
        }
    }
    items
}

/// The label Explorer would show: the file name, without the extension of a shortcut.
pub fn label(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match path.extension().and_then(|e| e.to_str()) {
        Some(e) if e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url") => {
            path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name)
        }
        _ => name,
    }
}

enum Request {
    Load(Vec<PathBuf>, u32),
    Quit,
}

/// One background STA thread that runs shell icon requests in order and posts `msg` to the window when a batch is done.
pub struct Worker {
    requests: Sender<Request>,
    pub batches: Receiver<Batch>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(hwnd: HWND, msg: u32) -> Self {
        let (requests, inbox) = mpsc::channel::<Request>();
        let (outbox, batches) = mpsc::channel::<Batch>();
        let hwnd = hwnd as usize;
        let thread = thread::Builder::new()
            .name("shell icons".into())
            .spawn(move || {
                let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
                for request in inbox {
                    let Request::Load(paths, pixels) = request else { break };
                    let started = Instant::now();
                    let icons = paths.iter().map(|p| load(p, pixels)).collect();
                    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                    if outbox.send(Batch { icons, elapsed_ms }).is_err() {
                        break;
                    }
                    unsafe { PostMessageW(hwnd as HWND, msg, 0 as WPARAM, 0 as LPARAM) };
                }
                if hr.is_ok() {
                    unsafe { CoUninitialize() };
                }
            })
            .expect("start the shell icon thread");
        Self { requests, batches, thread: Some(thread) }
    }

    /// Asks for each path's icon at `pixels` physical pixels.
    pub fn load(&self, paths: Vec<PathBuf>, pixels: u32) {
        let _ = self.requests.send(Request::Load(paths, pixels));
    }

    /// Ends the thread (and its COM apartment) and waits for it.
    pub fn stop(&mut self) {
        let _ = self.requests.send(Request::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One icon, with 0.1.4's flags (`SIIGBF_RESIZETOFIT`, so a thumbnail for pictures and videos).
fn load(path: &Path, pixels: u32) -> Result<IconPixels, i32> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }.map_err(|e| e.code().0)?;
    let size = SIZE { cx: pixels as i32, cy: pixels as i32 };
    let hbm = unsafe { factory.GetImage(size, SIIGBF_RESIZETOFIT) }.map_err(|e| e.code().0)?;
    let result = to_pixels(hbm.0);
    unsafe { DeleteObject(hbm.0) };
    result
}

fn to_pixels(hbm: *mut core::ffi::c_void) -> Result<IconPixels, i32> {
    const E_FAIL: i32 = 0x8000_4005_u32 as i32;
    let mut bmp = BITMAP::default();
    if unsafe { GetObjectW(hbm, size_of::<BITMAP>() as i32, (&raw mut bmp).cast()) } == 0 {
        return Err(E_FAIL);
    }
    let (w, h) = (bmp.bmWidth, bmp.bmHeight.abs());
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = vec![0u8; (w * h * 4) as usize];
    let dc = unsafe { GetDC(std::ptr::null_mut()) };
    let lines = unsafe { GetDIBits(dc, hbm, 0, h as u32, bits.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS) };
    unsafe { ReleaseDC(std::ptr::null_mut(), dc) };
    if lines == 0 {
        return Err(E_FAIL);
    }
    // Thumbnails of photos often come with an all-zero alpha channel; they're opaque, not invisible.
    if bits.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        bits.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    }
    Ok(IconPixels { width: w as u32, height: h as u32, pixels: bits })
}
