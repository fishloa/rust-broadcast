//! The one session driver for the WebRTC media transport, on tokio.
//!
//! Every WHIP publisher and WHEP viewer session runs the same loop over
//! [`MediaTransport`]: resource control (`PATCH` trickle and ICE restart,
//! `DELETE`), the transport's own next deadline and its floor, inbound and
//! outbound datagrams, the establish timeout, the read-idle (or silence)
//! bound, and the session ends: DTLS `close_notify`, a refused certificate
//! curve, a fatal transport timer, a socket failure, deletion, cancellation.
//! A stray datagram that fails before or after the handshake is logged and
//! skipped; the establish bound reaps a session that never handshakes.
//!
//! A protocol's session is a [`SessionHandler`]: WHIP feeds decrypted RTP to
//! its ingest and asks for keyframes; WHEP sends RTP samples out.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::Notify;

use broadcast_core::stage;

use crate::ice_fragment::{self, RestartPlan};
use crate::media::{Datagram, MediaEvent, MediaTransport};

/// One ICE restart as a `PATCH` planned it: the driver applies `plan` to its
/// transport; the `etag` is the `200`'s `ETag` (RFC 9725 §4.3.2).
#[derive(Debug, Clone)]
pub struct Restart {
    /// Credentials, candidates and the answer fragment.
    pub plan: RestartPlan,
    /// The `ETag` the `200` carries.
    pub etag: String,
}

/// One ICE change a `PATCH` asks the session to make, in arrival order: a
/// restart's own candidates and any trickle sent after it apply after the
/// new credentials, never before.
#[derive(Debug, Clone)]
enum IceOp {
    Candidate(String),
    Restart(Restart),
}

/// The handlers' end of one session's control queue: a bounded queue (each
/// candidate one item, an ICE restart one plus the candidates it carried)
/// and a wake for the session task.
#[derive(Clone)]
pub struct ControlSender {
    inner: Arc<ControlQueue>,
}

struct ControlQueue {
    state: std::sync::Mutex<ControlState>,
    wake: Notify,
    capacity: usize,
}

#[derive(Default)]
struct ControlState {
    ops: Vec<IceOp>,
    terminated: bool,
}

/// The session task's end of its control queue.
pub struct Control {
    inner: Arc<ControlQueue>,
}

/// A control channel for one session, holding at most `capacity` items.
#[must_use]
pub fn control_channel(capacity: usize) -> (ControlSender, Control) {
    let inner = Arc::new(ControlQueue {
        state: std::sync::Mutex::new(ControlState::default()),
        wake: Notify::new(),
        capacity,
    });
    (
        ControlSender {
            inner: Arc::clone(&inner),
        },
        Control { inner },
    )
}

impl ControlSender {
    /// Queues a trickle `PATCH`'s candidates. `false` when the queue is full
    /// or the session has ended.
    pub fn candidates(&self, candidates: Vec<String>) -> bool {
        self.push(
            candidates.into_iter().map(IceOp::Candidate).collect(),
            false,
        )
    }

    /// Queues an ICE restart and the candidates its `PATCH` carried.
    pub fn restart(&self, restart: Restart, candidates: Vec<String>) -> bool {
        let mut ops = vec![IceOp::Restart(restart)];
        ops.extend(candidates.into_iter().map(IceOp::Candidate));
        self.push(ops, false)
    }

    /// Ends the session (a resource `DELETE`). Sticky: a `DELETE` is never
    /// lost.
    pub fn terminate(&self) -> bool {
        self.push(Vec::new(), true)
    }

