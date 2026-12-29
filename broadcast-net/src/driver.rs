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
//!   is not. Before the write gives up, the peer is given the chance to take what is ready now;
//! - one wait of [`Driver::step`] is for one thing: bytes read, bytes taken by the peer, the
//!   engine's deadline, or the write's no-progress limit. Reading, writing and timers take
//!   turns: a source that never pauses starves neither a write nor a timer, reads never starve
//!   writes and writes never starve reads;
//! - **what has arrived is heard before the clock**: a deadline that has passed is served only
//!   after what is ready on the stream was read and fed (one poll, no wait). A host that slept
//!   past the engine's idle time while its peer sent data gets the data, not a timeout;
//! - [`Action::PauseRead`] stops reading until [`Action::ResumeRead`];
//! - a read of zero bytes, a read error, a write error or a write that made no progress calls
//!   [`Connection::on_closed`]: the engine tells the end as its last event, then gives
//!   [`Action::Close`]. After a write error the stream is still read until its end or a read
//!   error, so what the peer sent last is not lost; that wait is bounded by the engine's
//!   deadline and [`DriverConfig::write`], so a peer that stays silent does not hold the host;
//!   the error is returned to the host;
//! - [`Action::Close`] takes what the engine queued before it, writes it, then ends the stream
//!   gracefully ([`close_gracefully`]: the write side is shut and what the peer sends is read
//!   and thrown away until it closes), all within [`DriverConfig::write`] from the first byte
//!   the stream refuses; what is not written in that time is dropped;
//! - the clock the engine is given is monotonic (tokio's, so a paused clock in a test moves it)
//!   and never a wall clock.
//!
//! # Cancel safety
//!
//! [`Driver::step`] keeps its state in the driver: the action being written stays with the
//! offset the stream has taken so far, and a read writes into the driver's own buffer. Dropping
//! `step` loses no byte: the next `step` resumes the write at that offset, and what a read had
//! already taken is fed before the next wait.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::time::Instant as TokioInstant;

use crate::connection::{Action, Connection};

/// Every profile: the write bound the runtimes' present adapters use.
const WRITE_BOUND: Duration = Duration::from_secs(10);

/// Every profile: the read buffer the runtimes' present adapters use.
const READ_BUFFER: usize = 64 << 10;

/// Every profile: the scratch buffer of [`close_gracefully`], which only throws the bytes away.
const GRACEFUL_READ_BUFFER: usize = 4096;

/// Reads a pending write lets pass before it takes a turn without waiting: a source that never
/// pauses cannot starve a write or a timer.
const READ_TURNS: u32 = 8;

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

impl std::panic::UnwindSafe for DriverError {}
impl std::panic::RefUnwindSafe for DriverError {}

/// What one [`Driver::step`] did.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Something happened: input was fed, a timer passed, or bytes were taken by the peer. Look
    /// at the engine.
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

/// What one wait gave.
enum Turn {
    Read(io::Result<usize>),
    Wrote(io::Result<usize>),
    Deadline,
}

/// Drives one [`Connection`] over one stream.
#[derive(Debug)]
pub struct Driver<S, C: Connection> {
    stream: S,
    engine: C,
    config: DriverConfig,
    epoch: TokioInstant,
    read: Vec<u8>,
    /// The action being written now.
    writing: Option<Writing<C::Bytes>>,
    /// Actions the engine polled after the one being written: written in order before `Close`.
    waiting: VecDeque<C::Bytes>,
    closing: bool,
    ended: bool,
    reading: bool,
    /// The last step fed the engine (`on_data`), for [`Driver::took_input`].
    fed: bool,
    /// When the write pending now stopped making progress; none while there is no write.
    stalled: Option<TokioInstant>,
    /// After a write failed the stream is still read until its end; the error waits for the
    /// host.
    failed: Option<DriverError>,
    /// When the write failed: its bound runs out from here.
    failed_at: Option<TokioInstant>,
    /// PauseRead or ResumeRead was taken in a step: the host acts on it.
    paused: bool,
    /// Ready reads since the pending write last got a turn without waiting.
    reads_since_write: u32,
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
            epoch: TokioInstant::now(),
            read: vec![0; buffer],
            writing: None,
            waiting: VecDeque::new(),
            closing: false,
            ended: false,
            reading: true,
            fed: false,
            stalled: None,
            failed: None,
            failed_at: None,
            paused: false,
            reads_since_write: 0,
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

