//! The one tokio driver over a small echo engine: bounded write, timers, pause of reading,
//! orderly close, a read error as `on_closed`, and an action cancelled mid-write.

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

#[derive(Debug, PartialEq)]
enum Mistake {
    Closed,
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
    data_after_close: bool,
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
            data_after_close: false,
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
}

impl Connection for Echo {
    type Event = Event;
    type Error = Mistake;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), Mistake> {
        if self.closing {
            self.data_after_close = true;
            return Err(Mistake::Closed);
        }
        self.idle_due = now.checked_add(self.idle);
        self.input.extend_from_slice(data);
        while let Some(at) = self.input.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.input.drain(..=at).collect();
            let text = line[..line.len() - 1].to_vec();
            if text == b"BYE" {
                self.finish("client said bye");
                return Ok(());
            }
            self.events.push_back(Event::Line(text));
            self.sends.push_back(line);
        }
        Ok(())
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
}

fn config(write: Duration) -> DriverConfig {
    DriverConfig::for_profile(Profile::Device).with_write(write)
}

struct Gate {
    writes_open: AtomicBool,
    write_budget: AtomicUsize,
    reads: AtomicUsize,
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
            reads: AtomicUsize::new(0),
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
        self.gate.reads.fetch_add(1, Ordering::SeqCst);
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

fn unwrap<E: std::fmt::Debug>(result: Result<Step, DriverError<E>>) -> Step {
    result.expect("the step")
}

#[tokio::test(start_paused = true)]
async fn the_driver_feeds_writes_waits_and_reports_the_close() {
    let (mut peer, mut client_io) = tokio::io::duplex(4096);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    let mut driver = Driver::new(&mut client_io, &mut engine, config(Duration::from_secs(1)));
    peer.write_all(b"one\ntwo\n").await.unwrap();
    assert_eq!(unwrap(driver.step().await), Step::Fed);
    let mut got = vec![0u8; 8];
    let reader = tokio::spawn(async move {
        peer.read_exact(&mut got).await.unwrap();
        peer.write_all(b"BYE\n").await.unwrap();
        (peer, got)
    });
    let mut chosen = None;
    for _ in 0..8 {
        let step = tokio::time::timeout(Duration::from_millis(50), driver.step()).await;
        if let Ok(step) = step {
            let step = unwrap(step);
            if step == Step::Fed {
                chosen = Some(step);
                break;
            }
            if step == Step::Closed {
                break;
            }
        }
    }
    assert_eq!(chosen, Some(Step::Fed));
    let (_peer, got) = reader.await.unwrap();
    assert_eq!(&got[..], b"one\ntwo\n");
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Line(b"one".to_vec()))
    );
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Line(b"two".to_vec()))
    );
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("client said bye"))
    );
    let mut closed = false;
    for _ in 0..4 {
        if unwrap(driver.step().await) == Step::Closed {
            closed = true;
            break;
        }
    }
    assert!(closed, "the close follows the events");
}

#[tokio::test(start_paused = true)]
async fn a_deadline_calls_on_deadline_and_ends_the_connection() {
    let (_peer, mut client_io) = tokio::io::duplex(4096);
    let mut engine = Echo::new(Duration::from_millis(50), Instant::ZERO);
    let mut driver = Driver::new(&mut client_io, &mut engine, config(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    assert_eq!(unwrap(driver.step().await), Step::Deadline);
    assert_eq!(started.elapsed(), Duration::from_millis(50));
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("idle"))
    );
    assert_eq!(unwrap(driver.step().await), Step::Closed);
}

#[tokio::test(start_paused = true)]
async fn a_read_error_reaches_the_engine_as_on_closed() {
    let (_peer, io) = tokio::io::duplex(4096);
    let (mut gated, _gate) = Gated::new(io, usize::MAX, true);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    let mut driver = Driver::new(&mut gated, &mut engine, config(Duration::from_secs(1)));
    assert_eq!(unwrap(driver.step().await), Step::Ended);
    assert!(driver.is_over());
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Disconnected("connection ended"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_write_that_never_completes_fails_at_the_write_bound() {
    let (_peer, io) = tokio::io::duplex(4096);
    let (mut gated, _gate) = Gated::new(io, 0, false);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.sends.push_back(vec![b'x'; 16]);
    let mut driver = Driver::new(&mut gated, &mut engine, config(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    let outcome = driver.step().await;
    assert!(
        matches!(outcome, Err(DriverError::WriteTimeout)),
        "{outcome:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn pause_read_stops_reading_until_resume() {
    let (mut peer, mut client_io) = tokio::io::duplex(4096);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.pause_requested = true;
    let mut driver = Driver::new(&mut client_io, &mut engine, config(Duration::from_secs(1)));
    assert_eq!(unwrap(driver.step().await), Step::Host, "PauseRead");
    assert!(driver.engine().paused);
    peer.write_all(b"one\n").await.unwrap();
    let started = tokio::time::Instant::now();
    let wt = tokio::time::timeout(Duration::from_millis(10), driver.step()).await;
    assert!(wt.is_err(), "nothing is read while paused");
    assert_eq!(started.elapsed(), Duration::from_millis(10));
    driver.engine_mut().resume();
    assert_eq!(unwrap(driver.step().await), Step::Host, "ResumeRead");
    assert_eq!(unwrap(driver.step().await), Step::Fed);
    assert_eq!(
        driver.engine_mut().next_event(),
        Some(Event::Line(b"one".to_vec()))
    );
}

#[tokio::test(start_paused = true)]
async fn a_read_cancelled_by_a_dropped_call_feeds_the_engine_on_the_next_one() {
    let (mut peer, mut client_io) = tokio::io::duplex(4096);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    let mut driver = Driver::new(&mut client_io, &mut engine, config(Duration::from_secs(1)));
    {
        let cut = driver.step();
        tokio::pin!(cut);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(cut.as_mut().poll(cx).is_pending()))
                .await,
            "the read pends"
        );
    }
    peer.write_all(b"one\n").await.unwrap();
    assert_eq!(unwrap(driver.step().await), Step::Fed);
    assert_eq!(driver.engine().sends.len(), 1, "a line is queued to send");
    assert_eq!(
        driver.engine().input,
        b"".to_vec(),
        "the whole line was consumed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_send_cancelled_before_it_finished_is_written_by_the_next_step() {
    let (mut peer, io) = tokio::io::duplex(4096);
    let (mut gated, gate) = Gated::new(io, 0, false);
    let mut engine = Echo::new(Duration::from_secs(5), LATE);
    engine.sends.push_back(b"line\n".to_vec());
    let mut driver = Driver::new(&mut gated, &mut engine, config(Duration::from_secs(1)));
    {
        let cut = driver.step();
        tokio::pin!(cut);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(cut.as_mut().poll(cx).is_pending()))
                .await,
            "the write pends"
        );
    }
    gate.write_budget.store(usize::MAX, Ordering::SeqCst);
    let mut got = [0u8; 8];
    let reader = tokio::spawn(async move {
        let n = peer.read(&mut got).await.unwrap();
        got[..n].to_vec()
    });
    let step = tokio::time::timeout(Duration::from_millis(100), driver.step()).await;
    assert_eq!(unwrap(step.expect("the next step finishes")), Step::Written);
    assert_eq!(
        reader.await.unwrap(),
        b"line\n",
        "written again, whole and once"
    );
    assert_eq!(driver.engine().sends.len(), 0, "polled once");
}
