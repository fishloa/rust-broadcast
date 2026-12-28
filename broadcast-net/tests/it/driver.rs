//! The one tokio driver over a small echo engine: bounded write, timers, pause of reading,
//! orderly close, a read error as `on_closed`, cancel safety at every await, and reading while
//! writing.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use broadcast_net::driver::{Driver, DriverConfig, DriverError, Step};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};

#[derive(Debug, PartialEq)]
enum Event {
    Line(Vec<u8>),
    Disconnected(&'static str),
}

#[derive(Debug)]
struct Echo {
    input: Vec<u8>,
    events: VecDeque<Event>,
    sends: VecDeque<Vec<u8>>,
    closing: bool,
    closed: bool,
    idle_due: Option<Instant>,
    idle: Duration,
    pause_requested: bool,
    paused: bool,
}

impl Echo {
    fn new(idle: Duration, now: Instant) -> Self {
        Self {
            input: Vec::new(),
            events: VecDeque::new(),
            sends: VecDeque::new(),
            closing: false,
            closed: false,
            idle_due: now.checked_add(idle),
            idle,
            pause_requested: false,
            paused: false,
        }
    }

    fn finish(&mut self, reason: &'static str) {
        if !self.closing {
            self.closing = true;
            self.idle_due = None;
            self.events.push_back(Event::Disconnected(reason));
        }
    }

    fn resume(&mut self) {
        self.pause_requested = false;
    }

    fn queued_bytes(&self) -> usize {
        self.sends.iter().map(Vec::len).sum()
    }
}

impl Connection for Echo {
    type Event = Event;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        if self.closing {
            return;
        }
        self.idle_due = now.checked_add(self.idle);
        self.input.extend_from_slice(data);
        while let Some(at) = self.input.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.input.drain(..=at).collect();
            let text = line[..line.len() - 1].to_vec();
            if text == b"BYE" {
                self.finish("client said bye");
                return;
            }
            self.events.push_back(Event::Line(text));
            self.sends.push_back(line);
        }
    }

    fn on_closed(&mut self, _now: Instant) {
        self.finish("connection ended");
    }

    fn on_deadline(&mut self, now: Instant) {
        if self.idle_due.is_some_and(|due| now >= due) {
            self.finish("idle");
        }
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        if self.pause_requested && !self.paused {
            self.paused = true;
            return Some(Action::PauseRead);
        }
        if self.paused && !self.pause_requested {
            self.paused = false;
            return Some(Action::ResumeRead);
        }
        if self.closing && !self.closed && self.events.is_empty() && self.sends.is_empty() {
            self.closed = true;
            return Some(Action::Close);
        }
        self.sends.pop_front().map(Action::Send)
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.idle_due
    }

    fn queued(&self) -> usize {
        self.queued_bytes()
    }
}

fn config(write: Duration) -> DriverConfig {
    DriverConfig::for_profile(Profile::Device).with_write(write)
}

struct Gate {
    writes_open: AtomicBool,
    write_budget: AtomicUsize,
    read_error: bool,
}

struct Gated {
    io: DuplexStream,
    gate: Arc<Gate>,
}

impl Gated {
    fn new(io: DuplexStream, write_budget: usize, read_error: bool) -> (Self, Arc<Gate>) {
        let gate = Arc::new(Gate {
            writes_open: AtomicBool::new(true),
            write_budget: AtomicUsize::new(write_budget),
            read_error,
        });
        (
            Self {
                io,
                gate: Arc::clone(&gate),
            },
            gate,
        )
    }
}

