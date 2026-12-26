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
//!   SHUTDOWN so it closes at once instead of waiting out its idle timeout. A
//!   received SHUTDOWN ends sending at once ([`SrtSocket::send`] fails) and
//!   receiving once every packet that arrived before it has been delivered at
//!   its play time (§4.5), at most one latency later; `recv` then returns
//!   `None`. A gap among them is reported as damage.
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
use tokio::sync::{mpsc, watch};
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
    /// Whether a connection that negotiated encryption refuses a DATA packet sent in the clear,
    /// reporting it as damage, rather than delivering it. Anyone who can forge the peer's address
    /// can send one.
    pub refuse_cleartext: bool,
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
        if self.listener.key_failures_per_peer == 0 {
            return Err(Error::invalid_config(
                "listener.key_failures_per_peer",
                rule,
            ));
        }
        if self.listener.key_failure_window.is_zero() {
            return Err(Error::invalid_config(
                "listener.key_failure_window",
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

    /// Refuse cleartext DATA on a connection that negotiated encryption (see
    /// [`Self::refuse_cleartext`]).
    #[must_use]
    pub fn with_cleartext_refused(mut self) -> Self {
        self.refuse_cleartext = true;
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
    /// Key derivations that did not open the caller's Key Material, for one peer (an IPv4
    /// address or an IPv6 /64) in one [`Self::key_failure_window`]. Each costs a PBKDF2 run, so
    /// this times that cost is what a peer with a wrong passphrase can make the listener spend.
    /// Past it a CONCLUSION of that peer that needs a new key gets no answer until the window
    /// ends; the caller's own retransmission asks again. Inside a peer one source address and
    /// port gets one failure, so callers behind one NAT keep their share. A key that opened its
    /// Key Material, or is known already, is not counted.
    pub key_failures_per_peer: usize,
    /// How long [`Self::key_failures_per_peer`] counts over.
    pub key_failure_window: Duration,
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
    send_dropped: AtomicU64,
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
    /// Packets this side sent and gave up on: not acknowledged after 1.25 times the latency, and
    /// at least one second, when newer data came (§4.6). The peer has played on without them.
    pub send_dropped: u64,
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
    refuse_cleartext: bool,
    handshake: Duration,
    key_refresh_seed: Vec<u8>,
}

/// A handle to an established SRT connection over UDP.
///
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

mod key_failures;
mod listener;
mod socket;

use key_failures::KeyFailures;

pub use listener::*;
pub use socket::*;

#[cfg(test)]
mod tests;
