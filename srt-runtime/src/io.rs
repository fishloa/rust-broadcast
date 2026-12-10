//! Async real-socket UDP adapter over the sans-IO SRT engine.
//!
//! The sans-IO [`crate::caller::CallerHandshake`] / [`crate::listener::ListenerHandshake`]
//! engines never touch a socket — they turn state transitions into typed events
//! and byte buffers. The ARQ sender/receiver, TSBPD scheduler, and LiveCC
//! pacing controller follow the same contract: all take caller-supplied
//! `now: core::time::Duration` and never read a wall clock.
//!
//! This module is the thin tokio layer that actually moves bytes over a
//! [`tokio::net::UdpSocket`], drives the handshake to completion, and then
//! runs a **background driver task** per connection that pumps socket RX →
//! engines → socket TX and, crucially, drives the timers (retransmit, ACK,
//! NAK, TSBPD release, keep-alive, pacing) from the connection's own next
//! deadline (`Driver::poll_timeout`) — so loss recovery keeps making progress
//! even when the application is neither sending nor receiving at that instant,
//! without a fixed tick. The sans-IO core stays `no_std`; the adapter is pure
//! plumbing.
//!
//! Timeouts and the datagram size are explicit: [`IoConfig`]
//! (`connect`/`handshake`/`read_idle`/`write`, `max_datagram`). Datagrams are
//! [`bytes::Bytes`], one exactly-sized allocation per received datagram (never a
//! view into a shared chunk, which would pin the whole chunk while one packet
//! is held); the payload handed to the application is a slice of it, so there
//! is no further copy.
//!
//! # Why a background task
//!
//! SRT reliability is bidirectional and continuous: a receiver that detects a
//! gap emits a NAK, and the *sender* must react to that NAK by retransmitting
//! — long after the application handed it the original payload. A purely
//! pull-based `send`/`recv` (one that only advances the protocol while the
//! app is blocked inside a call) deadlocks the moment a fire-and-forget sender
//! stops calling `send`: the inbound NAK is never drained and the lost packet
//! is never resent. The driver task decouples protocol progress from
//! application call timing: [`SrtSocket::send`] enqueues a payload,
//! [`SrtSocket::recv`] awaits a delivered payload, and the task in between
//! runs the select loop (RX / app-send / next deadline) until the peer shuts
//! down, falls silent, or the [`SrtSocket`] is dropped.
//!
//! # Connection lifetime
//!
//! - **Keep-alive** (§3.2.3): after one second without sending anything, the
//!   driver sends a Keep-Alive, so a quiet sender is not mistaken for a dead
//!   one by a peer's own idle timeout (libsrt's default is five seconds).
//! - **Peer idle timeout**: five seconds without *any* packet from the peer
//!   ends the connection ([`SrtSocket::recv`] then returns `None`).
//! - **Shutdown** (§3.2.7): dropping an [`SrtSocket`] sends the peer a
//!   SHUTDOWN so it closes at once instead of waiting out its idle timeout;
//!   a received SHUTDOWN ends the connection.
//! - **Backpressure**: [`SrtSocket::send`] waits while the sender already
//!   holds a full flow window of unacknowledged packets, so a stalled or dead
//!   peer cannot make the send buffer grow without bound.
//!
//! # Structure
//!
//! - [`SrtListener`] — binds a UDP port and accepts incoming SRT connections,
//!   returning a [`SrtSocket`] per connected peer.
//! - [`SrtSocket`] — a handle to an established SRT connection (caller or
//!   listener role) with async [`send`](SrtSocket::send) and
//!   [`recv`](SrtSocket::recv) for application payloads; the actual protocol
//!   runs on the background driver task the handle owns.
//!
//! # Feature gate
//!
//! Only available with `features = ["tokio"]` (implies `std`). Without the
//! `tokio` feature, the crate stays `no_std`+`alloc` and nothing in this
//! module is compiled.

use broadcast_core::damage::{Damage, DamageError, DamageKind, DamagePolicy, Severity};
use broadcast_core::error::InvalidField;
use broadcast_core::stage::Instant as LinkInstant;
use broadcast_net::net::UdpOptions;
use broadcast_net::timeouts::Timeouts;
use broadcast_net::udp_bind;
use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alloc::collections::VecDeque;
use core::time::Duration;

use bytes::Bytes;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::caller::CallerHandshake;
use crate::cookie::{derive_cookie, derive_listener_ids, validate_cookie};
use crate::error::{Error, Result};
use crate::handshake_sm::{self, HandshakeConfig, HandshakeOutput, RejectionReason};
use crate::link::{CallerParams, Link, LinkCadence, LinkSetup, LinkTimers, shutdown_datagram};
use crate::listener::{ListenerHandshake, ListenerHandshakeState};
use crate::livecc::MaxBwConfig;
use crate::packet::{
    ControlPacket, EncryptionField, HandshakeExtensionFlags, HandshakeExtensions, HandshakePacket,
    HandshakeType, SEQ_NUMBER_MASK, SrtPacket,
};

// ===========================================================================
// Constants
// ===========================================================================

/// Smallest accepted [`IoConfig::max_datagram`]: a full SRT header (16 bytes)
/// plus room for a control CIF. A smaller value is refused with
/// [`Error::InvalidConfig`], as is one above [`MAX_MAX_DATAGRAM`].
pub const MIN_MAX_DATAGRAM: usize = 64;
/// Largest accepted [`IoConfig::max_datagram`]: the biggest UDP payload.
pub const MAX_MAX_DATAGRAM: usize = 65_535;

/// Everything one SRT connection or listener is configured by: the handshake
/// this side advertises and the adapter's timeouts and sizes. Every
/// `SrtSocket` and `SrtListener` constructor takes the config:
/// `SrtSocketConfig::new(handshake, io, udp)`. It is
/// named for its role, not `SrtClientConfig`, because one config serves both
/// the caller (`SrtSocket::connect`) and the listener (`SrtListener::bind`).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SrtSocketConfig {
    /// The handshake values this side advertises.
    pub handshake: HandshakeConfig,
    /// The tokio adapter's timeouts and sizes.
    pub io: IoConfig,
    /// The socket options every socket this config binds is created with
    /// (`SO_RCVBUF`, address and port reuse, a multicast join). Required: the
    /// library chooses none. [`UdpOptions::new`] is the explicit "leave every
    /// option at the system's value"; a link at broadcast bitrates needs a
    /// receive buffer sized for the longest burst the application can be late
    /// by (see the crate docs). Not applied to a socket the caller built and
    /// hands to [`SrtSocket::connect_from_socket`],
    /// [`SrtSocket::rendezvous_from_socket`]: that socket keeps the options the
    /// caller gave it.
    pub udp: UdpOptions,
    /// What each damage report means for this connection: `Report` (the
    /// default for everything) publishes it as [`SrtEvent::Damage`] and keeps
    /// delivering; `Fail` ends the connection with [`Error::Damage`]
    /// carrying the same report.
    pub damage_policy: DamagePolicy,
}

impl SrtSocketConfig {
    /// A config with `handshake`, the caller's [`IoConfig`] and the socket
    /// options `udp` for every socket it binds.
    pub fn new(handshake: HandshakeConfig, io: IoConfig, udp: UdpOptions) -> Self {
        SrtSocketConfig {
            handshake,
            io,
            udp,
            damage_policy: DamagePolicy::default(),
        }
    }

    /// Set what each damage report means (see [`SrtSocketConfig::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Replace [`SrtSocketConfig::handshake`].
    #[must_use]
    pub fn with_handshake(mut self, handshake: HandshakeConfig) -> Self {
        self.handshake = handshake;
        self
    }

    /// Replace [`SrtSocketConfig::udp`].
    #[must_use]
    pub fn with_udp(mut self, udp: UdpOptions) -> Self {
        self.udp = udp;
        self
    }

    /// Replace [`SrtSocketConfig::io`].
    #[must_use]
    pub fn with_io(mut self, io: IoConfig) -> Self {
        self.io = io;
        self
    }
}

/// Timeouts and sizes for the tokio adapter, carried by [`SrtSocketConfig`] into
/// [`SrtSocket::connect`] and [`SrtListener::bind`].
///
/// Every value is the caller's: the library supplies none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IoConfig {
    /// Largest datagram accepted from the network (bytes). A
    /// larger datagram is dropped and counted in [`SocketStats::rx_oversize`]
    /// (UDP would otherwise truncate it silently). A value outside
    /// [`MIN_MAX_DATAGRAM`]..=[`MAX_MAX_DATAGRAM`] is refused by
    /// [`IoConfig::validate`], never clamped.
    pub max_datagram: usize,
    /// The bounds on every awaited I/O: `connect` (resolving the remote
    /// address and binding the local socket), `handshake` (the whole caller
    /// handshake), `read_idle` (longest silence from a connected peer before the
    /// connection is torn down) and `write` (longest a single `send_to` may
    /// take).
    pub timeouts: Timeouts,
    /// KM Refresh thresholds (key rotation); [`IoConfig::for_profile`] starts from the
    /// spec-recommended `2^25` / `4000` values. The type carries no crypto
    /// dependency; the value is held in every feature configuration.
    pub km_refresh_thresholds: crate::km_refresh::KmRefreshThresholds,
    /// The link's protocol cadence (handshake retransmit, Keep-Alive, KM resend, KMREQ floor).
    pub cadence: LinkCadence,
    /// The listener's handshake and cookie bounds.
    pub listener: ListenerLimits,
    /// The ARQ receiver's and sender's bounds on every connection.
    pub arq: crate::arq::ArqBounds,
    /// Fresh in-sequence packets per drift-sampling window (§4.7, rules 26-27).
    /// The draft gives no number; zero is refused by [`IoConfig::validate`].
    pub drift_sample_count: u32,
    /// The capacity of every bounded channel the adapter owns.
    pub channels: ChannelCapacities,
    /// How long a closing sender waits for ACKs of its unacknowledged packets. The caller's;
    /// expiry is reported as damage rather than silently dropping the tail.
    pub close: CloseTimings,
    /// The LiveCC bandwidth cap each connection paces its DATA packets to.
    pub max_bw: MaxBwConfig,
}

/// The bound on a closing sender's wait for ACKs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CloseTimings {
    /// Longest wait from the close request to SHUTDOWN.
    pub linger: Duration,
}

/// One bound, equal on every deployment profile: a close is a close, whatever the program size.
const CLOSE_LINGER_EMBEDDED: Duration = Duration::from_secs(3);
const CLOSE_LINGER_DEVICE: Duration = Duration::from_secs(3);
const CLOSE_LINGER_SERVER: Duration = Duration::from_secs(3);
const CLOSE_LINGER_HEADEND: Duration = Duration::from_secs(3);

impl CloseTimings {
    /// A complete preset, equal on all four profiles.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            linger: profile.select(
                CLOSE_LINGER_EMBEDDED,
                CLOSE_LINGER_DEVICE,
                CLOSE_LINGER_SERVER,
                CLOSE_LINGER_HEADEND,
            ),
        }
    }

    /// Replace the linger bound.
    #[must_use]
    pub const fn with_linger(mut self, linger: Duration) -> Self {
        self.linger = linger;
        self
    }
}

impl IoConfig {
    /// Refuse a value that cannot work: a datagram size outside
    /// [`MIN_MAX_DATAGRAM`]..=[`MAX_MAX_DATAGRAM`], a zero listener bound or tick, or an
    /// ARQ bound [`crate::arq::ArqBounds::validate`] refuses. Channel capacities cannot be zero
    /// by type. Run by every connect and bind, so a value set through a `with_*`
    /// setter or a public field is refused there.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] naming the field and the rule.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_MAX_DATAGRAM..=MAX_MAX_DATAGRAM).contains(&self.max_datagram) {
            return Err(Error::invalid_config(
                "max_datagram",
                "must be within MIN_MAX_DATAGRAM..=MAX_MAX_DATAGRAM",
            ));
        }
        let rule = "must be at least 1";
        if self.listener.max_pending == 0 {
            return Err(Error::invalid_config("listener.max_pending", rule));
        }
        if self.listener.pending_tick.is_zero() {
            return Err(Error::invalid_config(
                "listener.pending_tick",
                "must not be zero",
            ));
        }
        if self.listener.cookie_key_rotation.is_zero() {
            return Err(Error::invalid_config(
                "listener.cookie_key_rotation",
                "must not be zero",
            ));
        }
        if self.drift_sample_count == 0 {
            return Err(Error::invalid_config(
                "drift_sample_count",
                "must be at least 1",
            ));
        }
        self.arq.validate()
    }

    /// Set [`max_datagram`](Self::max_datagram); [`IoConfig::validate`] refuses an out-of-range
    /// value when the socket is built.
    #[must_use]
    pub fn with_max_datagram(mut self, n: usize) -> Self {
        self.max_datagram = n;
        self
    }

    /// Set [`timeouts`](Self::timeouts).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Set the KM Refresh thresholds (key rotation packet counts).
    #[must_use]
    pub fn with_km_refresh_thresholds(mut self, t: crate::km_refresh::KmRefreshThresholds) -> Self {
        self.km_refresh_thresholds = t;
        self
    }

    /// Replace [`Self::cadence`].
    #[must_use]
    pub fn with_cadence(mut self, cadence: LinkCadence) -> Self {
        self.cadence = cadence;
        self
    }

    /// Replace [`Self::listener`].
    #[must_use]
    pub fn with_listener(mut self, listener: ListenerLimits) -> Self {
        self.listener = listener;
        self
    }

    /// Replace [`Self::arq`].
    #[must_use]
    pub fn with_arq(mut self, arq: crate::arq::ArqBounds) -> Self {
        self.arq = arq;
        self
    }

    /// Replace [`Self::drift_sample_count`].
    #[must_use]
    pub fn with_drift_sample_count(mut self, drift_sample_count: u32) -> Self {
        self.drift_sample_count = drift_sample_count;
        self
    }

    /// Replace [`Self::channels`].
    #[must_use]
    pub fn with_channels(mut self, channels: ChannelCapacities) -> Self {
        self.channels = channels;
        self
    }

    /// Replace [`Self::close`].
    #[must_use]
    pub fn with_close(mut self, close: CloseTimings) -> Self {
        self.close = close;
        self
    }

    /// Replace [`Self::max_bw`].
    #[must_use]
    pub fn with_max_bw(mut self, max_bw: MaxBwConfig) -> Self {
        self.max_bw = max_bw;
        self
    }
}

