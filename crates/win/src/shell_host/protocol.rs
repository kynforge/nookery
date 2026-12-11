//! The helper's messages and their framing.
//!
//! Every message is a frame: its body's length as a `u32` (little-endian), then the body. A
//! body starts with a tag byte:
//!
//! | body                                          | message                       |
//! |-----------------------------------------------|-------------------------------|
//! | `1`, px `u32`, path (UTF-8, the rest)         | `Request::Icon`               |
//! | `2`, path (UTF-8, the rest)                   | `Request::Open`               |
//! | `1`, `0`                                      | `Reply::Icon(None)`           |
//! | `1`, `1`, width `u32`, height `u32`, pixels   | `Reply::Icon(Some(..))`       |
//! | `2`, `0`                                      | `Reply::Opened(Ok(()))`       |
//! | `2`, `1`, Win32 error `u32`                   | `Reply::Opened(Err(code))`    |
//! | `3`, paths                                    | `Request::Prepare`            |
//! | `4`, x `i32`, y `i32`, extended `u8`, paths, extras | `Request::Menu`         |
//! | `5`, verb `u8`, path (UTF-8, the rest)        | `Request::Verb`               |
//! | `6`, paths                                    | `Request::Verbs` (debug)      |
//! | `7`, milliseconds `u32`                       | `Request::TestWindow` (debug) |
//! | `3`, `0`                                      | `Reply::Prepared`             |
//! | `4`, `0`, outcome `u8` (then id `u16` for `3`) | `Reply::Menu(Ok(..))`        |
//! | `4`, `1`, Win32 error `u32`                   | `Reply::Menu(Err(code))`      |
//! | `5`, `0` / `5`, `1`, Win32 error `u32`        | `Reply::Verb(..)`             |
//! | `6`, `0`, strings / `6`, `1`, error `u32`     | `Reply::Verbs(..)` (debug)    |
//! | `7`, `0`                                      | `Reply::TestWindow` (debug)   |
//! | `8`, copy `u8`, folder, sources               | `Request::Transfer`           |
//! | `9`, paths                                    | `Request::Recycle`            |
//! | `10`, title (UTF-8, the rest)                 | `Request::PickFolder`         |
//! | `8`, `0`, strings / `8`, `1`, error `u32`     | `Reply::Transferred(..)`      |
//! | `9`, `0`, deleted `u8` / `9`, `1`, error `u32` | `Reply::Recycled(..)`        |
//! | `10`, `0` / `10`, `1`, path (the rest)        | `Reply::Picked(None / Some)`  |
//!
//! A string inside a body is its UTF-8 length as a `u32`, then its bytes; a list of them
//! (`paths`, `strings`) is their count as a `u32`, then each. `extras` is a count `u32`, then
//! for each an id `u16`, default `u8` and a string. Verbs: `0` RunAs, `1` OpenWith, `2`
//! Properties, `3` ShowTarget. Outcomes: `0` Dismissed, `1` Ran, `2` Rename, `3` Extra.
//!
//! Integers are little-endian; pixels are `width * height * 4` bytes, premultiplied BGRA, top
//! row first. The helper answers each request with one reply, in the order they came, so
//! replies carry no ids.

use crate::render::IconPixels;
use std::io::{self, Read, Write};

/// The longest body read. A 1024 px icon (the most the helper makes) is 4 MiB.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

const ICON: u8 = 1;
const OPEN: u8 = 2;
const PREPARE: u8 = 3;
const MENU: u8 = 4;
const VERB: u8 = 5;
#[cfg(debug_assertions)]
const VERBS: u8 = 6;
#[cfg(debug_assertions)]
const TEST_WINDOW: u8 = 7;
const TRANSFER: u8 = 8;
const RECYCLE: u8 = 9;
const PICK_FOLDER: u8 = 10;

/// What the client asks the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The icon or thumbnail for `path`, fitting in `px` by `px` pixels.
    Icon { path: String, px: u32 },
    /// Opens `path` as a double-click in Explorer would.
    Open { path: String },
    /// Builds Explorer's menu for `paths` and throws it away, so the next one is warm: the
    /// shell add-ons it loads stay loaded in the helper.
    Prepare { paths: Vec<String> },
    /// Explorer's menu for `paths` (all in one folder) at `at`, in physical screen pixels,
    /// with `extras` on top and then a separator. `extended` adds the Shift+right-click verbs.
    Menu {
        paths: Vec<String>,
        at: (i32, i32),
        extended: bool,
        extras: Vec<Extra>,
    },
    /// One of the verbs Nookery's own menu lines run.
    Verb { path: String, verb: Verb },
    /// Development builds only, for tests: the canonical verbs Explorer's menu offers for
    /// `paths`, top level only.
    #[cfg(debug_assertions)]
    Verbs { paths: Vec<String> },
    /// Development builds only, for tests: opens a plain visible window of the helper's own
    /// (1 by 1 pixel, off screen) that closes itself after `ms`.
    #[cfg(debug_assertions)]
    TestWindow { ms: u32 },
    /// Copies (`copy`) or moves `sources` into `folder` with Explorer's progress and conflict
    /// dialogs. A source already in `folder` is skipped.
    Transfer {
        sources: Vec<String>,
        folder: String,
        copy: bool,
    },
    /// Sends `paths` to the Recycle Bin, with Windows' confirmation.
    Recycle { paths: Vec<String> },
    /// Windows' folder picker, with `title`.
    PickFolder { title: String },
}