impl AsyncRead for Gated {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.gate.read_error {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset")));
        }
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Gated {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if !self.gate.writes_open.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        let allowed = buf.len().min(self.gate.write_budget.load(Ordering::SeqCst));
        if allowed == 0 {
            return Poll::Pending;
        }
        self.gate.write_budget.fetch_sub(allowed, Ordering::SeqCst);
        Pin::new(&mut self.io).poll_write(cx, &buf[..allowed])
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

const LATE: Instant = Instant::from_millis(10_000);

fn ok(result: Result<Step, DriverError>) -> Step {
    result.expect("the step")
}

#[tokio::test(start_paused = true)]
async fn the_driver_feeds_writes_waits_and_reports_the_close() {
    let (mut peer, client_io) = tokio::io::duplex(4096);
    let engine = Echo::new(Duration::from_secs(5), LATE);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(1)));
    let mut events = Vec::new();
    peer.write_all(b"one\ntwo\n").await.unwrap();
    let mut got = vec![0u8; 8];
    let mut read = 0usize;
    let mut steps = 0;
    while read < 8 {
        let step = ok(driver.step().await);
        while let Some(event) = driver.engine_mut().next_event() {
            events.push(event);
        }
        steps += 1;
        assert!(steps < 100, "the reply is written");
        if let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(1), peer.read(&mut got[read..])).await
        {
            read += n;
        }
        let _ = step;
    }
    assert_eq!(got, b"one\ntwo\n");
    peer.write_all(b"BYE\n").await.unwrap();
    let mut over = false;
    for _ in 0..8 {
        let step = ok(driver.step().await);
        while let Some(event) = driver.engine_mut().next_event() {
            events.push(event);
        }
        if step == Step::Over {
            over = true;
            break;
        }
    }
    assert!(over, "the close follows the events");
    assert_eq!(
        events,
        [
            Event::Line(b"one".to_vec()),
            Event::Line(b"two".to_vec()),
            Event::Disconnected("client said bye")
        ]
    );
    assert_eq!(
        peer.read(&mut [0u8; 8]).await.unwrap_or(0),
        0,
        "the write side is shut"
    );
}

#[tokio::test(start_paused = true)]
async fn a_deadline_calls_on_deadline_and_ends_the_connection() {
    let (_peer, client_io) = tokio::io::duplex(4096);
    let engine = Echo::new(Duration::from_millis(50), Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    assert_eq!(ok(driver.step().await), Step::Progress);
    assert_eq!(started.elapsed(), Duration::from_millis(50));
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("idle"))
    );
    assert_eq!(ok(driver.step().await), Step::Over);
}

#[tokio::test(start_paused = true)]
async fn a_read_error_reaches_the_engine_as_on_closed() {
    let (_peer, io) = tokio::io::duplex(4096);
    let (gated, _gate) = Gated::new(io, usize::MAX, true);
    let engine = Echo::new(Duration::from_secs(5), LATE);
    let mut driver = Driver::new(gated, engine, config(Duration::from_secs(1)));
    let outcome = driver.step().await;
    assert!(matches!(outcome, Err(DriverError::Io(_))), "{outcome:?}");
    assert!(driver.is_over());
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("connection ended"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_write_that_never_completes_fails_at_the_write_bound() {
    let (_peer, io) = tokio::io::duplex(4096);
    let (gated, _gate) = Gated::new(io, 0, false);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.sends.push_back(vec![b'x'; 16]);
    let mut driver = Driver::new(gated, engine, config(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    let outcome = driver.step().await;
    assert!(
        matches!(outcome, Err(DriverError::WriteTimeout)),
        "{outcome:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("connection ended"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_peer_that_keeps_reading_is_waited_for_past_the_write_bound() {
    let (mut peer, client_io) = tokio::io::duplex(4);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.sends.push_back(vec![b'x'; 40]);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(1)));
    let reader = tokio::spawn(async move {
        let mut got = Vec::new();
        let mut buf = [0u8; 1];
        loop {
            match peer.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        got
    });
    // 40 bytes, one byte taken every 300 ms: the 1 s write bound passes four times over.
    let mut steps = 0;
    while driver.queued() > 0 || !driver.engine().sends.is_empty() {
        assert_eq!(ok(driver.step().await), Step::Progress);
        steps += 1;
        assert!(steps < 10_000, "the write did not finish");
    }
    let (stream, _engine) = driver.into_parts();
    drop(stream);
    let got = reader.await.unwrap();
    assert_eq!(got.len(), 40, "all 40 bytes arrived slowly");
}

#[tokio::test(start_paused = true)]
async fn a_write_that_makes_no_progress_for_the_bound_fails() {
    let (mut peer, client_io) = tokio::io::duplex(4);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.sends.push_back(vec![b'x'; 40]);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    let outcome = loop {
        match driver.step().await {
            Ok(Step::Progress) => continue,
            other => break other,
        }
    };
    assert!(
        matches!(outcome, Err(DriverError::WriteTimeout)),
        "{outcome:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    let mut buf = [0u8; 64];
    let mut got = 0;
    while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(1), peer.read(&mut buf)).await
    {
        got += n;
    }
    assert_eq!(got, 4, "only what the pipe held went out");
}

#[tokio::test(start_paused = true)]
async fn pause_read_stops_reading_until_resume() {
    let (mut peer, client_io) = tokio::io::duplex(4096);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.pause_requested = true;
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(1)));
    assert_eq!(ok(driver.step().await), Step::Progress, "PauseRead");
    assert!(driver.engine().paused);
    peer.write_all(b"one\n").await.unwrap();
    let started = tokio::time::Instant::now();
    let wt = tokio::time::timeout(Duration::from_millis(10), driver.step()).await;
    assert!(wt.is_err(), "nothing is read while paused");
    assert_eq!(started.elapsed(), Duration::from_millis(10));
    driver.engine_mut().resume();
    assert_eq!(ok(driver.step().await), Step::Progress, "ResumeRead");
    assert_eq!(ok(driver.step().await), Step::Progress);
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Line(b"one".to_vec()))
    );
}

