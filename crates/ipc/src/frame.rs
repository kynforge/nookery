//! Frames: a body's length as a little-endian `u32`, then the body, one JSON object.
//!
//! A body longer than [`MAX_FRAME`] is never read or written: the reader gives an error
//! before reading it, so the connection closes. Every malformed frame is an `io::Error`, never
//! a panic: `InvalidData` for a length over the limit or a body that isn't a message,
//! `UnexpectedEof` for a stream that ends inside a frame.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{self, ErrorKind, Read, Write};

/// The longest body read or written: 1 MiB. A `Status` with a few hundred nooks is a few
/// tens of KiB.
pub const MAX_FRAME: usize = 1 << 20;

fn too_long(len: usize) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("frame of {len} bytes is over the limit of {MAX_FRAME}"),
    )
}

/// Writes `message` as one frame, in a single write, then flushes.
pub fn write_frame(w: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, message).map_err(|e| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("a message didn't serialize ({:?})", e.classify()),
        )
    })?;
    let len = bytes.len() - 4;
    if len > MAX_FRAME {
        return Err(too_long(len));
    }
    bytes[..4].copy_from_slice(&(len as u32).to_le_bytes());
    w.write_all(&bytes)?;
    w.flush()
}

/// Reads one frame. `None` at a clean end: the stream ended before a frame began.
///
/// A message type this build doesn't know reads as the enum's `Unknown`, and the next frame
/// still reads. A known type whose fields don't parse is an error.
pub fn read_frame<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < len.len() {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(too_long(len));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(not_a_message)
}

/// The error for a body that doesn't parse. Its text is fixed, with only where in the body it
/// failed: serde_json's own message can quote the body (a title, say), and an error may be
/// logged. JSON that isn't a message this build knows (most likely the other process is
/// another version) says so, apart from a body that isn't JSON at all.
fn not_a_message(e: serde_json::Error) -> io::Error {
    let what = match e.classify() {
        serde_json::error::Category::Data => {
            "a frame's JSON doesn't fit this version's messages (is the other process another version?)"
        }
        _ => "a frame's body is unreadable (not JSON)",
    };
    io::Error::new(
        ErrorKind::InvalidData,
        format!("{what}, at line {}, column {}", e.line(), e.column()),
    )
}
