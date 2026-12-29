//! The one session driver for the WebRTC media transport, on tokio.
//!
//! Every WHIP publisher and WHEP viewer session runs the same loop over
//! [`MediaTransport`]: resource control (`PATCH` trickle and ICE restart,
//! `DELETE`), the transport's own next deadline and its floor, inbound
//! datagrams, outbound datagrams, the establish timeout, the inbound silence
//! (or read-idle) timeout, and the session ends: a DTLS `close_notify` from
//! the peer, a refused certificate curve, a fatal transport timer, a refused
//! SSRC report, a refused datagram after the handshake, and a refused
//! datagram before it.
//!
//! A protocol's session is a [`SessionHandler`]: WHIP feeds decrypted RTP to
//! its ingest and asks for keyframes; WHEP sends RTP samples out. The driver
//! moves the transport out to the handler for a short synchronous turn (its
//! `&mut Option<MediaTransport>`) and takes it back before touching it again,
//! so the driver holds the only copy and nothing is shared behind a lock.
//!
//! The driver reads a [`SessionClock`]: the process clock ([`SystemClock`]),
//! or a test's own.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use broadcast_core::stage;

use crate::error::MediaError;
use crate::ice_fragment::{self, RestartPlan};
use crate::media::{Datagram, MediaEvent, MediaTransport};

/// One ICE restart as a `PATCH` planned it: the driver applies `plan` to its
/// transport and answers the `200` with `etag`.
#[derive(Debug, Clone)]
pub struct Restart {
    /// Credentials, candidates and the answer fragment.
    pub plan: RestartPlan,
    /// The `ETag` the `200` carries (RFC 9725 §4.3.2).
    pub etag: String,
}

/// One ICE change a `PATCH` asks the session to make, kept in arrival order:
/// a restart's own candidates and any trickle sent after it must apply after
/// the new credentials, never before.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum IceOp {
    /// Add a remote candidate (Trickle ICE).
    Candidate(String),
    /// Restart ICE under new credentials (RFC 9725 §4.3.2).
    Restart(Restart),
}

/// One message from the signalling handlers to the session's task, queued
/// in arrival order behind a bounds check.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ControlCommand {
    /// Trickled remote candidates.
    Candidates(Vec<String>),
    /// An ICE restart followed by the candidates its `PATCH` carried.
    Restart(Restart, Vec<String>),
    /// The session resource was deleted: end the session.
    Terminate,
}

/// The handlers' end of one session's control queue: a bounded queue (by
/// items, where an ICE restart and its candidates count one item) that the
/// session task drains, and a wake for it.
#[derive(Clone)]
pub struct ControlSender {
    inner: Arc<ControlQueue>,
}

struct ControlQueue {
    state: std::sync::Mutex<ControlState>,
    wake: tokio::sync::Notify,
    capacity: usize,
}

#[derive(Default)]
struct ControlState {
    commands: std::collections::VecDeque<ControlCommand>,
    terminated: bool,
    /// Items queued: each candidate counts one; a restart and its own
    /// candidates count one plus their candidates.
    queued: usize,
}

/// What a session task takes before a step: the receiving end of its
/// [`ControlSender`].
pub struct Control {
    inner: Arc<ControlQueue>,
}