/// Reads one datagram into the reusable `scratch` buffer (length
/// `max + 1`) and returns it as an exactly-sized `Bytes`, or `None` for an
/// oversize datagram (which has been counted and dropped).
///
/// The copy-out is deliberate: a `Bytes` that was a view into a shared receive
/// chunk would keep the WHOLE chunk alive for as long as that one packet is
/// staged behind a gap, queued for the application or held by it (on a shared
/// listener socket, interleaved connections multiply that). One small
/// allocation per datagram bounds retained memory to the datagrams actually
/// held; the payload is still not copied again on its way to the application
/// (`Driver::release` slices it).
async fn recv_datagram(
    udp: &UdpSocket,
    scratch: &mut [u8],
    max: usize,
    oversize: &AtomicU64,
) -> std::io::Result<Option<(Bytes, std::net::SocketAddr)>> {
    // `scratch` is `max + 1` long: a datagram of max+1 bytes proves "larger
    // than max" (UDP would otherwise truncate it silently).
    let (n, src) = udp.recv_from(scratch).await?;
    if n > max {
        oversize.fetch_add(1, Ordering::Relaxed);
        return Ok(None);
    }
    Ok(Some((Bytes::copy_from_slice(&scratch[..n]), src)))
}

/// One [`RouteTable`] entry: the accepted connection's ingress channel, plus
/// the source address it was accepted from. libsrt demultiplexes its
/// multiplexed listener socket by Destination Socket ID, not source address
/// (draft §4.3.1) — the address is kept here only to *check* it against the datagram that
/// claims this ID (see [`routing_pump`]), so a spoofed ID from
/// the wrong peer cannot be injected into someone else's session.
#[derive(Debug, Clone)]
struct RouteEntry {
    addr: std::net::SocketAddr,
    tx: mpsc::Sender<Bytes>,
    /// Shared with that connection's [`Driver`]/[`SrtSocket`], so a drop
    /// here (channel full) is counted where [`SrtSocket::stats`] can see it.
    stats: Arc<Counters>,
}

/// Shared per-socket demultiplexing table (issue #1029): maps an accepted
/// connection's own Socket ID to its [`RouteEntry`]. A [`SrtListener`]'s
/// single bound socket is used by every connection it has accepted, so —
/// unlike a [`SrtSocket::connect`]'s own dedicated, unshared socket — the
/// listener needs exactly one task reading the socket and routing each
/// datagram, never one `recv_from` call per connection racing another's on
/// the same socket (see the module doc on [`SrtListener`]).
type RouteTable = Arc<Mutex<std::collections::HashMap<u32, RouteEntry>>>;

/// Lock `mutex`, recovering the guard if a previous holder panicked.
///
/// A poisoned lock must never turn into a second panic — least of all inside
/// a `Drop` (see [`RouteCleanup`]) or the routing pump, which would then take
/// the whole listener down for one panicking connection task. Every critical
/// section here is a single `HashMap` insert/remove/get that cannot leave the
/// map half-updated, so the state behind a poisoned lock is still consistent
/// (issue #1134).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// RAII guard that removes this connection's entry from the listener's shared
/// [`RouteTable`] when dropped. A stale route was a real leak: dropping a
/// listener-accepted [`SrtSocket`] runs `Drop::drop` → `handle.abort()`,
/// which cancels the driver task at its next await point and drops its
/// future (and everything the future owns) without ever reaching the
/// explicit cleanup that used to sit at the tail of [`Driver::run`]'s loop —
/// that code only ran on a *normal* return, never on abort. A `Drop` impl
/// runs either way, since it fires when this guard's owner (the future) is
/// dropped, not only when the function body finishes.
struct RouteCleanup(Option<(u32, RouteTable)>);

impl Drop for RouteCleanup {
    fn drop(&mut self) {
        if let Some((id, routes)) = self.0.take() {
            lock(&routes).remove(&id);
        }
    }
}

/// Aborts the wrapped background task when dropped. A [`SrtSocket::connect`]ed
/// caller's dedicated-socket forwarder task (`spawn_dedicated_socket_forwarder`)
/// holds its own `Arc<UdpSocket>` clone and loops on `recv_from` forever —
/// dropping the `Driver`'s own reference alone does not stop it, so without
/// this guard the forwarder keeps the local port bound indefinitely after the
/// `SrtSocket` is dropped, and a later attempt to bind that same port fails
/// with `AddrInUse` (item 3). `None` for a listener-accepted connection,
/// which has no per-connection forwarder to abort.
struct TaskGuard(Option<tokio::task::JoinHandle<()>>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// The capacity of every bounded channel the adapter owns, all the caller's: a channel of
/// zero slots is unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelCapacities {
    /// A per-connection inbound-datagram channel (the dedicated forwarder for a
    /// [`SrtSocket::connect`]ed caller, or a [`SrtListener`]'s per-accepted-connection route):
    /// bounded so a peer that floods faster than the driver task's tick loop can drain does not
    /// grow the queue without bound; excess datagrams are dropped, not buffered.
    pub rx: NonZeroUsize,
    /// A [`SrtListener`]'s candidate-new-connection queue (datagrams the routing pump could not
    /// match to any accepted connection): bounded for the same reason, even though
    /// [`ListenerLimits::max_pending`] already caps how many candidates hold engine state.
    pub unrouted: NonZeroUsize,
    /// The application-to-driver payload channel ([`SrtSocket::send`]). Bounded so the
    /// application is paced by the driver instead of queueing without limit; the driver
    /// additionally stops draining it while the sender holds a full flow window of
    /// unacknowledged packets (see `Driver::send_window_open`).
    pub send: NonZeroUsize,
    /// The driver-to-application delivery channel ([`SrtSocket::recv_event`]). A full channel
    /// drops payloads (counted in [`SocketStats::deliver_dropped`] and reported as one coalesced
    /// damage report once space frees); damage reports and a policy refusal are never lost.
    pub deliver: NonZeroUsize,
    /// A [`SrtListener`]'s pending-`accept` queue: handshakes that finished while `accept` was
    /// not being polled.
    pub accept: NonZeroUsize,
}

/// One item the driver hands the application handle, in delivery order.
///
/// SRT had no event channel before the damage report: [`SrtSocket::recv`]
/// returned payloads only. [`SrtSocket::recv_event`] is that channel now, and
/// `recv` stays the payload-only convenience over it. A refused report (the
/// caller's [`DamagePolicy`] saying `Fail`) is not an item: it ends the
/// connection and `recv_event` returns it as the error.
#[non_exhaustive]
#[derive(Debug)]
pub enum SrtEvent {
    /// A delivered application payload.
    Payload(Bytes),
    /// Content this connection gave up on — the one
    /// [`Damage`] report, in order with the payloads around it.
    Damage(Damage),
}

/// What the driver sends the handle.
enum Delivered {
    Event(SrtEvent),
}

/// The next item for the application: what the channel holds, then what it could not carry (a
/// coalesced report, a held damage report), then, once the driver is gone, the policy's refusal
/// as the error, and only after all of those the clean end.
async fn next_event(
    from_driver: &mut mpsc::Receiver<Delivered>,
    control: &Mutex<DeliverControl>,
) -> Result<Option<SrtEvent>> {
    let next = match from_driver.try_recv() {
        Ok(item) => Some(item),
        Err(mpsc::error::TryRecvError::Empty) => {
            if let Some(event) = lock(control).take_event() {
                return Ok(Some(event));
            }
            from_driver.recv().await
        }
        Err(mpsc::error::TryRecvError::Disconnected) => None,
    };
    match next {
        Some(Delivered::Event(event)) => Ok(Some(event)),
        None => {
            let mut held = lock(control);
            if let Some(event) = held.take_event() {
                return Ok(Some(event));
            }
            held.refusal
                .take()
                .map_or(Ok(None), |e| Err(Error::Damage(e)))
        }
    }
}

/// What the delivery channel could not carry, held beside it so that nothing the application
/// must learn is lost to a full channel: a coalesced report for the dropped payloads, the
/// first damage report that found the channel full, and the policy's refusal, which ends the
/// stream as an error and is never queued behind payloads.
#[derive(Debug, Default)]
struct DeliverControl {
    dropped_run: u64,
    first_dropped_ordinal: u64,
    delivered_ordinal: u64,
    held_damage: Option<Damage>,
    refusal: Option<DamageError>,
}

impl DeliverControl {
    fn take_event(&mut self) -> Option<SrtEvent> {
        if let Some(damage) = self.held_damage.take() {
            return Some(SrtEvent::Damage(damage));
        }
        if self.dropped_run > 0 {
            self.dropped_run = 0;
            return Some(SrtEvent::Damage(
                Damage::new(
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "SRT payloads dropped, delivery channel full",
                )
                .with_ordinal(self.first_dropped_ordinal),
            ));
        }
        None
    }

    fn hold(&mut self, damage: Damage) {
        if self.held_damage.is_none() {
            self.held_damage = Some(damage);
            return;
        }
        if self.dropped_run == 0 {
            self.first_dropped_ordinal = self.delivered_ordinal;
        }
        self.dropped_run += 1;
    }
}

/// Floor on how soon [`Driver::poll_timeout`] may ask to be woken: never a
/// deadline in the past, and a 1 ms minimum cannot spin (it matches tokio's
/// timer granularity).
const MIN_WAKE: Duration = Duration::from_millis(1);
/// The listener's own bounds, chosen by the caller of [`SrtListener::bind`] through
/// [`IoConfig::listener`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListenerLimits {
    /// Upper bound on concurrently in-progress handshakes, and on remembered CONCLUSION
    /// responses (one per recently accepted source address). Every new source address that sends
    /// an INDUCTION allocates an entry; without a cap a flood of (possibly spoofed) handshake
    /// packets exhausts memory before any of them times out.
    pub max_pending: usize,
    /// How often accept drives pending-handshake expiry and retransmits, independent of receive
    /// activity.
    pub pending_tick: Duration,
    /// How often the SYN-cookie key is replaced (§4.3.1.1 buckets the cookie's time input to one
    /// minute).
    pub cookie_key_rotation: Duration,
    /// How long an accepted connection's CONCLUSION response is remembered so a repeated
    /// CONCLUSION (the response was lost) can be answered again.
    pub recent_accept_ttl: Duration,
}

// Release and pacing both live in [`crate::link::Link`]: §5.1.2 paces DATA packets only, so
// control feedback is never queued behind a not-yet-due DATA packet, and the pacing slot is the
// link's own `next_deadline_us`. The driver here only writes what the link hands it.

/// Per-connection counters for datagrams a bounded internal channel dropped
/// because it was full (item 4) — this adapter's own internal backpressure,
/// distinct from wire-level loss ARQ/TLPKTDROP already account for. Shared
/// (via `Arc`) between a [`Driver`] and the [`SrtSocket`] handle so
/// [`SrtSocket::stats`] reads live counts, not a snapshot frozen at spawn.
#[derive(Debug, Default)]
struct Counters {
    control: Mutex<DeliverControl>,
    damage_coalesced: AtomicU64,
    rx_dropped: AtomicU64,
    deliver_dropped: AtomicU64,
    late_dropped: AtomicU64,
    too_late_dropped: AtomicU64,
    rx_oversize: AtomicU64,
}

/// A snapshot of one connection's `Counters`, returned by
/// [`SrtSocket::stats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SocketStats {
    /// Inbound datagrams dropped because the per-connection ingress channel
    /// was full (the peer sent faster than this connection's driver task
    /// could drain).
    pub rx_dropped: u64,
    /// TSBPD-released payloads dropped because the application wasn't
    /// calling [`SrtSocket::recv`] fast enough to keep the delivery channel
    /// from filling.
    pub deliver_dropped: u64,
    /// Damage reports that found the delivery channel full while another was already held
    /// for the application: their count is this, the first is delivered, none is silent.
    pub damage_coalesced: u64,
    /// DATA packets ignored because they were not ahead of the delivery
    /// cursor: duplicates, retransmissions of what was already delivered or
    /// given up on, and stale sequence numbers (never staged).
    pub late_dropped: u64,
    /// Sequence numbers the TSBPD scheduler gave up on: packets that arrived
    /// after their play time by more than the too-late threshold, and gaps
    /// skipped as unrecoverable when the next buffered packet reached its
    /// play time (§4.6, too-late packet drop). Each one is a delivered
    /// stream's payload that no retransmission can recover.
    pub too_late_dropped: u64,
    /// Datagrams larger than [`IoConfig::max_datagram`], dropped rather than
    /// truncated.
    pub rx_oversize: u64,
}

