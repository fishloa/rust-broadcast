//! The one tokio driver of the engine contract ([`Connection`], `docs/ENGINES.md`).
//!
//! It moves the bytes of any [`Connection`] over any [`AsyncRead`] + [`AsyncWrite`] stream: a
//! `TcpStream`, a TLS stream wrapped outside this crate, an in-memory pipe. It knows no protocol.
//! What it does is the host's side of the contract:
//!
//! - every [`Action::Send`] is written whole and in order, each write bounded by
//!   [`DriverConfig::write`]; a write that does not finish in time is [`DriverError::WriteTimeout`];
//! - [`Connection::next_deadline`] is waited for on a monotonic clock; when it passes
//!   [`Connection::on_deadline`] is called;
//! - [`Action::PauseRead`] stops reading until [`Action::ResumeRead`];
//! - a read of zero bytes or a read error calls [`Connection::on_closed`]: the engine tells the
//!   end as its last event and then gives [`Action::Close`], which shuts the stream's write side;
//! - the clock the engine is given is monotonic and never a wall clock.
//!
//! # Cancel safety
//!
//! [`Driver::step`] keeps all its state in the driver: a write is made from a clone of the
//! action's bytes (dropping `step` during a write writes nothing of that action, and the engine
//! gives it again on the next `poll`), a read completes into the driver's own buffer, and what
//! was read is fed before the next wait. A write cut short in the middle of a frame leaves the
//! connection unusable as the protocol says (a `$` frame or an RTMP chunk stream cannot be
//! resynchronised): the engine's `Close` follows its `Disconnected`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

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
    /// The longest a single write may take; `WriteTimeout` when it passes.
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
pub enum DriverError<E> {
    /// The transport failed: a read or write error.
    Io(io::Error),
    /// A write did not finish inside [`DriverConfig::write`].
    WriteTimeout,
    /// The engine refused input the driver fed it: a mistake of the caller, never what the peer
    /// did.
    Engine(E),
}

impl<E: core::fmt::Display> core::fmt::Display for DriverError<E> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "connection io: {error}"),
            Self::WriteTimeout => f.write_str("connection write timed out"),
            Self::Engine(error) => write!(f, "engine refused its input: {error}"),
        }
    }
}

/// What one [`Driver::step`] did.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The host's turn: look at the engine's events and commands it has not seen yet.
    Host,
    /// One piece of input was fed to the engine.
    Fed,
    /// The engine's deadline passed.
    Deadline,
    /// What the engine asked to send was written.
    Written,
    /// The engine gave [`Action::Close`] and the stream's write side is shut down.
    Closed,
    /// The stream ended (a read of zero bytes or a read error): the engine was told with
    /// `on_closed`; read its events, then stop.
    Ended,
}

/// Drives one [`Connection`] over one stream.
#[derive(Debug)]
pub struct Driver<'a, S, C: Connection> {
    stream: &'a mut S,
    engine: &'a mut C,
    config: DriverConfig,
    epoch: std::time::Instant,
    read: Vec<u8>,
    writing: Option<C::Bytes>,
    reading: bool,
    closed: bool,
    ended: bool,
}

