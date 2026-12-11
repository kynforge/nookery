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
        match state
            .pending
            .iter_mut()
            .find(|p| latest && p.kind() == kind)
        {
            Some(slot) => *slot = m,
            None => state.pending.push_back(m),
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
    /// window, push onto a channel), never wait.
    pub fn new(
        read: impl Read + Send + 'static,
        write: impl Write + Send + 'static,
        on_message: impl Fn(In) + Send + 'static,
        on_closed: impl FnOnce(Option<io::Error>) + Send + 'static,
    ) -> Self {
        let queue = Arc::new(Queue {
            state: Mutex::new(State {
                pending: VecDeque::new(),
                closing: false,
                done: false,
            }),
            changed: Condvar::new(),
        });
        let writer = queue.clone();
        thread::Builder::new()
            .name("nookery-ipc-writer".into())
            .spawn(move || write_all(&writer, write))
            .expect("start the connection's writer thread");
        thread::Builder::new()
            .name("nookery-ipc-reader".into())
            .spawn(move || {
                let mut read = BufReader::new(read);
                let end = loop {
                    match read_frame::<In>(&mut read) {
                        Ok(Some(m)) => on_message(m),
                        Ok(None) => break None,
                        Err(e) => break Some(e),
                    }
                };
                on_closed(end);
            })
            .expect("start the connection's reader thread");
        Connection {
            queue,
            _in: PhantomData,
        }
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
        if write_frame(&mut write, &m).is_err() {
            // The peer is gone: nothing more can be written.
            let mut state = queue.lock();
            state.closing = true;
            state.pending.clear();
            break;
        }
    }
    drop(write);
    queue.lock().done = true;
    queue.changed.notify_all();
}