    fn push(&self, ops: Vec<IceOp>, terminate: bool) -> bool {
        {
            let mut state = lock(&self.inner.state);
            if state.terminated {
                return false;
            }
            if !terminate && state.ops.len() + ops.len() > self.inner.capacity {
                return false;
            }
            state.terminated = terminate;
            state.ops.extend(ops);
        }
        self.inner.wake.notify_one();
        true
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Control {
    /// Whether a `DELETE` ended the session resource.
    #[must_use]
    fn terminated(&self) -> bool {
        lock(&self.inner.state).terminated
    }

    /// Takes every queued ICE change, in arrival order.
    fn take_ops(&self) -> Vec<IceOp> {
        std::mem::take(&mut lock(&self.inner.state).ops)
    }

    /// Resolves when a command arrives: each push leaves a permit, so one
    /// that arrives before the waiter is built still wakes it.
    async fn notified(&self) {
        self.inner.wake.notified().await;
    }
}

/// Applies queued ICE changes to the transport in order; a change the
/// transport refuses (an unparsable or over-cap candidate, bad restart
/// credentials) is logged and skipped.
fn apply_ice_ops(
    media: &mut MediaTransport,
    ops: Vec<IceOp>,
    now: stage::Instant,
    handler: &mut dyn SessionHandler,
) {
    for op in ops {
        match op {
            IceOp::Candidate(c) => match media.add_remote_candidate(&c) {
                Ok(()) => handler.candidates_applied(1),
                Err(e) => tracing::debug!(error = %e, "webrtc: trickled candidate rejected"),
            },
            IceOp::Restart(r) => match media.restart_ice(
                &r.plan.restart.local_ufrag,
                r.plan.restart.local_pwd(),
                &r.plan.restart.remote_ufrag,
                r.plan.restart.remote_pwd(),
                now,
            ) {
                Ok(()) => {
                    handler.restart_applied(&r.plan.restart.local_ufrag, r.plan.restart.local_pwd())
                }
                Err(e) => tracing::warn!(error = %e, "webrtc: ICE restart refused"),
            },
        }
    }
}

/// Plans an ICE restart from a `PATCH` fragment; `token` is the caller's
/// random-token source of the given length.
///
/// # Errors
///
/// [`crate::Error::InvalidSdpFragment`] when the fragment is not an ICE
/// restart.
pub fn plan_restart(
    fragment: &[u8],
    current_remote_ufrag: &str,
    local_candidates: &[String],
    token: impl Fn(usize) -> String,
) -> Result<Restart, crate::Error> {
    let plan =
        ice_fragment::plan_restart(fragment, current_remote_ufrag, local_candidates, &token)?;
    Ok(Restart {
        plan,
        etag: token(crate::offer::ETAG_BYTES),
    })
}

/// How a session task ends.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EndReason {
    /// The caller cancelled the session (route shutdown).
    Cancelled,
    /// The session resource was deleted.
    Deleted,
    /// The peer closed its DTLS association (`close_notify`).
    PeerClosed,
    /// No DTLS handshake completed before the establish timeout.
    EstablishTimeout,
    /// No datagram (WHIP: with media; WHEP: a liveness event) within the
    /// read-idle or silence bound.
    Idle,
    /// A socket failure.
    TransportError(String),
    /// A datagram refused the peer's DTLS certificate key curve.
    UnsupportedCertificateCurve {
        /// The curve's name.
        curve: String,
    },
    /// The transport's timer reported a fatal error.
    TimerError(String),
}

/// Identifiers and bounds one session driver runs with.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SessionConfig {
    /// Log label of the protocol (`"whip"`, `"whep"`).
    pub protocol: &'static str,
    /// Maximum inbound datagram read from the socket.
    pub max_datagram: usize,
    /// How long after admission the DTLS handshake must complete.
    pub establish_timeout: Duration,
    /// How long a session may be silent before it ends.
    pub idle_timeout: Duration,
    /// Whether the handler's turn runs after a datagram that carried nothing
    /// for it (WHEP sends samples every step; WHIP's keyframe requests run
    /// only after media or a timer).
    pub turn_every_step: bool,
}

impl SessionConfig {
    /// A configuration for the protocol labelled `protocol`, with the
    /// caller's datagram bound, establish bound and silence bound.
    #[must_use]
    pub fn for_protocol(
        protocol: &'static str,
        max_datagram: usize,
        establish_timeout: Duration,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            protocol,
            max_datagram,
            establish_timeout,
            idle_timeout,
            turn_every_step: true,
        }
    }

    /// Run the handler's turn only after a step that fed it something new.
    #[must_use]
    pub const fn with_turn_on_feed_only(mut self) -> Self {
        self.turn_every_step = false;
        self
    }
}

/// The protocol's side of a session: what the driver calls when something
/// happens and what it may do at each turn. Every method has a default.
pub trait SessionHandler: Send {
    /// A DTLS handshake completed during this datagram.
    fn on_handshake_complete(&mut self) {}

    /// The transport's events for one inbound datagram that was handled.
    fn on_events(&mut self, events: &[MediaEvent]) {
        let _ = events;
    }