    /// The engine, for a command.
    pub fn engine_mut(&mut self) -> &mut C {
        &mut self.engine
    }

    /// The stream, for a protocol-specific action the driver does not describe (writing raw
    /// bytes, a TLS shutdown, `set_nodelay`).
    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// The host's bounds the driver was built with.
    #[must_use]
    pub fn config(&self) -> DriverConfig {
        self.config
    }

    /// The clock the engine is given, on a monotonic epoch (tokio's, so a paused clock moves it).
    #[must_use]
    pub fn now(&self) -> Instant {
        self.clock()
    }

    /// The tokio instant of an engine deadline, on the driver's clock.
    #[must_use]
    pub fn deadline(&self, due: Instant) -> TokioInstant {
        TokioInstant::now() + due.saturating_duration_since(self.clock())
    }

    /// Bytes the driver holds and has not written yet: the action being written and those after
    /// it.
    #[must_use]
    pub fn queued(&self) -> usize {
        let waiting: usize = self.waiting.iter().map(|bytes| bytes.as_ref().len()).sum();
        let writing = self.writing.as_ref().map_or(0, |w| w.rest().len());
        waiting + writing
    }

    /// Polls the engine at the driver's clock without reading or writing: what it asks for is
    /// queued for the next [`Driver::step`] or [`Driver::flush`].
    pub fn poll_now(&mut self) {
        self.take_actions();
    }