// ===========================================================================
// SrtSocket — a handle to an established SRT connection
// ===========================================================================

/// One payload on its way to the driver task, with the instant the application handed it over:
/// its wire timestamp is that instant, however long it then waits in the queue.
struct Outgoing {
    payload: Bytes,
    handed_over_at: Instant,
}

/// What [`SrtSocket::spawn`] needs to build one connection's engines and
/// driver task.
struct ConnParams {
    udp: Arc<UdpSocket>,
    peer_addr: std::net::SocketAddr,
    rx: mpsc::Receiver<Bytes>,
    stats: Arc<Counters>,
    route_cleanup: RouteCleanup,
    forwarder_guard: TaskGuard,
    /// For a listener-accepted connection: keeps the listener's tasks (and so
    /// its socket) alive for as long as this connection is.
    life: Option<Arc<ListenerLife>>,
    /// [`IoConfig::read_idle`] for this connection.
    read_idle: Duration,
    /// [`IoConfig::write`] for this connection.
    write: Duration,
    our_initial_seq: u32,
    peer_initial_seq: u32,
    peer_socket_id: u32,
    /// The instant the handshake began: the origin of every timestamp this connection puts on the
    /// wire, handshake or data, and of `T_NOW` below.
    epoch: Instant,
    /// `TsbpdTimeBase` (§4.5.1.1, rule 12): `T_NOW - HSREQ_TIMESTAMP`, with `T_NOW` measured from
    /// `epoch` — so the negation of the peer's handshake timestamp when `epoch` is the instant
    /// that handshake packet arrived.
    tsbpd_time_base: i64,
    /// Everything the handshake settled, as the sans-IO link takes it.
    negotiated: crate::handshake_sm::NegotiatedParams,
    /// The caller's decision about each damage report.
    damage_policy: DamagePolicy,
    /// KM Refresh thresholds (§6.1.6, key rotation packet counts).
    crypto_thresholds: crate::km_refresh::KmRefreshThresholds,
    cadence: LinkCadence,
    close: CloseTimings,
    arq: crate::arq::ArqBounds,
    drift_window: NonZeroU32,
    send_channel_capacity: NonZeroUsize,
    deliver_channel_capacity: NonZeroUsize,
    max_bw: MaxBwConfig,
    handshake: Duration,
    key_refresh_seed: Vec<u8>,
}

/// A handle to an established SRT connection over UDP.
///
/// Created by [`SrtSocket::connect`] (caller role) or
/// [`SrtListener::accept`] (listener role). The protocol itself runs on a
/// background [`tokio`] task the handle owns; [`send`](Self::send) enqueues an
/// application payload and [`recv`](Self::recv) awaits a delivered one.
/// Dropping the handle sends the peer a SHUTDOWN (§3.2.7) and aborts the
/// driver task.
#[derive(Debug)]
pub struct SrtSocket {
    peer_addr: std::net::SocketAddr,
    /// Application payloads flowing to the driver task for transmission.
    to_driver: mpsc::Sender<Outgoing>,
    /// TSBPD/ARQ-delivered payloads and damage reports flowing back from the
    /// driver task, in delivery order.
    from_driver: mpsc::Receiver<Delivered>,
    /// Damage reports received ahead of a payload the caller asked for with
    /// [`SrtSocket::recv`], held for [`SrtSocket::next_damage`].
    pending_damage: VecDeque<Damage>,
    /// The driver task; joined by [`Self::close`] and detached on drop after a close request.
    driver: Option<tokio::task::JoinHandle<()>>,
    stats: Arc<Counters>,
    /// The connection's socket, for the receive-buffer query.
    udp: Arc<UdpSocket>,
    /// Signals the graceful close, independent of the data channel's backpressure.
    close_tx: mpsc::Sender<()>,
    /// Set by the driver when a close linger expires with packets still unacknowledged.
    close_damage: Arc<std::sync::Mutex<Option<Damage>>>,
    /// Keeps a listener's background tasks alive while this accepted
    /// connection is; `None` for a [`connect`](Self::connect)ed caller.
    _life: Option<Arc<ListenerLife>>,
}

