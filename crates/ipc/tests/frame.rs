//! Framing: a body's length as a little-endian `u32`, then one JSON object.

use nookery_ipc::{MAX_FRAME, ToMain, ToUi, read_frame, write_frame};
use std::io::{self, Cursor, ErrorKind, Read};

fn frame_of(body: &[u8]) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn writes_the_length_then_the_json() {
    let mut out = Vec::new();
    write_frame(&mut out, &ToMain::Hello { protocol: 1 }).unwrap();
    let len = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
    assert_eq!(len, out.len() - 4);
    let json: serde_json::Value = serde_json::from_slice(&out[4..]).unwrap();
    assert_eq!(json["type"], "Hello");
}

#[test]
fn a_clean_end_gives_none() {
    let mut r = Cursor::new(Vec::<u8>::new());
    assert!(read_frame::<ToUi>(&mut r).unwrap().is_none());
}

#[test]
fn frames_read_back_in_order_then_none() {
    let mut out = Vec::new();
    write_frame(&mut out, &ToUi::Close).unwrap();
    write_frame(
        &mut out,
        &ToUi::Hello {
            protocol: 1,
            version: "0.2.0".into(),
        },
    )
    .unwrap();
    let mut r = Cursor::new(out);
    assert_eq!(read_frame::<ToUi>(&mut r).unwrap(), Some(ToUi::Close));
    assert_eq!(
        read_frame::<ToUi>(&mut r).unwrap(),
        Some(ToUi::Hello {
            protocol: 1,
            version: "0.2.0".into()
        })
    );
    assert!(read_frame::<ToUi>(&mut r).unwrap().is_none());
}

#[test]
fn an_unknown_type_reads_as_unknown_and_the_next_frame_still_reads() {
    let mut bytes = frame_of(br#"{"type":"FromTheFuture","Extra":[1,2,3]}"#);
    bytes.extend(frame_of(br#"{"type":"Hello","Protocol":1}"#));
    let mut r = Cursor::new(bytes);
    assert_eq!(read_frame::<ToMain>(&mut r).unwrap(), Some(ToMain::Unknown));
    assert_eq!(
        read_frame::<ToMain>(&mut r).unwrap(),
        Some(ToMain::Hello { protocol: 1 })
    );

    let mut r = Cursor::new(frame_of(br#"{"type":"Teleport","Where":"Mars"}"#));
    assert_eq!(read_frame::<ToUi>(&mut r).unwrap(), Some(ToUi::Unknown));
}

#[test]
fn a_length_over_max_frame_is_an_error_without_reading_the_body() {
    let bytes = ((MAX_FRAME + 1) as u32).to_le_bytes().to_vec();
    let err = read_frame::<ToMain>(&mut Cursor::new(bytes)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);

    let huge = u32::MAX.to_le_bytes().to_vec();
    let err = read_frame::<ToMain>(&mut Cursor::new(huge)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn a_frame_of_exactly_max_frame_is_allowed() {
    // A JSON object padded with spaces to exactly MAX_FRAME bytes.
    let mut body = br#"{"type":"Close"}"#.to_vec();
    body.resize(MAX_FRAME, b' ');
    let got = read_frame::<ToUi>(&mut Cursor::new(frame_of(&body))).unwrap();
    assert_eq!(got, Some(ToUi::Close));
}

#[test]
fn writing_a_body_over_max_frame_is_an_error_and_writes_nothing() {
    let mut out = Vec::new();
    let big = ToMain::Log {
        message: "x".repeat(MAX_FRAME),
        code: None,
    };
    let err = write_frame(&mut out, &big).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(out.is_empty());
}

#[test]
fn a_stream_ending_inside_the_length_is_an_error() {
    for n in 1..4 {
        let err = read_frame::<ToMain>(&mut Cursor::new(vec![5u8; n])).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof, "{n} length bytes");
    }
}

#[test]
fn a_stream_ending_inside_the_body_is_an_error() {
    let mut bytes = frame_of(br#"{"type":"Close"}"#);
    bytes.truncate(bytes.len() - 3);
    let err = read_frame::<ToUi>(&mut Cursor::new(bytes)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn bad_json_is_an_error() {
    for body in [
        &b"not json"[..],
        b"",
        b"{",
        b"[1,2]",
        b"\xff\xfe",
        br#"{"no":"type"}"#,
        br#"{"type":"Hello","Protocol":"one"}"#,
        br#"{"type":"Close"} trailing"#,
    ] {
        let err = read_frame::<ToMain>(&mut Cursor::new(frame_of(body))).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{body:?}");
    }
}

#[test]
fn a_known_type_with_a_bad_command_is_an_error() {
    let body = br#"{"type":"Command","Seq":1,"Command":{"Launch":"rockets"}}"#;
    let err = read_frame::<ToMain>(&mut Cursor::new(frame_of(body))).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

/// A reader that hands out one byte at a time and is interrupted between them.
struct Trickle {
    bytes: Vec<u8>,
    at: usize,
    interrupt: bool,
}

impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::Error::from(ErrorKind::Interrupted));
        }
        if self.at == self.bytes.len() || buf.is_empty() {
            return Ok(0);
        }
        buf[0] = self.bytes[self.at];
        self.at += 1;
        Ok(1)
    }
}

#[test]
fn reads_survive_short_reads_and_interruptions() {
    let mut out = Vec::new();
    write_frame(
        &mut out,
        &ToMain::Log {
            message: "pipe broke".into(),
            code: Some(109),
        },
    )
    .unwrap();
    let mut r = Trickle {
        bytes: out,
        at: 0,
        interrupt: false,
    };
    assert_eq!(
        read_frame::<ToMain>(&mut r).unwrap(),
        Some(ToMain::Log {
            message: "pipe broke".into(),
            code: Some(109)
        })
    );
    assert!(read_frame::<ToMain>(&mut r).unwrap().is_none());
}