    /// Whether this datagram proved the peer alive: resets the idle clock.
    fn is_live(&self) -> bool {
        false
    }

    /// Run the handler's timers at `now`; return the next instant it wants
    /// to wake at, if any.
    fn wake(&mut self, now: Instant) -> Option<Instant> {
        let _ = now;
        None
    }

    /// A future the driver waits on beside its datagram and timers (WHEP:
    /// new Trunk samples). Only asked once the handshake completed.
    fn wait_event(&mut self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        None
    }

    /// The handler's turn: it may queue RTCP and encrypt RTP on `media`
    /// (sent by the driver's flush) and returns datagrams to send.
    fn on_turn(&mut self, media: &mut MediaTransport) -> Vec<(SocketAddr, Vec<u8>)> {
        let _ = media;
        Vec::new()
    }

    /// The transport's timer ran (`on_deadline`).
    fn timer_fired(&mut self) {}

    /// `count` trickled candidates the transport accepted.
    fn candidates_applied(&mut self, count: u64) {
        let _ = count;
    }

    /// An ICE restart the transport applied, with its new local credentials.
    fn restart_applied(&mut self, ufrag: &str, pwd: &str) {
        let _ = (ufrag, pwd);
    }
}

/// The socket operations the driver performs, as a seam: production is a
/// real [`UdpSocket`]; a test substitutes one whose reads are always ready.
pub trait DatagramIo: Send + Sync + 'static {
    /// Read one datagram.
    fn recv_from<'a>(
        &'a self,
        buf: &'a mut [u8],
    ) -> impl Future<Output = std::io::Result<(usize, SocketAddr)>> + Send + 'a;
    /// Write one datagram.
    fn send_to<'a>(
        &'a self,
        buf: &'a [u8],
        target: SocketAddr,
    ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a;
}

impl DatagramIo for UdpSocket {
    async fn recv_from(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, buf).await
    }
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> std::io::Result<usize> {
        UdpSocket::send_to(self, buf, target).await
    }
}

/// The monotonic clock the driver's instants come from (tokio's, so a paused
/// test runtime moves it).
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

fn sleep_until(at: Option<Instant>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    match at {
        None => Box::pin(std::future::pending()),
        Some(at) => {
            let now = now();
            if at <= now {
                Box::pin(std::future::ready(()))
            } else {
                Box::pin(tokio::time::sleep(at - now))
            }
        }
    }
}

/// What one woke arm of the driver did.
enum Step {
    /// A datagram was handled: whether the handshake completed and whether
    /// it carried media for the handler.
    Datagram { handshake_done: bool, fed: bool },
    /// The transport's timer fired (or was overdue before the read).
    Timer,
    /// Resource control arrived.
    Control,
    /// The handler's wake instant or its own event came.
    Wake,
    /// The establish or idle bound passed.
    Idle { establish: bool },
    /// The session ends now.
    Ended(EndReason),
}

/// Sends every datagram the transport wants out, drained first so no
/// transport borrow is held across a send.
async fn flush<S: DatagramIo + ?Sized>(socket: &Arc<S>, media: &mut MediaTransport) {
    let mut out = Vec::new();
    while let Some(Datagram { peer, bytes }) = media.poll_transmit() {
        out.push((peer, bytes));
    }
    for (peer, bytes) in out {
        let _ = socket.send_to(&bytes, peer).await;
    }
}

/// The handler's turn and the sends that follow it.
async fn turn<S: DatagramIo + ?Sized, H: SessionHandler>(
    socket: &Arc<S>,
    media: &mut MediaTransport,
    handler: &mut H,
) {
    for (peer, bytes) in handler.on_turn(media) {
        let _ = socket.send_to(&bytes, peer).await;
    }
    flush(socket, media).await;
}

/// Runs the transport's `on_deadline`, flushes, and classifies the result.
async fn fire_timer<S: DatagramIo + ?Sized, H: SessionHandler>(
    socket: &Arc<S>,
    media: &mut MediaTransport,
    handler: &mut H,
    protocol: &'static str,
) -> Step {
    let events = media.on_deadline(media.stamp_of(now()));
    handler.timer_fired();
    flush(socket, media).await;
    match first_timer_error(&events) {
        Some(err) => {
            tracing::warn!(protocol, error = %err, "webrtc: transport timer failed; ending session");
            Step::Ended(EndReason::TimerError(err))
        }
        None => Step::Timer,
    }
}