impl SrtSocket {
    /// Connect to a remote SRT peer as a Caller.
    ///
    /// # Encryption
    /// With `crypto` set in the [`HandshakeConfig`], the adapter negotiates
    /// keys in the handshake and encrypts outgoing / decrypts incoming data
    /// packets (AES-CTR, draft section 6) on this connection.
    ///
    /// # Errors
    /// [`Error::Rejected`] carries the peer's [`RejectionReason`];
    /// [`Error::HandshakeTimedOut`] means the peer never answered within the
    /// handshake budget; [`Error::Handshake`] wraps an engine failure with the
    /// stage it happened in.
    pub async fn connect<A: tokio::net::ToSocketAddrs>(
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let peer = bounded(
            config.io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, None),
        )
        .await?;
        let unspecified = if peer.is_ipv4() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
        };
        let local = std::net::SocketAddr::new(unspecified, 0);
        Self::connect_from(local, peer, config).await
    }

    /// Connect from a specific local address.
    ///
    /// # Encryption
    /// Like [`Self::connect`], negotiates and applies payload encryption when
    /// `crypto` is set in the [`HandshakeConfig`].
    pub async fn connect_from<A: tokio::net::ToSocketAddrs>(
        local_addr: std::net::SocketAddr,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let socket = bounded(config.io.timeouts.connect, "bind", async {
            bind_socket(local_addr, &config.udp)
        })
        .await?;
        Self::connect_from_socket(socket, remote_addr, config).await
    }

    /// Like [`Self::connect_from`], but takes an already-bound UDP socket
    /// instead of binding one. The socket's own local address is used as the
    /// connection's local endpoint, which lets a caller hold the port from
    /// bind to use and avoid a bind/read/drop/rebind race.
    ///
    /// # Errors
    /// Same as [`Self::connect_from`].
    pub async fn connect_from_socket<A: tokio::net::ToSocketAddrs>(
        socket: tokio::net::UdpSocket,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            damage_policy,
            ..
        } = config;
        io.validate()?;
        let max_datagram = io.max_datagram;
        let local_addr = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let peer = bounded(
            io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, Some(local_addr)),
        )
        .await?;
        let socket = Arc::new(socket);

        // Both this Caller's own Socket ID and its ISN must be freshly
        // generated per connection, not carried over from `config` (whose
        // `initial_seq_number` a caller may leave at its `0` default) —
        // `draft-sharabayko-srt-01` §3/§4.3.1.1 expects both random, and a
        // fixed or predictable pair lets an off-path party that knows the
        // 4-tuple guess a live connection's wire identifiers outright.
        let own_socket_id = random_socket_id()?;
        let mut config = config;
        config.initial_seq_number = random_isn()?;
        let mut hs = CallerHandshake::new(own_socket_id, config.clone());

        let epoch = Instant::now();
        hs.set_elapsed(epoch.elapsed());
        let induction = hs.start().map_err(|e| handshake_err("caller start", e))?;
        send_bounded(
            &socket,
            &induction,
            peer,
            io.timeouts.write,
            "send induction",
        )
        .await?;

        // Re-send an unanswered request every `IoConfig::cadence`
        // (each tick hands the engine its own elapsed time), and give up at
        // `IoConfig::handshake` whatever the retry budget says.
        let tick_period = io.cadence.handshake_retransmit;
        let mut ticker = tokio::time::interval_at(Instant::now() + tick_period, tick_period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let deadline = Instant::now() + io.timeouts.handshake;
        let mut scratch = vec![0u8; max_datagram + 1];
        // The handshake loop has no `SocketStats` yet; oversize datagrams are
        // simply ignored (the real peer retransmits).
        let hs_oversize = AtomicU64::new(0);

        loop {
            enum Event {
                Datagram(Bytes, std::net::SocketAddr),
                Oversize,
                Tick,
                Deadline,
            }
            let event = tokio::select! {
                r = recv_datagram(&socket, &mut scratch, max_datagram, &hs_oversize) => {
                    match r.map_err(|e| io_err("recv hs", e))? {
                        Some((bytes, src)) => Event::Datagram(bytes, src),
                        None => Event::Oversize,
                    }
                }
                _ = ticker.tick() => Event::Tick,
                _ = tokio::time::sleep_until(deadline) => Event::Deadline,
            };

            let (outputs, received) = match event {
                Event::Deadline => {
                    return Err(Error::HandshakeTimedOut {
                        stage: "caller connect",
                    });
                }
                Event::Oversize => continue,
                Event::Tick => {
                    hs.set_elapsed(epoch.elapsed());
                    (hs.tick(tick_period), None)
                }
                Event::Datagram(bytes, src) => {
                    // A packet from anyone but the peer we're connecting to
                    // (some unrelated traffic that happened to land on this
                    // freshly bound port) must not fail the connect — ignore
                    // it and keep waiting for the real peer.
                    if src != peer {
                        continue;
                    }
                    // Likewise, a packet that isn't a well-formed Handshake
                    // control packet right now (a stray Keep-Alive, a
                    // resent/duplicate reply, garbage) must not fail the
                    // connect either — only a genuine handshake rejection or
                    // timeout does that.
                    hs.set_elapsed(epoch.elapsed());
                    let Ok(outputs) = hs.feed_bytes(&bytes) else {
                        continue;
                    };
                    (outputs, Some(bytes))
                }
            };

            for outcome in outputs {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        send_bounded(&socket, &bytes, peer, io.timeouts.write, "send hs").await?;
                    }
                    HandshakeOutput::Connected(params) => {
                        // `Connected` only ever comes out of `feed_bytes`, so
                        // the datagram that completed the handshake is still
                        // in `buf`. The peer's ISN (seeds ARQ/TSBPD sequence
                        // tracking) and handshake timestamp (seeds the TSBPD
                        // time base, rule 12) are carried in those bytes; the
                        // peer's SRT Socket ID (the wire `dest_socket_id`
                        // for every outgoing packet) is the negotiated
                        // `params.peer_socket_id` — the two ids are unrelated
                        // values (§3).
                        //
                        // `peer_handshake` errors (rather than defaulting to
                        // 0) if the very bytes that just drove the handshake
                        // state machine to `Connected` fail to re-parse as a
                        // Handshake control packet — an internal
                        // inconsistency. A silent `0` fallback would be
                        // indistinguishable from a genuine ISN of 0 and would
                        // seed ARQ/TSBPD sequence tracking wrong for the life
                        // of the connection.
                        let received = received.ok_or(Error::InvalidField(InvalidField::new(
                            "handshake",
                            "Connected without a received datagram",
                        )))?;
                        let peer_hs = peer_handshake(&received)?;
                        return Self::established(
                            socket,
                            peer,
                            config.initial_seq_number,
                            &params,
                            peer_hs,
                            epoch,
                            max_datagram,
                            &io,
                            damage_policy,
                        );
                    }
                    HandshakeOutput::Rejected(reason) => return Err(Error::Rejected(reason)),
                    HandshakeOutput::TimedOut => {
                        return Err(Error::HandshakeTimedOut {
                            stage: "caller retransmit budget",
                        });
                    }
                }
            }
        }
    }

    /// Wire up a connected socket from a completed handshake (Caller or
    /// Rendezvous): a dedicated-socket forwarder feeding the same
    /// `Driver::rx` path a listener-accepted connection uses (issue #1029),
    /// seeded from the peer's ISN and handshake timestamp (TSBPD rule 12).
    fn established(
        socket: Arc<UdpSocket>,
        peer: std::net::SocketAddr,
        our_initial_seq: u32,
        params: &handshake_sm::NegotiatedParams,
        peer_hs: PeerHandshake,
        epoch: Instant,
        max_datagram: usize,
        io: &IoConfig,
        damage_policy: DamagePolicy,
    ) -> Result<SrtSocket> {
        // This socket is exclusively this connection's own (bound fresh by
        // the connect/rendezvous call, never shared) - no demux table needed.
        let stats = Arc::new(Counters::default());
        let (rx, forwarder) = spawn_dedicated_socket_forwarder(
            Arc::clone(&socket),
            peer,
            Arc::clone(&stats),
            max_datagram,
            io.channels.rx,
        );
        Ok(SrtSocket::spawn(ConnParams {
            udp: socket,
            peer_addr: peer,
            rx,
            stats,
            route_cleanup: RouteCleanup(None),
            forwarder_guard: TaskGuard(Some(forwarder)),
            life: None,
            read_idle: io.timeouts.read_idle,
            write: io.timeouts.write,
            our_initial_seq,
            peer_initial_seq: peer_hs.initial_seq_number,
            peer_socket_id: params.peer_socket_id,
            epoch,
            tsbpd_time_base: tsbpd_time_base_at(epoch, Instant::now(), peer_hs.timestamp_us),
            negotiated: params.clone(),
            damage_policy,
            crypto_thresholds: io.km_refresh_thresholds,
            cadence: io.cadence,
            close: io.close,
            arq: io.arq,
            drift_window: NonZeroU32::new(io.drift_sample_count)
                .ok_or_else(|| Error::invalid_config("drift_sample_count", "must be at least 1"))?,
            send_channel_capacity: io.channels.send,
            deliver_channel_capacity: io.channels.deliver,
            max_bw: io.max_bw,
            handshake: io.timeouts.handshake,
            key_refresh_seed: random_seed()?,
        }))
    }

    /// Establish a connection with a peer in **Rendezvous** mode
    /// (`draft-sharabayko-srt-01` §4.3.2): both sides bind a known local port
    /// and send to each other's address at the same time, so neither is
    /// Caller or Listener; the cookie contest picks Initiator / Responder.
    /// Runs the sans-IO [`crate::rendezvous::RendezvousHandshake`] over a UDP
    /// socket bound to `local_addr` (its port must be the one the peer targets).
    ///
    /// # Errors
    /// [`Error::Rejected`] carries the peer's [`RejectionReason`];
    /// [`Error::HandshakeTimedOut`] means the peer never completed the
    /// exchange within the handshake budget.
    pub async fn rendezvous<A: tokio::net::ToSocketAddrs>(
        local_addr: std::net::SocketAddr,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let socket = bounded(config.io.timeouts.connect, "bind", async {
            bind_socket(local_addr, &config.udp)
        })
        .await?;
        Self::rendezvous_from_socket(socket, remote_addr, config).await
    }

    /// Like [`Self::rendezvous`], but takes an already-bound UDP socket
    /// instead of binding one. The socket's own local address is used as the
    /// connection's local endpoint, which lets a caller hold the port from
    /// bind to use and avoid a bind/read/drop/rebind race.
    ///
    /// # Errors
    /// Same as [`Self::rendezvous`].
    pub async fn rendezvous_from_socket<A: tokio::net::ToSocketAddrs>(
        socket: tokio::net::UdpSocket,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            damage_policy,
            ..
        } = config;
        io.validate()?;
        let max_datagram = io.max_datagram;
        let local_addr = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let peer = bounded(
            io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, Some(local_addr)),
        )
        .await?;
        let socket = Arc::new(socket);

        // Fresh per-connection Socket ID, ISN and cookie (a zero cookie is
        // never drawn: it is the "no cookie yet" value on the wire).
        let own_socket_id = random_socket_id()?;
        let mut config = config;
        config.initial_seq_number = random_isn()?;
        let mut own_cookie = random_u32()?;
        while own_cookie == 0 {
            own_cookie = random_u32()?;
        }
        let mut hs =
            crate::rendezvous::RendezvousHandshake::new(own_socket_id, own_cookie, config.clone());
        let epoch = Instant::now();
        hs.set_elapsed(epoch.elapsed());
        let first = hs
            .start()
            .map_err(|e| handshake_err("rendezvous start", e))?;
        send_bounded(&socket, &first, peer, io.timeouts.write, "send waveahand").await?;

        let tick_period = io.cadence.handshake_retransmit;
        let mut ticker = tokio::time::interval_at(Instant::now() + tick_period, tick_period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let deadline = Instant::now() + io.timeouts.handshake;
        let mut scratch = vec![0u8; max_datagram + 1];
        let hs_oversize = AtomicU64::new(0);
        // The newest Handshake packet the peer sent: every one carries the
        // peer's ISN, and the freshest timestamp seeds the TSBPD time base.
        // (A Responder promoted to Connected by a data packet, recovery
        // rule 3, completes on a non-handshake datagram.)
        let mut last_peer_hs: Option<PeerHandshake> = None;

        loop {
            enum Event {
                Datagram(Bytes, std::net::SocketAddr),
                Oversize,
                Tick,
                Deadline,
            }
            let event = tokio::select! {
                r = recv_datagram(&socket, &mut scratch, max_datagram, &hs_oversize) => {
                    match r.map_err(|e| io_err("recv hs", e))? {
                        Some((bytes, src)) => Event::Datagram(bytes, src),
                        None => Event::Oversize,
                    }
                }
                _ = ticker.tick() => Event::Tick,
                _ = tokio::time::sleep_until(deadline) => Event::Deadline,
            };

            let outputs = match event {
                Event::Deadline => {
                    return Err(Error::HandshakeTimedOut {
                        stage: "rendezvous connect",
                    });
                }
                Event::Oversize => continue,
                Event::Tick => {
                    hs.set_elapsed(epoch.elapsed());
                    hs.tick(tick_period)
                }
                Event::Datagram(bytes, src) => {
                    if src != peer {
                        continue;
                    }
                    hs.set_elapsed(epoch.elapsed());
                    match SrtPacket::parse(&bytes) {
                        Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) => {
                            let fed = hs.feed_bytes(&bytes);
                            if hs.peer_socket_id() == Some(hp.srt_socket_id) {
                                last_peer_hs = Some(PeerHandshake {
                                    initial_seq_number: hp.initial_seq_number,
                                    timestamp_us: hp.timestamp.value(),
                                });
                            }
                            match fed {
                                Ok(o) => o,
                                Err(_) => continue,
                            }
                        }
                        // A data packet before we are Connected: missing-
                        // packet recovery rule 3 (a Responder stuck in
                        // Initiated is promoted; anything else is a no-op).
                        Ok(SrtPacket::Data(_)) => match hs.on_recovery_trigger() {
                            Ok(o) => o,
                            Err(_) => continue,
                        },
                        // Any other control packet is fed straight to the
                        // engine, which applies the same recovery rule.
                        Ok(SrtPacket::Control(c)) => match hs.feed(&c) {
                            Ok(o) => o,
                            Err(_) => continue,
                        },
                        Err(_) => continue,
                    }
                }
            };

            for outcome in outputs {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        send_bounded(&socket, &bytes, peer, io.timeouts.write, "send hs").await?;
                    }
                    HandshakeOutput::Connected(params) => {
                        let peer_hs =
                            last_peer_hs.ok_or(Error::InvalidField(InvalidField::new(
                                "handshake",
                                "Connected without having received a peer Handshake packet",
                            )))?;
                        return Self::established(
                            socket,
                            peer,
                            config.initial_seq_number,
                            &params,
                            peer_hs,
                            epoch,
                            max_datagram,
                            &io,
                            damage_policy,
                        );
                    }
                    HandshakeOutput::Rejected(reason) => return Err(Error::Rejected(reason)),
                    HandshakeOutput::TimedOut => {
                        return Err(Error::HandshakeTimedOut {
                            stage: "rendezvous retransmit budget",
                        });
                    }
                }
            }
        }
    }

    /// Build the engine state, spawn its background driver task, and return
    /// the [`SrtSocket`] handle wired to it.
    fn spawn(p: ConnParams) -> Self {
        let (to_driver, app_out) = mpsc::channel::<Outgoing>(p.send_channel_capacity.get());
        let (deliver, from_driver) = mpsc::channel::<Delivered>(p.deliver_channel_capacity.get());
        let (close_tx, close_rx) = mpsc::channel::<()>(1);

        let udp = Arc::clone(&p.udp);
        let peer_addr = p.peer_addr;
        let stats = Arc::clone(&p.stats);
        let life = p.life.clone();
        let close_damage = Arc::new(std::sync::Mutex::new(None));
        let epoch = p.epoch;
        let mut driver = Driver::new(epoch, p, deliver);
        driver.close_rx = close_rx;
        driver.close_keepalive = Some(close_tx.clone());
        driver.close_damage = Arc::clone(&close_damage);
        let handle = tokio::spawn(driver.run(app_out));

        SrtSocket {
            peer_addr,
            to_driver,
            from_driver,
            pending_damage: VecDeque::new(),
            driver: Some(handle),
            stats,
            udp,
            close_tx,
            close_damage,
            _life: life,
        }
    }

    /// Enqueue a payload for transmission to the peer.
    ///
    /// Returns once the payload is handed to the driver task — actual
    /// transmission, ACK/NAK handling, and retransmission all happen on that
    /// task. Waits (applying backpressure) while the sender already holds a
    /// full flow window of unacknowledged packets or the hand-off queue is
    /// full. Fails only if the driver task has stopped (peer shut down, went
    /// silent, or a connection error).
    pub async fn send(&mut self, payload: &[u8]) -> Result<()> {
        self.send_bytes(Bytes::copy_from_slice(payload)).await
    }

    /// Like [`send`](Self::send) but takes ownership of an already-built
    /// [`Bytes`], so the hand-off to the driver task does not copy it.
    pub async fn send_bytes(&mut self, payload: Bytes) -> Result<()> {
        let handed_over_at = Instant::now();
        let outgoing = Outgoing {
            payload,
            handed_over_at,
        };
        self.to_driver.send(outgoing).await.map_err(|_| Error::Io {
            kind: std::io::ErrorKind::BrokenPipe,
            context: "send",
        })
    }

    /// Close this connection after every handed-over packet has been acknowledged, or the
    /// caller's [`CloseTimings`] bound has expired. Returns the damage report when the linger
    /// expired with packets still unacknowledged; the same report travels through
    /// [`Self::recv_event`]. Sending SHUTDOWN and ending the driver are waited for before this
    /// returns.
    ///
    /// # Errors
    /// [`Error::Io`] when the driver task can no longer be reached or it failed.
    pub async fn close(&mut self) -> Result<Option<Damage>> {
        if let Some(handle) = self.driver.take() {
            let _ = self.close_tx.send(()).await;
            handle
                .await
                .map_err(|_| Error::io(std::io::ErrorKind::Other, "srt close"))?;
        }
        let damage = self
            .close_damage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Ok(damage)
    }

    /// The peer's socket address.
    pub fn peer_addr(&self) -> std::net::SocketAddr {
        self.peer_addr
    }

    /// Receive the next item in delivery order: a payload or a damage report.
    ///
    /// Returns `None` once the peer has shut down (or the driver task has
    /// stopped) and no further items will arrive. The caller's
    /// [`DamagePolicy`] failing a report (`Fail`) ends the connection here
    /// with [`Error::Damage`] carrying the same report.
    pub async fn recv_event(&mut self) -> Result<Option<SrtEvent>> {
        next_event(&mut self.from_driver, &self.stats.control).await
    }

    /// Receive the next payload, waiting until one is available.
    /// Returns `None` once the peer has shut down (or the driver task has
    /// stopped) and no further payloads will arrive.
    ///
    /// Damage reports that arrive before the next payload are held (they are
    /// not dropped): drain them with [`Self::next_damage`], or use
    /// [`Self::recv_event`] to see both in order.
    pub async fn recv(&mut self) -> Result<Option<Bytes>> {
        loop {
            match self.recv_event().await? {
                Some(SrtEvent::Payload(payload)) => return Ok(Some(payload)),
                Some(SrtEvent::Damage(damage)) => self.pending_damage.push_back(damage),
                None => return Ok(None),
            }
        }
    }

    /// The next damage report already received by a [`Self::recv`] call.
    pub fn next_damage(&mut self) -> Option<Damage> {
        self.pending_damage.pop_front()
    }

    /// The receive buffer the kernel granted this connection's socket
    /// (`SO_RCVBUF`), in bytes; see [`SrtListener::recv_buffer_size`] for why
    /// it can differ from what was requested. For a connection accepted from a
    /// listener this is the listener's socket.
    ///
    /// # Errors
    /// [`Error::Io`] when the socket option cannot be read.
    pub fn recv_buffer_size(&self) -> Result<usize> {
        udp_bind::recv_buffer_size(&*self.udp).map_err(|e| io_err("recv_buffer_size", e))
    }

    /// A snapshot of this connection's internal-backpressure drop counters
    /// (item 4) — datagrams or delivered payloads this adapter's own bounded
    /// channels dropped because they were full, not wire-level loss.
    pub fn stats(&self) -> SocketStats {
        SocketStats {
            rx_dropped: self.stats.rx_dropped.load(Ordering::Relaxed),
            deliver_dropped: self.stats.deliver_dropped.load(Ordering::Relaxed),
            damage_coalesced: self.stats.damage_coalesced.load(Ordering::Relaxed),
            late_dropped: self.stats.late_dropped.load(Ordering::Relaxed),
            too_late_dropped: self.stats.too_late_dropped.load(Ordering::Relaxed),
            rx_oversize: self.stats.rx_oversize.load(Ordering::Relaxed),
        }
    }
}

impl Drop for SrtSocket {
    fn drop(&mut self) {
        if self.driver.is_some() {
            let _ = self.close_tx.try_send(());
        }
    }
}

// ===========================================================================
// Driver — the per-connection background task
// ===========================================================================

/// The engine state driven by one connection's background task. The protocol itself is
/// [`crate::link::Link`]: this owns the socket, the inbound channel and the application
/// hand-off, and runs the RX / app-send / next-deadline select loop in [`Driver::run`].
struct Driver {
    udp: Arc<UdpSocket>,
    peer_addr: std::net::SocketAddr,
    peer_socket_id: u32,
    /// Shared with the [`SrtSocket`] handle (for [`SrtSocket::stats`]) and
    /// whichever task feeds `rx` (the dedicated forwarder, or the listener's
    /// routing pump via its `RouteEntry`), so a drop on either side of that
    /// channel is counted in the one place the application can read it.
    stats: Arc<Counters>,