/// One of Nookery's own lines on top of Explorer's menu. `id` is 1 to
/// [`MAX_EXTRA_ID`]; the helper leaves out a line with any other id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extra {
    pub id: u16,
    pub text: String,
    /// Drawn bold, as the line a double-click runs.
    pub default: bool,
}

/// The highest id an [`Extra`] may have: Explorer's own commands start at 1000.
pub const MAX_EXTRA_ID: u16 = 999;

/// What [`Request::Verb`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// Open as administrator (`runas`).
    RunAs,
    /// "Open with…": Windows' app chooser (`openas`).
    OpenWith,
    /// Explorer's Properties sheet.
    Properties,
    /// A shortcut's target, selected in Explorer.
    ShowTarget,
}

/// How a menu ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuOutcome {
    /// One of Nookery's own lines, by its id.
    Extra(u16),
    /// Explorer's "Rename", which Nookery does itself.
    Rename,
    /// Explorer ran the command picked.
    Ran,
    /// Nothing was picked.
    Dismissed,
}

/// The helper's answer to one request. Each `Err` holds a Win32 error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Icon(Option<IconPixels>),
    Opened(Result<(), u32>),
    Prepared,
    Menu(Result<MenuOutcome, u32>),
    Verb(Result<(), u32>),
    #[cfg(debug_assertions)]
    Verbs(Result<Vec<String>, u32>),
    #[cfg(debug_assertions)]
    TestWindow,
    /// What arrived in the folder, under its final name ("Keep both" renames the newcomer;
    /// skipped items aren't listed).
    Transferred(Result<Vec<String>, u32>),
    /// `Ok(false)`: the user said no, and nothing was deleted.
    Recycled(Result<bool, u32>),
    /// The folder picked, or None when cancelled.
    Picked(Option<String>),
}

impl Verb {
    fn code(self) -> u8 {
        match self {
            Verb::RunAs => 0,
            Verb::OpenWith => 1,
            Verb::Properties => 2,
            Verb::ShowTarget => 3,
        }
    }

    fn from_code(code: u8) -> io::Result<Verb> {
        Ok(match code {
            0 => Verb::RunAs,
            1 => Verb::OpenWith,
            2 => Verb::Properties,
            3 => Verb::ShowTarget,
            _ => return Err(invalid("an unknown verb")),
        })
    }
}

pub fn write_request(w: &mut impl Write, request: &Request) -> io::Result<()> {
    let mut body = Vec::new();
    match request {
        Request::Icon { path, px } => {
            body.push(ICON);
            body.extend(px.to_le_bytes());
            body.extend(path.as_bytes());
        }
        Request::Open { path } => {
            body.push(OPEN);
            body.extend(path.as_bytes());
        }
        Request::Prepare { paths } => {
            body.push(PREPARE);
            put_strs(&mut body, paths)?;
        }
        Request::Menu {
            paths,
            at,
            extended,
            extras,
        } => {
            body.push(MENU);
            body.extend(at.0.to_le_bytes());
            body.extend(at.1.to_le_bytes());
            body.push(u8::from(*extended));
            put_strs(&mut body, paths)?;
            put_len(&mut body, extras.len())?;
            for extra in extras {
                body.extend(extra.id.to_le_bytes());
                body.push(u8::from(extra.default));
                put_str(&mut body, &extra.text)?;
            }
        }
        Request::Verb { path, verb } => {
            body.push(VERB);
            body.push(verb.code());
            body.extend(path.as_bytes());
        }
        #[cfg(debug_assertions)]
        Request::Verbs { paths } => {
            body.push(VERBS);
            put_strs(&mut body, paths)?;
        }
        #[cfg(debug_assertions)]
        Request::TestWindow { ms } => {
            body.push(TEST_WINDOW);
            body.extend(ms.to_le_bytes());
        }
        Request::Transfer {
            sources,
            folder,
            copy,
        } => {
            body.push(TRANSFER);
            body.push(u8::from(*copy));
            put_str(&mut body, folder)?;
            put_strs(&mut body, sources)?;
        }
        Request::Recycle { paths } => {
            body.push(RECYCLE);
            put_strs(&mut body, paths)?;
        }
        Request::PickFolder { title } => {
            body.push(PICK_FOLDER);
            body.extend(title.as_bytes());
        }
    }
    write_frame(w, body)
}

