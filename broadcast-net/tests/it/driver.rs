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

/// A sink that records what it was fed in `Event::Got(bytes)` and never sends: the bytes the
/// peer sends are only counted, so what the driver holds is the driver's own.
struct Sink {
    events: VecDeque<Event>,
    got: usize,
    to_send: Option<Vec<u8>>,
}

impl Sink {
    fn new() -> Self {
        Self {
            events: VecDeque::new(),
            got: 0,
            to_send: None,
        }
    }
}

impl Connection for Sink {
    type Event = Event;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], _now: Instant) {
        self.got += data.len();
        self.events.push_back(Event::Line(vec![data.len() as u8]));
    }

    fn on_closed(&mut self, _now: Instant) {
        self.events
            .push_back(Event::Disconnected("connection ended"));
    }

    fn on_deadline(&mut self, _now: Instant) {}

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.to_send.take().map(Action::Send)
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn next_deadline(&self) -> Option<Instant> {
        None
    }

    fn queued(&self) -> usize {
        self.to_send.as_ref().map_or(0, Vec::len)
    }
}

/// A peer that sends 50 MB while the host takes 1 KB/s of ours: the events come out between the
/// reads and what the driver holds stays bounded.
#[tokio::test(start_paused = true)]
async fn events_come_out_while_a_peer_sends_much_and_takes_little() {
    const TOTAL: usize = 50 << 20;
    const STEP: usize = 1024;
    const TO_SEND: usize = 4 << 20;
    let (peer, client_io) = tokio::io::duplex(64 << 10);
    let mut engine = Sink::new();
    engine.to_send = Some(vec![b'o'; TO_SEND]);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(30)));
    let (mut rd, mut wr) = tokio::io::split(peer);
    let sender = tokio::spawn(async move {
        let chunk = vec![b'x'; STEP];
        let mut sent = 0usize;
        while sent < TOTAL {
            wr.write_all(&chunk).await.unwrap();
            sent += STEP;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let taker = tokio::spawn(async move {
        let mut got = 0usize;
        let mut one = [0u8; STEP];
        while got < TO_SEND {
            let n = rd.read(&mut one).await.unwrap();
            assert!(n > 0, "the peer stopped taking");
            got += n;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let mut events = 0usize;
    let mut events_during_the_write = 0usize;
    let mut steps = 0usize;
    let mut peak_held = 0usize;
    while driver.engine().got < TOTAL {
        let step = driver.step().await;
        ok(step);
        steps += 1;
        let was_writing = driver.queued() > 0;
        while let Some(event) = driver.engine_mut().next_event() {
            if let Event::Line(_) = event {
                events += 1;
                if was_writing {
                    events_during_the_write += 1;
                }
            }
        }
        peak_held = peak_held.max(driver.queued());
        assert!(steps < 2_000_000, "the transfer did not finish");
    }
    assert!(
        events_during_the_write > 1_000,
        "the events came out while our write was still going: {events_during_the_write} of {events} in {steps} steps"
    );
    assert_eq!(
        driver.engine().got,
        TOTAL,
        "every byte read was fed, none held"
    );
    assert!(
        peak_held <= TO_SEND,
        "the driver holds no more than what it was given: {peak_held}"
    );
    drop(driver);
    let _ = sender.await;
    let _ = taker.await;
}

/// An engine that sends one message slowly and has a deadline every second throughout.
struct Slow {
    to_send: Vec<u8>,
    sent: usize,
    input: Vec<u8>,
    ticks: usize,
    pause: bool,
    paused: bool,
    due: OutDeadlines,
    events: VecDeque<Event>,
}

struct OutDeadlines {
    every: Duration,
    next: Option<Instant>,
}

impl Slow {
    fn new(size: usize, now: Instant) -> Self {
        Self {
            to_send: vec![b'w'; size],
            sent: 0,
            input: Vec::new(),
            ticks: 0,
            pause: false,
            paused: false,
            due: OutDeadlines {
                every: Duration::from_secs(1),
                next: now.checked_add(Duration::from_secs(1)),
            },
            events: VecDeque::new(),
        }
    }
}

impl Connection for Slow {
    type Event = Event;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], _now: Instant) {
        self.input.extend_from_slice(data);
    }

    fn on_closed(&mut self, _now: Instant) {
        self.events
            .push_back(Event::Disconnected("connection ended"));
    }

    fn on_deadline(&mut self, now: Instant) {
        self.ticks += 1;
        self.due.next = now.checked_add(self.due.every);
        self.events.push_back(Event::Line(b"tick".to_vec()));
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        if self.pause != self.paused {
            self.paused = self.pause;
            return Some(if self.paused {
                Action::PauseRead
            } else {
                Action::ResumeRead
            });
        }
        if self.sent < self.to_send.len() {
            let chunk: Vec<u8> = self.to_send[self.sent..].to_vec();
            self.sent = self.to_send.len();
            return Some(Action::Send(chunk));
        }
        None
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.due.next
    }

    fn queued(&self) -> usize {
        0
    }
}

/// A keep-alive leaves on time during a write of a minute: the deadline is served while the
/// write is still going out.
#[tokio::test(start_paused = true)]
async fn a_keepalive_leaves_on_time_during_a_write_of_a_minute() {
    const BYTES: usize = 60;
    let (mut peer, client_io) = tokio::io::duplex(4);
    let engine = Slow::new(BYTES, Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(10)));
    let reader = tokio::spawn(async move {
        let mut got = Vec::new();
        let mut one = [0u8; 1];
        while got.len() < BYTES {
            peer.read_exact(&mut one).await.unwrap();
            got.extend_from_slice(&one);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        got
    });
    let mut ticks_while_writing = 0usize;
    let mut steps = 0usize;
    ok(driver.step().await);
    while driver.queued() > 0 {
        ok(driver.step().await);
        steps += 1;
        while let Some(Event::Line(line)) = driver.engine_mut().next_event() {
            if line == b"tick" {
                ticks_while_writing += 1;
            }
        }
        assert!(steps < 100_000, "the write did not finish");
    }
    let got = reader.await.unwrap();
    assert_eq!(got.len(), BYTES);
    assert!(
        ticks_while_writing >= BYTES - 6,
        "the deadline was served during the write: {ticks_while_writing} ticks"
    );
}

/// A PauseRead taken in the middle of a write is obeyed: what the peer sends meanwhile stays
/// unread until ResumeRead.
#[tokio::test(start_paused = true)]
async fn a_pause_read_in_the_middle_of_a_write_is_obeyed() {
    let (mut peer, client_io) = tokio::io::duplex(1024);
    let engine = Slow::new(64, Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(10)));
    // Let the write start and block on the small pipe: the first bytes have gone out.
    peer.write_all(b"abc").await.unwrap();
    ok(driver.step().await);
    // The engine's input so far (4 bytes or so of the write's echo... ) : now pause reading.
    let before = driver.engine().input.len();
    assert!(before > 0, "the driver read before pausing");
    driver.engine_mut().pause = true;
    assert_eq!(ok(driver.step().await), Step::Progress, "PauseRead");
    assert!(driver.engine().paused);
    peer.write_all(b"def").await.unwrap();
    let write_part = tokio::time::timeout(Duration::from_millis(100), async {
        loop {
            ok(driver.step().await);
            if driver.queued() == 0 {
                break;
            }
        }
    })
    .await;
    assert!(
        write_part.is_ok(),
        "the write goes on while reading is paused"
    );
    assert_eq!(
        driver.engine().input.len(),
        before,
        "nothing was read while paused"
    );
    driver.engine_mut().pause = false;
    ok(driver.step().await);
    ok(driver.step().await);
    ok(driver.step().await);
    assert!(
        driver.engine().input.len() > before,
        "reading resumed after ResumeRead"
    );
}

/// An engine whose idle timer is armed by its own inputs (not the driver): a request is queued
/// at `request_at`, a frame of `FRAME` bytes completes it, and the deadline is armed from
/// `last + read_idle` at the input that completes a frame or, when nothing is owed, at the
/// first wait (`poll`).
struct SlowHost {
    read_idle: Duration,
    request_at: Instant,
    sent: bool,
    due: Option<Instant>,
    echoes: usize,
    events: VecDeque<Event>,
}

impl SlowHost {
    fn new(read_idle: Duration, request_at: Instant) -> Self {
        Self {
            read_idle,
            request_at,
            sent: false,
            due: None,
            echoes: 0,
            events: VecDeque::new(),
        }
    }
}

impl Connection for SlowHost {
    type Event = Event;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        self.echoes += data.len();
        if self.sent {
            self.due = now.checked_add(self.read_idle);
        }
    }

    fn on_closed(&mut self, _now: Instant) {
        self.events
            .push_back(Event::Disconnected("connection ended"));
    }

    fn on_deadline(&mut self, now: Instant) {
        if self.due.is_some_and(|due| now >= due) {
            self.due = None;
            self.events.push_back(Event::Disconnected("idle"));
        }
    }

    fn poll(&mut self, now: Instant) -> Option<Action<Vec<u8>>> {
        if !self.sent && now >= self.request_at {
            self.sent = true;
            if self.due.is_none() {
                self.due = now.checked_add(self.read_idle);
            }
            return Some(Action::Send(b"GET / HTTP/1.0\r\n\r\n".to_vec()));
        }
        None
    }

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.due
    }

    fn queued(&self) -> usize {
        0
    }
}