/// A control channel for one session, holding at most `capacity` queued
/// commands.
#[must_use]
pub fn control_channel(capacity: usize) -> (ControlSender, Control) {
    let inner = Arc::new(ControlQueue {
        state: std::sync::Mutex::new(ControlState::default()),
        wake: tokio::sync::Notify::new(),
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
    /// (or the session has ended).
    pub fn candidates(&self, candidates: Vec<String>) -> bool {
        if candidates.is_empty() {
            return true;
        }
        self.push(ControlCommand::Candidates(candidates))
    }

    /// Queues an ICE restart and the candidates its `PATCH` carried.
    pub fn restart(&self, restart: Restart, candidates: Vec<String>) -> bool {
        self.push(ControlCommand::Restart(restart, candidates))
    }

    /// Ends the session (a resource `DELETE`). Sticky: a `DELETE` is never
    /// lost; `false` only when the queue is full.
    pub fn terminate(&self) -> bool {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self
            .inner
            .push_locked(&mut state, ControlCommand::Terminate)
        {
            return false;
        }
        drop(state);
        self.inner.wake.notify_waiters();
        true
    }

    fn push(&self, command: ControlCommand) -> bool {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.inner.push_locked(&mut state, command) {
                return false;
            }
        }
        self.inner.wake.notify_waiters();
        true
    }
}

impl ControlQueue {
    fn push_locked(&self, state: &mut ControlState, command: ControlCommand) -> bool {
        if state.terminated {
            return false;
        }
        let items = match &command {
            ControlCommand::Candidates(candidates) => candidates.len(),
            ControlCommand::Restart(_, candidates) => 1 + candidates.len(),
            ControlCommand::Terminate => 0,
        };
        if state.queued + items > self.capacity {
            return false;
        }
        if matches!(command, ControlCommand::Terminate) {
            state.terminated = true;
            state.commands.clear();
            state.queued = 0;
        } else {
            state.queued += items;
        }
        state.commands.push_back(command);
        true
    }
}

/// What [`apply_ice_ops`] did.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct AppliedOps {
    /// Candidates the transport accepted.
    pub candidates: u64,
    /// ICE restarts the transport accepted.
    pub restarts: u64,
    /// The new local `(ice-ufrag, ice-pwd)` of every restart that was applied.
    pub restart_credentials: Vec<(String, String)>,
}

/// Manual `Debug`: the ICE passwords never render.
impl core::fmt::Debug for AppliedOps {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AppliedOps")
            .field("candidates", &self.candidates)
            .field("restarts", &self.restarts)
            .field(
                "restart_ufrags",
                &self
                    .restart_credentials
                    .iter()
                    .map(|(ufrag, _)| ufrag)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Whether the session resource was deleted.
#[must_use]
pub fn terminated(control: &Control) -> bool {
    control
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .terminated
}

/// Takes every queued command, in arrival order.
pub fn take_commands(control: &Control) -> Vec<ControlCommand> {
    let mut state = control
        .inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.queued = 0;
    state.commands.drain(..).collect()
}

/// Resolves when a command arrives (or at once if the `DELETE` is already
/// known).
pub async fn notified(control: &Control) {
    loop {
        {
            let state = control
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.commands.is_empty() {
                return;
            }
        }
        control.inner.wake.notified().await;
    }
}

/// Applies the queued ICE changes to the transport the session owns, in
/// order. A change the transport refuses (an unparsable or over-cap
/// candidate, bad restart credentials) is logged and skipped, like the
/// offer's own candidates.
pub fn apply_ice_ops(
    media: &mut MediaTransport,
    ops: Vec<IceOp>,
    now: stage::Instant,
) -> AppliedOps {
    let mut done = AppliedOps::default();
    for op in ops {
        match op {
            IceOp::Candidate(c) => match media.add_remote_candidate(&c) {
                Ok(()) => done.candidates += 1,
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
                    done.restarts += 1;
                    done.restart_credentials.push((
                        r.plan.restart.local_ufrag.clone(),
                        r.plan.restart.local_pwd().to_string(),
                    ));
                }
                Err(e) => tracing::warn!(error = %e, "webrtc: ICE restart refused"),
            },
        }
    }
    done
}

/// Plans an ICE restart from a `PATCH` fragment with the runtime's own
/// [`ice_fragment::plan_restart`]; `token` is the caller's random-token
/// source of the given length.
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
    let etag = token(crate::offer::ETAG_BYTES);
    Ok(Restart { plan, etag })
}

fn cancelled_future_or_pending(
    cancelled: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    match cancelled {
        Some(future) => future,
        None => Box::pin(std::future::pending()),
    }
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
    /// No inbound datagram for the read-idle bound (WHIP), or no liveness
    /// event for the silence bound (WHEP).
    Idle,
    /// A socket failure, or a peer certificate curve this build cannot use.
    TransportError(String),
    /// The transport's timer reported a fatal error.
    TimerError(String),
}

/// Why the driver is calling the handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Trigger {
    /// The transport's own timer fired (`on_deadline` ran).
    Timer,
    /// Resource control (`PATCH`) landed.
    Control,
    /// The handler's own wake instant (`SessionHandler::wake`) came.
    Wake,
    /// An inbound datagram was handled.
    Datagram,
    /// The session is ending: the handler flushes what it still owes.
    Ending,
}

