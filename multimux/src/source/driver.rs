//! The shared drive loop for the one-connection dial sources (SP6.1). Each
//! source keeps its own bounded read + `driver.feed` (an [`IngestStep`]); the
//! deadline / cancel / bounded-write / stall / advance / terminal-tail
//! scaffolding lives here once.
//!
//! # Why a trait, not a closure
//!
//! [`IngestSession::In`] is a lifetime-bound associated type, so this scaffold
//! cannot name the input; each source therefore supplies its own *read +
//! `driver.feed`* through [`IngestStep`]. A closure cannot do it: a returned
//! future cannot borrow closure-captured state (the lending-closure problem),
//! and `async move` would move the read half out of an `FnMut`. A small trait
//! whose `step(&mut self, ..)` owns the source's state in a struct, returning
//! `impl Future<..> + Send` (so each source writes a plain `async fn`), keeps
//! the read half and the driver borrow separate, so nothing is ever spawned
//! with a local borrow — the scaffold is awaited inline by the supervisor
//! attempt.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage;
use media_plane::ingress::{HealthState, IngestDriver, IngestSession};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::{MultimuxError, Phase, ProtocolFailure};
use crate::route::RouteHandle;
use crate::source::{DriverProgress, Timeouts, advance_route, release_route};

/// What one source [`IngestStep::step`] observed.
pub(crate) enum StepOutcome {
    /// Bytes arrived from the peer and were fed to the driver. ONLY this
    /// outcome resets the stall clock.
    Received,
    /// The bounded read window elapsed with nothing received.
    Idle,
    /// The transport ended cleanly.
    Eof,
    /// The transport failed; the source's own typed error.
    Failed(MultimuxError),
}

/// The per-source half of the scaffold: one bounded read plus the source's
/// own `driver.feed`.
pub(crate) trait IngestStep<S: IngestSession>: Send {
    /// ONE bounded read (at most `window`) plus the source's own
    /// `driver.feed(..)`.
    fn step(
        &mut self,
        driver: &mut IngestDriver<S>,
        window: Duration,
    ) -> impl Future<Output = StepOutcome> + Send;

    /// Lets the source say goodbye before the connection is dropped on cancel (an RTSP
    /// `TEARDOWN`); the default has nothing to send.
    fn farewell(&mut self) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// The error for "no bytes for `read`". A source whose historical error
    /// text differs overrides this.
    fn stalled(&self, read: Duration) -> MultimuxError {
        MultimuxError::Protocol {
            phase: Phase::Recv,
            kind: ProtocolFailure::RecvTimeout(read),
        }
    }
}

/// A [`stage::Instant`] on the scaffold's clock origin.
pub(crate) fn ts(start: Instant, now: Instant) -> stage::Instant {
    stage::Instant::from_instant(start.into_std(), now.into_std())
}