fn first_timer_error(events: &[MediaEvent]) -> Option<String> {
    events.iter().find_map(|e| match e {
        MediaEvent::TimerError(err) => Some(err.to_string()),
        _ => None,
    })
}

/// Runs one session to its end: drives `media` over `socket` and calls
/// `handler`. `cancel` resolves when the caller (route shutdown) wants the
/// session ended. Returns the reason the session ended.
pub async fn run_session<S, H>(
    socket: Arc<S>,
    mut media: MediaTransport,
    control: Control,
    handler: &mut H,
    config: &SessionConfig,
    mut cancel: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
) -> EndReason
where
    S: DatagramIo + ?Sized + Send + Sync,
    H: SessionHandler,
{
    let mut buf = vec![0u8; config.max_datagram];
    let mut last_input = now();
    let mut establish_by = Some(last_input + config.establish_timeout);
    let mut established = false;
    let mut last_fire: Option<stage::Instant> = None;
    let mut event: Option<Pin<Box<dyn Future<Output = ()> + Send>>> = None;
    loop {
        // Resource control first: a `DELETE` ends the session before any
        // further datagram is read; trickled candidates reach the transport
        // before its next deadline is computed.
        if control.terminated() {
            tracing::info!(
                protocol = config.protocol,
                "webrtc: session ended by DELETE"
            );
            return EndReason::Deleted;
        }
        let ops = control.take_ops();
        let ops_now = media.stamp_of(now());
        apply_ice_ops(&mut media, ops, ops_now, handler);

        let idle_deadline = match establish_by {
            Some(by) => by.min(last_input + config.idle_timeout),
            None => last_input + config.idle_timeout,
        };
        let by_establish = establish_by.is_some_and(|by| by <= last_input + config.idle_timeout);
        let deadline = media.next_deadline();
        let now_stamp = media.stamp_of(now());
        let step = if media.timer_due(deadline, last_fire, now_stamp) {
            // An already-overdue deadline is serviced BEFORE reading another
            // datagram: a flood cannot postpone the timer (#1150).
            last_fire = Some(now_stamp);
            fire_timer(&socket, &mut media, handler, config.protocol).await
        } else {
            let idle_at = now() + idle_deadline.saturating_duration_since(now());
            let timer_at = media
                .timer_fire_at(deadline, last_fire)
                .map(|at| now() + at.saturating_duration_since(now()));
            let wake_at = if established {
                handler.wake(now())
            } else {
                None
            };
            if established && event.is_none() {
                event = handler.wait_event();
            }
            tokio::select! {
                received = socket.recv_from(&mut buf) => match received {
                    Ok((n, peer)) => {
                        let at = media.stamp_of(now());
                        match media.handle_datagram(peer, &buf[..n], at) {
                            Ok(events) => {
                                let handshake_done = events.iter().any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
                                let closed = events.iter().any(|e| matches!(e, MediaEvent::DtlsClosed));
                                note_refused_ssrc(config.protocol, &events);
                                if handshake_done {
                                    handler.on_handshake_complete();
                                }
                                handler.on_events(&events);
                                flush(&socket, &mut media).await;
                                if handler.is_live() {
                                    last_input = now();
                                }
                                if closed {
                                    tracing::info!(protocol = config.protocol, "webrtc: session ended by the peer (DTLS close_notify)");
                                    return EndReason::PeerClosed;
                                }
                                let fed = events.iter().any(|e| matches!(e, MediaEvent::Rtp(_)));
                                Step::Datagram { handshake_done, fed }
                            }
                            Err(e) => match unsupported_curve(&e) {
                                Some(curve) => {
                                    tracing::warn!(protocol = config.protocol, curve = %curve, "webrtc: peer DTLS certificate key curve is not supported; ending session");
                                    Step::Ended(EndReason::UnsupportedCertificateCurve { curve })
                                }
                                // A per-datagram failure is not session-fatal: an
                                // unauthenticated stray is logged and skipped; the
                                // establish bound reaps a session that never handshakes.
                                None => {
                                    tracing::debug!(protocol = config.protocol, error = %e, %peer, "webrtc: datagram rejected, skipping");
                                    flush(&socket, &mut media).await;
                                    Step::Datagram { handshake_done: false, fed: false }
                                }
                            },
                        }
                    }
                    // A socket-level read error is fatal.
                    Err(e) => Step::Ended(EndReason::TransportError(e.to_string())),
                },
                () = sleep_until(Some(idle_at)) => {
                    let _ = media.on_deadline(media.stamp_of(now()));
                    flush(&socket, &mut media).await;
                    Step::Idle { establish: by_establish }
                }
                () = sleep_until(timer_at) => {
                    last_fire = Some(media.stamp_of(now()));
                    fire_timer(&socket, &mut media, handler, config.protocol).await
                }
                () = control.notified() => Step::Control,
                () = sleep_until(wake_at) => Step::Wake,
                () = poll_event(&mut event), if event.is_some() => Step::Wake,
                () = poll_cancel(&mut cancel), if cancel.is_some() => Step::Ended(EndReason::Cancelled),
            }
        };
        match step {
            Step::Datagram {
                handshake_done,
                fed,
            } => {
                if handshake_done {
                    established = true;
                    establish_by = None;
                }
                if config.turn_every_step || fed {
                    turn(&socket, &mut media, handler).await;
                }
            }
            Step::Timer | Step::Control | Step::Wake => {
                turn(&socket, &mut media, handler).await;
            }
            Step::Idle { establish } => {
                return end_idle(establish, config.protocol);
            }
            Step::Ended(reason) => return reason,
        }
    }
}