/// Drops `step` at every await point while a large Send goes out over a 100-byte pipe: the
/// peer gets every byte, once, in order.
#[tokio::test(start_paused = true)]
async fn a_dropped_step_mid_write_loses_and_duplicates_nothing() {
    const SIZE: usize = 10_000;
    let (mut peer, client_io) = tokio::io::duplex(100);
    let mut engine = Echo::new(Duration::from_secs(30), LATE);
    let payload: Vec<u8> = (0..SIZE).map(|i| (i % 251) as u8).collect();
    engine.sends.push_back(payload.clone());
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(30)));
    let expected = payload.clone();
    let reader = tokio::spawn(async move {
        let mut got = Vec::new();
        let mut buf = [0u8; 100];
        loop {
            match peer.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
        got
    });
    // One poll per drop: the step is polled once (the write takes what it can) and dropped.
    let mut polls = 0usize;
    loop {
        let first = {
            let mut cut = Box::pin(driver.step());
            std::future::poll_fn(|cx| std::task::Poll::Ready(cut.as_mut().poll(cx))).await
        };
        polls += 1;
        assert!(polls < 1_000_000, "the write did not finish");
        if let std::task::Poll::Ready(result) = first
            && ok(result) == Step::Over
        {
            break;
        }
        if driver.queued() == 0 && driver.engine().sends.is_empty() && polls > 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let (mut stream, _engine) = driver.into_parts();
    stream.shutdown().await.ok();
    drop(stream);
    let got = reader.await.unwrap();
    assert_eq!(got.len(), SIZE, "every byte arrived");
    assert_eq!(got, expected, "in order, once");
}

/// A peer that writes much and reads nothing until it is done: two such drivers must not
/// deadlock on each other, so the driver reads while a write is pending.
#[tokio::test(start_paused = true)]
async fn two_drivers_that_write_much_each_read_while_they_write() {
    const SIZE: usize = 1 << 20;
    let (a, b) = tokio::io::duplex(1024);
    let mut left = Echo::new(Duration::from_secs(600), LATE);
    left.sends.push_back(vec![b'a'; SIZE]);
    left.sends.push_back(b"\n".to_vec());
    let mut right = Echo::new(Duration::from_secs(600), LATE);
    right.sends.push_back(vec![b'b'; SIZE]);
    right.sends.push_back(b"\n".to_vec());
    let mut driver_a = Driver::new(a, left, config(Duration::from_secs(30)));
    let mut driver_b = Driver::new(b, right, config(Duration::from_secs(30)));
    let (mut got_a, mut got_b) = (0usize, 0usize);
    let mut idle_rounds = 0;
    for _ in 0..2_000_000 {
        if got_a == SIZE && got_b == SIZE {
            break;
        }
        tokio::select! {
            step = driver_a.step() => {
                ok(step);
                while let Some(event) = driver_a.engine_mut().next_event() {
                    if let Event::Line(line) = event {
                        got_a += line.len();
                    }
                }
            }
            step = driver_b.step() => {
                ok(step);
                while let Some(event) = driver_b.engine_mut().next_event() {
                    if let Event::Line(line) = event {
                        got_b += line.len();
                    }
                }
            }
        }
        if driver_a.queued() == 0
            && driver_b.queued() == 0
            && driver_a.engine().sends.is_empty()
            && driver_b.engine().sends.is_empty()
        {
            idle_rounds += 1;
            if idle_rounds > 4 {
                break;
            }
        } else {
            idle_rounds = 0;
        }
    }
    assert_eq!(got_a, SIZE, "each peer got the other's bytes");
    assert_eq!(got_b, SIZE, "each peer got the other's bytes");
}