/// Default bound on one outbound write (defect 4: the pre-migration
/// `run_rtsp`'s `wr.write_all` had none). Not a field on [`Timeouts`] —
/// that struct is built by literal in public code and tests, so adding a
/// field would break them; the scaffold takes it as an argument.
pub(crate) const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Writes whatever the finished session still wants sent (an RTSP `TEARDOWN`,
/// RFC 2326 §10.7) before the connection is dropped on cancel. Each write is
/// bounded by `write_timeout`; the first failure or timeout abandons the rest,
/// since the connection is closing either way.
async fn send_farewell<S, W>(driver: &mut IngestDriver<S>, writer: &mut W, write_timeout: Duration)
where
    S: IngestSession,
    S::Error: Send + Sync,
    S::Request: AsRef<[u8]>,
    W: AsyncWrite + Unpin + Send,
{
    while let Some(bytes) = driver.poll_transmit() {
        let sent = tokio::time::timeout(write_timeout, writer.write_all(bytes.as_ref())).await;
        if !matches!(sent, Ok(Ok(()))) {
            return;
        }
    }
}

/// What a live input returns when its session ends on its own: it is reconnected like a failure.
pub(crate) fn session_ended() -> MultimuxError {
    MultimuxError::Connect {
        reason: "session ended (stream completed)".to_string(),
    }
}

/// The drive loop. Takes the driver BY VALUE (the terminal tail consumes it
/// with `into_health`, exactly as `run_rtsp` does).
///
/// Order per iteration, preserving the pre-migration `run_rtsp`:
/// cancel check -> session deadline (`on_deadline`) -> drain `poll_transmit`
/// under `write_timeout` -> health check -> **stall check** -> one bounded
/// `source.step` raced against `cancel` -> `advance_route`.
///
/// **Stall semantics (issue #1083 item 1, preserved):** the stall clock
/// `last_rx` is reset ONLY by [`StepOutcome::Received`]. [`StepOutcome::Idle`]
/// (the read window elapsed with nothing received — including a window
/// shortened to wake for a keepalive) never resets it, so a peer that holds
/// the socket open and answers keepalives but sends nothing fails the session
/// `read` after the last byte, exactly as before.
pub(crate) async fn run_ingest_scaffold<S, W, T>(
    mut driver: IngestDriver<S>,
    route_handle: &Arc<RouteHandle>,
    cancel: CancellationToken,
    timeouts: Timeouts,
    writer: &mut W,
    source: &mut T,
    map_failed: fn(S::Error) -> MultimuxError,
) -> Result<(), MultimuxError>
where
    S: IngestSession,
    S::Error: Send + Sync,
    S::Request: AsRef<[u8]>,
    W: AsyncWrite + Unpin + Send,
    T: IngestStep<S>,
{
    let write_timeout = timeouts.write;
    let mut progress = DriverProgress::new();
    let start = Instant::now();
    let mut last_rx = start;
    loop {
        if cancel.is_cancelled() {
            release_route(&driver, route_handle);
            driver.finish();
            send_farewell(&mut driver, writer, write_timeout).await;
            source.farewell().await;
            return Err(MultimuxError::Connect {
                reason: "cancelled".into(),
            });
        }
        let now = ts(start, Instant::now());
        if let Some(deadline) = driver.next_deadline()
            && now >= deadline
        {
            driver.on_deadline(now);
        }
        while let Some(bytes) = driver.poll_transmit() {
            // Bound one write (SP6.1, defect 4). The message below is the
            // per-WRITE bound: `bytes` is one protocol message, so a write
            // that has not been accepted by the socket within `write_timeout`
            // is a stalled peer, not a slow-but-live one (#M2: the bound and
            // the wording agree).
            match tokio::time::timeout(write_timeout, writer.write_all(bytes.as_ref())).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    release_route(&driver, route_handle);
                    driver.finish();
                    return Err(MultimuxError::Connect {
                        reason: format!("write: {e}"),
                    });
                }
                Err(_) => {
                    release_route(&driver, route_handle);
                    driver.finish();
                    return Err(MultimuxError::Connect {
                        reason: format!(
                            "write: one protocol message not accepted within {write_timeout:?}"
                        ),
                    });
                }
            }
        }
        if !driver.health().is_running() {
            break;
        }
        if last_rx.elapsed() >= timeouts.read_idle {
            // Release the publisher slot on every exit path, not only cancel
            // (M1) — otherwise a stalled route keeps `active_publisher` bound
            // to its `Trunk` and a reconnect is rejected as a second
            // publisher.
            release_route(&driver, route_handle);
            driver.finish();
            return Err(source.stalled(timeouts.read_idle));
        }
        let keepalive_wait = driver.next_deadline().map(|d| {
            let now = ts(start, Instant::now());
            d.saturating_duration_since(now)
        });
        let remaining = timeouts.read_idle.saturating_sub(last_rx.elapsed());
        let window = keepalive_wait.map_or(remaining, |w| w.min(remaining));
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            o = source.step(&mut driver, window) => Some(o),
        };
        let Some(outcome) = outcome else {
            release_route(&driver, route_handle);
            driver.finish();
            send_farewell(&mut driver, writer, write_timeout).await;
            source.farewell().await;
            return Err(MultimuxError::Connect {
                reason: "cancelled".into(),
            });
        };
        match outcome {
            StepOutcome::Received => {
                last_rx = Instant::now();
                advance_route(&mut driver, route_handle, &mut progress).await;
            }
            StepOutcome::Idle => {}
            StepOutcome::Eof => {
                driver.finish();
                break;
            }
            StepOutcome::Failed(e) => {
                // The step that failed still delivered events: the report of
                // the damage that ended the run (a route's `Fail` policy) is
                // one of them, so hand them to the route before releasing it.
                advance_route(&mut driver, route_handle, &mut progress).await;
                // Release the publisher slot before returning a terminal
                // error (M1), so the supervisor's reconnect is not rejected
                // as a second concurrent publisher.
                release_route(&driver, route_handle);
                driver.finish();
                return Err(e);
            }
        }
    }
    advance_route(&mut driver, route_handle, &mut progress).await;
    // Release the publisher slot on EVERY exit path (I-E): the tail
    // `advance_route` above may republish, so the release must come after it —
    // otherwise a peer-ended or terminal-health session keeps
    // `active_publisher` bound and a reconnect is rejected as a second
    // publisher. Done once here for the break paths; the early-return paths
    // above release before their own return.
    release_route(&driver, route_handle);
    match driver.into_health() {
        HealthState::Failed(e) => Err(map_failed(e)),
        HealthState::Ended => Ok(()),
        HealthState::HandshakeTimedOut { deadline } => Err(MultimuxError::Connect {
            reason: format!("handshake timed out at {deadline:?}"),
        }),
        other => Err(MultimuxError::Connect {
            reason: format!("session stopped: {:?}", std::mem::discriminant(&other)),
        }),
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;
    use broadcast_core::stage::{Demand, Stage};
    use bytes::Bytes;
    use media_plane::ingress::{HandshakePolicy, SessionEvent};

    use std::convert::Infallible;

    use test_harness::values::nz;
    /// A session that never establishes and never yields media. Optional
    /// keepalive: `next_deadline` is `Some(t)` and `on_deadline` re-arms it
    /// `every` later; each firing queues `tx` (the bytes `poll_transmit`
    /// hands the scaffold to write).
    struct QuietSession {
        deadline: Option<u64>,
        every: u64,
        tx: Option<Bytes>,
        tx_per_deadline: Bytes,
        /// When true, the first `feed` queues a `NewProgram`, so the driver
        /// binds a program into the route's `active_publisher` (M1).
        announce: bool,
        /// Set once the program has been announced.
        announced: bool,
        /// Queued by `finish`, like an RTSP `TEARDOWN`.
        farewell: Option<Bytes>,
    }

    impl QuietSession {
        fn silent() -> Self {
            Self {
                deadline: None,
                every: 0,
                tx: None,
                tx_per_deadline: Bytes::new(),
                announce: false,
                announced: false,
                farewell: None,
            }
        }
        fn announcing() -> Self {
            Self {
                announce: true,
                ..Self::silent()
            }
        }
        fn keepalive(every: Duration) -> Self {
            let every = u64::try_from(every.as_nanos()).unwrap();
            Self {
                deadline: Some(every),
                every,
                tx: None,
                tx_per_deadline: Bytes::from_static(b"OPTIONS"),
                announce: false,
                announced: false,
                farewell: None,
            }
        }
        fn write_after_announce() -> Self {
            Self {
                announce: true,
                tx: Some(Bytes::from(vec![0u8; 64])),
                ..Self::silent()
            }
        }
        fn writing(tx: Bytes) -> Self {
            Self {
                deadline: None,
                every: 0,
                tx: Some(tx),
                tx_per_deadline: Bytes::new(),
                announce: false,
                announced: false,
                farewell: None,
            }
        }
    }

    impl Stage for QuietSession {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = Infallible;
        fn demand(&self) -> Demand {
            Demand::Next {
                hint: crate::source::INGEST_DEMAND_BYTES,
            }
        }
        fn feed(&mut self, _i: &[u8], _n: stage::Instant) -> Result<(), Infallible> {
            Ok(())
        }
        fn poll(&mut self) -> Option<SessionEvent> {
            if self.announce && !self.announced {
                self.announced = true;
                return Some(SessionEvent::NewProgram {
                    program: media_plane::ingress::ProgramId::new(0),
                    tracks: Vec::new(),
                });
            }
            None
        }
        fn next_deadline(&self) -> Option<stage::Instant> {
            self.deadline.map(stage::Instant::from_nanos)
        }
        fn on_deadline(&mut self, now: stage::Instant) -> Result<(), Infallible> {
            self.deadline = Some(now.as_nanos() + self.every);
            self.tx = Some(self.tx_per_deadline.clone());
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Infallible> {
            if let Some(bytes) = self.farewell.take() {
                self.tx = Some(bytes);
            }
            Ok(())
        }
    }

    impl IngestSession for QuietSession {
        type Request = Bytes;
        fn poll_transmit(&mut self) -> Option<Bytes> {
            self.tx.take()
        }
    }

    fn driver(session: QuietSession) -> IngestDriver<QuietSession> {
        IngestDriver::new(
            session,
            crate::source::base_ingest_config(HandshakePolicy::establish_by(
                stage::Instant::from_nanos(u64::MAX),
            ))
            .with_trunk(
                crate::source::base_trunk_config()
                    .with_timed_capacity(nz(4))
                    .with_sparse_capacity(nz(4))
                    .with_segment_capacity(nz(4))
                    .with_event_capacity(nz(4))
                    .with_part_capacity(nz(4)),
            )
            .with_max_programs(nz(4)),
        )
    }

    fn route() -> Arc<RouteHandle> {
        Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        ))
    }

    /// Scripted source: each call sleeps `delay` then returns the outcome
    /// (the last entry repeats forever).
    struct Script(Vec<(Duration, fn() -> StepOutcome)>, usize);

    impl IngestStep<QuietSession> for Script {
        async fn step(
            &mut self,
            _driver: &mut IngestDriver<QuietSession>,
            window: Duration,
        ) -> StepOutcome {
            let i = self.1.min(self.0.len() - 1);
            self.1 += 1;
            let (delay, outcome) = self.0[i];
            // A source honours its window: a read longer than the window is
            // an Idle (timeout) at the window.
            tokio::time::sleep(delay.min(window)).await;
            if delay > window {
                StepOutcome::Idle
            } else {
                outcome()
            }
        }
    }

    /// A source whose read just waits out its window (what
    /// `timeout(window, rd.read(..))` does against a peer that sends nothing).
    struct WaitsOutWindow;
    impl IngestStep<QuietSession> for WaitsOutWindow {
        async fn step(
            &mut self,
            _driver: &mut IngestDriver<QuietSession>,
            window: Duration,
        ) -> StepOutcome {
            tokio::time::sleep(window).await;
            StepOutcome::Idle
        }
    }

    /// Announces once (feeds so `NewProgram` binds), then never resolves — so
    /// the scaffold reaches its buffered write and stalls on it (I-E).
    struct AnnounceOnceThenPending;
    impl IngestStep<QuietSession> for AnnounceOnceThenPending {
        async fn step(
            &mut self,
            driver: &mut IngestDriver<QuietSession>,
            _window: Duration,
        ) -> StepOutcome {
            driver.feed(&[], stage::Instant::ZERO);
            std::future::pending().await
        }
    }

    /// Feeds the driver once on its first call (so the session's queued
    /// `NewProgram` is consumed and a program is minted + bound), reports
    /// `Received`, then returns `Idle` forever (so the stall clock expires).
    struct AnnounceThenStall {
        announced: bool,
    }

    impl IngestStep<QuietSession> for AnnounceThenStall {
        async fn step(
            &mut self,
            driver: &mut IngestDriver<QuietSession>,
            window: Duration,
        ) -> StepOutcome {
            if !self.announced {
                self.announced = true;
                driver.feed(&[], stage::Instant::ZERO);
                return StepOutcome::Received;
            }
            tokio::time::sleep(window).await;
            StepOutcome::Idle
        }
    }

    struct Pending;
    impl IngestStep<QuietSession> for Pending {
        async fn step(
            &mut self,
            _driver: &mut IngestDriver<QuietSession>,
            _window: Duration,
        ) -> StepOutcome {
            std::future::pending().await
        }
    }

    fn timeouts(read: Duration) -> broadcast_net::timeouts::Timeouts {
        crate::source::default_timeouts()
            .with_connect(Duration::from_secs(5))
            .with_read_idle(read)
    }

    const MAP: fn(Infallible) -> MultimuxError = |n| match n {};

    /// Owns every borrowed local so the returned future is self-contained
    /// (nothing here is spawned; callers `.await` or `join!` it directly).
    async fn run<T: IngestStep<QuietSession>>(
        session: QuietSession,
        mut source: T,
        read: Duration,
        write_timeout: Duration,
        pipe: usize,
        cancel: CancellationToken,
    ) -> MultimuxError {
        let (mut w, _peer) = tokio::io::duplex(pipe);
        let route = route();
        run_ingest_scaffold(
            driver(session),
            &route,
            cancel,
            timeouts(read).with_write(write_timeout),
            &mut w,
            &mut source,
            MAP,
        )
        .await
        .expect_err("the scaffold ends in an error")
    }

    /// Like `run`, but hands the caller the route so a test can inspect its
    /// registry afterwards (M1).
    async fn run_capturing_route<T: IngestStep<QuietSession>>(
        session: QuietSession,
        mut source: T,
        read: Duration,
        pipe: usize,
    ) -> (Result<(), MultimuxError>, Arc<RouteHandle>) {
        let (mut w, _peer) = tokio::io::duplex(pipe);
        let route = route();
        let err = run_ingest_scaffold(
            driver(session),
            &route,
            CancellationToken::new(),
            timeouts(read),
            &mut w,
            &mut source,
            MAP,
        )
        .await;
        (err, route)
    }

    /// Like `run_capturing_route`, with a chosen write-pipe size so a write
    /// can be made to stall (I-E).
    async fn run_capturing_route_with_write<T: IngestStep<QuietSession>>(
        session: QuietSession,
        mut source: T,
        read: Duration,
        write_timeout: Duration,
        pipe: usize,
    ) -> (Result<(), MultimuxError>, Arc<RouteHandle>) {
        let (mut w, _peer) = tokio::io::duplex(pipe);
        let route = route();
        let err = run_ingest_scaffold(
            driver(session),
            &route,
            CancellationToken::new(),
            timeouts(read).with_write(write_timeout),
            &mut w,
            &mut source,
            MAP,
        )
        .await;
        (err, route)
    }

    /// M1: a session that binds a program then stalls must RELEASE the route's
    /// publisher slot on the stall exit path — as it does on cancel — so the
    /// supervisor's reconnect is not rejected as a second concurrent
    /// publisher.
    ///
    /// Revert-check: remove `release_route(&driver, route_handle);` from the
    /// stall arm and this FAILS (the slot stays bound after the stall).
    #[tokio::test(start_paused = true)]
    async fn a_stall_releases_the_publisher_slot() {
        // The source feeds the driver once (so the queued `NewProgram` is
        // consumed and a program is bound), then idles until the stall.
        let (err, route) = run_capturing_route(
            QuietSession::announcing(),
            AnnounceThenStall { announced: false },
            Duration::from_secs(30),
            1024,
        )
        .await;
        let err = err.expect_err("the session ends in an error");
        assert!(
            matches!(
                &err,
                MultimuxError::Protocol {
                    phase: Phase::Recv,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(
            route.active_publisher_len(),
            0,
            "a stalled session must release its active_publisher slot"
        );
    }

    /// Issue #1083 item 1, preserved: a peer that holds the connection open
    /// and ANSWERS keepalives (so the session keeps waking) but sends no
    /// bytes must fail at `read`, not be kept alive by the wakeups.
    ///
    /// Revert-check: change `StepOutcome::Idle => {}` in the scaffold to
    /// `StepOutcome::Idle => { last_rx = Instant::now(); }` (the "map a
    /// timeout to Fed" mistake) and this test fails: the scaffold never
    /// returns and the outer 60 s virtual timeout fires.
    #[tokio::test(start_paused = true)]
    async fn a_silent_peer_fails_at_the_stall_deadline_despite_keepalive_wakeups() {
        let t0 = Instant::now();
        let err = tokio::time::timeout(
            Duration::from_secs(60),
            run(
                QuietSession::keepalive(Duration::from_secs(10)),
                WaitsOutWindow,
                Duration::from_secs(35),
                Duration::from_secs(1),
                1024,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("a silent peer must fail the session, not be kept alive by keepalive wakeups");
        assert!(
            matches!(&err, MultimuxError::Protocol { phase: Phase::Recv, kind: ProtocolFailure::RecvTimeout(_) } if true),
            "{err:?}"
        );
        assert_eq!(
            t0.elapsed(),
            Duration::from_secs(35),
            "fails exactly at the stall window"
        );
    }

    /// Received bytes DO reset the stall clock (the over-eager-failure
    /// guard): receives at t=20 s and t=40 s, then silence, fail at 40+30 s.
    ///
    /// Revert-check: delete `last_rx = Instant::now();` from the `Received`
    /// arm; the stall then fires at 30 s and the elapsed assertion fails.
    #[tokio::test(start_paused = true)]
    async fn received_bytes_reset_the_stall_clock() {
        let t0 = Instant::now();
        let src = Script(
            vec![
                (Duration::from_secs(20), || StepOutcome::Received),
                (Duration::from_secs(20), || StepOutcome::Received),
                (Duration::from_secs(1000), || StepOutcome::Idle),
            ],
            0,
        );
        let err = tokio::time::timeout(
            Duration::from_secs(500),
            run(
                QuietSession::silent(),
                src,
                Duration::from_secs(30),
                Duration::from_secs(1),
                1024,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("must fail on the stall, not hang");
        assert!(
            matches!(
                &err,
                MultimuxError::Protocol {
                    phase: Phase::Recv,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(t0.elapsed(), Duration::from_secs(70));
    }

    /// Defect 4: a stalled outbound write fails at the write bound.
    ///
    /// Revert-check: replace the `tokio::time::timeout(write_timeout, ..)`
    /// around `write_all` with a bare `writer.write_all(..).await`; the 5 s
    /// outer timeout fires and the `.expect` panics.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_outbound_write_fails_at_the_write_bound() {
        let t0 = Instant::now();
        // A 64 B request into a 16 B pipe nobody reads.
        let err = tokio::time::timeout(
            Duration::from_secs(5),
            run(
                QuietSession::writing(Bytes::from(vec![0u8; 64])),
                Pending,
                Duration::from_secs(30),
                Duration::from_secs(1),
                16,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("the stalled write must fail at the write bound, not hang");
        assert!(
            matches!(&err, MultimuxError::Connect { reason } if reason.contains("not accepted within")),
            "{err:?}"
        );
        assert_eq!(t0.elapsed(), Duration::from_secs(1));
    }

    /// Cancel beats a step that never resolves.
    ///
    /// Revert-check: drop the `() = cancel.cancelled() => None` arm of the
    /// `select!`; the step never resolves and the 5 s outer timeout panics.
    #[tokio::test(start_paused = true)]
    async fn cancel_beats_a_pending_step() {
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        let (err, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                run(
                    QuietSession::silent(),
                    Pending,
                    Duration::from_secs(30),
                    Duration::from_secs(1),
                    1024,
                    cancel,
                ),
                async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    canceller.cancel();
                }
            )
        })
        .await
        .expect("cancel must end the scaffold promptly");
        assert!(
            matches!(&err, MultimuxError::Connect { reason } if reason == "cancelled"),
            "{err:?}"
        );
    }

    /// The scaffold future must be `Send` (it runs inside the supervisor's
    /// spawned task). Compile-time witness: if a bound or borrow makes the
    /// future !Send this stops compiling.
    #[test]
    fn the_scaffold_future_is_send() {
        fn assert_send<T: Send>(_: &T) {}
        assert_send(&run(
            QuietSession::silent(),
            WaitsOutWindow,
            Duration::from_secs(1),
            Duration::from_secs(1),
            8,
            CancellationToken::new(),
        ));
    }

    /// Announces a program (feeds once so `NewProgram` is consumed), then
    /// yields the given outcome forever — modelling an exit-path source.
    struct AnnounceThen(fn() -> StepOutcome);
    impl IngestStep<QuietSession> for AnnounceThen {
        async fn step(
            &mut self,
            driver: &mut IngestDriver<QuietSession>,
            window: Duration,
        ) -> StepOutcome {
            // Every call re-feeds to keep the program bound, then returns the
            // scripted outcome (Eof/Failed end the loop immediately after).
            driver.feed(&[], stage::Instant::ZERO);
            let _ = window;
            (self.0)()
        }
    }

    /// I-E: the peer-EOF exit path releases the publisher slot.
    ///
    /// Revert-check: remove the `release_route` from the `StepOutcome::Eof`
    /// arm — this FAILS (`active_publisher_len` stays 1).
    #[tokio::test(start_paused = true)]
    async fn an_eof_exit_releases_the_publisher_slot() {
        let (err, route) = run_capturing_route(
            QuietSession::announcing(),
            AnnounceThen(|| StepOutcome::Eof),
            Duration::from_secs(30),
            1024,
        )
        .await;
        assert_eq!(route.active_publisher_len(), 0, "{err:?}");
        // A second publisher for the same program is accepted afterwards.
        assert!(route.publish_program_is_free_for_test(media_plane::ingress::ProgramId::new(0)));
    }

    /// I-E: the `StepOutcome::Failed` exit path releases the publisher slot.
    #[tokio::test(start_paused = true)]
    async fn a_failed_exit_releases_the_publisher_slot() {
        let (err, route) = run_capturing_route(
            QuietSession::announcing(),
            AnnounceThen(|| {
                StepOutcome::Failed(MultimuxError::Connect {
                    reason: "boom".into(),
                })
            }),
            Duration::from_secs(30),
            1024,
        )
        .await;
        let err = err.expect_err("the session ends in an error");
        assert!(matches!(err, MultimuxError::Connect { .. }), "{err:?}");
        assert_eq!(route.active_publisher_len(), 0);
        assert!(route.publish_program_is_free_for_test(media_plane::ingress::ProgramId::new(0)));
    }

    /// I-E: a stalled outbound write releases the publisher slot before
    /// returning.
    #[tokio::test(start_paused = true)]
    async fn a_write_failure_releases_the_publisher_slot() {
        // The session announces, then writes a request into a 16 B pipe nobody
        // reads, so the bounded write fails.
        // Announces once (feeding so `NewProgram` binds), then a pending step
        // so the loop reaches the buffered write and stalls on it.
        let (err, route) = tokio::time::timeout(
            Duration::from_secs(5),
            run_capturing_route_with_write(
                QuietSession::write_after_announce(),
                AnnounceOnceThenPending,
                Duration::from_secs(30),
                Duration::from_secs(1),
                16,
            ),
        )
        .await
        .expect("the write bound must end the scaffold");
        assert!(matches!(err, Err(MultimuxError::Connect { .. })), "{err:?}");
        assert_eq!(route.active_publisher_len(), 0);
    }

    #[tokio::test]
    async fn cancel_sends_what_the_finished_session_queued() {
        use tokio::io::AsyncReadExt;
        let (mut w, mut peer) = tokio::io::duplex(64);
        let route = route();
        let cancel = CancellationToken::new();
        let mut session = QuietSession::silent();
        session.farewell = Some(Bytes::from_static(b"TEARDOWN"));
        let mut source = Pending;
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        let err = run_ingest_scaffold(
            driver(session),
            &route,
            cancel,
            timeouts(Duration::from_secs(30)),
            &mut w,
            &mut source,
            MAP,
        )
        .await
        .expect_err("a cancelled session is an error");
        assert!(matches!(&err, MultimuxError::Connect { reason } if reason == "cancelled"));
        drop(w);
        let mut received = Vec::new();
        peer.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"TEARDOWN");
    }

    #[test]
    fn ts_counts_from_the_scaffolds_clock_origin() {
        let start = tokio::time::Instant::now();
        assert_eq!(
            ts(start, start + Duration::from_millis(250)),
            stage::Instant::from_millis(250)
        );
    }

    struct QueuedWrites(std::collections::VecDeque<Bytes>);

    impl Stage for QueuedWrites {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = Infallible;
        fn feed(&mut self, _i: &[u8], _n: stage::Instant) -> Result<(), Infallible> {
            Ok(())
        }
        fn poll(&mut self) -> Option<SessionEvent> {
            None
        }
        fn finish(&mut self) -> Result<(), Infallible> {
            Ok(())
        }
    }

    impl IngestSession for QueuedWrites {
        type Request = Bytes;
        fn poll_transmit(&mut self) -> Option<Bytes> {
            self.0.pop_front()
        }
    }

    /// The farewell writes every queued message, not just the first: a
    /// `TEARDOWN` after a keepalive must reach the peer.
    #[tokio::test]
    async fn farewell_writes_every_queued_message() {
        let mut driver = IngestDriver::new(
            QueuedWrites(std::collections::VecDeque::from([
                Bytes::from_static(b"keepalive"),
                Bytes::from_static(b"TEARDOWN"),
            ])),
            crate::source::base_ingest_config(HandshakePolicy::establish_by(
                stage::Instant::from_nanos(u64::MAX),
            ))
            .with_trunk(
                crate::source::base_trunk_config()
                    .with_timed_capacity(nz(4))
                    .with_sparse_capacity(nz(4))
                    .with_segment_capacity(nz(4))
                    .with_event_capacity(nz(4))
                    .with_part_capacity(nz(4)),
            )
            .with_max_programs(nz(4)),
        );
        let mut out: Vec<u8> = Vec::new();
        send_farewell(&mut driver, &mut out, Duration::from_secs(1)).await;
        assert_eq!(out, b"keepaliveTEARDOWN");
    }
}
