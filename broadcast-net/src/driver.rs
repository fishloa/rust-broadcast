//! The one tokio driver of the engine contract ([`Connection`], `docs/ENGINES.md`).
//!
//! It moves the bytes of any [`Connection`] over any [`AsyncRead`] + [`AsyncWrite`] stream: a
//! `TcpStream`, a TLS stream wrapped outside this crate, an in-memory pipe. It knows no protocol.
//! It owns the stream and the engine ([`Driver::into_parts`] gives them back). What it does is
//! the host's side of the contract:
//!
//! - every [`Action::Send`] is written whole and in order. A write that makes no progress for
//!   [`DriverConfig::write`] is [`DriverError::WriteTimeout`]; every chunk the stream takes
//!   starts the bound again, so a slow peer that keeps reading is waited for and one that stops
//!   is not;
//! - the stream is read while a write is pending: two drivers that each write much and only then
//!   read do not deadlock on each other;
//! - [`Connection::next_deadline`] is waited for on a monotonic clock; when it passes
//!   [`Connection::on_deadline`] is called;
//! - [`Action::PauseRead`] stops reading until [`Action::ResumeRead`];
//! - a read of zero bytes, a read error, a write error or a write that made no progress calls
//!   [`Connection::on_closed`]: the engine tells the end as its last event, then gives
//!   [`Action::Close`]; the error stays for the host in [`Driver::take_io_error`];
//! - [`Action::Close`] takes what the engine queued before it, writes it, then shuts the stream
//!   down, all within [`DriverConfig::write`] from the first byte the stream refuses; what is
//!   not written in that time is dropped;
//! - the clock the engine is given is monotonic and never a wall clock.
//!
//! # Cancel safety
//!
//! [`Driver::step`] keeps its state in the driver: the action being written stays in
//! [`Driver::writing`] with the offset the stream has taken so far, and a read writes into the
//! driver's own buffer. Dropping `step` loses no byte: the next `step` resumes the write at that
//! offset, and what a read had already taken is fed before the next wait.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant as TokioInstant;

use crate::connection::{Action, Connection};

/// Every profile: the write bound the runtimes' present adapters use.
const WRITE_BOUND: Duration = Duration::from_secs(10);

/// Every profile: the read buffer the runtimes' present adapters use.
const READ_BUFFER: usize = 64 << 10;

/// The host's bounds of one driven connection.
///
/// No `Default`: start from [`DriverConfig::for_profile`] and replace a field with its `with_*`
/// setter.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverConfig {
    /// The longest a write may make no progress; `WriteTimeout` when it passes. Every chunk the
    /// stream takes starts the bound again.
    pub write: Duration,
    /// The size of the driver's read buffer.
    pub read_buffer: usize,
}

impl DriverConfig {
    /// The [`Profile`] preset.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            write: WRITE_BOUND,
            read_buffer: READ_BUFFER,
        }
    }

    /// Replace [`Self::write`].
    #[must_use]
    pub const fn with_write(mut self, write: Duration) -> Self {
        self.write = write;
        self
    }

    /// Replace [`Self::read_buffer`].
    #[must_use]
    pub const fn with_read_buffer(mut self, read_buffer: usize) -> Self {
        self.read_buffer = read_buffer;
        self
    }
}

/// Why the driver failed.
#[non_exhaustive]
#[derive(Debug)]
pub enum DriverError {
    /// The transport failed: a read or write error. The engine was told with `on_closed`.
    Io(io::Error),
    /// A write made no progress for [`DriverConfig::write`]. The engine was told with `on_closed`.
    WriteTimeout,
}

impl core::fmt::Display for DriverError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "connection io: {error}"),
            Self::WriteTimeout => f.write_str("connection write made no progress in time"),
        }
    }
}

impl std::error::Error for DriverError {}

/// What one [`Driver::step`] did.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Something happened: input was fed, a timer passed, or bytes were written. Look at the
    /// engine.
    Progress,
    /// The connection is over: the engine gave [`Action::Close`] and it was taken, or the stream
    /// ended. Read the events the engine has, then stop.
    Over,
}

/// The action being written: its bytes and how many of them the stream has taken.
#[derive(Debug)]
struct Writing<B> {
    bytes: B,
    offset: usize,
}

impl<B: AsRef<[u8]>> Writing<B> {
    fn rest(&self) -> &[u8] {
        &self.bytes.as_ref()[self.offset..]
    }

    fn done(&self) -> bool {
        self.offset >= self.bytes.as_ref().len()
    }
}