    // Inbound datagrams for *this* connection only (issue #1029). Fed by
    // exactly one upstream demultiplexer: a per-connection forwarder task
    // reading a dedicated socket ([`SrtSocket::connect_from`]), or the
    // [`SrtListener`]'s single shared-socket routing pump. Never
    // `udp.recv_from` directly — that would race every other task reading
    // the same socket for whichever datagram arrives next, handing some of
    // this connection's own traffic to a different connection (or the
    // listener's own accept loop) at random. Bounded (item 4): a peer that
    // floods faster than this task's tick loop drains gets its excess
    // datagrams dropped, not buffered without bound.
    rx: mpsc::Receiver<Bytes>,
    // For a listener-accepted connection: removes this connection's entry
    // from the shared route table on drop — including on `SrtSocket::Drop`'s
    // task abort, not only a normal `run()` return (see [`RouteCleanup`]).
    // Holds `None` for a `SrtSocket::connect`ed connection (no shared table).
    _route_cleanup: RouteCleanup,
    // For a `SrtSocket::connect`ed connection: aborts the dedicated-socket
    // forwarder task on drop, so it stops holding the local UDP port open
    // (see [`TaskGuard`]). `None` for a listener-accepted connection (no
    // per-connection forwarder — the listener's routing pump outlives it).
    _forwarder_guard: TaskGuard,

    /// The connection's protocol state: handshake-settled engines, ARQ, TSBPD, pacing and the
    /// payload cipher, all driven by datagrams and `now_us`.
    link: Link,
    // Absolute time the last datagram (of any kind, valid or not) was
    // received from the peer — the basis for the peer-idle timeout below.
    last_rx_at: Instant,
    // The instant the link's own epoch names, so `now_us` derives from the wall clock it started
    // from rather than from each call.
    epoch: Instant,

    // Delivered payloads (and damage reports) flowing back to the
    // application handle. Bounded (item 4): see [`DELIVER_CHANNEL_CAPACITY`].
    deliver: mpsc::Sender<Delivered>,

    /// The caller's decision about each damage report: [`crate::link::Link`] applies it, and
    /// says here whether it ended the connection.
    stopped: bool,

    /// Longest silence from the peer before the connection ends
    /// ([`IoConfig::read_idle`]).
    read_idle: Duration,
    /// Longest a single `send_to` may take ([`IoConfig::write`]).
    write_timeout: Duration,
    /// How long a close drains unacknowledged packets before reporting damage.
    close_linger: CloseTimings,
    /// A close request from the handle, independent of payload backpressure.
    close_rx: mpsc::Receiver<()>,
    /// Keeps the request channel open: a closed channel would masquerade as a close request.
    close_keepalive: Option<mpsc::Sender<()>>,
    /// Set when the linger expires with packets still unacknowledged.
    close_damage: Arc<std::sync::Mutex<Option<Damage>>>,
    /// [`LinkCadence::keepalive`]: how long the run loop may sleep when the link names no deadline.
    keepalive: Duration,

    /// Test hook: counts `tick_engines` calls, so a test can prove the run
    /// loop wakes at deadlines rather than on a fixed tick.
    #[cfg(test)]
    tick_counter: Option<Arc<AtomicU64>>,
}

impl Driver {
    fn new(epoch: Instant, p: ConnParams, deliver: mpsc::Sender<Delivered>) -> Self {
        #[cfg(test)]
        let link_epoch = LinkInstant::ZERO;
        #[cfg(not(test))]
        let link_epoch = now_epoch();
        let setup = LinkSetup::new(p.negotiated.clone(), p.peer_initial_seq, 0)
            .with_time_base_us(p.tsbpd_time_base);
        let settled_handshake = HandshakeConfig::new(
            p.negotiated.latency,
            p.negotiated.mtu,
            p.negotiated.max_flow_window_size,
            p.cadence.handshake_retransmit,
            0,
        );
        let params = CallerParams::new(
            settled_handshake,
            p.negotiated.own_socket_id,
            p.our_initial_seq,
            LinkTimers {
                cadence: p.cadence,
                handshake_timeout: p.handshake,
                read_idle: p.read_idle,
            },
            p.arq,
            p.key_refresh_seed,
            p.drift_window,
        )
        .with_damage_policy(p.damage_policy.clone())
        .with_max_bw(p.max_bw)
        .with_km_refresh_thresholds(p.crypto_thresholds);
        let mut link = Link::new(link_epoch, &setup, &params);
        let concluded_at = Instant::now();
        link.start_idle_clock(LinkInstant::from_micros(
            link_epoch.as_micros().saturating_add(
                u64::try_from(concluded_at.saturating_duration_since(epoch).as_micros())
                    .unwrap_or(u64::MAX),
            ),
        ));
        let (close_tx, close_rx) = mpsc::channel(1);
        Driver {
            udp: p.udp,
            peer_addr: p.peer_addr,
            peer_socket_id: p.peer_socket_id,
            stats: p.stats,
            rx: p.rx,
            _route_cleanup: p.route_cleanup,
            _forwarder_guard: p.forwarder_guard,
            link,
            last_rx_at: concluded_at,
            epoch,
            deliver,
            stopped: false,
            read_idle: p.read_idle,
            write_timeout: p.write,
            close_linger: p.close,
            close_rx,
            close_keepalive: Some(close_tx),
            close_damage: Arc::new(std::sync::Mutex::new(None)),
            keepalive: p.cadence.keepalive,
            #[cfg(test)]
            tick_counter: None,
        }
    }

    /// The next instant at which this connection must act without any inbound
    /// event: the next Full ACK / NAK, the next TSBPD release (or too-late
    /// skip), the Keep-Alive when idle, the peer-idle expiry and the next
    /// pacing slot. Never in the past (floored at [`MIN_WAKE`]).
    fn poll_timeout(&self) -> Option<Instant> {
        let now = Instant::now();
        self.link
            .next_deadline(self.link_now(now))
            .map(|at| {
                self.epoch
                    + Duration::from_micros(
                        at.as_micros().saturating_sub(self.link.epoch().as_micros()),
                    )
            })
            .map(|at| at.max(now + MIN_WAKE))
    }

    /// The link's clock reading at `now`: its epoch plus the time since the connection began.
    fn link_now(&self, now: Instant) -> LinkInstant {
        LinkInstant::from_micros(
            self.link.epoch().as_micros().saturating_add(
                u64::try_from(now.saturating_duration_since(self.epoch).as_micros())
                    .unwrap_or(u64::MAX),
            ),
        )
    }

    /// Hand every payload the application already queued to the link before a close arms its
    /// deadline. `SrtSocket::send` returns once a payload is in that queue, so dropping any of
    /// them here would lose a tail the caller was told had been sent.
    fn drain_app_out(&mut self, app_out: &mut mpsc::Receiver<Outgoing>) {
        while let Ok(outgoing) = app_out.try_recv() {
            let handed_over_at = self.link_now(outgoing.handed_over_at);
            self.link.send(&outgoing.payload, handed_over_at);
        }
    }

    /// Arm a close from a request already taken from the channel or one still queued on it, so
    /// an exit chosen by another select arm cannot lose the tail.
    fn arm_close(
        &mut self,
        app_out: &mut mpsc::Receiver<Outgoing>,
        app_open: &mut bool,
        close_deadline: &mut Option<Instant>,
        request_seen: bool,
    ) -> bool {
        if !request_seen && self.close_rx.try_recv().is_err() {
            return false;
        }
        *app_open = false;
        self.drain_app_out(app_out);
        close_deadline.get_or_insert(Instant::now() + self.close_linger.linger);
        true
    }

    /// Report packets left unacknowledged when a close ends for any reason.
    fn report_close_damage(&mut self) {
        let unacked = self.link.buffered_count();
        if unacked == 0 {
            return;
        }
        let damage = crate::damage::dropped_before_delivery(
            "SRT close left packets unacknowledged",
            u64::try_from(unacked).unwrap_or(u64::MAX),
        );
        if let Ok(mut slot) = self.close_damage.lock() {
            *slot = Some(damage.clone());
        }
        self.deliver(crate::link::Delivered::from_items(vec![
            crate::link::DeliveredItem::Damage(damage),
        ]));
    }

