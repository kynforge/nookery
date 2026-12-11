//! The connection: its reader and writer threads, the latest-only status, and how it ends.

use nookery_ipc::connection::MAX_PENDING;
use nookery_ipc::{Connection, NookSummary, Outcome, Status, ToMain, ToUi};
use std::io::{self, ErrorKind, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

type Ends = (
    mpsc::Receiver<ToMain>,
    mpsc::Receiver<Option<io::ErrorKind>>,
);

/// A main-side connection whose reader reads `read`, with what it gets and how it ended.
fn main_side(
    read: impl io::Read + Send + 'static,
    write: impl Write + Send + 'static,
) -> (Connection<ToMain, ToUi>, Ends) {
    let (got, messages) = mpsc::channel();
    let (ended, end) = mpsc::channel();
    let c = Connection::try_new(
        read,
        write,
        move |m| {
            let _ = got.send(m);
        },
        move |e: Option<io::Error>| {
            let _ = ended.send(e.map(|e| e.kind()));
        },
    )
    .unwrap();
    (c, (messages, end))
}

#[test]
fn messages_cross_both_ways_in_order() {
    let (ui_read, main_write) = io::pipe().unwrap();
    let (main_read, ui_write) = io::pipe().unwrap();
    let (main, (to_main, _)) = main_side(main_read, main_write);
    let (to_ui_tx, to_ui) = mpsc::channel();
    let ui: Connection<ToUi, ToMain> = Connection::try_new(
        ui_read,
        ui_write,
        move |m| {
            let _ = to_ui_tx.send(m);
        },
        |_| {},
    )
    .unwrap();

    ui.send(ToMain::Hello { protocol: 1 });
    main.send(ToUi::Close);
    main.send(ToUi::Outcome {
        seq: 7,
        outcome: Outcome::Done,
    });

    assert_eq!(
        to_main.recv_timeout(WAIT).unwrap(),
        ToMain::Hello { protocol: 1 }
    );
    assert_eq!(to_ui.recv_timeout(WAIT).unwrap(), ToUi::Close);
    assert_eq!(
        to_ui.recv_timeout(WAIT).unwrap(),
        ToUi::Outcome {
            seq: 7,
            outcome: Outcome::Done
        }
    );
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn an_unknown_type_is_handed_on_and_the_next_frame_still_reads_then_the_end_is_clean() {
    let (read, mut peer) = io::pipe().unwrap();
    let (c, (messages, end)) = main_side(read, io::sink());
    peer.write_all(&frame(br#"{"type":"Wave"}"#)).unwrap();
    peer.write_all(&frame(br#"{"type":"Hello","Protocol":1}"#))
        .unwrap();
    drop(peer);

    assert_eq!(messages.recv_timeout(WAIT).unwrap(), ToMain::Unknown);
    assert_eq!(
        messages.recv_timeout(WAIT).unwrap(),
        ToMain::Hello { protocol: 1 }
    );
    assert_eq!(end.recv_timeout(WAIT).unwrap(), None);
    drop(c);
}

#[test]
fn a_malformed_frame_ends_the_reading_with_invalid_data() {
    let (read, mut peer) = io::pipe().unwrap();
    let (_c, (messages, end)) = main_side(read, io::sink());
    peer.write_all(&frame(b"not json at all")).unwrap();
    // Never read: the reading stopped at the bad frame.
    peer.write_all(&frame(br#"{"type":"Hello","Protocol":1}"#))
        .unwrap();

    assert_eq!(
        end.recv_timeout(WAIT).unwrap(),
        Some(ErrorKind::InvalidData)
    );
    assert!(messages.try_recv().is_err());
}

#[test]
fn a_stream_that_ends_inside_a_frame_is_an_error() {
    let (read, mut peer) = io::pipe().unwrap();
    let (_c, (_, end)) = main_side(read, io::sink());
    peer.write_all(&frame(br#"{"type":"Close"}"#)[..6]).unwrap();
    drop(peer);
    assert_eq!(
        end.recv_timeout(WAIT).unwrap(),
        Some(ErrorKind::UnexpectedEof)
    );
}

/// A stream whose writes wait until the test lets them through, recording what was written.
#[derive(Clone)]
struct Gate {
    open: Arc<(Mutex<bool>, std::sync::Condvar)>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Gate {
    fn new() -> Gate {
        Gate {
            open: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
            written: Arc::default(),
        }
    }

    fn open(&self) {
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }

    fn messages(&self) -> Vec<ToUi> {
        let bytes = self.written.lock().unwrap().clone();
        let mut r = io::Cursor::new(bytes);
        let mut out = Vec::new();
        while let Some(m) = nookery_ipc::read_frame::<ToUi>(&mut r).unwrap() {
            out.push(m);
        }
        out
    }
}

impl Write for Gate {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut open = self.open.0.lock().unwrap();
        while !*open {
            open = self.open.1.wait(open).unwrap();
        }
        self.written.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn status(loose: usize) -> ToUi {
    ToUi::Status(Status {
        loose,
        ..Status::default()
    })
}

#[test]
fn a_burst_of_statuses_while_the_peer_reads_nothing_leaves_at_most_one_queued() {
    let gate = Gate::new();
    let (_peer, read) = io::pipe().map(|(r, w)| (w, r)).unwrap();
    let (c, _) = main_side(read, gate.clone());

    c.send(ToUi::Close); // taken by the writer, which then waits at the gate
    std::thread::sleep(Duration::from_millis(100));
    for loose in 1..=10 {
        c.send_latest(status(loose));
        assert!(c.pending() <= 1, "{} queued", c.pending());
    }
    c.send(ToUi::Outcome {
        seq: 1,
        outcome: Outcome::Done,
    });
    c.send_latest(status(11));
    assert_eq!(c.pending(), 2);

    gate.open();
    assert!(c.close(WAIT), "the writer finished");
    // The newest status took the older one's place, ahead of the outcome.
    assert_eq!(
        gate.messages(),
        [
            ToUi::Close,
            status(11),
            ToUi::Outcome {
                seq: 1,
                outcome: Outcome::Done
            }
        ]
    );
}

#[test]
fn a_closed_connection_sends_nothing_more_and_its_senders_neither() {
    let gate = Gate::new();
    gate.open();
    let (_peer, read) = io::pipe().map(|(r, w)| (w, r)).unwrap();
    let (c, _) = main_side(read, gate.clone());
    let sender = c.sender();
    sender.send(ToUi::Close);
    assert!(c.close(WAIT));
    sender.send_latest(status(1));
    assert_eq!(gate.messages(), [ToUi::Close]);
}

#[test]
fn a_peer_that_stops_reading_closes_the_connection_once_too_much_waits() {
    let gate = Gate::new();
    let (_peer, read) = io::pipe().map(|(r, w)| (w, r)).unwrap();
    let (c, _) = main_side(read, gate.clone());

    c.send(ToUi::Close); // taken by the writer, which then waits at the gate
    std::thread::sleep(Duration::from_millis(100));
    for seq in 0..MAX_PENDING as u32 {
        c.send(ToUi::Outcome {
            seq,
            outcome: Outcome::Done,
        });
    }
    assert_eq!(c.pending(), MAX_PENDING);
    assert!(!c.overflowed());

    c.send(ToUi::Close);

    assert!(c.overflowed());
    assert_eq!(c.pending(), 0, "what waited was dropped");
    c.send(ToUi::Close);
    assert_eq!(c.pending(), 0, "nothing more is taken");
    gate.open();
    assert!(c.close(WAIT), "the writer finished");
    assert_eq!(gate.messages(), [ToUi::Close]);
}

#[test]
fn a_message_too_big_for_a_frame_is_skipped_and_the_connection_carries_on() {
    let gate = Gate::new();
    gate.open();
    let (_peer, read) = io::pipe().map(|(r, w)| (w, r)).unwrap();
    let (c, _) = main_side(read, gate.clone());
    let huge = ToUi::Status(Status {
        nooks: vec![NookSummary {
            title: "x".repeat(nookery_ipc::MAX_FRAME + 1),
            ..NookSummary::default()
        }],
        ..Status::default()
    });

    c.send(huge);
    c.send(ToUi::Close);

    let until = std::time::Instant::now() + WAIT;
    while c.written() < 2 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(c.written(), 2);
    assert_eq!(c.skipped(), 1);
    assert!(!c.overflowed());
    c.send(ToUi::Outcome {
        seq: 1,
        outcome: Outcome::Done,
    });
    assert!(c.close(WAIT));
    assert_eq!(
        gate.messages(),
        [
            ToUi::Close,
            ToUi::Outcome {
                seq: 1,
                outcome: Outcome::Done
            }
        ]
    );
}

#[test]
fn a_broken_pipe_closes_the_connection() {
    let (read, write) = io::pipe().unwrap();
    drop(read);
    let (_peer, main_read) = io::pipe().map(|(r, w)| (w, r)).unwrap();
    let (c, _) = main_side(main_read, write);

    c.send(ToUi::Close);

    std::thread::sleep(Duration::from_millis(300)); // the writer tried
    c.send(ToUi::Close);
    assert_eq!(c.pending(), 0, "nothing more is taken");
    assert_eq!((c.written(), c.skipped()), (0, 0));
    assert!(!c.overflowed());
    assert!(c.close(WAIT), "the writer ended");
}