/// What resets a session's idle clock on an inbound datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LivenessRule {
    /// Decrypted RTP arrived (WHIP: a datagram with media resets the
    /// read-idle bound; a stray or a transport timer does not).
    Rtp,
    /// The handler's own liveness check passed (WHEP:
    /// [`crate::whep::viewer::is_liveness_event`]).
    Handler,
}

/// Identifiers and bounds one session driver runs with.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SessionConfig {
    /// Log and metric label of the protocol (`"whip"`, `"whep"`).
    pub protocol: &'static str,
    /// Maximum inbound datagram read from the socket.
    pub max_datagram: usize,
    /// How long after admission the DTLS handshake must complete.
    pub establish_timeout: Duration,
    /// How long a session may be silent before it ends.
    pub idle_timeout: Duration,
    /// What resets the idle clock.
    pub liveness: LivenessRule,
    /// Whether the handler's turn runs after a step that fed nothing new
    /// (WHEP sends samples every step; WHIP's keyframe requests run at
    /// `Settle` in its run loop).
    pub turn_every_step: bool,
}

impl SessionConfig {
    /// A configuration for the protocol labelled `protocol`, with the
    /// caller's datagram bound, establish bound, silence bound and liveness
    /// rule; the handler's turn runs after every step.
    #[must_use]
    pub fn for_protocol(
        protocol: &'static str,
        max_datagram: usize,
        establish_timeout: Duration,
        idle_timeout: Duration,
        liveness: LivenessRule,
    ) -> Self {
        Self {
            protocol,
            max_datagram,
            establish_timeout,
            idle_timeout,
            liveness,
            turn_every_step: true,
        }
    }

    /// Run the handler's turn only after a step that fed it something new
    /// (WHIP: inbound RTP or unserialisable packets).
    #[must_use]
    pub const fn with_turn_on_feed_only(mut self) -> Self {
        self.turn_every_step = false;
        self
    }
}

/// The protocol's side of a session: what the driver calls when something
/// happens, and what it may do at each turn.
pub trait SessionHandler: Send {
    /// Whether the DTLS handshake has completed (the handler's own flag).
    fn is_established(&self) -> bool;

    /// A DTLS handshake completed during this datagram: the handler records it.
    fn on_handshake_complete(&mut self);

    /// Decrypted RTP packets (wire form) and RTCP compounds from one inbound
    /// datagram; `unserialisable` counts decrypted packets that could not be
    /// written back to wire form.
    fn on_events(
        &mut self,
        rtp: &[Vec<u8>],
        unserialisable: u64,
        rtcp: &[rtp_packet::rtcp::CompoundPacket],
    );

    /// Whether this datagram proved the peer is alive (WHEP's
    /// [`crate::whep::viewer::is_liveness_event`]; called only with
    /// [`LivenessRule::Handler`]).
    fn is_live(&self) -> bool;

    /// The next instant the handler itself wants to be woken at, on the
    /// driver's clock, if any.
    fn wake(&mut self) -> Option<Instant>;

    /// The clock changed (`now` is the current monotonic time): the handler
    /// may run its own timers (WHIP's keyframe requester).
    fn on_time(&mut self, now: Instant);

    /// A future the driver waits on alongside its datagram and timers: the
    /// handler's own event source (WHEP: new Trunk samples). `None` when the
    /// handler has nothing to wait on. Only polled once established.
    fn wait_event(&mut self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        None
    }

    /// The driver is about to wait again, or is ending: the handler does its
    /// turn's work (WHIP: run its keyframe timers; WHEP: drain new samples).
    fn on_turn(&mut self, media: &mut Option<MediaTransport>, trigger: Trigger);

    /// Datagrams the handler has queued for sending since its last turn,
    /// drained right after `on_turn` and sent on the session's socket.
    fn drain_outbox(&mut self) -> Vec<(SocketAddr, Vec<u8>)> {
        Vec::new()
    }

    /// The transport's timer reported `error`: the session ends.
    fn on_timer_error(&mut self, error: &str);
}

/// The clock the driver reads: monotonic, as the transport's epoch is.
pub trait SessionClock: Send + Sync + 'static {
    /// The monotonic clock read now.
    fn now(&self) -> Instant;
    /// Sleep until `at`, or fire at once if it has passed.
    fn sleep(&self, at: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// The process clock: tokio's timer, so a paused test runtime moves it.
#[non_exhaustive]
pub struct SystemClock;

impl SystemClock {
    /// The process clock.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self
    }
}