fn end_idle(establish: bool, protocol: &'static str) -> EndReason {
    if establish {
        tracing::info!(
            protocol,
            "webrtc: session ended: no DTLS handshake within the establish timeout"
        );
        EndReason::EstablishTimeout
    } else {
        tracing::info!(
            protocol,
            "webrtc: session ending after inbound silence timeout"
        );
        EndReason::Idle
    }
}

async fn poll_event(event: &mut Option<Pin<Box<dyn Future<Output = ()> + Send>>>) {
    if let Some(future) = event.as_mut() {
        future.await;
    }
    *event = None;
}

async fn poll_cancel(cancel: &mut Option<Pin<Box<dyn Future<Output = ()> + Send>>>) {
    if let Some(future) = cancel.as_mut() {
        future.await;
    }
    *cancel = None;
}

fn unsupported_curve(err: &crate::Error) -> Option<String> {
    match err {
        crate::Error::Media(crate::error::MediaError::UnsupportedCertificateCurve { curve }) => {
            Some(curve.clone())
        }
        _ => None,
    }
}

fn note_refused_ssrc(protocol: &'static str, events: &[MediaEvent]) {
    for event in events {
        if let MediaEvent::SsrcRefused { ssrc } = event {
            tracing::warn!(
                protocol,
                ssrc,
                "webrtc: the peer uses more SSRCs than a session holds; packets of one without a place are dropped"
            );
        }
    }
}

#[cfg(all(test, feature = "tokio"))]
mod tests {
    use super::*;

    const PROMPT: Duration = Duration::from_secs(1);

    /// A command queued before the session task waits is never lost: the
    /// wake is a stored permit (`notify_one`), not a broadcast to waiters
    /// that are not registered yet.
    #[tokio::test]
    async fn a_command_queued_before_the_waiter_wakes_it() {
        let (tx, control) = control_channel(8);
        assert!(tx.terminate());
        tokio::time::timeout(PROMPT, control.notified())
            .await
            .expect("a DELETE queued before the waiter wakes it");
        assert!(control.terminated());

        let (tx, control) = control_channel(8);
        assert!(tx.candidates(vec!["a".into()]));
        tokio::time::timeout(PROMPT, control.notified())
            .await
            .expect("candidates queued before the waiter wake it");
    }

    /// An already-overdue deadline is READY at once (it is sampled before
    /// the `select!`, so it may already be past); `pending()` would delay a
    /// transport timer until the read timeout.
    #[tokio::test]
    async fn an_overdue_deadline_is_ready_immediately() {
        let past = now() - Duration::from_secs(1);
        tokio::time::timeout(PROMPT, sleep_until(Some(past)))
            .await
            .expect("an overdue deadline must resolve immediately, not hang");
    }

