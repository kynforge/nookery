//! A connection over a pair of byte streams (the anonymous pipes on a child's stdin and
//! stdout): a reader thread and a writer thread, so neither side's UI thread ever waits on the
//! pipe.
//!
//! - **Reading.** The reader thread blocks in `ReadFile` (no CPU while nothing arrives) and
//!   hands each message to `on_message`, then calls `on_closed` once when the stream ends: with
//!   `None` at a clean end (the other process closed its end, or died between frames), or with
//!   the error (`InvalidData` for a malformed frame, `UnexpectedEof` for a stream that ended
//!   inside one). A malformed frame ends the reading: the connection is no longer trusted.
//! - **Writing.** [`Connection::send`] and [`Connection::send_latest`] only queue; the writer
//!   thread writes, blocking in `WriteFile` while the pipe is full and waiting on a condition
//!   variable while the queue is empty. [`Connection::send_latest`] replaces an unsent message
//!   of the same [`Message::kind`] in place (a `Status`), so a peer that stops reading can never
//!   make the queue grow with them.
//! - **Limits.** At most [`MAX_PENDING`] messages wait for the writer. One more (a peer that
//!   stopped reading while messages keep coming) closes the connection and drops what waits:
//!   [`Connection::overflowed`] tells the owner, which should end the peer. A message too big
//!   for a frame (`InvalidData` from the writer) is skipped and counted
//!   ([`Connection::skipped`]); the connection carries on. Any other write error (a broken
//!   pipe) closes it.
//! - **Closing.** Dropping the connection (or [`Connection::close`]) stops taking messages;
//!   the writer writes what is queued, then drops its stream, which closes the peer's end. A
//!   writer stuck on a peer that never reads ends when that peer's process does.

use crate::frame::{read_frame, write_frame};
use crate::messages::{ToMain, ToUi};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Write};
use std::marker::PhantomData;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// The most messages that wait for the writer; one more closes the connection.
pub const MAX_PENDING: usize = 256;

/// A message with a kind, so [`Connection::send_latest`] can tell which unsent one it replaces.
pub trait Message {
    fn kind(&self) -> &'static str;
}

impl Message for ToUi {
    fn kind(&self) -> &'static str {
        ToUi::kind(self)
    }
}

impl Message for ToMain {
    fn kind(&self) -> &'static str {
        ToMain::kind(self)
    }
}

struct State<Out> {
    pending: VecDeque<Out>,
    /// No more messages are taken; the writer ends once the queue is written.
    closing: bool,
    /// The writer has ended (its stream is dropped).
    done: bool,
    /// More than [`MAX_PENDING`] messages waited: the connection closed.
    overflowed: bool,
    /// Messages queued (a replacement in place isn't one more), and messages the writer has
    /// finished with (written or skipped). The `n`th queued is written once `written >= n`.
    queued: u64,
    written: u64,
    /// Messages skipped for being too big for a frame.
    skipped: u32,
}

struct Queue<Out> {
    state: Mutex<State<Out>>,
    changed: Condvar,
}

impl<Out> Queue<Out> {
    fn lock(&self) -> MutexGuard<'_, State<Out>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close(&self) {
        self.lock().closing = true;
        self.changed.notify_all();
    }
}

impl<Out: Message> Queue<Out> {
    fn push(&self, m: Out, latest: bool) {
        let mut state = self.lock();
        if state.closing {
            return;
        }
        let kind = m.kind();
        let full = state.pending.len() >= MAX_PENDING;
        match state
            .pending
            .iter_mut()
            .find(|p| latest && p.kind() == kind)
        {
            Some(slot) => *slot = m,
            None if full => {
                // The peer stopped reading: give up on it rather than grow.
                state.overflowed = true;
                state.closing = true;
                state.pending.clear();
            }
            None => {
                state.pending.push_back(m);
                state.queued += 1;
            }
        }
        drop(state);
        self.changed.notify_all();
    }
}

/// One end of the channel: `In` is what arrives, `Out` what is sent.
pub struct Connection<In, Out> {
    queue: Arc<Queue<Out>>,
    _in: PhantomData<fn() -> In>,
}

/// A handle that only sends, for a callback that outlives a borrow of the connection (the
/// main process's status listener). It sends nothing once the connection is closed.
pub struct Sender<Out> {
    queue: Arc<Queue<Out>>,
}

impl<Out> Clone for Sender<Out> {
    fn clone(&self) -> Self {
        Sender {
            queue: self.queue.clone(),
        }
    }
}

impl<Out: Message> Sender<Out> {
    /// As [`Connection::send`].
    pub fn send(&self, m: Out) {
        self.queue.push(m, false);
    }

    /// As [`Connection::send_latest`].
    pub fn send_latest(&self, m: Out) {
        self.queue.push(m, true);
    }
}