impl SessionClock for SystemClock {
    fn now(&self) -> Instant {
        tokio::time::Instant::now().into_std()
    }
    fn sleep(&self, at: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let now = self.now();
        if at <= now {
            return Box::pin(std::future::ready(()));
        }
        let delay = at.saturating_duration_since(now);
        Box::pin(async move {
            tokio::time::sleep(delay).await;
        })
    }
}

fn sleep_until(
    clock: &dyn SessionClock,
    at: Option<Instant>,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    match at {
        None => Box::pin(std::future::pending()),
        Some(at) => clock.sleep(at),
    }
}

/// The socket operations the driver performs, as a seam: production is a
/// real [`UdpSocket`]; a test substitutes a socket whose reads are always
/// ready (a datagram flood).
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
    fn recv_from<'a>(
        &'a self,
        buf: &'a mut [u8],
    ) -> impl Future<Output = std::io::Result<(usize, SocketAddr)>> + Send + 'a {
        UdpSocket::recv_from(self, buf)
    }
    fn send_to<'a>(
        &'a self,
        buf: &'a [u8],
        target: SocketAddr,
    ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
        UdpSocket::send_to(self, buf, target)
    }
}

/// Counters an in-flight session reports.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionStats {
    /// Transport timer fires (`on_deadline`).
    pub timer_fires: u64,
    /// Decrypted RTP packets read from inbound datagrams.
    pub rtp_packets: u64,
    /// Trickled candidates the transport accepted.
    pub trickled_candidates: u64,
    /// ICE restarts the transport applied.
    pub ice_restarts: u64,
}

/// The counters shared between a driver and its observer.
#[derive(Debug, Default)]
pub struct Counters {
    timer_fires: AtomicU64,
    rtp_packets: AtomicU64,
    trickled_candidates: AtomicU64,
    ice_restarts: AtomicU64,
}

impl Counters {
    /// The counters read now.
    #[must_use]
    pub fn stats(&self) -> SessionStats {
        SessionStats {
            timer_fires: self.timer_fires.load(Relaxed),
            rtp_packets: self.rtp_packets.load(Relaxed),
            trickled_candidates: self.trickled_candidates.load(Relaxed),
            ice_restarts: self.ice_restarts.load(Relaxed),
        }
    }
}

impl SessionObserver for Counters {
    fn timer_fired(&self) {
        self.timer_fires.fetch_add(1, Relaxed);
    }
    fn trickled(&self, count: u64) {
        self.trickled_candidates.fetch_add(count, Relaxed);
    }
    fn restarted(&self, count: u64) {
        self.ice_restarts.fetch_add(count, Relaxed);
    }
    fn rtp_read(&self, count: u64) {
        self.rtp_packets.fetch_add(count, Relaxed);
    }
}