/// The host was busy for 3x the read idle while the peer's answer lay in the socket: the
/// data is fed, and no timeout is told because the data has arrived before the clock.
#[tokio::test(start_paused = true)]
async fn data_that_arrived_is_heard_before_a_deadline_that_passed() {
    let read_idle = Duration::from_millis(500);
    let (_peer, client_io) = tokio::io::duplex(4096);
    let engine = SlowHost::new(read_idle, Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(10)));
    // The request goes out and the deadline is armed from the poll at 0 ms, due at 500 ms.
    assert_eq!(ok(driver.step().await), Step::Progress);
    assert_eq!(
        driver.engine().next_deadline(),
        Some(Instant::from_millis(500))
    );
    // The peer answers at once; the host runs late by 3x the read idle before it next steps.
    let mut peer = _peer;
    peer.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let step = ok(driver.step().await);
    assert_eq!(step, Step::Progress);
    assert_eq!(driver.engine().echoes, 19, "the answer was fed");
    assert!(
        driver.engine_mut().next_event().is_none(),
        "no timeout was told"
    );
    // The completing frame restarted the idle wait from its own time.
    assert_eq!(
        driver.engine().next_deadline(),
        Some(Instant::from_millis(1500 + 500))
    );
}

/// The same host that was busy 3x read_idle, with the peer silent: the timeout is told, at
/// the instant that had passed.
#[tokio::test(start_paused = true)]
async fn a_deadline_that_passed_with_nothing_to_read_times_out() {
    let read_idle = Duration::from_millis(500);
    let (_peer, client_io) = tokio::io::duplex(4096);
    let engine = SlowHost::new(read_idle, Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(10)));
    assert_eq!(ok(driver.step().await), Step::Progress);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let step = ok(driver.step().await);
    assert_eq!(step, Step::Progress);
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("idle"))
    );
}