/// The next request, or None when the input ends cleanly between frames.
pub fn read_request(r: &mut impl Read) -> io::Result<Option<Request>> {
    let Some(body) = read_frame(r)? else {
        return Ok(None);
    };
    let mut b = Body(&body);
    let request = match b.u8()? {
        ICON => {
            let px = b.u32()?;
            Request::Icon {
                path: b.rest_str()?,
                px,
            }
        }
        OPEN => Request::Open {
            path: b.rest_str()?,
        },
        PREPARE => Request::Prepare { paths: b.strs()? },
        MENU => {
            let at = (b.i32()?, b.i32()?);
            let extended = b.bool()?;
            let paths = b.strs()?;
            let count = b.u32()? as usize;
            let mut extras = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let id = b.u16()?;
                let default = b.bool()?;
                extras.push(Extra {
                    id,
                    text: b.str()?,
                    default,
                });
            }
            Request::Menu {
                paths,
                at,
                extended,
                extras,
            }
        }
        VERB => {
            let verb = Verb::from_code(b.u8()?)?;
            Request::Verb {
                path: b.rest_str()?,
                verb,
            }
        }
        #[cfg(debug_assertions)]
        VERBS => Request::Verbs { paths: b.strs()? },
        #[cfg(debug_assertions)]
        TEST_WINDOW => Request::TestWindow { ms: b.u32()? },
        TRANSFER => {
            let copy = b.bool()?;
            let folder = b.str()?;
            Request::Transfer {
                sources: b.strs()?,
                folder,
                copy,
            }
        }
        RECYCLE => Request::Recycle { paths: b.strs()? },
        PICK_FOLDER => Request::PickFolder {
            title: b.rest_str()?,
        },
        _ => return Err(invalid("an unknown request")),
    };
    if !b.0.is_empty() {
        return Err(invalid("a request with bytes left over"));
    }
    Ok(Some(request))
}

pub fn write_reply(w: &mut impl Write, reply: &Reply) -> io::Result<()> {
    let mut body = Vec::new();
    match reply {
        Reply::Icon(None) => body.extend([ICON, 0]),
        Reply::Icon(Some(icon)) => {
            if pixel_bytes(icon.width, icon.height) != Some(icon.pixels.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "an icon's pixels don't match its size",
                ));
            }
            body.reserve(10 + icon.pixels.len());
            body.extend([ICON, 1]);
            body.extend(icon.width.to_le_bytes());
            body.extend(icon.height.to_le_bytes());
            body.extend(&icon.pixels);
        }
        Reply::Opened(Ok(())) => body.extend([OPEN, 0]),
        Reply::Opened(Err(code)) => {
            body.extend([OPEN, 1]);
            body.extend(code.to_le_bytes());
        }
        Reply::Prepared => body.extend([PREPARE, 0]),
        Reply::Menu(Ok(outcome)) => {
            body.extend([MENU, 0]);
            match outcome {
                MenuOutcome::Dismissed => body.push(0),
                MenuOutcome::Ran => body.push(1),
                MenuOutcome::Rename => body.push(2),
                MenuOutcome::Extra(id) => {
                    body.push(3);
                    body.extend(id.to_le_bytes());
                }
            }
        }
        Reply::Menu(Err(code)) => {
            body.extend([MENU, 1]);
            body.extend(code.to_le_bytes());
        }
        Reply::Verb(Ok(())) => body.extend([VERB, 0]),
        Reply::Verb(Err(code)) => {
            body.extend([VERB, 1]);
            body.extend(code.to_le_bytes());
        }
        #[cfg(debug_assertions)]
        Reply::Verbs(Ok(verbs)) => {
            body.extend([VERBS, 0]);
            put_strs(&mut body, verbs)?;
        }
        #[cfg(debug_assertions)]
        Reply::Verbs(Err(code)) => {
            body.extend([VERBS, 1]);
            body.extend(code.to_le_bytes());
        }
        #[cfg(debug_assertions)]
        Reply::TestWindow => body.extend([TEST_WINDOW, 0]),
        Reply::Transferred(Ok(arrived)) => {
            body.extend([TRANSFER, 0]);
            put_strs(&mut body, arrived)?;
        }
        Reply::Transferred(Err(code)) => {
            body.extend([TRANSFER, 1]);
            body.extend(code.to_le_bytes());
        }
        Reply::Recycled(Ok(deleted)) => body.extend([RECYCLE, 0, u8::from(*deleted)]),
        Reply::Recycled(Err(code)) => {
            body.extend([RECYCLE, 1]);
            body.extend(code.to_le_bytes());
        }
        Reply::Picked(None) => body.extend([PICK_FOLDER, 0]),
        Reply::Picked(Some(folder)) => {
            body.extend([PICK_FOLDER, 1]);
            body.extend(folder.as_bytes());
        }
    }
    write_frame(w, body)
}