impl<In, Out> Connection<In, Out>
where
    In: DeserializeOwned + Send + 'static,
    Out: Serialize + Message + Send + 'static,
{
    /// Starts the reader thread on `read` and the writer thread on `write`. `on_message` and
    /// `on_closed` run on the reader thread: they should only hand over (post a message to a
    /// window, push onto a channel), never wait. An error if a thread couldn't start.
    pub fn try_new(
        read: impl Read + Send + 'static,
        write: impl Write + Send + 'static,
        on_message: impl Fn(In) + Send + 'static,
        on_closed: impl FnOnce(Option<io::Error>) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start(read, write, on_message, on_closed, |name, run| {
            thread::Builder::new()
                .name(name.into())
                .spawn(run)
                .map(drop)
        })
    }

    /// [`Connection::try_new`] for a caller that can't go on without its connection: panics
    /// if a thread couldn't start. Prefer `try_new`.
    pub fn new(
        read: impl Read + Send + 'static,
        write: impl Write + Send + 'static,
        on_message: impl Fn(In) + Send + 'static,
        on_closed: impl FnOnce(Option<io::Error>) + Send + 'static,
    ) -> Self {
        match Self::try_new(read, write, on_message, on_closed) {
            Ok(c) => c,
            Err(e) => panic!("the connection's threads didn't start ({:?})", e.kind()),
        }
    }

    /// [`Connection::try_new`], with the threads started by `spawn` (so a test can fail it).
    fn start(
        read: impl Read + Send + 'static,
        write: impl Write + Send + 'static,
        on_message: impl Fn(In) + Send + 'static,
        on_closed: impl FnOnce(Option<io::Error>) + Send + 'static,
        mut spawn: impl FnMut(&'static str, Box<dyn FnOnce() + Send>) -> io::Result<()>,
    ) -> io::Result<Self> {
        let queue = Arc::new(Queue {
            state: Mutex::new(State {
                pending: VecDeque::new(),
                closing: false,
                done: false,
                overflowed: false,
                queued: 0,
                written: 0,
                skipped: 0,
            }),
            changed: Condvar::new(),
        });
        let writer = queue.clone();
        spawn(
            "nookery-ipc-writer",
            Box::new(move || write_all(&writer, write)),
        )?;
        let reader = spawn(
            "nookery-ipc-reader",
            Box::new(move || {
                let mut read = BufReader::new(read);
                let end = loop {
                    match read_frame::<In>(&mut read) {
                        Ok(Some(m)) => on_message(m),
                        Ok(None) => break None,
                        Err(e) => break Some(e),
                    }
                };
                on_closed(end);
            }),
        );
        if let Err(e) = reader {
            // The writer ends, dropping its stream.
            queue.close();
            return Err(e);
        }
        Ok(Connection {
            queue,
            _in: PhantomData,
        })
    }
}

impl<In, Out: Message> Connection<In, Out> {
    /// Queues `m` for the writer. Never blocks. Dropped once the connection is closing.
    pub fn send(&self, m: Out) {
        self.queue.push(m, false);
    }

    /// Queues `m`, replacing any unsent message of the same kind where it stands (so a newer
    /// `Status` still goes before an `Outcome` queued after the older one). Never blocks.
    pub fn send_latest(&self, m: Out) {
        self.queue.push(m, true);
    }

    /// A handle that sends on this connection.
    pub fn sender(&self) -> Sender<Out> {
        Sender {
            queue: self.queue.clone(),
        }
    }

    /// Messages queued and not yet taken by the writer (for tests and checks).
    pub fn pending(&self) -> usize {
        self.queue.lock().pending.len()
    }

    /// More than [`MAX_PENDING`] messages waited, so the connection closed: the peer stopped
    /// reading.
    pub fn overflowed(&self) -> bool {
        self.queue.lock().overflowed
    }

    /// Messages queued so far. With [`Connection::written`]: the message queued as the `n`th
    /// has been written (or skipped) once `written() >= n`.
    pub fn queued(&self) -> u64 {
        self.queue.lock().queued
    }

    /// Messages the writer has finished with so far: written, or skipped for their size.
    pub fn written(&self) -> u64 {
        self.queue.lock().written
    }

    /// Messages skipped so far for being too big for a frame.
    pub fn skipped(&self) -> u32 {
        self.queue.lock().skipped
    }
}

impl<In, Out> Connection<In, Out> {
    /// Stops taking messages and waits up to `wait` for the writer to write what is queued
    /// and close its stream. True if it did.
    pub fn close(self, wait: Duration) -> bool {
        self.queue.close();
        let until = Instant::now() + wait;
        let mut state = self.queue.lock();
        while !state.done {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .queue
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

impl<In, Out> Drop for Connection<In, Out> {
    fn drop(&mut self) {
        self.queue.close();
    }
}

fn write_all<Out: Serialize>(queue: &Queue<Out>, mut write: impl Write) {
    loop {
        let next = {
            let mut state = queue.lock();
            loop {
                if let Some(m) = state.pending.pop_front() {
                    break Some(m);
                }
                if state.closing {
                    break None;
                }
                state = queue.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(m) = next else {
            break;
        };
        match write_frame(&mut write, &m) {
            Ok(()) => queue.lock().written += 1,
            // Too big for a frame (or didn't serialize): nothing was written, so the stream is
            // still whole. Skip it.
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                let mut state = queue.lock();
                state.written += 1;
                state.skipped += 1;
            }
            Err(_) => {
                // The peer is gone: nothing more can be written.
                let mut state = queue.lock();
                state.closing = true;
                state.pending.clear();
                break;
            }
        }
    }
    drop(write);
    queue.lock().done = true;
    queue.changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_thread_that_cannot_start_is_an_error_and_the_other_ends() {
        let (read, _peer) = io::pipe().unwrap();
        let (_peer_read, write) = io::pipe().unwrap();
        let (ran, writer_ended) = mpsc::channel();
        let mut started = 0;
        let made = Connection::<ToMain, ToUi>::start(
            read,
            write,
            |_| {},
            |_| {},
            |_name, run: Box<dyn FnOnce() + Send>| {
                started += 1;
                if started == 1 {
                    let ran = ran.clone();
                    thread::spawn(move || {
                        run();
                        let _ = ran.send(());
                    });
                    Ok(())
                } else {
                    Err(io::Error::other("no more threads"))
                }
            },
        );
        assert_eq!(made.err().map(|e| e.kind()), Some(io::ErrorKind::Other));
        assert!(
            writer_ended.recv_timeout(Duration::from_secs(5)).is_ok(),
            "the writer that started ended"
        );
    }
}