    /// K1: the sleep is absolute. A deadline 500 ms out with the previous fire
    /// 10 s ago fires at +500 ms, not +10.5 s.
    #[tokio::test(start_paused = true)]
    async fn a_real_deadline_fires_on_time_regardless_of_the_last_fire() {
        let media = idle_transport();
        let start = tokio::time::Instant::now();
        let last_fire = Some(media.stamp_of(now() - Duration::from_secs(10)));
        let at = media
            .timer_fire_at(Some(now() + Duration::from_millis(500)), last_fire)
            .expect("a deadline");
        sleep_until(Some(at)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));
    }

    /// K1: the sleep is rebuilt every loop iteration (once per inbound
    /// datagram); a datagram every 10 ms must not delay a timer due at +500 ms.
    #[tokio::test(start_paused = true)]
    async fn steady_inbound_datagrams_do_not_starve_the_transport_timer() {
        let media = idle_transport();
        let start = tokio::time::Instant::now();
        let last_fire = Some(media.stamp_of(now() - Duration::from_secs(10)));
        let at = media.timer_fire_at(Some(now() + Duration::from_millis(500)), last_fire);
        let mut datagrams = tokio::time::interval(Duration::from_millis(10));
        datagrams.tick().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    _ = datagrams.tick() => {}
                    () = sleep_until(at) => break,
                }
                assert!(start.elapsed() < Duration::from_secs(2), "timer starved");
            }
        })
        .await
        .expect("the timer must not be starved");
        assert_eq!(start.elapsed(), Duration::from_millis(500));
    }

    /// An overdue deadline is floored to `last_fire + the transport's floor`.
    #[tokio::test(start_paused = true)]
    async fn an_overdue_deadline_is_floored_from_the_last_fire() {
        let media = idle_transport();
        let at = now();
        let fired_at = stage::Instant::from_instant(at, at - Duration::from_secs(1));
        let fire_at = media
            .timer_fire_at(Some(at), Some(fired_at))
            .expect("a deadline");
        assert_eq!(fire_at, media.now_at(fired_at) + media.timer_floor());
        let start = tokio::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(5), sleep_until(Some(fire_at)))
            .await
            .expect("the floored timer must fire");
        assert!(start.elapsed() >= media.timer_floor());
    }

    /// Finding N3: a stuck deadline (one that keeps returning an instant at or
    /// before now) can never drive `on_deadline` faster than the transport's
    /// `timer_floor`: each wait advances the clock by at least the floor.
    #[tokio::test(start_paused = true)]
    async fn a_stuck_deadline_can_not_spin_faster_than_the_timer_floor() {
        let media = idle_transport();
        tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..128 {
                let before = tokio::time::Instant::now();
                let at = media.timer_fire_at(Some(now()), Some(media.stamp_of(now())));
                sleep_until(at).await;
                assert!(
                    before.elapsed() >= media.timer_floor(),
                    "an overdue deadline must still be floored to the timer floor"
                );
            }
        })
        .await
        .expect("the timer floor must advance every wait");
    }

    fn idle_transport() -> MediaTransport {
        MediaTransport::new(
            crate::media::MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                "driveruf".into(),
                "driver-ice-password-0000".into(),
                "peerufra".into(),
                "peer-ice-password-00000".into(),
                crate::media::SetupRole::Passive,
                "sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
                 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff"
                    .into(),
            ),
            stage::Instant::ZERO,
            crate::media::MediaTransportBounds::for_profile(
                broadcast_core::Profile::Headend,
                now(),
            )
            .with_timer_floor(Duration::from_millis(1)),
        )
        .expect("a transport")
    }

    /// Finding N3: a `MediaEvent::TimerError` is surfaced (not silently
    /// dropped) and maps to an end-of-session reason.
    #[test]
    fn a_timer_error_event_is_surfaced() {
        assert_eq!(
            first_timer_error(&[MediaEvent::TimerError(crate::error::MediaError::Other(
                "boom".into()
            ))])
            .as_deref(),
            Some("boom"),
            "the error is surfaced"
        );
        assert_eq!(
            first_timer_error(&[
                MediaEvent::DtlsHandshakeComplete,
                MediaEvent::IceStateChanged(crate::media::IceConnectionState::Connected),
            ]),
            None,
            "a non-error event must not be mistaken for a timer failure"
        );
    }
}