/// The next reply, or None when the input ends cleanly between frames.
pub fn read_reply(r: &mut impl Read) -> io::Result<Option<Reply>> {
    let Some(body) = read_frame(r)? else {
        return Ok(None);
    };
    let mut b = Body(&body);
    let reply = match (b.u8()?, b.u8()?) {
        (ICON, 0) => Reply::Icon(None),
        (ICON, 1) => {
            let (width, height) = (b.u32()?, b.u32()?);
            let pixels = b.rest();
            if pixel_bytes(width, height) != Some(pixels.len()) {
                return Err(invalid("an icon's pixels don't match its size"));
            }
            Reply::Icon(Some(IconPixels {
                width,
                height,
                pixels: pixels.to_vec(),
            }))
        }
        (OPEN, 0) => Reply::Opened(Ok(())),
        (OPEN, 1) => Reply::Opened(Err(b.u32()?)),
        (PREPARE, 0) => Reply::Prepared,
        (MENU, 0) => Reply::Menu(Ok(match b.u8()? {
            0 => MenuOutcome::Dismissed,
            1 => MenuOutcome::Ran,
            2 => MenuOutcome::Rename,
            3 => MenuOutcome::Extra(b.u16()?),
            _ => return Err(invalid("an unknown menu outcome")),
        })),
        (MENU, 1) => Reply::Menu(Err(b.u32()?)),
        (VERB, 0) => Reply::Verb(Ok(())),
        (VERB, 1) => Reply::Verb(Err(b.u32()?)),
        #[cfg(debug_assertions)]
        (VERBS, 0) => Reply::Verbs(Ok(b.strs()?)),
        #[cfg(debug_assertions)]
        (VERBS, 1) => Reply::Verbs(Err(b.u32()?)),
        #[cfg(debug_assertions)]
        (TEST_WINDOW, 0) => Reply::TestWindow,
        (TRANSFER, 0) => Reply::Transferred(Ok(b.strs()?)),
        (TRANSFER, 1) => Reply::Transferred(Err(b.u32()?)),
        (RECYCLE, 0) => Reply::Recycled(Ok(b.bool()?)),
        (RECYCLE, 1) => Reply::Recycled(Err(b.u32()?)),
        (PICK_FOLDER, 0) => Reply::Picked(None),
        (PICK_FOLDER, 1) => Reply::Picked(Some(b.rest_str()?)),
        _ => return Err(invalid("an unknown reply")),
    };
    if !b.0.is_empty() {
        return Err(invalid("a reply with bytes left over"));
    }
    Ok(Some(reply))
}

fn pixel_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Writes the frame in one call, then flushes, so a frame is never left half in a buffer.
fn write_frame(w: &mut impl Write, body: Vec<u8>) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a message too long to send",
        ));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend((body.len() as u32).to_le_bytes());
    frame.extend(body);
    w.write_all(&frame)?;
    w.flush()
}

fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    // A clean end is an end before the first byte of a frame; anywhere else it's an error.
    let mut got = 0;
    while got < len.len() {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(invalid("a message too long to read"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

fn put_len(body: &mut Vec<u8>, len: usize) -> io::Result<()> {
    let len = u32::try_from(len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a message too long to send"))?;
    body.extend(len.to_le_bytes());
    Ok(())
}

fn put_str(body: &mut Vec<u8>, s: &str) -> io::Result<()> {
    put_len(body, s.len())?;
    body.extend(s.as_bytes());
    Ok(())
}

fn put_strs(body: &mut Vec<u8>, list: &[String]) -> io::Result<()> {
    put_len(body, list.len())?;
    for s in list {
        put_str(body, s)?;
    }
    Ok(())
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// A frame's body, read from the front.
struct Body<'a>(&'a [u8]);

impl<'a> Body<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(invalid("a message cut short"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> io::Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn i32(&mut self) -> io::Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn bool(&mut self) -> io::Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("a flag that isn't 0 or 1")),
        }
    }

    /// A length-prefixed string.
    fn str(&mut self) -> io::Result<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| invalid("a string that isn't UTF-8"))
    }

    /// A count, then that many length-prefixed strings. The count is checked against the
    /// bytes left (each string takes at least 4), so a bad count allocates nothing.
    fn strs(&mut self) -> io::Result<Vec<String>> {
        let count = self.u32()? as usize;
        if count > self.0.len() / 4 {
            return Err(invalid("a message cut short"));
        }
        (0..count).map(|_| self.str()).collect()
    }

    fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }

    fn rest_str(&mut self) -> io::Result<String> {
        String::from_utf8(self.rest().to_vec()).map_err(|_| invalid("a path that isn't UTF-8"))
    }
}