    /// The select loop: socket RX, application-send, and a periodic engine
    /// tick — the tick arm is what keeps retransmit/ACK/NAK progressing when
    /// neither peer is actively sending application data.
    async fn run(mut self, mut app_out: mpsc::Receiver<Outgoing>) {
        let mut app_open = true;
        let mut close_deadline: Option<Instant> = None;

        loop {
            let now = Instant::now();
            let engine_at = self.poll_timeout().unwrap_or(now + self.keepalive);
            let wake_at = close_deadline.map_or(engine_at, |deadline| deadline.min(engine_at));
            let accept_app_data =
                app_open && close_deadline.is_none() && self.link.send_window_open();

            tokio::select! {
                biased;
                maybe = self.close_rx.recv() => {
                    if maybe.is_some() {
                        self.arm_close(
                            &mut app_out,
                            &mut app_open,
                            &mut close_deadline,
                            true,
                        );
                    }
                }
                maybe = app_out.recv(), if accept_app_data => {
                    match maybe {
                        Some(outgoing) => {
                            let handed_over_at = self.link_now(outgoing.handed_over_at);
                            self.link.send(&outgoing.payload, handed_over_at);
                        }
                        None => {
                            self.arm_close(
                                &mut app_out,
                                &mut app_open,
                                &mut close_deadline,
                                true,
                            );
                        }
                    }
                }
                maybe = self.rx.recv() => {
                    match maybe {
                        Some(bytes) => self.ingress(bytes),
                        None => {
                            self.arm_close(
                                &mut app_out,
                                &mut app_open,
                                &mut close_deadline,
                                false,
                            );
                            if close_deadline.is_some() {
                                self.report_close_damage();
                            }
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(wake_at) => {}
            }

            let now = self.link_now(Instant::now());
            let mut sent = Vec::new();
            let delivered = self.link.poll_io(now, &mut sent);
            self.deliver(delivered);
            #[cfg(test)]
            if let Some(counter) = &self.tick_counter {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            if self.flush_outbound(sent).await.is_err() {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
            if self.peer_idle(Instant::now()) {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
            if close_deadline.is_some_and(|deadline| {
                self.link.buffered_count() == 0 || Instant::now() >= deadline
            }) {
                self.report_close_damage();
                break;
            }
            if self.link.is_ended() || self.stopped {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
        }
        if close_deadline.is_some()
            && !self.link.is_ended()
            && let Some(buf) = shutdown_datagram(
                self.peer_socket_id,
                Instant::now().saturating_duration_since(self.epoch),
            )
        {
            let _ = send_bounded(&self.udp, &buf, self.peer_addr, self.write_timeout, "send").await;
        }
    }

    /// Hand one datagram from the peer to the link at the current instant and deliver what it
    /// released. The datagram's allocation is handed over, so a payload reaches the application
    /// as a view into it.
    fn ingress(&mut self, bytes: Bytes) {
        self.last_rx_at = Instant::now();
        let now = self.link_now(self.last_rx_at);
        let delivered = self.link.on_owned_datagram(Vec::from(bytes), now);
        self.deliver(delivered);
    }

    /// Hand what the link delivered to the application handle, in order. A
    /// policy-refused report ends the connection with [`Error::Damage`] carrying
    /// the same report.
    fn deliver(&mut self, delivered: crate::link::Delivered) {
        self.flush_held();
        for item in delivered.into_items() {
            match item {
                crate::link::DeliveredItem::Payload(payload) => {
                    let (datagram, start) = payload.into_parts();
                    let event = SrtEvent::Payload(Bytes::from(datagram).slice(start..));
                    if self.deliver.try_send(Delivered::Event(event)).is_err() {
                        self.stats.deliver_dropped.fetch_add(1, Ordering::Relaxed);
                        let mut control = lock(&self.stats.control);
                        if control.dropped_run == 0 {
                            control.first_dropped_ordinal = control.delivered_ordinal;
                        }
                        control.dropped_run += 1;
                    }
                    lock(&self.stats.control).delivered_ordinal += 1;
                }
                crate::link::DeliveredItem::Damage(damage) => {
                    if let Err(refused) = self
                        .deliver
                        .try_send(Delivered::Event(SrtEvent::Damage(damage)))
                    {
                        let Delivered::Event(event) = refused.into_inner();
                        if let SrtEvent::Damage(damage) = event {
                            let mut control = lock(&self.stats.control);
                            if control.held_damage.is_some() {
                                self.stats.damage_coalesced.fetch_add(1, Ordering::Relaxed);
                            }
                            control.hold(damage);
                        }
                    }
                }
                crate::link::DeliveredItem::Refused(error) => {
                    self.stopped = true;
                    lock(&self.stats.control).refusal = Some(error);
                }
                crate::link::DeliveredItem::Ended(_) => {}
            }
        }
        self.flush_held();
    }

    fn flush_held(&mut self) {
        loop {
            let Some(event) = lock(&self.stats.control).take_event() else {
                return;
            };
            if let Err(refused) = self.deliver.try_send(Delivered::Event(event)) {
                let Delivered::Event(event) = refused.into_inner();
                let mut control = lock(&self.stats.control);
                match event {
                    SrtEvent::Damage(damage) if control.held_damage.is_none() => {
                        control.held_damage = Some(damage);
                    }
                    _ => control.dropped_run += 1,
                }
                return;
            }
        }
    }

    /// No packet at all has arrived from the peer for [`IoConfig::read_idle`].
    fn peer_idle(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_rx_at) >= self.read_idle
    }

    /// Write every datagram the link handed over, in order.
    async fn flush_outbound(&mut self, sent: Vec<Vec<u8>>) -> Result<()> {
        for bytes in sent {
            send_bounded(
                &self.udp,
                &bytes,
                self.peer_addr,
                self.write_timeout,
                "send",
            )
            .await?;
        }
        Ok(())
    }
}

/// The clock reading a fresh link starts at in a host build: a link treats it as an opaque reading it
/// only ever subtracts its own epoch from, so the monotonic clock since the standard epoch serves,
/// and it keeps every link's wire timestamps on the scale libsrt and the other hosts use. A test
/// starts at zero and names instants as offsets from `Driver::epoch`.
#[cfg(not(test))]
fn now_epoch() -> LinkInstant {
    LinkInstant::after_epoch(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

/// Spawn the forwarder task for a connection with its own **dedicated,
/// unshared** socket (a [`SrtSocket::connect`]ed caller): reads that socket
/// directly (no demux table needed — nothing else ever reads it) and
/// forwards only datagrams from `peer`, matching the filtering
/// `Driver::run`'s old direct-`recv_from` arm used to do inline (issue
/// #1029; see the module doc on [`SrtListener`] for the shared-socket case,
/// which needs actual demultiplexing, not just this filter).
///
/// Returns the receiver the [`Driver`] reads plus the task's own
/// [`tokio::task::JoinHandle`] — the caller must abort it (via
/// [`TaskGuard`]) once the connection ends, or this loop keeps the socket's
/// local port bound forever (item 3): dropping the `Driver`'s `Arc<UdpSocket>`
/// reference alone does not stop this task, which holds its own clone and
/// stays parked in `recv_from` waiting for a datagram that may never come.
fn spawn_dedicated_socket_forwarder(
    udp: Arc<UdpSocket>,
    peer: std::net::SocketAddr,
    stats: Arc<Counters>,
    max_datagram: usize,
    rx_channel_capacity: NonZeroUsize,
) -> (mpsc::Receiver<Bytes>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(rx_channel_capacity.get());
    let handle = tokio::spawn(async move {
        let mut scratch = vec![0u8; max_datagram + 1];
        loop {
            match recv_datagram(&udp, &mut scratch, max_datagram, &stats.rx_oversize).await {
                Ok(Some((bytes, src))) if src == peer => {
                    if tx.try_send(bytes).is_err() {
                        if tx.is_closed() {
                            break; // Driver is gone.
                        }
                        // Full — the driver isn't draining fast enough; drop
                        // this datagram rather than buffer without bound
                        // (item 4) and count it.
                        stats.rx_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(_) => {} // datagram from another peer, or oversize (counted); ignore.
                Err(_) => break,
            }
        }
    });
    (rx, handle)
}

// ===========================================================================
// SrtListener
// ===========================================================================

/// An SRT listener that accepts incoming Caller connections.
///
/// # One socket, many connections (issue #1029)
///
/// Every connection this listener accepts shares its single bound socket —
/// unlike [`SrtSocket::connect`], which binds a fresh, unshared socket per
/// connection. `recv_from` on a shared socket delivers each datagram to
/// whichever waiting caller happens to be polled next, *not* whichever
/// caller the datagram is actually addressed to: if both this listener's own
/// `accept` loop and one or more accepted connections' driver tasks each
/// called `recv_from` on the same socket, a datagram belonging to one
/// connection could be handed to a completely different one (which would
/// then just discard it as foreign), silently losing it for its rightful
/// recipient. So exactly one task ever calls `recv_from` on `udp`: the
/// routing pump spawned once in [`SrtListener::bind`]. It demultiplexes the
/// way libsrt does (item 2, draft §4.3.1): a Destination Socket ID of `0`
/// (every handshake packet this crate's Caller ever sends, per the
/// `dest_socket_id` fix in `caller.rs`) always means "not yet an established
/// connection" and goes to `unrouted_rx` (`accept`'s own input); any other ID
/// must match an entry in `routes` *and* that entry's accepted source
/// address, or the datagram is dropped — a stray packet naming an ID that was
/// never accepted (or accepted from a different address) has nowhere
/// legitimate to go.
///
/// A repeated CONCLUSION from an already-accepted Caller (its copy of our
/// response was lost) carries Destination Socket ID `0` too, so it reaches
/// the listener's background task, which answers it again — no one has to be
/// polling [`accept`](Self::accept) for that.
///
/// # Lifetime (defect 3)
///
/// Handshakes advance in a tracked background task, not inside
/// [`accept`](Self::accept); the routing pump is a second tracked task. Both end
/// on a [`CancellationToken`], fired when the last of {this handle, every
/// accepted [`SrtSocket`]} is dropped — so an idle listener releases its UDP
/// port the moment the handle is dropped, while connections it already
/// accepted keep being routed until they too are gone.
pub struct SrtListener {
    /// Held only so its `Drop` (cancel the tasks) runs with the handle.
    _life: Arc<ListenerLife>,
    local: std::net::SocketAddr,
    udp: Arc<UdpSocket>,
    accepted: mpsc::Receiver<Result<SrtSocket>>,
    /// Shared demux table (see [`RouteTable`]); the core and the routing pump
    /// hold the same `Arc`. Read by tests only.
    #[cfg(test)]
    routes: RouteTable,
    unrouted_dropped: Arc<AtomicU64>,
    overflow_dropped: Arc<AtomicU64>,
    send_errors: Arc<AtomicU64>,
}

/// Owns the listener's background tasks. Dropped when the last of the
/// [`SrtListener`] handle and every accepted [`SrtSocket`] is gone; that
/// cancels the tasks, which closes the UDP socket.
#[derive(Debug)]
struct ListenerLife {
    cancel: CancellationToken,
    tasks: TaskTracker,
}

impl Drop for ListenerLife {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.close();
    }
}

/// The listener's handshake state, driven by one tracked background task
/// ([`ListenerCore::run`]).
struct ListenerCore {
    udp: Arc<UdpSocket>,
    config: HandshakeConfig,
    io: IoConfig,
    /// The caller's decision about each damage report, inherited by every
    /// connection this listener accepts.
    damage_policy: DamagePolicy,
    /// Per-listener 128-bit key for [`derive_cookie`] (`draft-sharabayko-srt-01`
    /// §4.3.1.1: "a cookie that is crafted based on host, port and current
    /// time"), drawn from the OS at [`SrtListener::bind`] and rotated every
    /// [`ListenerLimits::cookie_key_rotation`], so a cookie is neither shared across listeners
    /// nor valid for the life of the process.
    cookie_keys: CookieKeys,
    pending: std::collections::HashMap<std::net::SocketAddr, PendingListener>,
    outbound_queue: std::collections::HashMap<std::net::SocketAddr, VecDeque<Vec<u8>>>,
    /// CONCLUSION responses of recently accepted connections, by source
    /// address, so a repeated CONCLUSION can be answered again (see
    /// [`RecentAccept`]).
    recent_accepts: std::collections::HashMap<std::net::SocketAddr, RecentAccept>,
    /// Shared demux table the routing pump task consults for every inbound
    /// datagram; `drain_completed` registers a new entry for each freshly
    /// accepted connection.
    routes: RouteTable,
    /// Datagrams the routing pump could not match to any entry in `routes`
    /// — candidate new-connection (handshake) traffic. Bounded (item 4): see
    /// [`ChannelCapacities::unrouted`].
    unrouted_rx: mpsc::Receiver<(std::net::SocketAddr, Bytes)>,
    /// Weak, so the core never keeps the listener alive: a connection is only
    /// handed over while a handle (or another connection) still holds the
    /// `Arc`.
    life: std::sync::Weak<ListenerLife>,
    /// Finished handshakes, for [`SrtListener::accept`].
    accepted_tx: mpsc::Sender<Result<SrtSocket>>,
    /// Connections dropped because `accepted_tx` was full.
    overflow_dropped: Arc<AtomicU64>,
    /// Send failures met while answering peers (counted, never queued: they
    /// must not compete with finished connections for `accepted_tx` slots).
    send_errors: Arc<AtomicU64>,
    /// `false` once the handle is gone: no new handshakes are served, but the
    /// task keeps draining `unrouted_rx` so the routing pump (which accepted
    /// connections still depend on) is never starved into exiting.
    accepting: bool,
    /// When `tick_pending` last ran: the basis of [`ListenerCore::poll_timeout`].
    last_pending_tick: Instant,
}

/// The listener's SYN-cookie key and when it was drawn. A stateless INDUCTION
/// answer stores no per-peer cookie, so the CONCLUSION is validated against
/// the current key and the one it replaced: a handshake that began just
/// before a rotation still completes.
struct CookieKeys {
    current: u128,
    previous: Option<u128>,
    drawn_at: Instant,
    rotation: Duration,
}

impl CookieKeys {
    fn new(now: Instant, rotation: Duration) -> Result<Self> {
        Ok(CookieKeys {
            current: random_u128()?,
            previous: None,
            drawn_at: now,
            rotation,
        })
    }

    fn current(&self) -> u128 {
        self.current
    }

    /// Every key a CONCLUSION-phase cookie may have been issued under: the
    /// current one and the one it replaced on the last rotation.
    fn acceptable(&self) -> impl Iterator<Item = u128> + Clone + '_ {
        core::iter::once(self.current).chain(self.previous)
    }

    /// Replace the key once it is [`ListenerLimits::cookie_key_rotation`] old. Returns whether
    /// it did. A failing OS random source keeps the old key (and is retried on
    /// the next call) rather than ending the listener.
    fn rotate_if_due(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.drawn_at) < self.rotation {
            return false;
        }
        match random_u128() {
            Ok(key) => {
                self.previous = Some(self.current);
                self.current = key;
                self.drawn_at = now;
                true
            }
            Err(_) => false,
        }
    }
}

impl core::fmt::Debug for CookieKeys {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CookieKeys")
            .field("current", &format_args!("<redacted>"))
            .field("drawn_at", &self.drawn_at)
            .finish()
    }
}

impl core::fmt::Debug for ListenerCore {
    // Manual: the cookie key must never reach a log via `{:?}` (#1142).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ListenerCore")
            .field("local_addr", &self.udp.local_addr().ok())
            .field("cookie_keys", &self.cookie_keys)
            .field("pending", &self.pending.len())
            .field("recent_accepts", &self.recent_accepts.len())
            .finish_non_exhaustive()
    }
}

impl core::fmt::Debug for SrtListener {
    // Manual: only the address — the cookie key lives in `ListenerCore`,
    // which is never printed from here (#1142).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SrtListener")
            .field("local_addr", &self.local)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct PendingListener {
    handshake: ListenerHandshake,
    params: Option<HandshakeOutput>,
    /// The peer's ISN, extracted from the INDUCTION handshake packet.
    peer_initial_seq: u32,
    /// The `Timestamp` of the peer's CONCLUSION, which seeds the TSBPD time
    /// base (§4.5.1.1: `TsbpdTimeBase = T_NOW - HSREQ_TIMESTAMP`).
    peer_timestamp_us: u32,
    /// When that CONCLUSION arrived: `T_NOW` of the same formula, hence the
    /// connection epoch (not the later moment `accept` happens to hand the
    /// connection over).
    concluded_at: Option<Instant>,
    /// When this entry was created: the instant the connection started, the
    /// epoch every handshake and data timestamp counts from.
    created_at: Instant,
    /// The last handshake datagram this entry produced — on completion, the
    /// CONCLUSION response a lost-response retransmit must be answered with.
    last_response: Option<Vec<u8>>,
    /// This listener's own ISN for this connection, generated once when the
    /// entry was created and echoed back here (rather than re-read from
    /// `self.config` at completion) so it is guaranteed to be the exact
    /// value the [`ListenerHandshake`] was constructed with — see
    /// [`SrtListener::handle_datagram`].
    our_initial_seq: u32,
}

/// The CONCLUSION response of an accepted connection, kept for
/// [`ListenerLimits::recent_accept_ttl`] so that when the Caller repeats its CONCLUSION (our
/// response was lost, so it never saw the handshake finish) the identical
/// response is sent again — libsrt re-answers a repeated CONCLUSION the same
/// way. Without it the repeat reaches a listener that has already forgotten
/// the handshake, nothing is sent, and the Caller times out against a
/// connection the application is already using.
#[derive(Debug)]
struct RecentAccept {
    /// The Caller's SRT Socket ID — a repeat must carry the same one.
    peer_socket_id: u32,
    response: Vec<u8>,
    accepted_at: Instant,
}

impl SrtListener {
    /// Bind an SRT listener on `addr`.
    ///
    /// # Encryption
    /// A listener configured without a passphrase rejects any peer that asks
    /// for encryption (a Key Material extension or a non-zero `Encryption
    /// Field`). A listener configured with one negotiates keys and encrypts /
    /// decrypts the data path.
    pub async fn bind<A: tokio::net::ToSocketAddrs>(
        addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            udp,
            damage_policy,
        } = config;
        io.validate()?;
        let addrs = bounded(io.timeouts.connect, "resolve", resolve_all(addr)).await?;
        let socket = Arc::new(bind_first(&addrs, &udp)?);
        let local = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let routes: RouteTable = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let (unrouted_tx, unrouted_rx) = mpsc::channel(io.channels.unrouted.get());
        let (accepted_tx, accepted) = mpsc::channel(io.channels.accept.get());
        let unrouted_dropped = Arc::new(AtomicU64::new(0));
        let overflow_dropped = Arc::new(AtomicU64::new(0));
        let send_errors = Arc::new(AtomicU64::new(0));
        let life = Arc::new(ListenerLife {
            cancel: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });

        let core = ListenerCore {
            udp: Arc::clone(&socket),
            config,
            io,
            damage_policy,
            cookie_keys: CookieKeys::new(Instant::now(), io.listener.cookie_key_rotation)?,
            pending: std::collections::HashMap::new(),
            outbound_queue: std::collections::HashMap::new(),
            recent_accepts: std::collections::HashMap::new(),
            routes: Arc::clone(&routes),
            unrouted_rx,
            life: Arc::downgrade(&life),
            accepted_tx,
            overflow_dropped: Arc::clone(&overflow_dropped),
            send_errors: Arc::clone(&send_errors),
            accepting: true,
            last_pending_tick: Instant::now(),
        };
        life.tasks.spawn(routing_pump(
            Arc::clone(&socket),
            Arc::clone(&routes),
            unrouted_tx,
            Arc::clone(&unrouted_dropped),
            io.max_datagram,
            life.cancel.clone(),
        ));
        life.tasks.spawn(core.run(life.cancel.clone()));
        #[cfg(test)]
        let listener_routes = Arc::clone(&routes);
        #[cfg(test)]
        let _ = &listener_routes;
        Ok(SrtListener {
            _life: life,
            local,
            udp: socket,
            accepted,
            #[cfg(test)]
            routes: listener_routes,
            unrouted_dropped,
            overflow_dropped,
            send_errors,
        })
    }

    /// Datagrams dropped because the candidate-new-connection queue was full
    /// (item 4) — a handshake flood outrunning the listener's handshake task —
    /// or because they exceeded [`IoConfig::max_datagram`].
    pub fn unrouted_dropped(&self) -> u64 {
        self.unrouted_dropped.load(Ordering::Relaxed)
    }

    /// Connections that completed their handshake but were dropped because
    /// [`accept`](Self::accept) was not keeping up (the pending-accept queue
    /// holds 64); each dropped peer is sent a SHUTDOWN.
    pub fn accept_overflow_dropped(&self) -> u64 {
        self.overflow_dropped.load(Ordering::Relaxed)
    }

    /// Send failures the background task met while answering peers (for
    /// example an unreachable spoofed source). They are counted here and never
    /// surface from [`accept`](Self::accept), so a flood of them cannot displace
    /// finished connections or end an `accept` loop.
    pub fn send_errors(&self) -> u64 {
        self.send_errors.load(Ordering::Relaxed)
    }

    /// The receive buffer the kernel granted the listener's socket
    /// (`SO_RCVBUF`), in bytes. The kernel may grant less or more than
    /// [`UdpOptions::recv_buffer_bytes`] asked for (it clamps to a system
    /// maximum, and Linux doubles the request for its own bookkeeping), so a
    /// deployment checks this value rather than trusting the request.
    ///
    /// # Errors
    /// [`Error::Io`] when the socket option cannot be read.
    pub fn recv_buffer_size(&self) -> Result<usize> {
        udp_bind::recv_buffer_size(&*self.udp).map_err(|e| io_err("recv_buffer_size", e))
    }

    /// The local socket address the listener is bound to.
    pub fn local_addr(&self) -> Result<std::net::SocketAddr> {
        Ok(self.local)
    }

    /// Accept the next incoming SRT connection.
    ///
    /// Handshakes progress in the background whether or not this is being
    /// polled; this only waits for a finished one. Send errors met while
    /// answering peers are counted ([`send_errors`](Self::send_errors)), not
    /// returned.
    pub async fn accept(&mut self) -> Result<SrtSocket> {
        self.accepted.recv().await.unwrap_or(Err(Error::Io {
            kind: std::io::ErrorKind::BrokenPipe,
            context: "listener task ended",
        }))
    }
}

impl ListenerCore {
    /// Next instant a pending handshake needs a tick; `None` when nothing is
    /// pending (an idle listener has no timer at all).
    fn poll_timeout(&self) -> Option<Instant> {
        (self.accepting && !self.pending.is_empty())
            .then(|| self.last_pending_tick + self.io.listener.pending_tick)
    }

    /// The handshake task: answer unrouted datagrams, tick pending handshakes
    /// on a deadline, hand finished connections to [`SrtListener::accept`].
    async fn run(mut self, cancel: CancellationToken) {
        loop {
            while self.accepting
                && let Some(conn) = self.drain_completed()
            {
                match self.accepted_tx.try_send(conn) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_dropped)) => {
                        // Dropping the SrtSocket sends the peer a SHUTDOWN.
                        self.overflow_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        // The handle is gone but accepted connections may
                        // still be alive: stop serving new handshakes, keep
                        // draining so the routing pump keeps running.
                        self.accepting = false;
                        self.pending.clear();
                        self.outbound_queue.clear();
                    }
                }
            }
            let deadline = self.poll_timeout();
            tokio::select! {
                _ = cancel.cancelled() => return,
                r = self.unrouted_rx.recv() => match r {
                    Some((src, bytes)) => {
                        if !self.accepting {
                            continue;
                        }
                        // Cookie rotation no longer rides a tick: do it whenever a
                        // datagram arrives.
                        self.cookie_keys.rotate_if_due(Instant::now());
                        let _ = self.handle_datagram(src, &bytes);
                        // Raced against cancellation: a stuck send must not
                        // delay releasing the port by up to `io.timeouts.write`.
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            r = self.flush_for_peer(src) => self.count_send_error(r),
                        }
                    }
                    None => return,
                },
                _ = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.last_pending_tick = Instant::now();
                    self.tick_pending();
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        r = self.flush_all() => self.count_send_error(r),
                    }
                }
            }
        }
    }

    /// Count a send failure (one unreachable peer must neither end the
    /// listener nor reach `accept`).
    fn count_send_error(&self, r: Result<()>) {
        if r.is_err() {
            self.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Whether this listener has its own crypto config (feature-gated: with
    /// the `crypto` feature compiled out there is no such field, and the
    /// adapter can never accept an encrypted connection).
    fn local_crypto_enabled(&self) -> bool {
        #[cfg(feature = "crypto")]
        {
            self.config.crypto.is_some()
        }
        #[cfg(not(feature = "crypto"))]
        {
            false
        }
    }

    fn handle_datagram(&mut self, src: std::net::SocketAddr, bytes: &[u8]) -> Result<()> {
        let packet = SrtPacket::parse(bytes).map_err(|e| handshake_err("parse", e))?;

        let ctrl = match packet {
            SrtPacket::Control(c) => c,
            _ => return Ok(()),
        };

        // A repeated CONCLUSION from a Caller we already accepted means our
        // response never reached it: send the very same response again. A
        // fresh INDUCTION from the same address starts over instead.
        if let ControlPacket::Handshake(hp) = &ctrl {
            match hp.handshake_type {
                HandshakeType::Conclusion => {
                    if let Some(recent) = self.recent_accepts.get(&src)
                        && recent.peer_socket_id == hp.srt_socket_id
                        && recent.accepted_at.elapsed() < self.io.listener.recent_accept_ttl
                    {
                        let response = recent.response.clone();
                        self.outbound_queue
                            .entry(src)
                            .or_default()
                            .push_back(response);
                        return Ok(());
                    }
                }
                HandshakeType::Induction => {
                    self.recent_accepts.remove(&src);
                    // §4.3.1.1's SYN Cookie exists so an unverified Caller
                    // allocates nothing: answer, and keep no state (#2820).
                    return self.answer_induction(src, hp);
                }
                _ => {}
            }
        }

        // A listener without its own crypto config refuses a peer that asks
        // for encryption (a non-zero `Encryption Field` or a `KMREQ` bit),
        // since it has no passphrase to recover the SEK with. A listener that
        // does have crypto configured leaves this to the sans-IO engine, which
        // performs the Key Material exchange. (On an INDUCTION the extension
        // field is the legacy UDT socket-type value, not the Table 3 bitmask
        // — see `handshake_sm::INDUCTION_LEGACY_SOCKET_TYPE`.)
        if !self.local_crypto_enabled()
            && let ControlPacket::Handshake(hp) = &ctrl
        {
            let asks_cipher = hp.encryption_field != EncryptionField::NoEncryption;
            let asks_kmreq =
                hp.handshake_type == HandshakeType::Conclusion && hp.extension_field.kmreq();
            if asks_cipher || asks_kmreq {
                // Refuse before allocating handshake state for the
                // source; `own_socket_id` is 0 because no socket was ever
                // assigned to this refused connection.
                let rejection = build_encryption_rejection(hp, 0, &self.config)?;
                self.outbound_queue
                    .entry(src)
                    .or_default()
                    .push_back(rejection);
                self.pending.remove(&src);
                return Ok(());
            }
        }

        let is_new = !self.pending.contains_key(&src);

        if is_new {
            // Only a CONCLUSION that echoes a cookie this listener issued may
            // allocate anything: an INDUCTION was answered statelessly above,
            // so a flood of guessed or spoofed ones holds no slots (#2820).
            let ControlPacket::Handshake(hp) = &ctrl else {
                return Ok(());
            };
            if hp.handshake_type != HandshakeType::Conclusion {
                return Ok(());
            }
            let Some((own_socket_id, our_initial_seq)) =
                self.validated_conclusion_ids(src, hp.srt_socket_id, hp.syn_cookie)
            else {
                return Ok(());
            };
            // The cookie proves the round trip but the table is still bounded
            // against a flood of genuinely answered Callers.
            if self.pending.len() >= self.io.listener.max_pending {
                return Ok(());
            }
            let mut per_conn_config = self.config.clone();
            per_conn_config.initial_seq_number = our_initial_seq;
            let created_at = Instant::now();
            self.pending.insert(
                src,
                PendingListener {
                    handshake: ListenerHandshake::awaiting_conclusion(
                        own_socket_id,
                        hp.syn_cookie,
                        per_conn_config,
                    ),
                    params: None,
                    peer_initial_seq: hp.initial_seq_number,
                    peer_timestamp_us: 0,
                    concluded_at: None,
                    created_at,
                    last_response: None,
                    our_initial_seq,
                },
            );
        }

        let entry = self
            .pending
            .get_mut(&src)
            .ok_or(Error::InvalidField(InvalidField::new(
                "pending",
                "no pending entry",
            )))?;

        if let ControlPacket::Handshake(hp) = &ctrl
            && hp.handshake_type == HandshakeType::Conclusion
        {
            // The first CONCLUSION fixes the pair (a repeat must not move it).
            if entry.concluded_at.is_none() {
                entry.peer_timestamp_us = hp.timestamp.value();
                entry.concluded_at = Some(Instant::now());
            }
        }

        entry.handshake.set_elapsed(entry.created_at.elapsed());
        let outcomes = match entry.handshake.feed(&ctrl) {
            Ok(outcomes) => outcomes,
            Err(e) => {
                if is_new {
                    self.pending.remove(&src);
                }
                return Err(handshake_err("listener feed", e));
            }
        };

        for outcome in outcomes {
            match outcome {
                HandshakeOutput::Send(bytes) => {
                    entry.last_response = Some(bytes.clone());
                    self.outbound_queue.entry(src).or_default().push_back(bytes);
                }
                HandshakeOutput::Connected(negotiated) => {
                    entry.params = Some(HandshakeOutput::Connected(negotiated));
                }
                HandshakeOutput::Rejected(reason) => {
                    self.pending.remove(&src);
                    return Err(Error::Rejected(reason));
                }
                HandshakeOutput::TimedOut => {
                    self.pending.remove(&src);
                    return Err(Error::HandshakeTimedOut { stage: "listener" });
                }
            }
        }

        Ok(())
    }

    /// Answer an INDUCTION without retaining any per-peer state
    /// (`draft-sharabayko-srt-01` §4.3.1.1). The response is built by the same
    /// sans-IO machine the stateful path used, then dropped: the connection's
    /// Socket ID and ISN are re-derived from the same keyed inputs when a
    /// CONCLUSION proves the Caller received this answer (#2820).
    fn answer_induction(
        &mut self,
        src: std::net::SocketAddr,
        hp: &HandshakePacket<'_>,
    ) -> Result<()> {
        let time_bucket = unix_time_bucket();
        let secret = self.cookie_keys.current();
        let syn_cookie = derive_cookie(&src, hp.srt_socket_id, time_bucket, secret);
        let (own_socket_id, our_initial_seq) =
            self.connection_ids(&src, hp.srt_socket_id, time_bucket, secret);
        let mut per_conn_config = self.config.clone();
        per_conn_config.initial_seq_number = our_initial_seq;
        let mut handshake = ListenerHandshake::new(own_socket_id, syn_cookie, per_conn_config);
        for outcome in handshake.feed(&ControlPacket::Handshake(hp.clone()))? {
            if let HandshakeOutput::Send(bytes) = outcome {
                self.outbound_queue.entry(src).or_default().push_back(bytes);
            }
        }
        Ok(())
    }

    /// Validate a CONCLUSION's SYN Cookie against this listener's current and
    /// previous key, across the current and previous one-minute bucket, and
    /// return the `(own socket id, our ISN)` the stateless INDUCTION answer
    /// carried for that `(peer, bucket, key)`. `None` means no state may be
    /// allocated (§4.3.1.1).
    fn validated_conclusion_ids(
        &self,
        src: std::net::SocketAddr,
        caller_socket_id: u32,
        syn_cookie: u32,
    ) -> Option<(u32, u32)> {
        if syn_cookie == 0 {
            return None;
        }
        let origin = validate_cookie(
            &src,
            caller_socket_id,
            syn_cookie,
            unix_time_bucket(),
            self.cookie_keys.acceptable(),
        )?;
        Some(self.connection_ids(&src, caller_socket_id, origin.time_bucket, origin.secret))
    }

    /// This listener's per-connection Socket ID and ISN for a cookie issued
    /// over `(peer, caller socket id, time_bucket, secret)`, kept in libsrt's allocation
    /// range for the Socket ID (see [`MAX_SRT_SOCKET_ID`]).
    fn connection_ids(
        &self,
        peer: &std::net::SocketAddr,
        caller_socket_id: u32,
        time_bucket: u32,
        secret: u128,
    ) -> (u32, u32) {
        let (socket_id, initial_seq) =
            derive_listener_ids(peer, caller_socket_id, time_bucket, secret);
        (socket_id % MAX_SRT_SOCKET_ID + 1, initial_seq)
    }

    fn tick_pending(&mut self) {
        let mut to_remove = Vec::new();
        for (addr, entry) in self.pending.iter_mut() {
            entry.handshake.set_elapsed(entry.created_at.elapsed());
            for outcome in entry.handshake.tick(self.io.listener.pending_tick) {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        self.outbound_queue
                            .entry(*addr)
                            .or_default()
                            .push_back(bytes);
                    }
                    HandshakeOutput::TimedOut => {
                        to_remove.push(*addr);
                    }
                    _ => {}
                }
            }
        }
        for addr in to_remove {
            self.pending.remove(&addr);
            // A timed-out peer will never see another packet: drop its queued
            // handshake bytes too, so `outbound_queue` cannot grow per-source
            // without bound under a flood.
            self.outbound_queue.remove(&addr);
        }
        self.recent_accepts
            .retain(|_, r| r.accepted_at.elapsed() < self.io.listener.recent_accept_ttl);
    }

    /// Remember an accepted connection's CONCLUSION response (bounded: expired
    /// entries are reaped first, then the oldest is evicted if still full).
    fn remember_accept(&mut self, addr: std::net::SocketAddr, recent: RecentAccept) {
        self.recent_accepts
            .retain(|_, r| r.accepted_at.elapsed() < self.io.listener.recent_accept_ttl);
        if self.recent_accepts.len() >= self.io.listener.max_pending
            && let Some(oldest) = self
                .recent_accepts
                .iter()
                .min_by_key(|(_, r)| r.accepted_at)
                .map(|(a, _)| *a)
        {
            self.recent_accepts.remove(&oldest);
        }
        self.recent_accepts.insert(addr, recent);
    }

    fn drain_completed(&mut self) -> Option<Result<SrtSocket>> {
        // Every handle is gone: nothing may be handed over (the cancel token
        // ends this task right after).
        let life = self.life.upgrade()?;
        let addr = self
            .pending
            .iter()
            .find(|(_, p)| {
                p.params.is_some()
                    && matches!(p.handshake.state(), ListenerHandshakeState::Connected)
            })
            .map(|(addr, _)| *addr)?;

        let entry = self.pending.remove(&addr)?;
        // `Connected` entries always carry negotiated parameters, but a
        // missing one must not panic the accept loop.
        let Some(negotiated) = entry.handshake.negotiated() else {
            return Some(Err(Error::InvalidField(InvalidField::new(
                "listener handshake",
                "Connected without negotiated parameters",
            ))));
        };
        let peer_initial_seq = entry.peer_initial_seq;
        // The peer's negotiated SRT Socket ID (distinct from its ISN above).
        let peer_socket_id = negotiated.peer_socket_id;
        // This listener's own Socket ID for this connection — the value a
        // real peer's packets carry as `dest_socket_id` from here on, and so
        // the key the routing pump demultiplexes by (item 2; see
        // [`routing_pump`]).
        let own_socket_id = negotiated.own_socket_id;
        // The exact ISN this listener generated for `entry` at INDUCTION
        // time (`handle_datagram`) — not `self.config.initial_seq_number`,
        // which is the listener-wide template and no longer carries the
        // per-connection value once randomized.
        let our_initial_seq = entry.our_initial_seq;
        let concluded_at = entry.concluded_at.unwrap_or_else(Instant::now);
        let epoch = entry.created_at;
        let tsbpd_time_base = tsbpd_time_base_at(epoch, concluded_at, entry.peer_timestamp_us);
        let drift_window = NonZeroU32::new(self.io.drift_sample_count)?;

        if let Some(response) = entry.last_response.clone() {
            self.remember_accept(
                addr,
                RecentAccept {
                    peer_socket_id,
                    response,
                    accepted_at: concluded_at,
                },
            );
        }

        // Register this connection's own route in the shared demux table
        // (issue #1029) *before* handing off to its driver task — the
        // routing pump must never see a datagram naming this connection's
        // Socket ID land in `unrouted_rx` again once this connection exists.
        let (tx, rx) = mpsc::channel(self.io.channels.rx.get());
        let stats = Arc::new(Counters::default());
        lock(&self.routes).insert(
            own_socket_id,
            RouteEntry {
                addr,
                tx,
                stats: Arc::clone(&stats),
            },
        );

        // Share the listener's Arc<UdpSocket> with the connection's driver.
        let conn = SrtSocket::spawn(ConnParams {
            udp: Arc::clone(&self.udp),
            peer_addr: addr,
            rx,
            stats,
            route_cleanup: RouteCleanup(Some((own_socket_id, Arc::clone(&self.routes)))),
            forwarder_guard: TaskGuard(None),
            life: Some(life),
            read_idle: self.io.timeouts.read_idle,
            write: self.io.timeouts.write,
            our_initial_seq,
            peer_initial_seq,
            peer_socket_id,
            epoch,
            tsbpd_time_base,
            negotiated: negotiated.clone(),
            damage_policy: self.damage_policy.clone(),
            crypto_thresholds: self.io.km_refresh_thresholds,
            cadence: self.io.cadence,
            close: self.io.close,
            arq: self.io.arq,
            drift_window,
            send_channel_capacity: self.io.channels.send,
            deliver_channel_capacity: self.io.channels.deliver,
            max_bw: self.io.max_bw,
            handshake: self.io.timeouts.handshake,
            key_refresh_seed: random_seed().ok()?,
        });
        Some(Ok(conn))
    }

    /// Remove and return what is queued for `addr`: a queue is a staging area, so a source that
    /// is not pending keeps no entry once it is sent (or fails to be).
    fn take_queued(&mut self, addr: &std::net::SocketAddr) -> VecDeque<Vec<u8>> {
        self.outbound_queue.remove(addr).unwrap_or_default()
    }

    async fn flush_for_peer(&mut self, addr: std::net::SocketAddr) -> Result<()> {
        for bytes in self.take_queued(&addr) {
            send_bounded(&self.udp, &bytes, addr, self.io.timeouts.write, "send_to").await?;
        }
        Ok(())
    }

    async fn flush_all(&mut self) -> Result<()> {
        let addrs: Vec<std::net::SocketAddr> = self.outbound_queue.keys().copied().collect();
        for addr in addrs {
            self.flush_for_peer(addr).await?;
        }
        Ok(())
    }
}