impl<'a, S, C> Driver<'a, S, C>
where
    S: AsyncRead + AsyncWrite + Unpin,
    C: Connection,
{
    /// The driver of `engine` over `stream`, with the host's `config`.
    #[must_use]
    pub fn new(stream: &'a mut S, engine: &'a mut C, config: DriverConfig) -> Self {
        let buffer = config.read_buffer.max(1);
        Self {
            stream,
            engine,
            config,
            epoch: std::time::Instant::now(),
            read: vec![0; buffer],
            writing: None,
            reading: true,
            closed: false,
            ended: false,
        }
    }

    /// The engine, for an event or a query.
    #[must_use]
    pub fn engine(&self) -> &C {
        self.engine
    }

    /// The engine, for a command or a resume.
    pub fn engine_mut(&mut self) -> &mut C {
        self.engine
    }

    /// The clock the engine is given, on a monotonic epoch.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.clock()
    }

    /// Whether the engine gave [`Action::Close`] or the stream ended.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.closed || self.ended
    }

    fn clock(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    /// Writes [`Driver::writing`] whole and clears it; a dropped call leaves it there for the
    /// next step. The bytes are written again from the start (a driver has no way to know how
    /// many a dropped `poll_write` had taken before its dropped call returned).
    async fn finish_write(&mut self) -> Result<(), DriverError<C::Error>> {
        let Some(bytes) = self.writing.as_ref() else {
            return Ok(());
        };
        let deadline = TokioInstant::now() + self.config.write;
        let write = self.stream.write_all(bytes.as_ref());
        match tokio::time::timeout_at(deadline, write).await {
            Ok(Ok(())) => {
                self.writing = None;
                Ok(())
            }
            Ok(Err(error)) => Err(DriverError::Io(error)),
            Err(_) => Err(DriverError::WriteTimeout),
        }
    }

    /// One turn of the host's loop: write what the engine asks to send, or read, wait for its
    /// deadline, or feed what arrived.
    ///
    /// The host looks at its engine before each call and does what the engine asks of it
    /// (`play`, `send_video`, ...), and reads its events after each `poll` that yields them.
    ///
    /// # Errors
    /// [`DriverError::Io`] for a stream error, [`DriverError::WriteTimeout`] for a write past the
    /// bound, [`DriverError::Engine`] when the engine refused input the driver fed it.
    pub async fn step(&mut self) -> Result<Step, DriverError<C::Error>> {
        if self.is_over() {
            return Ok(if self.closed {
                Step::Closed
            } else {
                Step::Ended
            });
        }
        let mut wrote = false;
        let mut paused = false;
        let mut now = self.clock();
        loop {
            if self.writing.is_some() {
                match self.finish_write().await {
                    Ok(()) => {
                        wrote = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            let Some(action) = self.engine.poll(now) else {
                break;
            };
            match action {
                Action::Send(bytes) => {
                    self.writing = Some(bytes);
                    match self.finish_write().await {
                        Ok(()) => wrote = true,
                        Err(error) => return Err(error),
                    }
                }
                Action::PauseRead => {
                    self.reading = false;
                    paused = true;
                }
                Action::ResumeRead => {
                    self.reading = true;
                    paused = true;
                }
                Action::Close => {
                    self.closed = true;
                    let timeout = tokio::time::timeout(self.config.write, self.stream.shutdown());
                    let _ = timeout.await;
                    return Ok(Step::Closed);
                }
            }
            now = self.clock();
        }
        if wrote {
            return Ok(Step::Written);
        }
        if paused {
            return Ok(Step::Host);
        }
        let wake = match self.engine.next_deadline() {
            Some(due) => (TokioInstant::now(), due),
            None => {
                return self.wait_without_deadline().await;
            }
        };
        if self.reading {
            let (now_tokio, due) = wake;
            let wait = due.saturating_duration_since(self.clock());
            let wake_at = now_tokio + wait;
            let len = self.read.len().max(self.config.read_buffer.max(1));
            self.read.resize(len, 0);
            let chosen = {
                let mut read = std::pin::pin!(read_one(&mut self.stream, &mut self.read));
                let mut result = None;
                let mut expired = false;
                let mut first = true;
                let mut sleep = None;
                std::future::poll_fn(|cx| {
                    if let std::task::Poll::Ready(done) = read.as_mut().poll(cx) {
                        result = Some(done);
                        return std::task::Poll::Ready(());
                    }
                    if first {
                        first = false;
                        sleep = Some(Box::pin(tokio::time::sleep_until(wake_at)));
                    }
                    if let Some(sleep) = sleep.as_mut()
                        && sleep.as_mut().poll(cx).is_ready()
                    {
                        expired = true;
                        return std::task::Poll::Ready(());
                    }
                    std::task::Poll::Pending
                })
                .await;
                if expired { None } else { result }
            };
            return self.finish_read(chosen, due);
        }
        let (now_tokio, due) = wake;
        tokio::time::sleep_until(now_tokio + due.saturating_duration_since(self.clock())).await;
        self.engine.on_deadline(self.clock().max(due));
        Ok(Step::Deadline)
    }

    async fn wait_without_deadline(&mut self) -> Result<Step, DriverError<C::Error>> {
        if !self.reading {
            return std::future::pending().await;
        }
        let len = self.read.len().max(self.config.read_buffer.max(1));
        self.read.resize(len, 0);
        let read = read_one(&mut self.stream, &mut self.read).await;
        self.finish_read(Some(read), Instant::ZERO)
    }

    fn finish_read(
        &mut self,
        result: Option<ReadResult>,
        due: Instant,
    ) -> Result<Step, DriverError<C::Error>> {
        match result {
            None => {
                self.engine.on_deadline(self.clock().max(due));
                Ok(Step::Deadline)
            }
            Some(ReadResult::Count(0)) | Some(ReadResult::Error) => {
                self.ended = true;
                let now = self.clock();
                self.engine.on_closed(now);
                Ok(Step::Ended)
            }
            Some(ReadResult::Count(count)) => {
                let now = self.clock();
                self.engine
                    .on_data(&self.read[..count], now)
                    .map_err(DriverError::Engine)?;
                Ok(Step::Fed)
            }
        }
    }
}

enum ReadResult {
    Count(usize),
    Error,
}

async fn read_one(stream: &mut (impl AsyncRead + Unpin), buffer: &mut [u8]) -> ReadResult {
    std::future::poll_fn(|cx| {
        let mut read_buf = tokio::io::ReadBuf::new(buffer);
        match Pin::new(&mut *stream).poll_read(cx, &mut read_buf) {
            std::task::Poll::Ready(Ok(())) => {
                std::task::Poll::Ready(ReadResult::Count(read_buf.filled().len()))
            }
            std::task::Poll::Ready(Err(_)) => std::task::Poll::Ready(ReadResult::Error),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    })
    .await
}
