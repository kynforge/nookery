//! The shell helper's parts that run without a helper process: icons from the shell, the
//! protocol, the helper's loop (`serve`) over in-memory and pipe streams, and the icon cache.
//! The client, which starts a real helper, is tested in `apps/nookery/tests/shell_host.rs`.

use nookery_win::render::IconPixels;
use nookery_win::shell_host::{
    Extra, IconCache, MAX_EXTRA_ID, MenuOutcome, Reply, Request, Verb, load_icon, open, read_reply,
    read_request, run_verb, serve, write_reply, write_request,
};
use std::io::{self, Cursor, Read, Write};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn notepad() -> String {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{windir}\System32\notepad.exe")
}

const MISSING: &str = r"C:\definitely\not\here.xyz";

// ---- icons (ported from ShellIconTests) ------------------------------------------------------

#[test]
fn a_program_gets_a_real_icon_with_transparency() {
    let icon = load_icon(&notepad(), 48).expect("notepad has an icon");

    assert_eq!((icon.width, icon.height), (48, 48));
    assert_eq!(icon.pixels.len(), 48 * 48 * 4);
    let alphas: Vec<u8> = icon
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[3])
        .collect();
    assert!(alphas.contains(&0), "transparent corners");
    assert!(alphas.contains(&255), "a solid body");
}

#[test]
fn a_missing_file_gets_nothing() {
    assert_eq!(load_icon(MISSING, 48), None);
}

#[test]
fn a_path_that_isnt_absolute_gets_nothing() {
    assert_eq!(load_icon("notepad.exe", 32), None);
    assert_eq!(
        load_icon(
            r"System32
otepad.exe",
            32
        ),
        None
    );
}

#[test]
fn an_icon_is_never_bigger_than_asked() {
    for px in [16, 20, 48, 100] {
        let icon = load_icon(&notepad(), px).unwrap();
        assert!(icon.width <= px && icon.height <= px, "{px}");
    }
}

#[test]
fn opening_needs_an_absolute_path_that_exists() {
    // Nothing is opened: "notepad.exe" alone would start Notepad if it went to the shell.
    assert!(open("notepad.exe").is_err());
    assert!(open(MISSING).is_err());
}

#[test]
fn every_verb_needs_an_absolute_path_that_exists() {
    for verb in [
        Verb::RunAs,
        Verb::OpenWith,
        Verb::Properties,
        Verb::ShowTarget,
    ] {
        assert_eq!(run_verb(MISSING, verb), Err(2), "{verb:?}"); // ERROR_FILE_NOT_FOUND
        assert!(run_verb("notepad.exe", verb).is_err(), "{verb:?}");
    }
}

#[test]
fn show_target_needs_a_shortcut_whose_target_exists() {
    let dir = tempfile::tempdir().unwrap();
    // Not a shortcut at all.
    let text = dir.path().join("plain.txt");
    std::fs::write(&text, "x").unwrap();
    assert!(run_verb(text.to_str().unwrap(), Verb::ShowTarget).is_err());

    // A shortcut to something that's gone: nothing opens.
    let gone = dir.path().join("gone.txt");
    let link = dir.path().join("gone.lnk");
    make_shortcut(&link, &gone);
    assert_eq!(run_verb(link.to_str().unwrap(), Verb::ShowTarget), Err(2));
}

/// Writes a shortcut at `link` pointing to `target`.
fn make_shortcut(link: &std::path::Path, target: &std::path::Path) {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    // SAFETY: plain COM calls on this test's thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell_link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        shell_link.SetPath(&HSTRING::from(target)).unwrap();
        let file: IPersistFile = shell_link.cast().unwrap();
        file.Save(&HSTRING::from(link), true).unwrap();
    }
    assert!(link.exists());
}

#[test]
fn a_size_of_zero_gets_nothing() {
    assert_eq!(load_icon(&notepad(), 0), None);
}

// ---- protocol --------------------------------------------------------------------------------

fn request_round_trip(request: Request) {
    let mut bytes = Vec::new();
    write_request(&mut bytes, &request).unwrap();
    let mut input = Cursor::new(bytes);
    assert_eq!(read_request(&mut input).unwrap(), Some(request));
    assert_eq!(
        read_request(&mut input).unwrap(),
        None,
        "clean end after one frame"
    );
}

fn reply_round_trip(reply: Reply) {
    let mut bytes = Vec::new();
    write_reply(&mut bytes, &reply).unwrap();
    let mut input = Cursor::new(bytes);
    assert_eq!(read_reply(&mut input).unwrap(), Some(reply));
    assert_eq!(read_reply(&mut input).unwrap(), None);
}

fn icon(px: u32) -> IconPixels {
    IconPixels {
        width: px,
        height: px,
        pixels: (0..px * px * 4).map(|i| (i % 251) as u8).collect(),
    }
}