/// The single task that ever calls `recv_from` on a [`SrtListener`]'s
/// shared socket, demultiplexing every datagram the way libsrt does (item 2,
/// draft §4.3.1): Destination Socket ID `0` always means "not yet
/// an established connection" and goes to `unrouted_tx` (`accept`'s own
/// input — every handshake packet this crate's Caller sends carries `0`
/// there, see `caller.rs`); any other ID must match a `routes` entry *and*
/// that entry's accepted source address, or the datagram is dropped — an ID
/// nothing accepted, or one accepted from a different address, has no
/// legitimate connection to reach. This is what makes it safe for the
/// listener's `accept` loop and every accepted connection's driver task to
/// run concurrently without racing each other for the same socket's
/// `recv_from`.
async fn routing_pump(
    udp: Arc<UdpSocket>,
    routes: RouteTable,
    unrouted_tx: mpsc::Sender<(std::net::SocketAddr, Bytes)>,
    unrouted_dropped: Arc<AtomicU64>,
    max_datagram: usize,
    cancel: CancellationToken,
) {
    let mut scratch = vec![0u8; max_datagram + 1];
    loop {
        let received = tokio::select! {
            _ = cancel.cancelled() => break,
            r = recv_datagram(&udp, &mut scratch, max_datagram, &unrouted_dropped) => r,
        };
        let (bytes, src) = match received {
            Ok(Some(v)) => v,
            Ok(None) => continue, // oversize: dropped and counted.
            Err(_) => break,      // socket error — end the pump.
        };
        match crate::packet::peek_dest_socket_id(&bytes) {
            Some(0) | None => {
                // `0` (candidate new connection) or too short to carry a
                // full header at all — either way, not a routable
                // established-connection packet; hand it to the handshake
                // task, which parses (and rejects malformed bytes) properly.
                if unrouted_tx.try_send((src, bytes)).is_err() {
                    if unrouted_tx.is_closed() {
                        // The handshake task is gone; nothing more this pump can do.
                        break;
                    }
                    unrouted_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Some(id) => {
                let route = lock(&routes).get(&id).cloned();
                // No `route` entry (no connection was ever accepted with
                // this ID), or one exists but from a different source
                // address, is never routed — spoofed-source packets
                // included.
                if let Some(entry) = route
                    && entry.addr == src
                    && entry.tx.try_send(bytes).is_err()
                    && !entry.tx.is_closed()
                {
                    // A closed channel would instead mean the
                    // connection's driver has already exited (it
                    // removes its own entry on the way out — see
                    // `RouteCleanup`), a benign race, not counted; a
                    // still-open-but-full channel is this connection's
                    // own backpressure (item 4).
                    entry.stats.rx_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

// ===========================================================================
// Helpers
// ===========================================================================

/// Builds a Handshake rejection packet (`Handshake Type` = `1000 + code`,
/// §4.3 Table 7) refusing an encryption request with
/// [`RejectionReason::Unsecure`] ("password required or unexpected", code
/// 1011) — the same wire shape `listener.rs` emits for its own rejections.
/// The adapter needs it because a peer can advertise encryption via the
/// `Encryption Field` / `KMREQ` flag bits without ever sending a Key Material
/// extension block for the engine to notice.
fn build_encryption_rejection(
    hp: &HandshakePacket<'_>,
    own_socket_id: u32,
    config: &HandshakeConfig,
) -> Result<Vec<u8>> {
    let hp_out = HandshakePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(hp.srt_socket_id),
        version: handshake_sm::HANDSHAKE_VERSION_5,
        encryption_field: EncryptionField::NoEncryption,
        extension_field: HandshakeExtensionFlags::new(0),
        initial_seq_number: 0,
        mtu: config.mtu,
        max_flow_window_size: config.max_flow_window_size,
        handshake_type: RejectionReason::Unsecure.to_handshake_type(),
        srt_socket_id: own_socket_id,
        syn_cookie: 0,
        peer_ip: config.local_ip,
        extensions: HandshakeExtensions(Vec::new()),
    };
    handshake_sm::build_bytes(hp_out)
}

/// Runs `fut` for at most `limit`; expiry is `Error::Io { kind: TimedOut, context }`.
async fn bounded<T>(
    limit: Duration,
    context: &'static str,
    fut: impl core::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| Error::Io {
            kind: std::io::ErrorKind::TimedOut,
            context,
        })?
}

/// `send_to` bounded by `limit` (the [`IoConfig::write`] timeout).
async fn send_bounded(
    udp: &UdpSocket,
    bytes: &[u8],
    to: std::net::SocketAddr,
    limit: Duration,
    context: &'static str,
) -> Result<()> {
    bounded(limit, context, async {
        udp.send_to(bytes, to)
            .await
            .map(|_| ())
            .map_err(|e| io_err(context, e))
    })
    .await
}

/// Maps an OS I/O failure to a structured [`Error::Io`], preserving the
/// `std::io::ErrorKind` (bind failures are then distinguishable from
/// mid-connection resets, etc.) and the call site that failed. `std::io::Error`
/// itself is not `Clone`/`Eq` (this crate's [`Error`] derives both), so only
/// its `kind()` is kept — see the `S4` release-audit finding.
/// Binds the one UDP socket of a connection or listener with the caller's
/// options and hands it to tokio.
fn bind_socket(addr: std::net::SocketAddr, options: &UdpOptions) -> Result<UdpSocket> {
    let socket = udp_bind::bind_udp(addr, options).map_err(|e| io_err("bind", e))?;
    UdpSocket::from_std(socket).map_err(|e| io_err("bind", e))
}

fn io_err(context: &'static str, e: std::io::Error) -> Error {
    Error::Io {
        kind: e.kind(),
        context,
    }
}

/// Wraps an engine/codec failure with the handshake stage it happened in,
/// keeping the underlying error as the source (r08-SRT-W12) rather than
/// flattening it to a generic invalid-field error.
fn handshake_err(stage: &'static str, source: Error) -> Error {
    Error::Handshake {
        stage,
        source: alloc::boxed::Box::new(source),
    }
}

/// Bits a `u64` must be shifted to occupy a `u128`'s high half.
mod ids;
use ids::*;

#[cfg(test)]
mod tests;