/// A source that never stops sending and a peer that takes ours slowly: the keep-alive
/// deadlines are served on time (clock reaches the deadline) and the write goes out.
#[tokio::test(start_paused = true)]
async fn a_source_that_never_pauses_gets_timers_and_writes_through() {
    const TICKS: usize = 6;
    const BYTES: usize = 400;
    let (peer, client_io) = tokio::io::duplex(4);
    let engine = Slow::new(BYTES, Instant::ZERO);
    let mut driver = Driver::new(client_io, engine, config(Duration::from_secs(10)));
    let (mut rd, mut wr) = tokio::io::split(peer);
    let flood = tokio::spawn(async move {
        let chunk = vec![b'f'; 1024];
        loop {
            if wr.write_all(&chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let reader = tokio::spawn(async move {
        let mut got = 0usize;
        let mut one = [0u8; 1];
        while got < BYTES {
            match rd.read(&mut one).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
            tokio::task::yield_now().await;
        }
        got
    });
    let mut ticks = 0usize;
    let mut steps = 0usize;
    while ticks < TICKS && steps < 100_000 {
        ok(driver.step().await);
        steps += 1;
        // The wall clock passes while the host keeps stepping, as it does outside paused
        // time: a saturating source never leaves the runtime idle on its own.
        tokio::time::advance(Duration::from_millis(5)).await;
        while let Some(Event::Line(line)) = driver.engine_mut().next_event() {
            if line == b"tick" {
                ticks += 1;
            }
        }
    }
    assert!(
        ticks >= TICKS,
        "the deadlines were served while the source never paused: {ticks} ticks in {steps} steps"
    );
    let drain_start = tokio::time::Instant::now();
    while driver.queued() > 0 && drain_start.elapsed() < Duration::from_secs(30) {
        ok(driver.step().await);
        tokio::time::advance(Duration::from_millis(5)).await;
    }
    assert_eq!(driver.queued(), 0, "the write went out");
    let (stream, _engine) = driver.into_parts();
    drop(stream);
    flood.abort();
    let got = reader.await.unwrap_or(0);
    assert_eq!(got, BYTES, "the peer took the whole payload");
}

/// A stream whose writes fail with a reset once `resetting` is set; after that its reads see
/// the end (zero bytes) once the inner stream has nothing more to give.
struct Resetting {
    io: DuplexStream,
    resetting: Arc<AtomicBool>,
    refused: Arc<AtomicBool>,
}

impl AsyncRead for Resetting {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.refused.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        match Pin::new(&mut self.io).poll_read(cx, buf) {
            Poll::Pending => Poll::Ready(Ok(())),
            other => other,
        }
    }
}

impl AsyncWrite for Resetting {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.resetting.load(Ordering::SeqCst) {
            self.refused.store(true, Ordering::SeqCst);
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "reset by peer",
            )));
        }
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// A peer that writes all its bytes and hangs up at once (its socket is reset: our next write
/// fails), while the engine has an answer nobody will read: what the peer sent last still lies
/// in the buffer and is fed to the engine before the write error is returned.
#[tokio::test(start_paused = true)]
async fn a_peer_that_hangs_up_with_an_answer_in_flight_loses_no_byte_it_sent() {
    const SENT: usize = 4096;
    let (mut peer, client_io) = tokio::io::duplex(SENT);
    let resetting = Arc::new(AtomicBool::new(false));
    let refused = Arc::new(AtomicBool::new(false));
    let stream = Resetting {
        io: client_io,
        resetting: Arc::clone(&resetting),
        refused: Arc::clone(&refused),
    };
    let mut engine = Sink::new();
    engine.to_send = Some(vec![b'a'; 64 * 1024]);
    let mut driver = Driver::new(stream, engine, config(Duration::from_secs(10)));
    // The peer writes its whole message, then resets: our pending write fails while the data
    // still lies unread (the stream holds the data back until the write has failed).
    peer.write_all(&vec![b'p'; SENT]).await.unwrap();
    resetting.store(true, Ordering::SeqCst);
    let mut outcome = None;
    for _ in 0..64 {
        match driver.step().await {
            Ok(_) => {}
            Err(error) => {
                outcome = Some(error);
                break;
            }
        }
    }
    assert_eq!(
        driver.engine().got,
        SENT,
        "every byte the peer sent was fed first"
    );
    let error = outcome.expect("the write error is returned after the stream ended");
    assert!(matches!(error, DriverError::Io(_)), "{error:?}");
    assert!(driver.is_over());
    drop(peer);
}

/// The peer keeps answering in a socket nobody reads, until it has sent its answers, then
/// shuts its write side and reads until the end: a host that shuts its write side and reads on
/// (graceful end) lets every answer through and the peer reads to EOF cleanly; a host that
/// merely drops the socket with those answers unread makes the kernel reset it, and the
/// peer's write fails with a reset.
#[tokio::test]
async fn a_graceful_end_reads_the_peers_answers_and_the_peer_reads_to_eof() {
    const ANSWERS: usize = 4 << 20;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let chunk = vec![b'a'; 64 * 1024];
        let mut sent = 0;
        while sent < ANSWERS {
            sock.write_all(&chunk).await?;
            sent += chunk.len();
        }
        sock.shutdown().await.unwrap();
        let mut buf = [0u8; 64];
        loop {
            match sock.read(&mut buf).await {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut peeked = [0u8; 1];
    while stream.peek(&mut peeked).await.unwrap() == 0 {}
    broadcast_net::driver::close_gracefully(&mut stream, Duration::from_secs(5))
        .await
        .unwrap();
    drop(stream);
    let outcome = tokio::time::timeout(Duration::from_secs(5), peer)
        .await
        .expect("the peer ends")
        .unwrap();
    outcome.expect("the peer wrote every answer and read to EOF without a reset");
}

/// The same peer but one that never closes its write side: the bound ends the graceful end.
#[tokio::test(start_paused = true)]
async fn a_graceful_end_ends_at_the_bound_when_the_peer_never_closes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        drop(sock);
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let started = tokio::time::Instant::now();
    broadcast_net::driver::close_gracefully(&mut stream, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(started.elapsed(), Duration::from_secs(2));
    peer.abort();
}

/// After a failed write the stream is read on until its end, and that wait is bounded: a peer
/// that stays silent and never closes does not hold the host for ever. The engine's deadline is
/// served on the way.
#[tokio::test(start_paused = true)]
async fn a_failed_write_waits_for_the_engines_deadline_and_a_short_bound() {
    let stream = Silent { read: None };
    let mut engine = Echo::new(Duration::from_secs(1), Instant::ZERO);
    engine.sends.push_back(b"hello\n".to_vec());
    let mut driver = Driver::new(stream, engine, config(Duration::from_secs(2)));
    let started = tokio::time::Instant::now();
    ok(driver.step().await);
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(0),
        "the write fails at once"
    );
    ok(driver.step().await);
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(1),
        "the engine's deadline was served while the stream stayed silent"
    );
    assert!(
        driver.engine_mut().closing,
        "the engine's deadline ended the connection"
    );
    let error = driver.step().await.expect_err("the write error");
    assert!(matches!(error, DriverError::Io(_)), "{error:?}");
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(2),
        "the write bound ends the wait for a silent peer"
    );
}