/// A shared observer the driver reports its counters to as they change: the
/// counters themselves, a wake for timer observers, and whether a
/// cancellation was requested.
pub trait SessionObserver: Send + Sync {
    /// A transport timer fired (`on_deadline` ran).
    fn timer_fired(&self);
    /// Candidates the transport accepted.
    fn trickled(&self, count: u64);
    /// ICE restarts the transport applied, with the new local
    /// `(ice-ufrag, ice-pwd)` of each.
    fn restarted(&self, count: u64);
    /// One ICE restart applied: its new local credentials.
    fn restart_credentials(&self, _ufrag: &str, _pwd: &str) {}
    /// Decrypted RTP packets read from an inbound datagram.
    fn rtp_read(&self, count: u64);
    /// The peer used an SSRC without a place in its session (its first such
    /// packet).
    fn refused_ssrc(&self, _protocol: &'static str, _ssrc: u32) {}
    /// A datagram refused the peer's DTLS certificate key curve.
    fn unsupported_curve(&self, _protocol: &'static str, _curve: &str) {}
    /// The maximum SSRCs one session holds (the refused-SSRC report names it).
    fn max_ssrcs(&self) -> usize {
        0
    }
    /// Whether the session should end now (a caller's own cancellation).
    fn cancelled(&self) -> bool {
        false
    }
    /// Resolves when [`Self::cancelled`] becomes true.
    fn cancelled_future(&self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let _ = self;
        None
    }
}

/// An observer that does nothing.
#[non_exhaustive]
pub struct NoObserver;

impl SessionObserver for NoObserver {
    fn timer_fired(&self) {}
    fn trickled(&self, _count: u64) {}
    fn restarted(&self, _count: u64) {}
    fn rtp_read(&self, _count: u64) {}
}

/// What one woke arm of the driver did.
enum Step {
    /// A datagram was handled: whether the handshake completed, whether the
    /// peer closed, whether it carried decrypted RTP, and how many decrypted
    /// packets could not be written back to wire form.
    Datagram {
        handshake_done: bool,
        rtp: bool,
        unserialisable: u64,
    },
    /// The transport's own timer fired (or was overdue before the read).
    Timer,
    /// Resource control arrived.
    Control,
    /// The handler's wake instant came.
    Wake,
    /// The idle or establish deadline passed.
    Idle,
    /// The session ends now.
    Ended(EndReason),
}

/// Moves the transport into the handler for one turn and takes it back.
fn turn<H: SessionHandler>(media: &mut Option<MediaTransport>, handler: &mut H, trigger: Trigger) {
    let transport = media.take().expect("driver holds the transport");
    let mut slot = Some(transport);
    handler.on_turn(&mut slot, trigger);
    *media = slot;
}

/// Moves the transport into the handler for one turn, takes it back, and
/// sends every datagram the handler queued during the turn.
async fn turn_and_send<S: DatagramIo + ?Sized, H: SessionHandler>(
    socket: &Arc<S>,
    media: &mut Option<MediaTransport>,
    handler: &mut H,
    trigger: Trigger,
) {
    turn(media, handler, trigger);
    for (peer, bytes) in handler.drain_outbox() {
        let _ = socket.send_to(&bytes, peer).await;
    }
}

/// Sends every datagram the transport wants out, drained first so no
/// transport borrow is held across a send.
async fn flush<S: DatagramIo + ?Sized>(socket: &Arc<S>, media: &mut Option<MediaTransport>) {
    let Some(transport) = media.as_mut() else {
        return;
    };
    let mut out = Vec::new();
    while let Some(Datagram { peer, bytes }) = transport.poll_transmit() {
        out.push((peer, bytes));
    }
    for (peer, bytes) in out {
        let _ = socket.send_to(&bytes, peer).await;
    }
}

/// Runs one session to its end: drives `media` over `socket` and calls
/// `handler`. Returns the reason the session ended.
///
/// The handler starts with no transport in its `media` slot: the driver puts
/// `media` there for each of the handler's turns and takes it back
/// afterwards.
pub async fn run_session<S, H>(
    socket: Arc<S>,
    media: MediaTransport,
    control: Control,
    handler: &mut H,
    config: &SessionConfig,
    clock: Arc<dyn SessionClock>,
    observer: &dyn SessionObserver,
) -> EndReason
where
    S: DatagramIo + ?Sized + Send + Sync,
    H: SessionHandler,
{
    let mut media = Some(media);
    let mut buf = vec![0u8; config.max_datagram];
    let admitted_at = clock.now();
    let mut last_input = admitted_at;
    let mut establish_by = Some(admitted_at + config.establish_timeout);
    let mut last_fire: Option<stage::Instant> = None;
    loop {
        // Resource control first: a `DELETE` ends the session before any
        // further datagram is read; trickled candidates reach the transport
        // before its next deadline is computed.
        let mut ops = Vec::new();
        for command in take_commands(&control) {
            match command {
                ControlCommand::Terminate => {
                    tracing::info!(
                        protocol = config.protocol,
                        "webrtc: session ended by DELETE"
                    );
                    turn_and_send(&socket, &mut media, handler, Trigger::Ending).await;
                    flush(&socket, &mut media).await;
                    return EndReason::Deleted;
                }
                ControlCommand::Candidates(candidates) => {
                    ops.extend(candidates.into_iter().map(IceOp::Candidate));
                }
                ControlCommand::Restart(restart, candidates) => {
                    ops.push(IceOp::Restart(restart));
                    ops.extend(candidates.into_iter().map(IceOp::Candidate));
                }
            }
        }
        let ops_now = media
            .as_ref()
            .map_or(stage::Instant::ZERO, |m| m.stamp_of(clock.now()));
        let applied = apply_ice_ops(
            media.as_mut().expect("driver holds the transport"),
            ops,
            ops_now,
        );
        observer.trickled(applied.candidates);
        observer.restarted(applied.restarts);
        for (ufrag, pwd) in &applied.restart_credentials {
            observer.restart_credentials(ufrag, pwd);
        }

        let idle_deadline = match establish_by {
            Some(by) => by.min(last_input + config.idle_timeout),
            None => last_input + config.idle_timeout,
        };
        let transport = media.as_mut().expect("driver holds the transport");
        let deadline = transport.next_deadline();
        let now_stamp = transport.stamp_of(clock.now());
        let step = if transport.timer_due(deadline, last_fire, now_stamp) {
            // An already-overdue deadline is serviced BEFORE reading another
            // datagram: a flood cannot postpone the timer (#1150).
            last_fire = Some(now_stamp);
            fire_timer(
                &socket,
                &mut media,
                handler,
                config.protocol,
                &clock,
                observer,
            )
            .await
        } else {
            let idle_at = clock.now() + idle_deadline.saturating_duration_since(clock.now());
            let timer_at = {
                let transport = media.as_ref().expect("driver holds the transport");
                transport
                    .timer_fire_at(deadline, last_fire)
                    .map(|at| clock.now() + at.saturating_duration_since(clock.now()))
            };
            let wake_at = if establish_by.is_none() {
                handler.wake()
            } else {
                None
            };
            let liveness = config.liveness;
            let cancelled = observer.cancelled_future();
            let wait_event = if establish_by.is_none() {
                handler.wait_event()
            } else {
                None
            };
            tokio::select! {
                received = socket.recv_from(&mut buf) => match received {
                    Ok((n, peer)) => {
                        let now = media.as_ref().expect("driver holds the transport").stamp_of(clock.now());
                        let transport = media.as_mut().expect("driver holds the transport");
                        match transport.handle_datagram(peer, &buf[..n], now) {
                            Ok(events) => {
                                let handshake_done = events.iter().any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
                                let closed = events.iter().any(|e| matches!(e, MediaEvent::DtlsClosed));
                                note_refused_ssrc(observer, config.protocol, &events);
                                let mut wire = Vec::new();
                                let mut unserialisable = 0u64;
                                let mut rtcp = Vec::new();
                                for event in events {
                                    match event {
                                        MediaEvent::Rtp(pkt) => match pkt.to_wire() {
                                            Ok(bytes) => wire.push(bytes),
                                            Err(_) => unserialisable = unserialisable.saturating_add(1),
                                        },
                                        MediaEvent::Rtcp(pkt) => rtcp.push(pkt),
                                        _ => {}
                                    }
                                }
                                observer.rtp_read(wire.len() as u64);
                                if handshake_done {
                                    handler.on_handshake_complete();
                                }
                                handler.on_events(&wire, unserialisable, &rtcp);
                                let rtp = !wire.is_empty();
                                let live = match liveness {
                                    LivenessRule::Rtp => rtp,
                                    LivenessRule::Handler => handler.is_live(),
                                };
                                if live {
                                    last_input = clock.now();
                                }
                                if closed {
                                    turn_and_send(&socket, &mut media, handler, Trigger::Ending)
                                        .await;
                                    flush(&socket, &mut media).await;
                                    return EndReason::PeerClosed;
                                }
                                Step::Datagram { handshake_done, rtp, unserialisable }
                            }
                            Err(e) if note_unsupported_certificate_curve(observer, config.protocol, &e) => {
                                Step::Ended(EndReason::TransportError(e.to_string()))
                            }
                            Err(e) => {
                                // A per-datagram failure is not session-fatal: an
                                // unauthenticated datagram is logged and skipped.
                                tracing::debug!(protocol = config.protocol, error = %e, %peer, "webrtc: datagram rejected, skipping");
                                Step::Datagram { handshake_done: false, rtp: false, unserialisable: 0 }
                            }
                        }
                    }
                    // A socket-level read error is fatal.
                    Err(e) => Step::Ended(EndReason::TransportError(e.to_string())),
                },
                () = sleep_until(clock.as_ref(), Some(idle_at)) => {
                    let now = media.as_ref().expect("driver holds the transport").stamp_of(clock.now());
                    if let Some(transport) = media.as_mut() {
                        let _ = transport.on_deadline(now);
                    }
                    Step::Idle
                }
                () = sleep_until(clock.as_ref(), timer_at) => {
                    last_fire = Some(media.as_ref().expect("driver holds the transport").stamp_of(clock.now()));
                    fire_timer(&socket, &mut media, handler, config.protocol, &clock, observer).await
                }
                () = notified(&control) => Step::Control,
                () = sleep_until(clock.as_ref(), wake_at) => Step::Wake,
                () = cancelled_future_or_pending(cancelled) => Step::Ended(EndReason::Cancelled),
                () = cancelled_future_or_pending(wait_event) => Step::Wake,
            }
        };
        match step {
            Step::Datagram {
                handshake_done,
                rtp,
                unserialisable,
            } => {
                if handshake_done {
                    establish_by = None;
                }
                if establish_by.is_none() {
                    handler.on_time(clock.now());
                }
                let quiet = !rtp && unserialisable == 0;
                if config.turn_every_step || !quiet {
                    turn_and_send(&socket, &mut media, handler, Trigger::Datagram).await;
                }
                flush(&socket, &mut media).await;
            }
            Step::Timer | Step::Control | Step::Wake => {
                if establish_by.is_none() {
                    handler.on_time(clock.now());
                }
                let trigger = match step {
                    Step::Timer => Trigger::Timer,
                    Step::Control => Trigger::Control,
                    _ => Trigger::Wake,
                };
                turn_and_send(&socket, &mut media, handler, trigger).await;
                flush(&socket, &mut media).await;
            }
            Step::Idle => {
                let by_establish = establish_by == Some(last_input + config.establish_timeout);
                let reason = if by_establish {
                    tracing::info!(
                        protocol = config.protocol,
                        "webrtc: session ended: no DTLS handshake within the establish timeout"
                    );
                    EndReason::EstablishTimeout
                } else {
                    tracing::info!(
                        protocol = config.protocol,
                        "webrtc: session ending after inbound silence timeout"
                    );
                    EndReason::Idle
                };
                turn_and_send(&socket, &mut media, handler, Trigger::Ending).await;
                flush(&socket, &mut media).await;
                return reason;
            }
            Step::Ended(reason) => {
                turn_and_send(&socket, &mut media, handler, Trigger::Ending).await;
                flush(&socket, &mut media).await;
                return reason;
            }
        }
    }
}

async fn fire_timer<S: DatagramIo + ?Sized, H: SessionHandler>(
    socket: &Arc<S>,
    media: &mut Option<MediaTransport>,
    handler: &mut H,
    protocol: &'static str,
    clock: &Arc<dyn SessionClock>,
    observer: &dyn SessionObserver,
) -> Step {
    let now = media
        .as_ref()
        .expect("driver holds the transport")
        .stamp_of(clock.now());
    let events = media
        .as_mut()
        .expect("driver holds the transport")
        .on_deadline(now);
    observer.timer_fired();
    turn_and_send(socket, media, handler, Trigger::Timer).await;
    flush(socket, media).await;
    match first_timer_error(&events) {
        Some(err) => {
            tracing::warn!(protocol, error = %err, "webrtc: transport timer failed; ending session");
            handler.on_timer_error(&err);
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

fn note_refused_ssrc(
    observer: &dyn SessionObserver,
    protocol: &'static str,
    events: &[MediaEvent],
) {
    for event in events {
        if let MediaEvent::SsrcRefused { ssrc } = event {
            tracing::warn!(
                protocol,
                ssrc,
                "webrtc: the peer uses more SSRCs than a session holds; packets of one without a place are dropped"
            );
            observer.refused_ssrc(protocol, *ssrc);
        }
    }
}

fn note_unsupported_certificate_curve(
    observer: &dyn SessionObserver,
    protocol: &'static str,
    err: &crate::Error,
) -> bool {
    let crate::Error::Media(MediaError::UnsupportedCertificateCurve { curve, .. }) = err else {
        return false;
    };
    tracing::warn!(
        protocol,
        curve = %curve,
        "webrtc: peer DTLS certificate key curve is not supported; ending session"
    );
    observer.unsupported_curve(protocol, curve);
    true
}