    /// Whether the connection is over: the engine's `Close` was taken, or the stream ended.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.closing || self.ended
    }

    /// Whether the stream ended (bytes read = 0, or a read error) or failed a write: nothing
    /// more is read and the engine was told with `on_closed`. The engine may still have events
    /// and bytes to take.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.ended || self.failed.is_some()
    }

    /// Whether the last step fed the engine (`on_data`), once. A step that only wrote, waited or
    /// took a deadline returns `false`.
    pub fn took_input(&mut self) -> bool {
        std::mem::take(&mut self.fed)
    }

    fn clock(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    /// One turn of the host's loop: take what the engine asks to send, then wait for one thing:
    /// bytes read, bytes taken by the peer, the engine's deadline, or the write's no-progress
    /// limit.
    ///
    /// The host looks at its engine before each call and does what the engine asks of it
    /// (`play`, `send_video`, ...), and reads its events after a `Step::Progress` or `Step::Over`.
    ///
    /// # Errors
    /// [`DriverError::Io`] for a stream error, [`DriverError::WriteTimeout`] for a write that
    /// made no progress. After a write error the stream is still read until its end (the bytes
    /// the peer sent last are fed to the engine), bounded by the engine's deadline and
    /// [`DriverConfig::write`]; the error is returned once then.
    pub async fn step(&mut self) -> Result<Step, DriverError> {
        self.turn(true).await
    }

    /// One write step of [`Driver::step`] without reading the stream: writes what the engine
    /// queued and takes [`Action::Close`] (what came before it is written, then the stream is
    /// ended gracefully by [`close_gracefully`]). `Ok(true)` once the connection is over;
    /// `Ok(false)` while it goes on. A host
    /// loops until [`Driver::queued`] and the engine's queue are empty or this returns `true`.
    ///
    /// # Errors
    /// [`DriverError::Io`] or [`DriverError::WriteTimeout`] as in [`Driver::step`]; the engine
    /// is told with `on_closed` before the error is returned.
    pub async fn flush(&mut self) -> Result<bool, DriverError> {
        if self.is_over() {
            return Ok(true);
        }
        match self.turn(false).await {
            Ok(_) => Ok(self.is_over()),
            Err(error) => Err(error),
        }
    }

    /// [`Driver::step`], or only writing when `may_read` is false.
    async fn turn(&mut self, may_read: bool) -> Result<Step, DriverError> {
        if self.is_over() {
            return Ok(Step::Over);
        }
        if self.failed.is_some() {
            return if may_read && self.reading {
                self.failed_turn().await
            } else {
                Err(self.end_failed())
            };
        }
        let reading = self.reading && may_read;
        {
            let now = self.clock();
            let due = self
                .engine
                .next_deadline()
                .is_some_and(|deadline| deadline <= now);
            if due {
                if reading {
                    match self.read_now().await {
                        Polled::Bytes(count) => return Ok(self.fed(count)),
                        Polled::Ended => return self.read_end(),
                        Polled::Failed(error) => return self.read_end_error(error),
                        Polled::None => {}
                    }
                }
                self.engine.on_deadline(now);
                return Ok(Step::Progress);
            }
            self.take_actions();
            if std::mem::take(&mut self.paused) {
                return Ok(Step::Progress);
            }
            if self.ended {
                return Ok(Step::Over);
            }
            if self.closing && self.queued() == 0 {
                self.close_now().await;
                return Ok(Step::Over);
            }
            if self.writing.as_ref().is_some_and(Writing::done) {
                self.writing = None;
            }
            if self.writing.is_none()
                && let Some(bytes) = self.waiting.pop_front()
            {
                self.writing = Some(Writing { bytes, offset: 0 });
            }
            let is_writing = self.writing.is_some();
            if is_writing && self.stalled.is_none() {
                self.stalled = Some(TokioInstant::now());
            }
            if is_writing && self.reads_since_write >= READ_TURNS {
                self.reads_since_write = 0;
                match self.write_now().await {
                    None => {}
                    Some(Ok(0)) => {
                        self.write_zero();
                        return Ok(Step::Progress);
                    }
                    Some(Ok(count)) => return Ok(self.wrote(count)),
                    Some(Err(error)) => {
                        self.write_failed(error);
                        return Ok(Step::Progress);
                    }
                }
            }
            let stalled = self.stalled_due();
            if is_writing && stalled {
                match self.write_now().await {
                    None => {}
                    Some(Ok(0)) => {
                        self.write_zero();
                        return Ok(Step::Progress);
                    }
                    Some(Ok(count)) => return Ok(self.wrote(count)),
                    Some(Err(error)) => {
                        self.write_failed(error);
                        return Ok(Step::Progress);
                    }
                }
                if stalled {
                    self.end_read();
                    self.failed.take();
                    return Err(DriverError::WriteTimeout);
                }
            }
            let wake = self.engine.next_deadline().map(|due| self.deadline(due));
            let stall = self.stalled.map(|at| at + self.config.write);
            let turn = {
                let Driver {
                    stream,
                    read,
                    writing,
                    ..
                } = self;
                let rest = writing.as_ref().map(Writing::rest).unwrap_or(&[]);
                let (mut reader, mut writer) = tokio::io::split(stream);
                tokio::select! {
                    biased;
                    () = sleep_until(stall) => Turn::Deadline,
                    () = sleep_until(wake) => Turn::Deadline,
                    result = reader.read(read), if reading => Turn::Read(result),
                    result = writer.write(rest), if is_writing => Turn::Wrote(result),
                }
            };
            match turn {
                Turn::Read(Ok(0)) => self.read_end(),
                Turn::Read(Err(error)) => self.read_end_error(error),
                Turn::Read(Ok(count)) => {
                    self.reads_since_write = self.reads_since_write.saturating_add(1);
                    if is_writing && self.reads_since_write >= READ_TURNS {
                        self.reads_since_write = 0;
                        if let Some(taken) = self.write_now().await {
                            self.fed(count);
                            match taken {
                                Ok(0) => self.write_zero(),
                                Ok(written) => {
                                    self.wrote(written);
                                }
                                Err(error) => self.write_failed(error),
                            }
                            return Ok(Step::Progress);
                        }
                    }
                    Ok(self.fed(count))
                }
                Turn::Wrote(Ok(0)) => {
                    self.write_zero();
                    Ok(Step::Progress)
                }
                Turn::Wrote(Ok(count)) => Ok(self.wrote(count)),
                Turn::Wrote(Err(error)) => {
                    self.write_failed(error);
                    Ok(Step::Progress)
                }
                Turn::Deadline => self.on_deadline_turn(reading, is_writing).await,
            }
        }
    }

    /// The wait woke at a deadline: the write's no-progress limit or the engine's. What has
    /// arrived is heard before the clock: an engine deadline is served only after a read that
    /// completes nothing (a non-blocking poll) has been tried, and the peer gets the chance to
    /// take bytes before a write is given up.
    async fn on_deadline_turn(
        &mut self,
        reading: bool,
        is_writing: bool,
    ) -> Result<Step, DriverError> {
        if self.stalled_due() && is_writing {
            match self.write_now().await {
                Some(Ok(0)) => {
                    self.write_zero();
                    return Ok(Step::Progress);
                }
                Some(Ok(count)) => return Ok(self.wrote(count)),
                Some(Err(error)) => {
                    self.write_failed(error);
                    return Ok(Step::Progress);
                }
                None => {}
            }
            if self.stalled_due() {
                self.end_read();
                self.failed.take();
                return Err(DriverError::WriteTimeout);
            }
        }
        let now = self.clock();
        let Some(due) = self.engine.next_deadline() else {
            return Ok(Step::Progress);
        };
        if due > now {
            return Ok(Step::Progress);
        }
        if reading {
            match self.read_now().await {
                Polled::Bytes(count) => {
                    let step = self.fed(count);
                    let now = self.clock();
                    if let Some(due) = self.engine.next_deadline()
                        && due <= now
                    {
                        self.engine.on_deadline(now);
                    }
                    return Ok(step);
                }
                Polled::Ended => return self.read_end(),
                Polled::Failed(error) => return self.read_end_error(error),
                Polled::None => {}
            }
            let now = self.clock();
            if self.engine.next_deadline().is_some_and(|due| due > now) {
                return Ok(Step::Progress);
            }
        }
        self.engine.on_deadline(now);
        Ok(Step::Progress)
    }

    /// The no-progress limit has passed since the pending write last moved.
    fn stalled_due(&self) -> bool {
        self.stalled
            .is_some_and(|at| TokioInstant::now() >= at + self.config.write)
    }

    /// Input was read: told to the engine.
    fn fed(&mut self, count: usize) -> Step {
        self.fed = true;
        let now = self.clock();
        self.engine.on_data(&self.read[..count], now);
        Step::Progress
    }

    /// A write took `count` bytes.
    fn wrote(&mut self, count: usize) -> Step {
        self.stalled = None;
        self.reads_since_write = 0;
        if let Some(writing) = self.writing.as_mut() {
            writing.offset += count;
        }
        Step::Progress
    }

    /// A write was not taken at all: the write failed, as a transport error.
    fn write_zero(&mut self) {
        self.write_failed(io::Error::new(
            io::ErrorKind::WriteZero,
            "the stream accepted no bytes",
        ));
    }

    /// A write error: no more writing; what the peer sent is still read until the end.
    fn write_failed(&mut self, error: io::Error) {
        self.failed = Some(DriverError::Io(error));
        self.failed_at = Some(TokioInstant::now());
        self.waiting.clear();
        self.writing = None;
        self.stalled = None;
    }

    /// A write error waits for the stream's end: read on without waiting or waiting, until zero
    /// bytes or a read error, then tell the engine and return the error. The wait is bounded
    /// like any other: the engine's deadline is served (an engine that ends tells `on_closed`
    /// and the error is returned), and the write's no-progress bound runs out from the failed
    /// write.
    async fn failed_turn(&mut self) -> Result<Step, DriverError> {
        match self.read_now().await {
            Polled::Bytes(count) => return Ok(self.fed(count)),
            Polled::Ended | Polled::Failed(_) => return Err(self.end_failed()),
            Polled::None => {}
        }
        let now = self.clock();
        if self.engine.next_deadline().is_some_and(|due| due <= now) {
            self.engine.on_deadline(now);
            return Ok(Step::Progress);
        }
        let bound = self.failed_at.map(|at| at + self.config.write);
        if bound.is_some_and(|bound| TokioInstant::now() >= bound) {
            return Err(self.end_failed());
        }
        let wake = self
            .engine
            .next_deadline()
            .map(|due| self.deadline(due))
            .into_iter()
            .chain(bound)
            .min();
        let turn = {
            let Driver { stream, read, .. } = self;
            let mut reader = std::pin::pin!(stream);
            let mut buf = ReadBuf::new(read);
            tokio::select! {
                biased;
                result = std::future::poll_fn(|cx| match reader.as_mut().poll_read(cx, &mut buf) {
                    std::task::Poll::Ready(result) => {
                        std::task::Poll::Ready(result.map(|()| buf.filled().len()))
                    }
                    std::task::Poll::Pending => std::task::Poll::Pending,
                }) => Some(result),
                () = sleep_until(wake) => None,
            }
        };
        match turn {
            None => {
                let now = self.clock();
                if self.engine.next_deadline().is_some_and(|due| due <= now) {
                    self.engine.on_deadline(now);
                    return Ok(Step::Progress);
                }
                Err(self.end_failed())
            }
            Some(Ok(0)) | Some(Err(_)) => Err(self.end_failed()),
            Some(Ok(count)) => Ok(self.fed(count)),
        }
    }

    /// The stream ended cleanly: the engine is told, and a write error waiting from before is
    /// returned.
    fn after_read_end(&mut self) -> Result<Step, DriverError> {
        self.end_read();
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        Ok(Step::Over)
    }

    /// The read failed with `error`: the error is returned unless a write error waits first.
    fn read_end_error(&mut self, error: io::Error) -> Result<Step, DriverError> {
        self.end_read();
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        Err(DriverError::Io(error))
    }

    /// A read of zero bytes after the stream was polled ready: the stream ended.
    fn read_end(&mut self) -> Result<Step, DriverError> {
        self.after_read_end()
    }

    /// One write attempt without waiting: `None` if the stream is not ready or nothing is
    /// pending to write.
    async fn write_now(&mut self) -> Option<io::Result<usize>> {
        let Driver {
            stream, writing, ..
        } = self;
        let rest = writing.as_ref()?.rest();
        if rest.is_empty() {
            return None;
        }
        let mut writer = std::pin::pin!(stream);
        std::future::poll_fn(|cx| match writer.as_mut().poll_write(cx, rest) {
            std::task::Poll::Ready(result) => std::task::Poll::Ready(Some(result)),
            std::task::Poll::Pending => std::task::Poll::Ready(None),
        })
        .await
    }

    /// One read attempt without waiting into the driver's buffer.
    async fn read_now(&mut self) -> Polled {
        let Driver { stream, read, .. } = self;
        let mut buf = ReadBuf::new(read);
        let mut reader = std::pin::pin!(stream);
        let result = std::future::poll_fn(|cx| match reader.as_mut().poll_read(cx, &mut buf) {
            std::task::Poll::Ready(result) => std::task::Poll::Ready(Some(result)),
            std::task::Poll::Pending => std::task::Poll::Ready(None),
        })
        .await;
        let Some(result) = result else {
            return Polled::None;
        };
        match result {
            Ok(()) if buf.filled().is_empty() => Polled::Ended,
            Ok(()) => Polled::Bytes(buf.filled().len()),
            Err(error) => Polled::Failed(error),
        }
    }

    /// The stream ended (or failed a read) after a write error: the engine is told, the stream's
    /// write side is shut down, and the write error is returned.
    fn end_failed(&mut self) -> DriverError {
        self.end_read();
        self.failed.take().unwrap_or(DriverError::WriteTimeout)
    }

    /// Ends the stream gracefully within the write bound, and marks the driver over.
    async fn close_now(&mut self) {
        self.closing = true;
        self.writing = None;
        self.waiting.clear();
        self.stalled = None;
        let _ = close_gracefully(&mut self.stream, self.config.write).await;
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

    /// The stream ended or failed a read: no more bytes will come. The engine is told once; a
    /// write that had not finished is dropped.
    fn end_read(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        self.waiting.clear();
        self.writing = None;
        self.stalled = None;
        let now = self.clock();
        self.engine.on_closed(now);
    }
}

/// Ends a stream without throwing away what the peer sent last.
///
/// The peer's answers may still lie unread in the socket's receive buffer when the host is
/// done sending: dropping the socket then makes the kernel send a reset, and a reset destroys
/// every datagram still in flight and may make the peer hear nothing at all. A graceful end
/// shuts the stream's write side down (what was written before it is delivered), reads what
/// the peer sends and throws it away until the peer closes its side, all within `bound`.
///
/// `Err` is a failure of the shutdown; a read error or the end of `bound` is a normal end.
pub async fn close_gracefully<S>(stream: &mut S, bound: Duration) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let end = async {
        stream.shutdown().await?;
        let mut scratch = [0u8; GRACEFUL_READ_BUFFER];
        loop {
            match stream.read(&mut scratch).await {
                Ok(0) | Err(_) => return Ok::<(), io::Error>(()),
                Ok(_) => {}
            }
        }
    };
    match tokio::time::timeout(bound, end).await {
        Ok(result) => result,
        Err(_) => Ok(()),
    }
}

enum Polled {
    Bytes(usize),
    Ended,
    Failed(io::Error),
    None,
}

async fn sleep_until(at: Option<TokioInstant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}