/// After a failed write with no engine deadline the write bound ends the silent wait.
#[tokio::test(start_paused = true)]
async fn a_failed_write_waits_at_most_the_write_bound_for_a_silent_peer() {
    let stream = Silent { read: None };
    let mut engine = Sink::new();
    engine.to_send = Some(b"hello".to_vec());
    let mut driver = Driver::new(stream, engine, config(Duration::from_secs(2)));
    let started = tokio::time::Instant::now();
    let mut error = None;
    for _ in 0..8 {
        match driver.step().await {
            Ok(_) => {}
            Err(fault) => {
                error = Some(fault);
                break;
            }
        }
    }
    let error = error.expect("the write error");
    assert!(matches!(error, DriverError::Io(_)), "{error:?}");
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(2),
        "the write bound ends the wait for a silent peer"
    );
    assert!(driver.idle());
}

/// A stream whose writes fail and whose reads stay pending: the peer reset the connection and
/// then says nothing.
struct Silent {
    read: Option<tokio::io::DuplexStream>,
}

impl AsyncRead for Silent {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.read.as_mut() {
            Some(io) => Pin::new(io).poll_read(cx, buf),
            None => Poll::Pending,
        }
    }
}

impl AsyncWrite for Silent {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Err(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "reset by peer",
        )))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A stream whose reads fail with a reset and whose writes are taken.
