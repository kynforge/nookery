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

/// What the client asks the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The icon or thumbnail for `path`, fitting in `px` by `px` pixels.
    Icon { path: String, px: u32 },
    /// Opens `path` as a double-click in Explorer would.
    Open { path: String },
}

/// The helper's answer to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Icon(Option<IconPixels>),
    /// `Err` holds a Win32 error code.
    Opened(Result<(), u32>),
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
        _ => return Err(invalid("an unknown request")),
    };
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
