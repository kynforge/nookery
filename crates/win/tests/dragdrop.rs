//! Drag and drop: Nookery's own data object, and the nook window as a drop target and a drag
//! source. Nothing here moves the real mouse or drops anything anywhere real: the drop target
//! is driven by calling its `IDropTarget` methods with a test data object, and a drag out runs
//! through the development-build hook that stands in for `DoDragDrop`. Every window is hidden
//! and unattached; every path is made up and never touched.
//!
//! Development builds only: these tests use the windows' test hooks.
#![cfg(debug_assertions)]

use nookery_core::drops::{self, DropContext, DropEffect, parent_is};
use nookery_core::items::ItemInfo;
use nookery_core::model::{IconSize, Nook, NookKind, NookTint, Placement, Rect, SortOrder};
use nookery_core::view::{NookView, Notice, ViewItem};
use nookery_win::desktop_layer;
use nookery_win::dragdrop::{self, DragOutcome, DropData};
use nookery_win::nook_window::{NookHost, NookWindow};
use nookery_win::render::IconPixels;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Foundation::{DV_E_FORMATETC, HGLOBAL, POINTL};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropTarget,
    OleInitialize, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};

const DESKTOP: &str = r"C:\Users\Test\Desktop";

fn ole() {
    // Each test runs on a thread of its own: OLE on it, as nookery.exe's UI thread has.
    let _ = unsafe { OleInitialize(None) };
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

// ---- reading a data object --------------------------------------------------------------------

fn formatetc(format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn registered(name: windows::core::PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

fn get(data: &IDataObject, format: u16) -> windows::core::Result<Vec<u8>> {
    let mut medium = unsafe { data.GetData(&formatetc(format)) }?;
    let bytes = unsafe {
        let h = medium.u.hGlobal;
        let size = windows::Win32::System::Memory::GlobalSize(h);
        let p = GlobalLock(h) as *const u8;
        let bytes = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(h);
        bytes
    };
    unsafe { ReleaseStgMedium(&mut medium) };
    Ok(bytes)
}

fn hdrop_paths(data: &IDataObject) -> Vec<String> {
    let mut medium = unsafe { data.GetData(&formatetc(CF_HDROP.0)) }.expect("CF_HDROP");
    let drop = HDROP(unsafe { medium.u.hGlobal.0 });
    let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
    let paths = (0..count)
        .map(|i| {
            let len = unsafe { DragQueryFileW(drop, i, None) } as usize;
            let mut buf = vec![0u16; len + 1];
            unsafe { DragQueryFileW(drop, i, Some(&mut buf)) };
            String::from_utf16_lossy(&buf[..len])
        })
        .collect();
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

fn set(data: &IDataObject, format: u16, bytes: &[u8]) {
    let h: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.unwrap();
    unsafe {
        let p = GlobalLock(h) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
    }
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: h },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    unsafe { data.SetData(&formatetc(format), &medium, true) }.expect("SetData");
}

fn long_path() -> String {
    format!(
        r"C:\Users\Test\{}\{}\{}.txt",
        "a".repeat(100),
        "b".repeat(100),
        "c".repeat(100)
    )
}

#[test]
fn the_data_object_round_trips_cf_hdrop_and_its_own_format() {
    ole();
    let paths = vec![
        format!(r"{DESKTOP}\Ünïcødé 日本語 ✓.txt"),
        long_path(),
        format!(r"{DESKTOP}\plain.txt"),
    ];
    assert!(paths[1].len() > 260);
    let data = dragdrop::data_object(&paths, true);

    assert_eq!(hdrop_paths(&data), paths);
    let own = get(&data, dragdrop::internal_format()).unwrap();
    let end = own.iter().position(|&b| b == 0).unwrap();
    let lines: Vec<String> = String::from_utf8(own[..end].to_vec())
        .unwrap()
        .split('\n')
        .map(str::to_owned)
        .collect();
    assert_eq!(lines, paths);
    assert_eq!(
        DropData::read(&data),
        DropData {
            paths: paths.clone(),
            internal: true
        }
    );

    // Without real files, only Nookery's own format.
    let internal_only = dragdrop::data_object(&paths, false);
    assert!(unsafe { internal_only.QueryGetData(&formatetc(CF_HDROP.0)) }.is_err());
    assert!(get(&internal_only, CF_HDROP.0).is_err());
    assert_eq!(DropData::read(&internal_only).paths, paths);
}

#[test]
fn get_data_of_an_unknown_format_fails_cleanly_and_set_data_keeps_any_format() {
    ole();
    let data = dragdrop::data_object(&[format!(r"{DESKTOP}\a.txt")], true);
    let unknown = registered(w!("Nookery.Test.Unknown"));
    let err = get(&data, unknown).unwrap_err();
    assert_eq!(err.code(), DV_E_FORMATETC);
    assert_eq!(
        unsafe { data.QueryGetData(&formatetc(unknown)) },
        DV_E_FORMATETC
    );

    // What the drag image helper does: its own formats, given and read back.
    let format = registered(w!("Nookery.Test.Format"));
    set(&data, format, &[1, 2, 3, 4, 5]);
    assert_eq!(&get(&data, format).unwrap()[..5], &[1, 2, 3, 4, 5]);
    // Set again, it replaces.
    set(&data, format, &[9, 8]);
    assert_eq!(&get(&data, format).unwrap()[..2], &[9, 8]);

    // Listed with the others.
    let list = unsafe { data.EnumFormatEtc(1) }.unwrap();
    let mut found = Vec::new();
    loop {
        let mut one = [FORMATETC::default()];
        let mut fetched = 0;
        if unsafe { list.Next(&mut one, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        found.push(one[0].cfFormat);
    }
    assert!(found.contains(&format));
    assert!(found.contains(&CF_HDROP.0));
    assert!(found.contains(&dragdrop::internal_format()));
    assert_eq!(found.len(), 3);
}

#[test]
fn drop_data_prefers_the_internal_format() {
    ole();
    let ours = vec![format!(r"{DESKTOP}\ours.txt")];
    let theirs = vec![r"C:\Elsewhere\theirs.txt".to_owned()];

    let both = dragdrop::data_object(&ours, false);
    set(&both, CF_HDROP.0, &dragdrop::drop_files(&theirs));
    assert_eq!(
        DropData::read(&both),
        DropData {
            paths: ours,
            internal: true
        }
    );

    let files_only = dragdrop::new_data_object();
    set(&files_only, CF_HDROP.0, &dragdrop::drop_files(&theirs));
    assert_eq!(
        DropData::read(&files_only),
        DropData {
            paths: theirs,
            internal: false
        }
    );

    assert_eq!(
        DropData::read(&dragdrop::new_data_object()),
        DropData::default()
    );
}

// ---- the nook window as a drop target ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Dropped(String, Vec<String>, Option<usize>, bool),
    Prepare(Vec<String>),
    Finish(Vec<String>, DragOutcome),
}

/// A host that decides effects with the core rules, as the app does, and records the rest.
struct Host {
    nook: Nook,
    calls: Vec<Call>,
    sandboxed: bool,
}

impl Host {
    fn effect(nook: &Nook, data: &DropData, ctrl: bool) -> DropEffect {
        let on_desktop = |p: &str| parent_is(p, DESKTOP);
        let shared = |_: &str| false;
        let cx = DropContext {
            user_desktop: DESKTOP,
            on_desktop: &on_desktop,
            shared: &shared,
            sandbox_root: None,
        };
        drops::drop_effect(nook, &data.paths, data.internal, ctrl, &cx)
    }
}

impl NookHost for Host {
    fn others(&self, _id: &str) -> Vec<Rect> {
        Vec::new()
    }
    fn work_area(&self, _r: Rect) -> Rect {
        r(0.0, 0.0, 1600.0, 900.0)
    }
    fn commit(&mut self, _id: &str, _r: Rect) {}
    fn toggle_rolled_up(&mut self, _id: &str) {}
    fn open(&mut self, _paths: &[String]) {}
    fn hide_shared_now(&mut self) {}
    fn nook_menu(&mut self, _id: &str, _at_px: POINT) {}
    fn item_menu(&mut self, _id: &str, _paths: &[String], _at_px: POINT, _extended: bool) {}
    fn hover_item(&mut self, _id: &str, _path: &str) {}
    fn notice_answered(&mut self, _id: &str, _button: Option<usize>) {}
    fn recycle(&mut self, _id: &str, _paths: &[String]) {}
    fn rename_item(&mut self, _id: &str, _path: &str, _label: &str) {}
    fn rename_nook(&mut self, _id: &str, _title: &str) {}
    fn icon(&self, _path: &str, px: u32) -> Option<Arc<IconPixels>> {
        Some(Arc::new(IconPixels {
            width: px,
            height: px,
            pixels: vec![0x80; (px * px * 4) as usize],
        }))
    }
    fn drop_effect(&self, _id: &str, data: &DropData, ctrl: bool) -> DropEffect {
        Host::effect(&self.nook, data, ctrl)
    }
    fn dropped(&mut self, id: &str, data: DropData, index: Option<usize>, ctrl: bool) {
        self.calls
            .push(Call::Dropped(id.into(), data.paths, index, ctrl));
    }
    fn prepare_drag_out(&mut self, paths: &[String]) -> bool {
        self.calls.push(Call::Prepare(paths.to_vec()));
        true
    }
    fn finish_drag_out(&mut self, paths: &[String], outcome: DragOutcome) {
        self.calls.push(Call::Finish(paths.to_vec(), outcome));
    }
    fn sandboxed(&self) -> bool {
        self.sandboxed
    }
}

fn r(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn path(i: usize) -> String {
    format!(r"{DESKTOP}\Item {i}.txt")
}

fn nook(id: &str, n: usize, rolled_up: bool, at: Rect) -> Nook {
    Nook {
        id: id.into(),
        title: id.into(),
        kind: NookKind::Group,
        folder_path: None,
        items: (0..n).map(path).collect(),
        placement: Placement {
            display_id: "DISPLAY1".into(),
            display_bounds: r(0.0, 0.0, 1600.0, 900.0),
            rect: at,
        },
        rolled_up,
        tint: NookTint::None,
        icon_size: IconSize::Medium,
        sort: SortOrder::Manual,
        collects: None,
        sort_rules: Vec::new(),
        look: Default::default(),
        gradient: None,
        transparency: 0,
    }
}

fn items(nook: &Nook) -> Vec<ViewItem> {
    nook.items
        .iter()
        .map(|p| ViewItem {
            info: ItemInfo {
                path: p.clone(),
                name: p.rsplit('\\').next().unwrap().to_owned(),
                is_directory: false,
                modified: SystemTime::UNIX_EPOCH,
            },
            still_on_desktop: false,
        })
        .collect()
}

struct Fixture {
    window: Rc<RefCell<NookWindow>>,
    hwnd: HWND,
    host: Rc<RefCell<Host>>,
    nook: Nook,
}

fn window(nook: Nook) -> Fixture {
    ole();
    let host = Rc::new(RefCell::new(Host {
        nook: nook.clone(),
        calls: Vec::new(),
        sandboxed: false,
    }));
    let dyn_host: Rc<RefCell<dyn NookHost>> = host.clone();
    let rect = nook.placement.rect;
    let window =
        NookWindow::create_unattached(&nook, items(&nook), rect, false, dyn_host).expect("window");
    let hwnd = window.hwnd();
    Fixture {
        window: Rc::new(RefCell::new(window)),
        hwnd,
        host,
        nook,
    }
}

impl Fixture {
    fn target(&self) -> IDropTarget {
        self.window
            .borrow()
            .drop_target_for_tests()
            .expect("the window is a drop target")
    }

    fn rect(&self) -> RECT {
        self.window.borrow().probe().window
    }

    fn scale(&self) -> f64 {
        f64::from(self.window.borrow().probe().dpi) / 96.0
    }

    /// Item `i`'s centre (or a point `dx` DIPs right of its left edge), in client pixels.
    fn item_client(&self, i: usize, dx: Option<f64>) -> (i32, i32) {
        let rc = self.rect();
        let s = self.scale();
        let view = NookView::new(
            &self.nook,
            items(&self.nook),
            false,
            f64::from(rc.right - rc.left) / s,
            f64::from(rc.bottom - rc.top) / s,
        );
        let item = view.item_rect(i);
        let x = item.x + dx.unwrap_or(item.width / 2.0);
        let y = item.y + item.height / 2.0;
        ((x * s).round() as i32, (y * s).round() as i32)
    }

    fn item_screen(&self, i: usize, dx: Option<f64>) -> POINTL {
        let (x, y) = self.item_client(i, dx);
        let rc = self.rect();
        POINTL {
            x: rc.left + x,
            y: rc.top + y,
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.host.borrow().calls.clone()
    }

    fn send(&self, msg: u32, wparam: usize, lparam: LPARAM) {
        unsafe { SendMessageW(self.hwnd, msg, wparam, lparam) };
    }
}

fn lparam((x, y): (i32, i32)) -> LPARAM {
    ((y as u16 as u32) << 16 | x as u16 as u32) as i32 as LPARAM
}

const ALL: DROPEFFECT = DROPEFFECT(DROPEFFECT_MOVE.0 | DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);

fn enter(t: &IDropTarget, data: &IDataObject, keys: MODIFIERKEYS_FLAGS, pt: POINTL) -> u32 {
    let mut effect = ALL;
    unsafe { t.DragEnter(data, keys, pt, &mut effect) }.expect("DragEnter");
    effect.0
}

fn over(t: &IDropTarget, keys: MODIFIERKEYS_FLAGS, pt: POINTL) -> u32 {
    let mut effect = ALL;
    unsafe { t.DragOver(keys, pt, &mut effect) }.expect("DragOver");
    effect.0
}

fn drop_on(t: &IDropTarget, data: &IDataObject, keys: MODIFIERKEYS_FLAGS, pt: POINTL) -> u32 {
    let mut effect = ALL;
    unsafe { t.Drop(data, keys, pt, &mut effect) }.expect("Drop");
    effect.0
}

fn code(e: DropEffect) -> u32 {
    match e {
        DropEffect::None => 0,
        DropEffect::Copy => DROPEFFECT_COPY.0,
        DropEffect::Move => DROPEFFECT_MOVE.0,
    }
}

/// Handles this thread's waiting messages for `d`.
fn pump(d: Duration) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };
    let until = Instant::now() + d;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while Instant::now() < until {
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

const PLACE: Rect = Rect {
    x: 100.0,
    y: 100.0,
    width: 300.0,
    height: 300.0,
};

#[test]
fn the_drop_target_gives_the_effect_the_core_rules_give() {
    let group = window(nook("group", 3, false, PLACE));
    let folder_nook = Nook {
        kind: NookKind::Folder,
        folder_path: Some(r"C:\Users\Test\Projects".into()),
        sort: SortOrder::Name,
        items: Vec::new(),
        ..nook("folder", 0, false, r(420.0, 100.0, 300.0, 300.0))
    };
    let folder = window(folder_nook);
    let cases: Vec<(Vec<String>, bool, bool)> = vec![
        (vec![format!(r"{DESKTOP}\on the desktop.txt")], false, false),
        (vec![r"C:\Elsewhere\same drive.txt".into()], false, false),
        (vec![r"C:\Elsewhere\same drive.txt".into()], false, true),
        (vec![r"D:\Elsewhere\other drive.txt".into()], false, false),
        (
            vec![r"C:\Users\Test\Projects\already there.txt".into()],
            false,
            false,
        ),
        (vec![r"C:\Users\Test\Projects".into()], false, false),
        (vec![format!(r"{DESKTOP}\from a nook.txt")], true, false),
    ];
    let mut differed = false;
    for f in [&group, &folder] {
        let t = f.target();
        let pt = f.item_screen(0, None);
        for (paths, internal, ctrl) in &cases {
            let data = dragdrop::data_object(paths, true);
            if !internal {
                // From Explorer: files only.
                let files = dragdrop::new_data_object();
                let bytes = dragdrop::drop_files(paths);
                set(&files, CF_HDROP.0, &bytes);
                let _ = data;
                let data = files;
                let read = DropData {
                    paths: paths.clone(),
                    internal: false,
                };
                let want = code(Host::effect(&f.nook, &read, *ctrl));
                let keys = if *ctrl {
                    MK_LBUTTON | MK_CONTROL
                } else {
                    MK_LBUTTON
                };
                assert_eq!(enter(&t, &data, keys, pt), want, "{paths:?} {ctrl}");
                assert_eq!(over(&t, keys, pt), want, "{paths:?} {ctrl}");
                differed |= want != code(DropEffect::Move);
            } else {
                let read = DropData::read(&data);
                let want = code(Host::effect(&f.nook, &read, *ctrl));
                assert_eq!(enter(&t, &data, MK_LBUTTON, pt), want);
                assert_eq!(over(&t, MK_LBUTTON, pt), want);
            }
            unsafe { t.DragLeave() }.unwrap();
        }
    }
    assert!(differed, "the cases cover more than one effect");

    // Only what the source allows: a Move offered where only Copy is allowed is none.
    let t = group.target();
    let data = dragdrop::data_object(&[format!(r"{DESKTOP}\x.txt")], true);
    let mut effect = DROPEFFECT_COPY;
    unsafe { t.DragEnter(&data, MK_LBUTTON, group.item_screen(0, None), &mut effect) }.unwrap();
    assert_eq!(effect.0, 0);
    unsafe { t.DragLeave() }.unwrap();
    assert!(group.calls().is_empty());
}

#[test]
fn drop_always_reports_none_and_returns_before_any_file_work_starts() {
    let f = window(nook("group", 3, false, PLACE));
    let t = f.target();
    let dropped = vec![r"C:\Elsewhere\new.txt".to_owned()];
    let data = dragdrop::data_object(&dropped, true);
    // The left part of the second item: it lands before it.
    let pt = f.item_screen(1, Some(2.0));

    assert_eq!(enter(&t, &data, MK_LBUTTON, pt), DROPEFFECT_MOVE.0);
    assert!(f.window.borrow().probe().drag_over);
    assert_eq!(over(&t, MK_LBUTTON, pt), DROPEFFECT_MOVE.0);
    assert_eq!(drop_on(&t, &data, MODIFIERKEYS_FLAGS(0), pt), 0);
    assert!(!f.window.borrow().probe().drag_over);
    // Nothing reached the host while OLE's Drop ran.
    assert!(f.calls().is_empty());

    pump(Duration::from_millis(100));
    assert_eq!(
        f.calls(),
        vec![Call::Dropped(
            "group".into(),
            dropped.clone(),
            Some(1),
            false
        )]
    );

    // With Ctrl, over the title (no drop index).
    let rc = f.rect();
    let title = POINTL {
        x: rc.left + 40,
        y: rc.top + 10,
    };
    enter(&t, &data, MK_LBUTTON | MK_CONTROL, title);
    assert_eq!(drop_on(&t, &data, MK_CONTROL, title), 0);
    pump(Duration::from_millis(100));
    assert_eq!(
        f.calls().last(),
        Some(&Call::Dropped("group".into(), dropped, None, true))
    );
}

#[test]
fn while_a_notice_shows_every_drop_is_refused() {
    let f = window(nook("group", 3, false, PLACE));
    f.window.borrow_mut().show_notice(Some(Notice {
        title: "Delete this nook?".into(),
        body: "Its items go back on the desktop.".into(),
        buttons: vec!["Delete nook".into(), "Cancel".into()],
        default: 1,
        accent: Some(0),
        cancel: Some(1),
    }));
    let t = f.target();
    let data = dragdrop::data_object(&[r"C:\Elsewhere\new.txt".to_owned()], true);
    let pt = f.item_screen(0, None);

    assert_eq!(enter(&t, &data, MK_LBUTTON, pt), 0);
    assert_eq!(over(&t, MK_LBUTTON, pt), 0);
    assert_eq!(drop_on(&t, &data, MODIFIERKEYS_FLAGS(0), pt), 0);
    pump(Duration::from_millis(100));
    assert!(f.calls().is_empty());
}

#[test]
fn a_drag_over_a_rolled_up_nook_opens_it_and_leaving_restarts_its_peek() {
    let f = window(nook("group", 3, true, PLACE));
    let t = f.target();
    let data = dragdrop::data_object(&[r"C:\Elsewhere\new.txt".to_owned()], true);
    let rc = f.rect();
    let title = POINTL {
        x: rc.left + 40,
        y: rc.top + 10,
    };
    assert!(!f.window.borrow().probe().peeking);

    enter(&t, &data, MK_LBUTTON, title);
    assert!(f.window.borrow().probe().peeking);
    assert!(!f.window.borrow().probe().peek_timer);

    unsafe { t.DragLeave() }.unwrap();
    assert!(
        f.window.borrow().probe().peek_timer,
        "the peek closes later"
    );
}

// ---- dragging out -------------------------------------------------------------------------------

/// Presses item `i` and moves past the drag distance, as the user starts a drag.
fn start_drag(f: &Fixture, i: usize) {
    let from = f.item_client(i, None);
    f.send(WM_LBUTTONDOWN, 0x0001, lparam(from));
    f.send(WM_MOUSEMOVE, 0x0001, lparam((from.0 + 30, from.1 + 30)));
}

#[test]
fn during_a_drag_out_other_nooks_icon_replies_and_watcher_changes_are_handled() {
    let a = window(nook("a", 4, false, PLACE));
    let b = window(nook("b", 2, false, r(420.0, 100.0, 300.0, 300.0)));
    let ran = Rc::new(Cell::new(false));
    let b_target = b.target();
    let b_point = b.item_screen(0, Some(2.0));
    let dragged = path(0);
    {
        let (ran, a_window, a_host, b_window) = (
            ran.clone(),
            a.window.clone(),
            a.host.clone(),
            b.window.clone(),
        );
        let a_nook = a.nook.clone();
        let dragged = dragged.clone();
        dragdrop::set_drag_hook(Some(Box::new(move |data, _cancel_over| {
            ran.set(true);
            // Neither the source window nor its host is borrowed during the drag.
            assert!(a_host.try_borrow_mut().is_ok());
            assert_eq!(DropData::read(data).paths, vec![dragged.clone()]);

            // Another nook's DragOver.
            assert_eq!(
                enter(&b_target, data, MK_LBUTTON, b_point),
                DROPEFFECT_MOVE.0
            );
            assert_eq!(over(&b_target, MK_LBUTTON, b_point), DROPEFFECT_MOVE.0);
            // An icon reply for the source nook, and for the other.
            a_window.borrow_mut().icon_changed(&dragged);
            a_window.borrow_mut().redraw();
            b_window.borrow_mut().redraw();
            // A watcher change: the source nook loses an item meanwhile.
            let mut fewer = a_nook.clone();
            fewer.items.truncate(3);
            a_window.borrow_mut().update(&fewer, items(&fewer));
            // The drag's own message loop.
            pump(Duration::from_millis(50));
            // Dropped on the other nook.
            assert_eq!(drop_on(&b_target, data, MODIFIERKEYS_FLAGS(0), b_point), 0);
            Some(0)
        })));
    }

    start_drag(&a, 0);
    dragdrop::set_drag_hook(None);

    assert!(ran.get(), "the drag ran");
    assert_eq!(
        a.calls(),
        vec![
            Call::Prepare(vec![dragged.clone()]),
            Call::Finish(
                vec![dragged.clone()],
                DragOutcome {
                    dropped: true,
                    on_nook: true,
                    effect: 0
                }
            )
        ]
    );
    pump(Duration::from_millis(100));
    assert_eq!(
        b.calls(),
        vec![Call::Dropped("b".into(), vec![dragged], Some(0), false)]
    );
    // The source window still works.
    a.send(WM_LBUTTONUP, 0, lparam(a.item_client(1, None)));
    assert!(a.window.borrow().probe().pending == 0);
}

#[test]
fn a_drag_carries_the_pressed_item_and_closes_the_rename_editor() {
    let f = window(nook("group", 4, false, PLACE));
    let carried: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
    {
        let carried = carried.clone();
        dragdrop::set_drag_hook(Some(Box::new(move |data, _| {
            carried.borrow_mut().push(DropData::read(data).paths);
            Some(0)
        })));
    }
    f.window.borrow_mut().start_item_rename(&path(0));
    assert!(f.window.borrow().probe().editor.is_some());

    start_drag(&f, 2);
    assert_eq!(*carried.borrow(), vec![vec![path(2)]]);
    assert!(
        f.window.borrow().probe().editor.is_none(),
        "the editor closed"
    );
    assert_eq!(f.window.borrow().probe().selected, vec![2]);

    // A press that doesn't move past the drag distance is a click, not a drag.
    let at = f.item_client(1, None);
    f.send(WM_LBUTTONDOWN, 0x0001, lparam(at));
    f.send(WM_MOUSEMOVE, 0x0001, lparam((at.0 + 1, at.1)));
    f.send(WM_LBUTTONUP, 0, lparam(at));
    assert_eq!(carried.borrow().len(), 1);
    // Nor does a move with the button up.
    f.send(WM_MOUSEMOVE, 0, lparam((at.0 + 40, at.1 + 40)));
    assert_eq!(carried.borrow().len(), 1);
    dragdrop::set_drag_hook(None);
}

#[test]
fn a_drag_out_released_over_the_desktop_cancels_itself_only_in_a_sandbox() {
    ole();
    let progman = desktop_layer::progman();
    if !progman.is_null() {
        assert!(dragdrop::release_cancelled(true, progman));
        assert!(dragdrop::release_cancelled(
            true,
            desktop_layer::icon_list()
        ));
        assert!(!dragdrop::release_cancelled(false, progman));
    }
    let f = window(nook("group", 1, false, PLACE));
    assert!(!dragdrop::release_cancelled(true, f.hwnd));
    assert!(!dragdrop::release_cancelled(true, std::ptr::null_mut()));

    // The drag out gets the host's word.
    f.host.borrow_mut().sandboxed = true;
    let asked = Rc::new(Cell::new(None));
    {
        let asked = asked.clone();
        dragdrop::set_drag_hook(Some(Box::new(move |_, cancel_over| {
            // Over no window at all (far off every screen): not the desktop.
            asked.set(Some(cancel_over(POINT {
                x: -32000,
                y: -32000,
            })));
            None
        })));
    }
    start_drag(&f, 0);
    dragdrop::set_drag_hook(None);
    assert_eq!(asked.get(), Some(false));
}

#[test]
fn a_drag_out_reports_how_it_ended_with_any_effect_the_target_wrote_back() {
    let f = window(nook("group", 2, false, PLACE));
    // Another app's target: a reported "none" (an optimised move), with the effect it
    // performed written back on the data object.
    dragdrop::set_drag_hook(Some(Box::new(|data, _| {
        let performed = registered(w!("Performed DropEffect"));
        set(data, performed, &DROPEFFECT_MOVE.0.to_le_bytes());
        Some(0)
    })));
    start_drag(&f, 0);
    // Cancelled (Esc, or released where it may not drop).
    dragdrop::set_drag_hook(Some(Box::new(|_, _| None)));
    start_drag(&f, 1);
    dragdrop::set_drag_hook(None);

    let finished: Vec<DragOutcome> = f
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Finish(_, outcome) => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(
        finished,
        vec![
            DragOutcome {
                dropped: true,
                on_nook: false,
                effect: DROPEFFECT_MOVE.0
            },
            DragOutcome::default()
        ]
    );
    assert!(finished[0].handed_off());
    assert!(!finished[1].handed_off());
}