struct Resetter {
    error: Arc<AtomicBool>,
}

impl AsyncRead for Resetter {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.error.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "reset by peer",
            )));
        }
        Poll::Pending
    }
}

impl AsyncWrite for Resetter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A reset found while serving a deadline that has passed is an error, as the same reset seen
/// in the select is: it is not a clean end.
#[tokio::test(start_paused = true)]
async fn a_reset_found_at_a_deadline_is_an_error() {
    let error = Arc::new(AtomicBool::new(false));
    let stream = Resetter {
        error: Arc::clone(&error),
    };
    let engine = Slow::new(0, Instant::ZERO);
    let mut driver = Driver::new(stream, engine, config(Duration::from_secs(10)));
    ok(driver.step().await);
    while driver.engine_mut().next_event().is_some() {}
    tokio::time::advance(Duration::from_secs(1)).await;
    error.store(true, Ordering::SeqCst);
    let outcome = driver.step().await;
    match outcome {
        Err(DriverError::Io(fault)) => {
            assert_eq!(fault.kind(), io::ErrorKind::ConnectionReset);
        }
        other => panic!("a reset at the deadline is an error, got {other:?}"),
    }
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("connection ended"))
    );
}

/// What the engine queued before its `Close` reaches a slow peer whole, and the stream's write
/// side is then shut: `Close` in one step with the bytes does not cut them off.
#[tokio::test(start_paused = true)]
async fn bytes_queued_before_a_close_reach_a_slow_peer_whole() {
    const LINE: usize = 20_000;
    let (host, mut peer) = tokio::io::duplex(1024);
    let mut driver = Driver::new(
        host,
        Echo::new(Duration::from_secs(60), Instant::ZERO),
        config(Duration::from_secs(5)).with_read_buffer(64 << 10),
    );
    let mut input = vec![b'x'; LINE];
    input.extend_from_slice(b"\nBYE\n");
    driver.engine_mut().on_data(&input, Instant::ZERO);
    let read = tokio::spawn(async move {
        let mut got = Vec::new();
        let mut chunk = [0u8; 700];
        loop {
            tokio::time::sleep(Duration::from_millis(5)).await;
            match peer.read(&mut chunk).await {
                Ok(0) | Err(_) => return got.len(),
                Ok(count) => got.extend_from_slice(&chunk[..count]),
            }
        }
    });
    while driver.engine_mut().next_event().is_some() {}
    while ok(driver.step().await) == Step::Progress {}
    drop(driver);
    assert_eq!(read.await.expect("the peer"), LINE + 1);
}