/// Drives one [`Connection`] over one stream.
#[derive(Debug)]
pub struct Driver<S, C: Connection> {
    stream: S,
    engine: C,
    config: DriverConfig,
    epoch: std::time::Instant,
    read: Vec<u8>,
    /// The action being written now.
    writing: Option<Writing<C::Bytes>>,
    /// Actions the engine polled after the one being written: written in order before `Close`.
    waiting: std::collections::VecDeque<C::Bytes>,
    closing: bool,
    ended: bool,
    reading: bool,
    /// PauseRead or ResumeRead was taken in the last `take_actions`: the host acts on it.
    paused: bool,
    /// When the write pending now stopped making progress; none while there is no write.
    stalled: Option<TokioInstant>,
}

impl<S, C> Driver<S, C>
where
    S: AsyncRead + AsyncWrite + Unpin,
    C: Connection,
{
    /// The driver of `engine` over `stream`, with the host's `config`.
    #[must_use]
    pub fn new(stream: S, engine: C, config: DriverConfig) -> Self {
        let buffer = config.read_buffer.max(1);
        Self {
            stream,
            engine,
            config,
            epoch: std::time::Instant::now(),
            read: vec![0; buffer],
            writing: None,
            waiting: std::collections::VecDeque::new(),
            closing: false,
            ended: false,
            reading: true,
            paused: false,
            stalled: None,
        }
    }

    /// The stream and the engine, for a host that is done driving them.
    #[must_use]
    pub fn into_parts(self) -> (S, C) {
        (self.stream, self.engine)
    }

    /// The engine, for an event or a query.
    #[must_use]
    pub fn engine(&self) -> &C {
        &self.engine
    }

    /// The engine, for a command or a resume.
    pub fn engine_mut(&mut self) -> &mut C {
        &mut self.engine
    }

    /// The clock the engine is given, on a monotonic epoch.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.clock()
    }

    /// Bytes the driver holds and has not written yet: the action being written and those after
    /// it.
    #[must_use]
    pub fn queued(&self) -> usize {
        let mut total = self
            .waiting
            .iter()
            .map(|bytes| bytes.as_ref().len())
            .sum::<usize>();
        if let Some(writing) = self.writing.as_ref() {
            total += writing.rest().len();
        }
        total
    }

    /// Whether the connection is over: the engine's `Close` was taken, or the stream ended.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.closing || self.ended
    }

    fn clock(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    /// One turn of the host's loop: write what the engine asks to send, read what arrived, wait
    /// for its deadline, and feed what arrived.
    ///
    /// The host looks at its engine before each call and does what the engine asks of it
    /// (`play`, `send_video`, ...), and reads its events after a `Step::Progress` or `Step::Over`.
    ///
    /// # Errors
    /// [`DriverError::Io`] for a stream error, [`DriverError::WriteTimeout`] for a write that
    /// made no progress. The engine is told with `on_closed` before the error is returned; its
    /// events are still to be read.
    pub async fn step(&mut self) -> Result<Step, DriverError> {
        if self.is_over() {
            return Ok(Step::Over);
        }
        self.take_actions();
        if self.ended {
            return Ok(Step::Over);
        }
        if std::mem::take(&mut self.paused) {
            return Ok(Step::Progress);
        }
        if self.closing {
            self.flush_and_shutdown().await;
            return Ok(Step::Over);
        }
        match self.wait().await {
            None => Ok(Step::Progress),
            Some(fault) => {
                self.ended = true;
                let now = self.clock();
                self.engine.on_closed(now);
                Err(match fault {
                    Fault::Io(error) => DriverError::Io(error),
                    Fault::Stalled => DriverError::WriteTimeout,
                })
            }
        }
    }

    /// Drains `engine.poll` until none: an action to write goes into the writing queue; `Close`
    /// only marks the driver, for what came before it is still to be written.
    fn take_actions(&mut self) {
        let now = self.clock();
        while let Some(action) = self.engine.poll(now) {
            match action {
                Action::Send(bytes) => {
                    if self.writing.is_none() {
                        self.writing = Some(Writing { bytes, offset: 0 });
                    } else {
                        self.waiting.push_back(bytes);
                    }
                }
                Action::PauseRead => {
                    self.reading = false;
                    self.paused = true;
                }
                Action::ResumeRead => {
                    self.reading = true;
                    self.paused = true;
                }
                Action::Close => {
                    self.closing = true;
                    break;
                }
            }
        }
    }

    /// After the engine's `Close`: writes what was queued before it, then shuts the stream down;
    /// all within [`DriverConfig::write`] from the first byte the stream refuses.
    async fn flush_and_shutdown(&mut self) {
        let mut stalled: Option<TokioInstant> = None;
        loop {
            if self.writing.as_ref().is_some_and(Writing::done) {
                self.writing = None;
            }
            if self.writing.is_none() {
                self.writing = self
                    .waiting
                    .pop_front()
                    .map(|bytes| Writing { bytes, offset: 0 });
            }
            let Some(writing) = self.writing.as_ref() else {
                break;
            };
            let Some(rest) = Some(writing.rest()) else {
                break;
            };
            if rest.is_empty() {
                self.writing = None;
                continue;
            }
            let limit = *stalled.get_or_insert_with(TokioInstant::now) + self.config.write;
            let wrote = std::future::poll_fn(|cx| {
                let Some(writing) = self.writing.as_ref() else {
                    return std::task::Poll::Ready(Ok(0));
                };
                Pin::new(&mut self.stream).poll_write(cx, writing.rest())
            });
            tokio::pin!(wrote);
            tokio::select! {
                result = &mut wrote => match result {
                    Ok(count) if count > 0 => {
                        stalled = None;
                        if let Some(writing) = self.writing.as_mut() {
                            writing.offset += count;
                        }
                    }
                    _ => break,
                },
                () = tokio::time::sleep_until(limit) => break,
            }
        }
        self.writing = None;
        self.waiting.clear();
        let shutdown = std::future::poll_fn(|cx| Pin::new(&mut self.stream).poll_shutdown(cx));
        let _ = tokio::time::timeout(self.config.write, shutdown).await;
    }

    /// One wait of the driver: whichever of input, a writable stream or a deadline comes first.
    /// `None` for a step that did something; `Some` for the fault that ended the connection.
    async fn wait(&mut self) -> Option<Fault> {
        let now = self.clock();
        let deadline = self.engine.next_deadline();
        let wake = deadline.map(|due| TokioInstant::now() + due.saturating_duration_since(now));
        if self.writing.as_ref().is_some_and(Writing::done) {
            self.writing = None;
            self.stalled = None;
        }
        if self.writing.is_none()
            && let Some(bytes) = self.waiting.pop_front()
        {
            self.writing = Some(Writing { bytes, offset: 0 });
            self.stalled = None;
        }
        if self.writing.is_some() && self.stalled.is_none() {
            self.stalled = Some(TokioInstant::now());
        }
        if self.writing.is_none() {
            self.stalled = None;
        }
        let reading = self.reading;
        let write_deadline = self.stalled.map(|at| at + self.config.write);
        let next = match (wake, write_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let stalled_turn = match (write_deadline, wake) {
            (Some(write), Some(wake)) => write <= wake,
            (Some(_), None) => true,
            _ => false,
        };
        let heard = {
            let Driver {
                stream,
                read,
                writing,
                ..
            } = self;
            let mut read_buf = tokio::io::ReadBuf::new(&mut read[..]);
            let writing = writing.as_ref();
            let mut sleep = next.map(|at| Box::pin(tokio::time::sleep_until(at)));
            std::future::poll_fn(|cx| {
                if let Some(sleep) = sleep.as_mut()
                    && sleep.as_mut().poll(cx).is_ready()
                {
                    return std::task::Poll::Ready(Heard::Deadline);
                }
                if reading {
                    match Pin::new(&mut *stream).poll_read(cx, &mut read_buf) {
                        std::task::Poll::Ready(Ok(())) => {
                            return std::task::Poll::Ready(Heard::Read(Ok(read_buf
                                .filled()
                                .len())));
                        }
                        std::task::Poll::Ready(Err(error)) => {
                            return std::task::Poll::Ready(Heard::Read(Err(error)));
                        }
                        std::task::Poll::Pending => {}
                    }
                }
                if let Some(writing) = writing
                    && let std::task::Poll::Ready(result) =
                        Pin::new(&mut *stream).poll_write(cx, writing.rest())
                {
                    return std::task::Poll::Ready(Heard::Wrote(result));
                }
                std::task::Poll::Pending
            })
            .await
        };
        let read_count = match heard {
            Heard::Deadline => {
                if stalled_turn {
                    return Some(Fault::Stalled);
                }
                if let Some(due) = deadline {
                    self.engine.on_deadline(self.clock().max(due));
                }
                return None;
            }
            Heard::Read(Ok(0)) => {
                self.ended = true;
                return None;
            }
            Heard::Read(Ok(count)) => count,
            Heard::Read(Err(error)) => {
                self.ended = true;
                return Some(Fault::Io(error));
            }
            Heard::Wrote(Ok(0)) => {
                return Some(Fault::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "the stream accepted no bytes",
                )));
            }
            Heard::Wrote(Ok(count)) => {
                self.stalled = None;
                if let Some(writing) = self.writing.as_mut() {
                    writing.offset += count;
                }
                return None;
            }
            Heard::Wrote(Err(error)) => {
                self.ended = true;
                return Some(Fault::Io(error));
            }
        };
        let now = self.clock();
        self.engine.on_data(&self.read[..read_count], now);
        None
    }
}

/// What one wait saw first.
enum Heard {
    Read(io::Result<usize>),
    Wrote(io::Result<usize>),
    Deadline,
}

/// Why the connection ended.
enum Fault {
    Io(io::Error),
    Stalled,
}