#[test]
fn every_request_round_trips() {
    request_round_trip(Request::Icon {
        path: r"C:\Users\Test\Desktop\notes.txt".into(),
        px: 48,
    });
    request_round_trip(Request::Icon {
        path: "C:\\Users\\Zoë\\Desktop\\日本語 ✓ 🦀.txt".into(),
        px: 256,
    });
    request_round_trip(Request::Open {
        path: "C:\\Users\\Zoë\\Desktop\\Ünïcödé folder".into(),
    });
    request_round_trip(Request::Open {
        path: String::new(),
    });
}

#[test]
fn every_reply_round_trips() {
    reply_round_trip(Reply::Icon(None));
    reply_round_trip(Reply::Icon(Some(icon(16))));
    reply_round_trip(Reply::Icon(Some(icon(256))));
    reply_round_trip(Reply::Icon(Some(IconPixels {
        width: 40,
        height: 30,
        pixels: vec![7; 40 * 30 * 4],
    })));
    reply_round_trip(Reply::Opened(Ok(())));
    reply_round_trip(Reply::Opened(Err(2)));
    reply_round_trip(Reply::Opened(Err(0x8007_0002)));
}

fn extra(id: u16, text: &str, default: bool) -> Extra {
    Extra {
        id,
        text: text.into(),
        default,
    }
}

#[test]
fn every_shell_request_round_trips() {
    let several = vec![
        "C:\\Users\\Zoë\\Desktop\\日本語 ✓ 🦀.txt".to_string(),
        r"C:\Users\Test\Desktop\b.txt".to_string(),
        String::new(),
    ];
    request_round_trip(Request::Prepare {
        paths: several.clone(),
    });
    request_round_trip(Request::Prepare { paths: vec![] });
    request_round_trip(Request::Menu {
        paths: several.clone(),
        at: (-1920, 2160),
        extended: true,
        extras: vec![
            extra(1, "Open", true),
            extra(MAX_EXTRA_ID, "Öffnen mit… ✓", false),
            extra(u16::MAX, "", false),
        ],
    });
    request_round_trip(Request::Menu {
        paths: vec![r"C:\a.txt".into()],
        at: (i32::MIN, i32::MAX),
        extended: false,
        extras: vec![],
    });
    for verb in [
        Verb::RunAs,
        Verb::OpenWith,
        Verb::Properties,
        Verb::ShowTarget,
    ] {
        request_round_trip(Request::Verb {
            path: "C:\\Users\\Zoë\\Desktop\\Ünïcödé.lnk".into(),
            verb,
        });
    }
    #[cfg(debug_assertions)]
    {
        request_round_trip(Request::Verbs { paths: several });
        request_round_trip(Request::TestWindow { ms: 4000 });
    }
}

#[test]
fn every_shell_reply_round_trips() {
    reply_round_trip(Reply::Prepared);
    for outcome in [
        MenuOutcome::Dismissed,
        MenuOutcome::Ran,
        MenuOutcome::Rename,
        MenuOutcome::Extra(1),
        MenuOutcome::Extra(MAX_EXTRA_ID),
        MenuOutcome::Extra(u16::MAX),
    ] {
        reply_round_trip(Reply::Menu(Ok(outcome)));
    }
    reply_round_trip(Reply::Menu(Err(1223)));
    reply_round_trip(Reply::Verb(Ok(())));
    reply_round_trip(Reply::Verb(Err(2)));
    #[cfg(debug_assertions)]
    {
        reply_round_trip(Reply::Verbs(Ok(vec!["open".into(), "properties".into()])));
        reply_round_trip(Reply::Verbs(Ok(vec![])));
        reply_round_trip(Reply::Verbs(Err(0x8007_0002)));
        reply_round_trip(Reply::TestWindow);
    }
}

#[test]
fn every_file_operation_request_round_trips() {
    let several = vec![
        "C:\\Users\\Zoë\\Desktop\\日本語 ✓ 🦀.txt".to_string(),
        r"C:\Users\Test\Desktop\Folder".to_string(),
    ];
    for copy in [true, false] {
        request_round_trip(Request::Transfer {
            sources: several.clone(),
            folder: "C:\\Users\\Zoë\\Ünïcödé folder".into(),
            copy,
        });
    }
    request_round_trip(Request::Transfer {
        sources: vec![],
        folder: String::new(),
        copy: true,
    });
    request_round_trip(Request::Recycle {
        paths: several.clone(),
    });
    request_round_trip(Request::Recycle { paths: vec![] });
    for title in ["Choose a folder to show in a nook", "Wählen ✓ 🦀", ""] {
        request_round_trip(Request::PickFolder {
            title: title.into(),
        });
    }
}