/// The same when the peer has already ended its own side: it still reads the last answer.
#[tokio::test(start_paused = true)]
async fn a_peer_that_ended_its_side_reads_the_bytes_before_a_close() {
    const LINE: usize = 20_000;
    let (host, peer) = tokio::io::duplex(1024);
    let mut driver = Driver::new(
        host,
        Echo::new(Duration::from_secs(60), Instant::ZERO),
        config(Duration::from_secs(5)),
    );
    let mut input = vec![b'x'; LINE];
    input.extend_from_slice(b"\nBYE\n");
    driver.engine_mut().on_data(&input, Instant::ZERO);
    while driver.engine_mut().next_event().is_some() {}
    let (mut from_host, mut to_host) = tokio::io::split(peer);
    to_host.shutdown().await.expect("the peer's half close");
    let read = tokio::spawn(async move {
        let mut got = Vec::new();
        let _ = from_host.read_to_end(&mut got).await;
        got.len()
    });
    while ok(driver.step().await) == Step::Progress {}
    drop(driver);
    assert_eq!(read.await.expect("the peer"), LINE + 1);
}

/// A host that drops `step` again and again while the stream is ended does not start the bound
/// of the graceful end anew each time.
#[tokio::test(start_paused = true)]
async fn dropped_steps_do_not_extend_the_graceful_end() {
    const BOUND: Duration = Duration::from_secs(5);
    let (host, _peer) = tokio::io::duplex(1024);
    let mut driver = Driver::new(
        host,
        Echo::new(Duration::from_secs(60), Instant::ZERO),
        config(BOUND),
    );
    driver.engine_mut().on_data(b"BYE\n", Instant::ZERO);
    while driver.engine_mut().next_event().is_some() {}
    let began = tokio::time::Instant::now();
    while !driver.is_over() && began.elapsed() < BOUND * 4 {
        let _ = tokio::time::timeout(Duration::from_secs(1), driver.step()).await;
    }
    assert!(driver.is_over(), "the graceful end has a bound");
    assert!(began.elapsed() <= BOUND + Duration::from_secs(1));
}