#[test]
fn every_file_operation_reply_round_trips() {
    reply_round_trip(Reply::Transferred(Ok(vec![
        "C:\\Users\\Zoë\\Desktop\\日本語 (2).txt".into(),
        r"C:\Users\Test\Desktop\Folder".into(),
    ])));
    reply_round_trip(Reply::Transferred(Ok(vec![])));
    reply_round_trip(Reply::Transferred(Err(0x8027_0000)));
    reply_round_trip(Reply::Recycled(Ok(true)));
    reply_round_trip(Reply::Recycled(Ok(false)));
    reply_round_trip(Reply::Recycled(Err(5)));
    reply_round_trip(Reply::Picked(None));
    reply_round_trip(Reply::Picked(Some("C:\\Users\\Zoë\\Ünïcödé".into())));
    reply_round_trip(Reply::Picked(Some(String::new())));
}

#[test]
fn a_list_count_past_the_bytes_left_is_refused() {
    let mut body = vec![3u8];
    body.extend(u32::MAX.to_le_bytes());
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend(&body);
    assert_eq!(
        read_request(&mut Cursor::new(frame)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn a_frame_cut_short_is_an_error_not_an_end() {
    let mut bytes = Vec::new();
    write_reply(&mut bytes, &Reply::Icon(Some(icon(16)))).unwrap();
    for cut in [1, 3, 4, 10, bytes.len() - 1] {
        let err = read_reply(&mut Cursor::new(&bytes[..cut])).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "cut at {cut}");
    }
}

#[test]
fn malformed_frames_are_refused() {
    // An icon whose pixels don't match its size.
    let mut body = vec![1u8, 1];
    body.extend(4u32.to_le_bytes());
    body.extend(4u32.to_le_bytes());
    body.extend([0u8; 10]);
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend(&body);
    let err = read_reply(&mut Cursor::new(frame)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    // An unknown message.
    let frame = [1u8, 0, 0, 0, 0xEE];
    assert_eq!(
        read_request(&mut Cursor::new(frame)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // A length far past any real message is refused before anything is allocated.
    let frame = u32::MAX.to_le_bytes();
    assert_eq!(
        read_request(&mut Cursor::new(frame)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // A path that isn't UTF-8.
    let body = [2u8, 0xFF, 0xFE];
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend(body);
    assert_eq!(
        read_request(&mut Cursor::new(frame)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

// ---- the helper's loop ---------------------------------------------------------------------

fn requests(list: &[Request]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for r in list {
        write_request(&mut bytes, r).unwrap();
    }
    bytes
}

fn replies(bytes: Vec<u8>) -> Vec<Reply> {
    let mut input = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Some(r) = read_reply(&mut input).unwrap() {
        out.push(r);
    }
    out
}

/// Output shared with the test after `serve` returns.
#[derive(Clone, Default)]
struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn serve_answers_each_request_in_order_and_exits_when_its_input_closes() {
    let input = requests(&[
        Request::Icon {
            path: notepad(),
            px: 32,
        },
        Request::Icon {
            path: MISSING.into(),
            px: 32,
        },
        Request::Open {
            path: MISSING.into(),
        },
        Request::Icon {
            path: notepad(),
            px: 256,
        },
    ]);
    let output = Shared::default();
    let started = Instant::now();
    serve(Cursor::new(input), output.clone(), Duration::from_secs(60)).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "didn't wait for idle"
    );

    let got = replies(output.0.lock().unwrap().clone());
    assert_eq!(got.len(), 4);
    match &got[0] {
        Reply::Icon(Some(i)) => assert_eq!((i.width, i.height), (32, 32)),
        other => panic!("{other:?}"),
    }
    assert_eq!(got[1], Reply::Icon(None));
    match &got[2] {
        Reply::Opened(Err(code)) => assert_ne!(*code, 0),
        other => panic!("opening a missing file: {other:?}"),
    }
    match &got[3] {
        Reply::Icon(Some(i)) => assert_eq!((i.width, i.height), (256, 256)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn serve_exits_after_idle_with_no_request() {
    let (reader, mut writer) = io::pipe().unwrap();
    let output = Shared::default();
    let (done, finished) = mpsc::channel();
    let out = output.clone();
    thread::spawn(move || {
        let started = Instant::now();
        let result = serve(reader, out, Duration::from_millis(300));
        let _ = done.send((result.is_ok(), started.elapsed()));
    });
    // One request part way through restarts the wait.
    thread::sleep(Duration::from_millis(150));
    write_request(
        &mut writer,
        &Request::Icon {
            path: MISSING.into(),
            px: 16,
        },
    )
    .unwrap();

    let (ok, took) = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("serve exits while its input is still open");
    assert!(ok);
    assert!(
        took >= Duration::from_millis(400),
        "idle counts from the last request: {took:?}"
    );
    assert_eq!(
        replies(output.0.lock().unwrap().clone()),
        [Reply::Icon(None)]
    );
    drop(writer);
}

#[test]
fn serve_stops_on_a_broken_frame() {
    let mut input = requests(&[Request::Icon {
        path: MISSING.into(),
        px: 16,
    }]);
    input.extend([200u8, 0, 0]);
    let output = Shared::default();
    let result = serve(Cursor::new(input), output.clone(), Duration::from_secs(60));
    assert!(result.is_err());
    assert_eq!(
        replies(output.0.lock().unwrap().clone()),
        [Reply::Icon(None)]
    );
}

/// A reader that never returns, as a helper's stdin while its client is busy.
struct Never;
impl Read for Never {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        thread::sleep(Duration::from_secs(3600));
        Ok(0)
    }
}

#[test]
fn serve_exits_after_idle_even_when_nothing_ever_arrives() {
    let started = Instant::now();
    serve(Never, io::sink(), Duration::from_millis(200)).unwrap();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(190) && took < Duration::from_secs(5),
        "{took:?}"
    );
}

// ---- the cache -----------------------------------------------------------------------------

fn pixels(bytes: usize) -> IconPixels {
    let px = ((bytes / 4) as f64).sqrt() as u32;
    IconPixels {
        width: px,
        height: px,
        pixels: vec![0; (px * px * 4) as usize],
    }
}

#[test]
fn the_cache_finds_by_path_size_and_stamp() {
    let mut cache = IconCache::new();
    cache.insert(r"C:\a.txt", 32, 5, pixels(32 * 32 * 4));

    assert!(cache.get(r"C:\a.txt", 32, 5).is_some());
    assert!(
        cache.get(r"c:\A.TXT", 32, 5).is_some(),
        "paths compare as NTFS does"
    );
    assert!(cache.get(r"C:\a.txt", 48, 5).is_none());
    assert!(
        cache.get(r"C:\a.txt", 32, 6).is_none(),
        "a changed file misses"
    );
    assert!(cache.get(r"C:\b.txt", 32, 5).is_none());
}

#[test]
fn the_cache_holds_600_entries_and_drops_the_oldest_first() {
    let mut cache = IconCache::new();
    for i in 0..700 {
        cache.insert(&format!(r"C:\{i}.txt"), 16, 0, pixels(16 * 16 * 4));
        assert!(cache.len() <= 600);
    }
    assert_eq!(cache.len(), 600);
    assert!(cache.get(r"C:\99.txt", 16, 0).is_none());
    assert!(cache.get(r"C:\100.txt", 16, 0).is_some());
    assert!(cache.get(r"C:\699.txt", 16, 0).is_some());
}

#[test]
fn the_cache_holds_8_mib_of_pixels_and_drops_the_oldest_first() {
    let mut cache = IconCache::new();
    let each = 256 * 256 * 4; // 256 KiB
    for i in 0..40 {
        cache.insert(&format!(r"C:\{i}.png"), 256, 0, pixels(each));
        assert!(cache.bytes() <= 8 * 1024 * 1024);
    }
    assert_eq!(cache.len(), 32);
    assert_eq!(cache.bytes(), 32 * each);
    assert!(cache.get(r"C:\7.png", 256, 0).is_none());
    assert!(cache.get(r"C:\8.png", 256, 0).is_some());
}

#[test]
fn the_cache_counts_a_replaced_entry_once() {
    let mut cache = IconCache::with_limits(10, 1 << 20);
    for _ in 0..5 {
        cache.insert(r"C:\a.txt", 16, 0, pixels(16 * 16 * 4));
    }
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.bytes(), 16 * 16 * 4);
}

#[test]
fn the_cache_never_keeps_an_icon_bigger_than_its_byte_limit() {
    let mut cache = IconCache::with_limits(10, 1000);
    cache.insert(r"C:\small.txt", 8, 0, pixels(8 * 8 * 4));
    let big = cache.insert(r"C:\big.png", 64, 0, pixels(64 * 64 * 4));
    assert_eq!(big.width, 64, "the caller still gets its icon");
    assert!(cache.get(r"C:\big.png", 64, 0).is_none());
    assert!(cache.get(r"C:\small.txt", 8, 0).is_some());
    assert!(cache.bytes() <= 1000);
}

#[test]
fn a_stamp_changes_when_the_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "one").unwrap();
    let path = file.to_str().unwrap();
    let first = IconCache::stamp(path);
    assert_ne!(first, 0);
    let f = std::fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(f);
    assert_ne!(IconCache::stamp(path), first);
    assert_eq!(IconCache::stamp(MISSING), 0);
}
