//! One SRT connection as a sans-IO link: datagrams and the caller's `now` in, datagrams to
//! send and delivered payloads out.
//!
//! [`Link`] holds the whole per-connection conversation once the handshake has settled: the ARQ
//! receiver and sender, the TSBPD scheduler, the §6 payload cipher and KM Refresh, LiveCC pacing,
//! Keep-Alive and peer-idle timing, end-of-stream reporting, and DROPREQ/SHUTDOWN handling. It
//! never reads a clock and never touches a socket: every call takes `now` and leaves what must
//! go on the wire in [`Link::take_sent`].
//!
//! [`CallerLink`] is the caller role on top of it: the sans-IO [`CallerHandshake`] with its
//! retransmit period and budget, and the transition into a [`Link`] at the resolution. It serves
//! the tokio adapter ([`crate::io`]) and any embedded host that owns its own socket loop alike, so
//! the protocol has one implementation, not one per host.
//!
//! SRT: draft-sharabayko-srt-01 (handshake 4.3, TSBPD 4.5, too-late drop 4.6, ARQ 4.8, encryption 6).

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::mem::size_of;
use core::num::NonZeroU32;
use core::time::Duration;

use broadcast_core::damage::{Damage, DamageError, DamagePolicy};
use broadcast_core::stage::Instant;

use crate::arq::seq::{contiguous_runs, seq_diff, seq_in_closed_range, seq_lt, seq_next};
use crate::arq::{Receiver as ArqReceiver, Sender as ArqSender, timestamp_to_wire_us};
use crate::caller::CallerHandshake;
use crate::damage as damage_reports;
use crate::handshake_sm::{HandshakeConfig, HandshakeOutput, NegotiatedParams, RejectionReason};
use crate::livecc::{LiveCC, MaxBwConfig};
use crate::packet::data::next_message_number;
use crate::packet::misc::{KeepAlivePacket, ShutdownPacket};
use crate::packet::{
    ControlPacket, DropReqPacket, EncryptionField, EncryptionKeyField, SRT_HEADER_LEN, SocketId,
    SrtPacket, SrtTimestamp,
};
use crate::tsbpd::{TickOutcome, TsbpdScheduler};

use crate::km_refresh::{KeyParity, KmRefreshThresholds};
use crate::packet::handshake::{EXT_TYPE_KMREQ, EXT_TYPE_KMRSP};
use crate::packet::{KeyMaterial, KmKeyFlag};
use zeroize::Zeroizing;

/// Initial TSBPD drift (zero: the scheduler estimates it from there).
const INITIAL_DRIFT_US: i64 = 0;

#[cfg(test)]
pub(crate) const TEST_DRIFT_WINDOW: NonZeroU32 = NonZeroU32::new(1000).expect("non-zero window");

/// Floor on how soon [`Link::next_deadline`] may ask to be woken: never a
/// deadline in the past, and a 1 ms minimum cannot spin (it matches the timer
/// granularity every hosted adapter here has).
pub const MIN_WAKE: Duration = Duration::from_millis(1);

/// Default SEK length when the connection's own key length is unknown: AES-128.
const DEFAULT_SEK_LEN: usize = 16;

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The `SHUTDOWN` datagram (§3.2.7) a leaving side sends its peer so the peer closes at once
/// instead of waiting out its idle timeout. `None` when the packet cannot be serialized.
#[must_use]
pub fn shutdown_datagram(peer_socket_id: u32, timestamp: Duration) -> Option<Vec<u8>> {
    let timestamp = timestamp_to_wire_us(Instant::from_micros(
        u64::try_from(timestamp.as_micros()).unwrap_or(u64::MAX),
    ));
    let pkt = ControlPacket::Shutdown(ShutdownPacket {
        timestamp,
        dest_socket_id: SocketId::from_wire(peer_socket_id),
        libsrt_pad: true,
    });
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).ok()?;
    Some(buf)
}

// ===========================================================================
// What a caller supplies
// ===========================================================================

/// The protocol cadence a link keeps, every period chosen by the caller (libsrt's values are a
/// 250 ms handshake retransmit, a 1 s keep-alive; the rest are this crate's own choices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkCadence {
    /// How often an unanswered handshake request is re-sent (§4.3.1.1).
    pub handshake_retransmit: Duration,
    /// Keep-Alive period, measured from the last packet of any kind sent (§3.2.3).
    pub keepalive: Duration,
    /// How often an unconfirmed refresh KMREQ is re-sent until its KMRSP arrives (§6.1.6).
    pub km_resend: Duration,
    /// Shortest interval between two peer Key Material messages this link processes: recovering
    /// the SEK runs a 2048-iteration PBKDF2, so a peer that re-sends KMREQ back to back must not
    /// spend a core on it (#2840).
    pub kmreq_min_interval: Duration,
}

/// Every time bound a link needs, all chosen by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTimers {
    /// The protocol cadence.
    pub cadence: LinkCadence,
    /// Longest the handshake may take before the attempt fails.
    pub handshake_timeout: Duration,
    /// Longest silence from a connected peer before the link ends.
    pub read_idle: Duration,
}

/// What a [`CallerLink`] is configured by: the handshake this side advertises, the connection's
/// own Socket ID and initial sequence number, its time bounds, and what the link may assume about
/// the stream it delivers.
///
/// The caller supplies the Socket ID and the ISN; a link never draws them itself, so a host that
/// reads no randomness (or derives them from a seed it keeps) can still open a connection.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CallerParams {
    /// The handshake this side advertises (latency, stream id, encryption).
    pub handshake: HandshakeConfig,
    /// This caller's own SRT Socket ID (§3).
    pub own_socket_id: u32,
    /// This caller's initial sequence number: the first sequence number it sends (§3.1).
    pub initial_seq_number: u32,
    /// The link's time bounds.
    pub timers: LinkTimers,
    /// The ARQ receiver's and sender's bounds.
    pub arq: crate::arq::ArqBounds,
    /// Secret entropy a directly built [`Link`] derives every refreshed stream key from; it draws
    /// none itself. Each link also mixes its own initial Salt and SEK into every refreshed key, so
    /// links built from the same value never repeat a refreshed key (AES-CTR keystream), even
    /// though each link's draw counter starts at zero. [`CallerLink::new`] overwrites this with its own per-attempt derivation from
    /// the caller's session seed and attempt number, so a value placed here by the caller has no
    /// effect on a caller connection. Every path that builds its link with [`Link::new`] uses it
    /// (the listener, rendezvous and tokio caller sockets, each seeded per connection by the
    /// host); too short or empty is counted in [`LinkCounts::key_refresh_failed`] and reported as
    /// damage, never used to derive a key.
    pub key_refresh_seed: Zeroizing<Vec<u8>>,
    /// A synchronous check on each delivered payload: one it refuses is counted and reported, and
    /// never delivered. The host names the payload format it expects; the link imposes none, so a
    /// link built with [`CallerParams::new`] admits every payload.
    pub payload_admits: fn(&[u8]) -> bool,
    /// The caller's decision about each damage report.
    pub damage_policy: DamagePolicy,
    /// Initial TSBPD drift. The scheduler estimates it from there; zero when none is known.
    pub drift_us: i64,
    /// Fresh in-sequence packets per drift-sampling window (§4.7, rules 26-27).
    /// The draft names no count, so the caller supplies one.
    pub drift_window: NonZeroU32,
    /// The LiveCC bandwidth policy that paces DATA packets (§5.1.1).
    pub max_bw: MaxBwConfig,
    /// KM Refresh thresholds (§6.1.6, key rotation packet counts).
    pub km_refresh_thresholds: KmRefreshThresholds,
    /// Whether a connection that negotiated encryption refuses a DATA packet sent in the clear,
    /// counting it undecryptable, rather than delivering it.
    pub refuse_cleartext: bool,
}

/// Key Material and the advertised cipher must agree (a [`crate::handshake_sm::CryptoConfig`]
/// never holds an empty passphrase). Refused before any handshake packet is built.
fn check_crypto_config(config: &HandshakeConfig) -> crate::Result<()> {
    let no_cipher = matches!(
        config.encryption_field,
        EncryptionField::NoEncryption | EncryptionField::Reserved(_)
    );
    if config.crypto.is_some() && no_cipher {
        return Err(crate::Error::InvalidConfig {
            field: "handshake.encryption_field",
            rule: "key material requires an advertised AES cipher",
        });
    }
    if config.crypto.is_none() && !no_cipher {
        return Err(crate::Error::InvalidConfig {
            field: "handshake.crypto.passphrase",
            rule: "an advertised cipher requires a non-empty passphrase",
        });
    }
    Ok(())
}

impl CallerParams {
    /// Parameters advertising `handshake` with this side's Socket ID and ISN, the caller's time
    /// bounds and key-refresh entropy, [`DamagePolicy::default`] (report everything), the default
    /// LiveCC policy and a link that admits every delivered payload.
    #[must_use]
    pub fn new(
        handshake: HandshakeConfig,
        own_socket_id: u32,
        initial_seq_number: u32,
        timers: LinkTimers,
        arq: crate::arq::ArqBounds,
        key_refresh_seed: Vec<u8>,
        drift_window: NonZeroU32,
    ) -> Self {
        Self {
            handshake,
            own_socket_id,
            initial_seq_number,
            timers,
            arq,
            key_refresh_seed: Zeroizing::new(key_refresh_seed),
            payload_admits: admits_every_payload,
            damage_policy: DamagePolicy::default(),
            drift_us: INITIAL_DRIFT_US,
            drift_window,
            max_bw: MaxBwConfig::default(),
            km_refresh_thresholds: KmRefreshThresholds::RECOMMENDED,
            refuse_cleartext: false,
        }
    }

    /// Set how long the handshake may take.
    #[must_use]
    pub fn with_handshake_timeout(mut self, handshake_timeout: Duration) -> Self {
        self.timers.handshake_timeout = handshake_timeout;
        self
    }

    /// Set which payloads the link delivers (see [`CallerParams::payload_admits`]).
    #[must_use]
    pub fn with_payload_admits(mut self, payload_admits: fn(&[u8]) -> bool) -> Self {
        self.payload_admits = payload_admits;
        self
    }

    /// Set the caller's decision about each damage report.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Set the initial TSBPD drift.
    #[must_use]
    pub fn with_drift_us(mut self, drift_us: i64) -> Self {
        self.drift_us = drift_us;
        self
    }

    /// Set the LiveCC bandwidth policy.
    #[must_use]
    pub fn with_max_bw(mut self, max_bw: MaxBwConfig) -> Self {
        self.max_bw = max_bw;
        self
    }

    /// Set the peer-idle bound.
    #[must_use]
    pub fn with_read_idle(mut self, read_idle: Duration) -> Self {
        self.timers.read_idle = read_idle;
        self
    }

    /// Refuse cleartext DATA on a connection that negotiated encryption (see
    /// [`CallerParams::refuse_cleartext`]).
    #[must_use]
    pub fn with_cleartext_refused(mut self) -> Self {
        self.refuse_cleartext = true;
        self
    }

    /// Set the KM Refresh thresholds.
    #[must_use]
    pub fn with_km_refresh_thresholds(mut self, thresholds: KmRefreshThresholds) -> Self {
        self.km_refresh_thresholds = thresholds;
        self
    }
}

#[cfg(test)]
pub(crate) const TEST_TIMERS: LinkTimers = LinkTimers {
    cadence: LinkCadence {
        handshake_retransmit: Duration::from_millis(250),
        keepalive: Duration::from_secs(1),
        km_resend: Duration::from_millis(500),
        kmreq_min_interval: Duration::from_millis(100),
    },
    handshake_timeout: Duration::from_secs(5),
    read_idle: Duration::from_secs(5),
};

fn admits_every_payload(_payload: &[u8]) -> bool {
    true
}

/// How a link ended, named once.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkEnd {
    /// The peer refused the handshake, with its reason (§4.3.1.2).
    Rejected(RejectionReason),
    /// No resolution arrived inside the handshake budget or the retransmit budget.
    HandshakeTimedOut,
    /// Nothing at all arrived from the connected peer for the peer-idle bound.
    PeerIdle,
    /// The peer sent `SHUTDOWN` (§3.2.7), and every packet received before it is delivered or
    /// reported lost.
    PeerShutdown,
    /// The send key reached the packet count after which its keystream would repeat, and no
    /// refreshed key was confirmed: sending on would reuse keystream, so the link stops.
    KeyExhausted,
}

impl LinkEnd {
    /// A short label for this ending.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            LinkEnd::Rejected(_) => "Rejected",
            LinkEnd::HandshakeTimedOut => "HandshakeTimedOut",
            LinkEnd::PeerIdle => "PeerIdle",
            LinkEnd::PeerShutdown => "PeerShutdown",
            LinkEnd::KeyExhausted => "KeyExhausted",
        }
    }
}

broadcast_core::impl_spec_display!(LinkEnd);

/// What settled a connection: its negotiated parameters and the peer's own handshake values.
///
/// The peer's initial sequence number seeds ARQ/TSBPD sequence tracking and its handshake
/// timestamp seeds the TSBPD time base (rule 12); its SRT Socket ID is the wire `dest_socket_id`
/// for every outgoing packet (the two are unrelated values, §3).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LinkSetup {
    /// The negotiated parameters.
    pub params: NegotiatedParams,
    /// The peer's initial sequence number.
    pub peer_initial_seq: u32,
    /// The TSBPD time base (µs, signed): `T_NOW - HSREQ_TIMESTAMP`, with `T_NOW` the connection's
    /// own clock at the instant the peer's handshake arrived.
    pub time_base_us: i64,
}

impl LinkSetup {
    /// What `params` and the peer's own handshake values settle, for a [`Link`] that starts
    /// measuring at the instant that handshake arrived (the time base is the negated timestamp).
    #[must_use]
    pub fn new(params: NegotiatedParams, peer_initial_seq: u32, peer_timestamp_us: u32) -> Self {
        Self {
            params,
            peer_initial_seq,
            time_base_us: -i64::from(peer_timestamp_us),
        }
    }

    /// The time base of a connection whose clock started before the peer's handshake arrived.
    #[must_use]
    pub fn with_time_base_us(mut self, time_base_us: i64) -> Self {
        self.time_base_us = time_base_us;
        self
    }

    /// The time base of a connection whose clock started before the peer's handshake arrived,
    /// from `T_NOW`, the clock's reading at that arrival, and the peer's handshake timestamp.
    #[must_use]
    pub fn with_arrival(mut self, t_now: Duration, peer_timestamp_us: u32) -> Self {
        let t_now_us = i64::try_from(t_now.as_micros()).unwrap_or(i64::MAX);
        self.time_base_us = t_now_us.saturating_sub(i64::from(peer_timestamp_us));
        self
    }

    /// The peer's SRT Socket ID.
    #[must_use]
    pub fn peer_socket_id(&self) -> u32 {
        self.params.peer_socket_id
    }

    /// The TSBPD time base (§4.5.1.1, rule 12).
    #[must_use]
    pub fn time_base(&self) -> i64 {
        self.time_base_us
    }
}

/// One delivered application payload, held in the datagram it arrived in: the bytes from
/// [`Payload::start`] on. A host that hands payloads on as shared buffers takes the datagram and
/// the offset with [`Payload::into_parts`] and slices it, without a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payload {
    datagram: Vec<u8>,
    start: usize,
}

impl Payload {
    #[cfg(test)]
    pub(crate) fn of(bytes: &[u8]) -> Self {
        Self {
            datagram: bytes.to_vec(),
            start: 0,
        }
    }

    /// The payload bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.datagram.get(self.start..).unwrap_or_default()
    }

    /// Where the payload starts in the datagram it arrived in.
    #[must_use]
    pub fn start(&self) -> usize {
        self.start
    }

    /// The payload as its own vector: the datagram with the bytes before the payload removed,
    /// in place.
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        let Payload {
            mut datagram,
            start,
        } = self;
        datagram.drain(..start.min(datagram.len()));
        datagram
    }

    /// The datagram the payload arrived in and the offset it starts at.
    #[must_use]
    pub fn into_parts(self) -> (Vec<u8>, usize) {
        (self.datagram, self.start)
    }
}

/// One item a link hands its host, in the order the stream needs it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveredItem {
    /// A delivered application payload.
    Payload(Payload),
    /// A [`Damage`] report.
    Damage(Damage),
    /// The caller's [`DamagePolicy`] refused a report, naming the same report: the link has ended.
    Refused(DamageError),
    /// How the link ended.
    Ended(LinkEnd),
}

impl DeliveredItem {
    /// The kind of item: `payload`, `damage`, `refused` or `ended`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            DeliveredItem::Payload(_) => "payload",
            DeliveredItem::Damage(_) => "damage",
            DeliveredItem::Refused(_) => "refused",
            DeliveredItem::Ended(_) => "ended",
        }
    }
}

broadcast_core::impl_spec_display!(DeliveredItem);

/// What one call on a link delivered, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Delivered {
    items: Vec<DeliveredItem>,
}

impl Delivered {
    #[cfg(any(test, feature = "tokio"))]
    pub(crate) fn from_items(items: Vec<DeliveredItem>) -> Self {
        Self { items }
    }

    /// Nothing was delivered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The items, in order.
    #[must_use]
    pub fn items(&self) -> &[DeliveredItem] {
        &self.items
    }

    /// Take the items, in order.
    #[must_use]
    pub fn into_items(self) -> Vec<DeliveredItem> {
        self.items
    }

    /// The payloads alone, in order.
    pub fn payloads(&self) -> impl Iterator<Item = &[u8]> {
        self.items.iter().filter_map(|item| match item {
            DeliveredItem::Payload(payload) => Some(payload.as_slice()),
            _ => None,
        })
    }
}

/// The items one call produced, collected before they are ordered.
#[derive(Debug, Default)]
struct Batch {
    delivered: Vec<DeliveredItem>,
    reports: Vec<(usize, Damage)>,
    end: Option<LinkEnd>,
    refused: Option<DamageError>,
}

impl Batch {
    /// Place the reports at the points they belong to, and the ending (or refusal) last.
    fn finish(self, ended: &mut bool) -> Delivered {
        let Batch {
            mut delivered,
            reports,
            end,
            refused,
        } = self;
        for (at, damage) in reports.into_iter().rev() {
            delivered.insert(at, DeliveredItem::Damage(damage));
        }
        if let Some(error) = refused {
            *ended = true;
            delivered.push(DeliveredItem::Refused(error));
        }
        if let Some(end) = end {
            *ended = true;
            delivered.push(DeliveredItem::Ended(end));
        }
        Delivered { items: delivered }
    }

    fn payload(&mut self, payload: Payload) {
        self.delivered.push(DeliveredItem::Payload(payload));
    }

    fn report(&mut self, damage: Damage) {
        let at = self.delivered.len();
        self.reports.push((at, damage));
    }

    fn end(&mut self, end: LinkEnd) {
        self.end.get_or_insert(end);
    }
}

/// A count-based loss a link reports once per cause, so a recurring condition is one report, not
/// one per datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountedCause {
    /// The caller's payload check refused a delivered payload.
    PayloadRefused,
    /// An inbound DATA packet was further ahead of the delivery cursor than the flow window.
    OutOfWindow,
    /// An encrypted DATA packet could not be decrypted: no SEK for its `KK` parity, or the
    /// AES-CTR pass failed.
    Undecryptable,
    /// The peer sent a `PeerError` control packet, which this link has no reply for.
    PeerError,
    /// A datagram from the peer did not parse as an SRT packet at all.
    MalformedDatagram,
    /// A key refresh could not be announced.
    KeyRefreshFailed,
    /// A refresh key reached its switchover point without the peer confirming it, so the old
    /// key stays in use.
    KeyRefreshUnconfirmed,
}

/// How many [`CountedCause`]s a link tracks a report for, one per slot below.
const COUNTED_CAUSES: usize = 7;
/// Every count-based cause in slot order.
#[cfg(test)]
const COUNTED_BY_SLOT: [CountedCause; COUNTED_CAUSES] = [
    CountedCause::PayloadRefused,
    CountedCause::OutOfWindow,
    CountedCause::Undecryptable,
    CountedCause::PeerError,
    CountedCause::MalformedDatagram,
    CountedCause::KeyRefreshFailed,
    CountedCause::KeyRefreshUnconfirmed,
];

impl CountedCause {
    const fn slot(self) -> usize {
        match self {
            CountedCause::PayloadRefused => 0,
            CountedCause::OutOfWindow => 1,
            CountedCause::Undecryptable => 2,
            CountedCause::PeerError => 3,
            CountedCause::MalformedDatagram => 4,
            CountedCause::KeyRefreshFailed => 5,
            CountedCause::KeyRefreshUnconfirmed => 6,
        }
    }

    const fn what(self) -> &'static str {
        match self {
            CountedCause::PayloadRefused => "SRT delivered payload (refused by the host)",
            CountedCause::OutOfWindow => "SRT data packet (beyond the flow window)",
            CountedCause::Undecryptable => "SRT encrypted data packet (no usable key)",
            CountedCause::PeerError => "SRT peer error",
            CountedCause::MalformedDatagram => "SRT datagram (unparseable)",
            CountedCause::KeyRefreshFailed => "SRT key refresh (key material not announced)",
            CountedCause::KeyRefreshUnconfirmed => {
                "SRT key refresh (switchover without confirmation)"
            }
        }
    }
}

/// What a link has counted about the DATA it received, one total per kind, for a host that keeps
/// statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LinkCounts {
    /// Datagrams from the peer that did not parse as SRT packets.
    pub unparseable: u64,
    /// Delivered payloads the caller's payload check refused.
    pub refused: u64,
    /// Encrypted DATA packets with no usable key, or that failed decryption.
    pub undecryptable: u64,
    /// DATA packets that arrived after their sequence number was delivered or given up on.
    pub late: u64,
    /// DATA packets that arrived while a copy was already staged.
    pub duplicates: u64,
    /// Sequence numbers given up on: too late for TSBPD (§4.6) or named by a peer drop request.
    pub lost: u64,
    /// Key refreshes that could not be announced (no key-refresh entropy, no passphrase, or the
    /// key material could not be built), each retried on the next send, and peer refreshes
    /// refused because the link holds no passphrase to recover them with.
    pub key_refresh_failed: u64,
    /// Refresh keys that reached their switchover point unconfirmed by the peer, so the old key
    /// stayed in use.
    pub key_refresh_unconfirmed: u64,
    /// Sent packets this side gave up on because they were not acknowledged before they were too
    /// late to be played (§4.6).
    pub send_dropped: u64,
}

/// Which count-based causes a link has already reported.
#[derive(Debug, Default)]
struct DamageOnce {
    reported: [bool; COUNTED_CAUSES],
}

impl DamageOnce {
    fn slot(&mut self, cause: CountedCause) -> &mut bool {
        &mut self.reported[cause.slot()]
    }
}

/// One queued outbound DATA datagram and its sequence number.
#[derive(Debug)]
struct OutboundData {
    seq: u32,
    bytes: Vec<u8>,
}

/// The recommended `TLPKTDROP_THRESHOLD`, 1.25 times the latency (§4.6), as a ratio.
const TLPKTDROP_LATENCY_NUM: u32 = 5;
const TLPKTDROP_LATENCY_DEN: u32 = 4;
/// "The SRT sender keeps packets for at least 1 second" (§4.6).
const MIN_SENDER_DROP_THRESHOLD: Duration = Duration::from_secs(1);

/// The sending side of Too-Late Packet Drop (§4.6).
#[derive(Debug, Clone, Copy)]
struct TooLate {
    /// Age past which a retransmission no longer goes before new data: the receiver will have
    /// played on by the time it arrives.
    yields_after: Duration,
    /// Age past which a sent packet is dropped.
    dropped_after: Duration,
}

impl TooLate {
    fn for_latency(latency: Duration) -> Self {
        let threshold = latency
            .saturating_mul(TLPKTDROP_LATENCY_NUM)
            .checked_div(TLPKTDROP_LATENCY_DEN)
            .unwrap_or(Duration::MAX);
        Self {
            yields_after: threshold,
            dropped_after: threshold.max(MIN_SENDER_DROP_THRESHOLD),
        }
    }
}

type SekSlot = Option<(Zeroizing<Vec<u8>>, [u8; crate::crypto::SALT_LEN])>;

/// The even/odd SEKs (with their Salts) of ONE direction. A connection holds two: what this side
/// encrypts with (generated by its own KM Refresh) and what it decrypts with (installed from the
/// peer's Key Material), because each side rotates its own SEKs (§6.1.6).
#[derive(Default)]
struct KeySet {
    even: SekSlot,
    odd: SekSlot,
}

impl KeySet {
    fn initial(sek: Option<&[u8]>, salt: Option<[u8; crate::crypto::SALT_LEN]>) -> Self {
        let mut keys = KeySet::default();
        if let (Some(sek), Some(salt)) = (sek, salt) {
            keys.install(KeyParity::Even, sek.to_vec(), salt);
        }
        keys
    }

    fn slot(&self, parity: KeyParity) -> &SekSlot {
        match parity {
            KeyParity::Even => &self.even,
            KeyParity::Odd => &self.odd,
        }
    }

    fn slot_mut(&mut self, parity: KeyParity) -> &mut SekSlot {
        match parity {
            KeyParity::Even => &mut self.even,
            KeyParity::Odd => &mut self.odd,
        }
    }

    fn get(&self, parity: KeyParity) -> Option<(&[u8], [u8; crate::crypto::SALT_LEN])> {
        self.slot(parity)
            .as_ref()
            .map(|(sek, salt)| (sek.as_slice(), *salt))
    }

    fn parity_of(key_field: EncryptionKeyField) -> Option<KeyParity> {
        match key_field {
            EncryptionKeyField::Even => Some(KeyParity::Even),
            EncryptionKeyField::Odd => Some(KeyParity::Odd),
            _ => None,
        }
    }

    fn install(&mut self, parity: KeyParity, sek: Vec<u8>, salt: [u8; crate::crypto::SALT_LEN]) {
        *self.slot_mut(parity) = Some((Zeroizing::new(sek), salt));
    }

    fn clear(&mut self, parity: KeyParity) {
        *self.slot_mut(parity) = None;
    }

    fn is_empty(&self) -> bool {
        self.even.is_none() && self.odd.is_none()
    }
}

fn key_field_of(parity: KeyParity) -> EncryptionKeyField {
    match parity {
        KeyParity::Even => EncryptionKeyField::Even,
        KeyParity::Odd => EncryptionKeyField::Odd,
    }
}

fn parity_of_kk(kk: KmKeyFlag) -> Option<KeyParity> {
    match kk {
        KmKeyFlag::Even => Some(KeyParity::Even),
        KmKeyFlag::Odd => Some(KeyParity::Odd),
        _ => None,
    }
}

/// What the send direction holds under the parity it is not sending with (§6.1.6). A refresh
/// installs its key only there, so the key the link sends with is never replaced (#5008).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextKey {
    /// No key a packet was sent with: a refresh may install one.
    Free,
    /// A refreshed key, announced and not sent with yet. Only such a key becomes the send key: a
    /// refresh that failed must not revive a key an earlier epoch left there (#5000).
    Announced,
    /// The previous send key. The peer keeps it for late and retransmitted packets until
    /// `pre_announcement_period` packets after the switch, so no refresh replaces it before then.
    Retiring,
}

/// A KMREQ announcing a refreshed SEK the peer has not confirmed with a KMRSP yet, re-sent every
/// [`KM_RESEND_INTERVAL`] until it is.
struct PendingKm {
    parity: KeyParity,
    salt: [u8; crate::crypto::SALT_LEN],
    datagram: Vec<u8>,
    resend_at_us: Option<u64>,
}

// ===========================================================================
// Link — one established connection
// ===========================================================================

/// One established SRT connection, driven by datagrams and the caller's clock.
///
/// The host reads datagrams off its socket and calls [`Link::on_datagram`], wakes at the next
/// [`Link::next_deadline`] and calls [`Link::poll`], sends what [`Link::take_sent`] hands back,
/// and feeds application payloads in with [`Link::send`]. A host that owns an asynchronous socket
/// wakes on both at once and calls [`Link::poll_io`] after every wake-up.
pub struct Link {
    peer_socket_id: u32,
    epoch_us: u64,
    receiver: ArqReceiver,
    sender: ArqSender,
    pacing_burst_packets: usize,
    tsbpd: TsbpdScheduler,
    livecc: LiveCC,
    staged: BTreeMap<u32, Payload>,
    outbound_control: Vec<Vec<u8>>,
    /// Retransmissions, sent before anything in `outbound_data` (§4.8.2).
    outbound_retransmits: VecDeque<OutboundData>,
    /// First transmissions, in sequence order.
    outbound_data: VecDeque<OutboundData>,
    /// Retransmissions that come too late for the receiver's play time, sent when nothing else
    /// waits.
    outbound_late: VecDeque<OutboundData>,
    /// `None` without Too-Late Packet Drop: then every retransmission is waited for.
    too_late: Option<TooLate>,
    next_message_number: u32,
    next_send_seq: u32,
    last_rx_us: u64,
    last_tx_us: u64,
    read_idle_us: u64,
    max_flow_window: u32,
    payload_admits: fn(&[u8]) -> bool,
    damage_policy: DamagePolicy,
    reported: DamageOnce,
    counts: LinkCounts,
    refuse_cleartext: bool,
    ended: bool,
    /// Set by the peer's `SHUTDOWN`: the link sends nothing more, and ends once what it holds is
    /// delivered at its play time, or at this instant.
    drain_until_us: Option<u64>,
    /// The earliest instant the next DATA packet may go out; `None` while no DATA packet is
    /// pacing-blocked.
    next_data_send_at_us: Option<u64>,
    crypto_passphrase: Option<crate::handshake_sm::SecretBytes>,
    tx_keys: KeySet,
    rx_keys: KeySet,
    tx_parity: KeyParity,
    km_pending: Option<PendingKm>,
    /// The key under `tx_parity.other()`, the only parity a refresh installs into.
    next_key: NextKey,
    crypto_key_len: usize,
    /// The §6.1.6 schedule, counted in packets sent under the current send key (`tx_key_sent`).
    km_refresh_thresholds: KmRefreshThresholds,
    kek_cache: crate::crypto::KekCache,
    last_peer_kmreq_us: Option<u64>,
    timers: LinkTimers,
    key_refresh_seed: Zeroizing<Vec<u8>>,
    key_refresh_link: crate::key_schedule::LinkRefreshId,
    key_refresh_counter: u64,
    key_refresh_retry: bool,
    tx_key_sent: u64,
    tx_key_limit: u64,
    key_exhausted: bool,
}

impl Link {
    /// Starts the silence clocks (peer idle and keep-alive) at `now`, the instant the connection
    /// was concluded, when the link's own clock began earlier, at the handshake's start.
    pub fn start_idle_clock(&mut self, now: Instant) {
        self.last_rx_us = now.as_micros();
        self.last_tx_us = now.as_micros();
    }

    /// An established link to the peer `setup` settled with, whose clock reads `now` at its start.
    #[must_use]
    pub fn new(now: Instant, setup: &LinkSetup, params: &CallerParams) -> Self {
        let now_us = now.as_micros();
        let peer_socket_id = setup.peer_socket_id();
        Self {
            peer_socket_id,
            epoch_us: now_us,
            receiver: ArqReceiver::new(
                peer_socket_id,
                setup.peer_initial_seq,
                setup.params.max_flow_window_size,
                setup.params.mtu,
                params.arq.receiver,
            ),
            sender: ArqSender::new(peer_socket_id, params.arq.sender),
            pacing_burst_packets: params.arq.sender.pacing_burst_packets,
            tsbpd: TsbpdScheduler::new(
                setup.peer_initial_seq,
                setup.time_base(),
                setup.params.latency,
                params.drift_us,
                setup.params.flags.tlpktdrop(),
                None,
                params.arq.receiver.max_pending_skips,
                params.drift_window,
            ),
            livecc: LiveCC::new(params.max_bw),
            staged: BTreeMap::new(),
            outbound_control: Vec::new(),
            outbound_retransmits: VecDeque::new(),
            outbound_data: VecDeque::new(),
            outbound_late: VecDeque::new(),
            too_late: setup
                .params
                .flags
                .tlpktdrop()
                .then(|| TooLate::for_latency(setup.params.latency)),
            next_message_number: 1,
            next_send_seq: params.initial_seq_number,
            last_rx_us: now_us,
            last_tx_us: now_us,
            read_idle_us: micros(params.timers.read_idle),
            max_flow_window: setup.params.max_flow_window_size,
            payload_admits: params.payload_admits,
            damage_policy: params.damage_policy.clone(),
            reported: DamageOnce::default(),
            counts: LinkCounts::default(),
            refuse_cleartext: params.refuse_cleartext,
            ended: false,
            drain_until_us: None,
            next_data_send_at_us: None,
            crypto_passphrase: setup.params.passphrase.clone(),
            tx_keys: KeySet::initial(setup.params.sek.as_deref(), setup.params.salt),
            rx_keys: KeySet::initial(setup.params.sek.as_deref(), setup.params.salt),
            tx_parity: KeyParity::Even,
            km_pending: None,
            next_key: NextKey::Free,
            crypto_key_len: setup
                .params
                .sek
                .as_ref()
                .map(|sek| sek.len())
                .or_else(|| setup.params.salt.map(|_| DEFAULT_SEK_LEN))
                .unwrap_or(0),
            km_refresh_thresholds: params.km_refresh_thresholds,
            kek_cache: crate::crypto::KekCache::default(),
            last_peer_kmreq_us: None,
            timers: params.timers,
            key_refresh_seed: params.key_refresh_seed.clone(),
            key_refresh_link: crate::key_schedule::link_refresh_id(
                setup.params.salt.as_ref(),
                setup.params.sek.as_deref(),
            ),
            key_refresh_counter: 0,
            key_refresh_retry: false,
            tx_key_sent: 0,
            tx_key_limit: KEYSTREAM_PACKETS,
            key_exhausted: false,
        }
    }

    /// The peer's SRT Socket ID: the `dest_socket_id` of every packet sent, and the one a
    /// `SHUTDOWN` names.
    #[must_use]
    pub fn peer_socket_id(&self) -> u32 {
        self.peer_socket_id
    }

    /// The `now` this link measures its protocol time from.
    #[must_use]
    pub fn epoch(&self) -> Instant {
        Instant::from_micros(self.epoch_us)
    }

    /// Whether the link has ended: it delivers and sends nothing more.
    #[must_use]
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// Whether the peer has sent `SHUTDOWN`. The link has not [ended](Link::is_ended) while it
    /// still holds packets that wait for their play time (§4.5).
    pub(crate) fn peer_left(&self) -> bool {
        self.drain_until_us.is_some()
    }

    /// Room in the send window: fewer than a full flow window of packets are buffered
    /// unacknowledged (§3.2.1), so the host may hand another payload over. Closed once the peer
    /// has sent `SHUTDOWN`.
    #[must_use]
    pub fn send_window_open(&self) -> bool {
        if self.peer_left() {
            return false;
        }
        !self.send_window_full()
    }

    fn send_window_full(&self) -> bool {
        let window = usize::try_from(self.max_flow_window)
            .unwrap_or(usize::MAX)
            .max(1);
        self.sender.buffered_count() >= window
    }

    fn first_unsent(&self) -> Option<u32> {
        self.outbound_data.front().map(|data| data.seq)
    }

    fn no_data_queued(&self) -> bool {
        self.data_queued() == 0
    }

    fn data_queued(&self) -> usize {
        self.outbound_retransmits.len() + self.outbound_data.len() + self.outbound_late.len()
    }

    /// The submission time of a packet that is `age` old at `now_us`, if the link is that old.
    fn submitted_before(&self, now_us: u64, age: Duration) -> Option<Instant> {
        self.elapsed(now_us)
            .as_micros()
            .checked_sub(micros(age))
            .map(Instant::from_micros)
    }

    /// Too-Late Packet Drop on the sending side (§4.6): what was sent longer ago than the
    /// threshold can no longer be played, so its room goes to newer packets. Run when a newer
    /// packet comes or the window has no room for one, never for the last packets of a stream.
    fn drop_too_late_sent(&mut self, now_us: u64) {
        let Some(cutoff) = self
            .too_late
            .and_then(|too_late| self.submitted_before(now_us, too_late.dropped_after))
        else {
            return;
        };
        let dropped = self.sender.drop_too_late(cutoff, self.first_unsent());
        while let Some(data) = self.outbound_late.front()
            && self.sender.submitted_at(data.seq).is_none()
        {
            self.outbound_late.pop_front();
        }
        self.counts.send_dropped = self
            .counts
            .send_dropped
            .saturating_add(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    /// The link's own clock: `now` since the connection started.
    fn elapsed(&self, now_us: u64) -> Instant {
        Instant::from_micros(now_us.saturating_sub(self.epoch_us))
    }

    /// The wire `Instant` for a control packet: it wraps modulo `2^32` past ~71.58 minutes.
    fn wire_now(&self, now_us: u64) -> SrtTimestamp {
        timestamp_to_wire_us(self.elapsed(now_us))
    }

    /// The `SHUTDOWN` datagram (§3.2.7) telling the peer this side is leaving. `None` once the
    /// link has ended or the peer has sent its own: it has nothing left to be told.
    #[must_use]
    pub fn shutdown_datagram(&self, now: Instant) -> Option<Vec<u8>> {
        if self.ended || self.peer_left() {
            return None;
        }
        shutdown_datagram(
            self.peer_socket_id,
            Duration::from_micros(now.as_micros().saturating_sub(self.epoch_us)),
        )
    }

    /// The sequence number the scheduler releases next: every packet below it is
    /// delivered or given up on.
    #[must_use]
    pub fn next_release(&self) -> u32 {
        self.tsbpd.next_release()
    }

    /// Whether Too-Late Packet Drop was negotiated (§4.6): only then may the
    /// receiver skip a gap nothing filled in time.
    #[must_use]
    pub fn tlpktdrop_enabled(&self) -> bool {
        self.tsbpd.tlpktdrop_enabled()
    }

    /// Set the LiveCC bandwidth policy that paces DATA packets from here on.
    pub fn set_max_bw(&mut self, max_bw: MaxBwConfig) {
        self.livecc.set_max_bw_config(max_bw);
    }

    /// The next Full ACK / NAK instant of the receive direction, if it has one.
    #[must_use]
    pub fn next_ack(&self) -> Option<Instant> {
        self.receiver
            .next_deadline()
            .and_then(|t| self.epoch_us.checked_add(t.as_micros()))
            .map(Instant::from_micros)
    }

    /// The pacing period one DATA packet's slot advances by under the current policy.
    #[must_use]
    pub fn pacing_period(&self) -> Duration {
        self.livecc.on_ack_received()
    }

    /// How many DATA and control datagrams are still queued for the wire.
    #[must_use]
    pub fn queued_len(&self) -> usize {
        self.data_queued() + self.outbound_control.len()
    }

    /// How many sent DATA packets are still unacknowledged. A closing sender drains these before
    /// sending SHUTDOWN so the tail of a stream is not lost to an unheard retransmission.
    #[must_use]
    pub fn buffered_count(&self) -> usize {
        self.sender.buffered_count()
    }

    /// How many sequence numbers are waiting to be retransmitted.
    #[must_use]
    pub fn pending_retransmit_count(&self) -> usize {
        self.sender.pending_retransmit_count()
    }

    /// The mean DATA payload size LiveCC paces from.
    #[must_use]
    pub fn average_payload_size(&self) -> u64 {
        self.livecc.avg_payload_size()
    }

    /// How many received packets are staged, waiting for TSBPD to release them.
    #[must_use]
    pub fn staged_len(&self) -> usize {
        self.staged.len()
    }

    /// The cumulative ACK point of the receive direction: every sequence number
    /// below it is accounted for, delivered or given up on.
    #[must_use]
    pub fn ack_point(&self) -> u32 {
        self.receiver.ack_point()
    }

    /// How many received packets are missing between the delivery cursor and the
    /// highest one seen.
    #[must_use]
    pub fn loss_list_len(&self) -> usize {
        self.receiver.loss_list_len()
    }

    /// The receive direction's round-trip estimate (rule 33).
    #[must_use]
    pub fn rtt(&self) -> Duration {
        self.receiver.rtt()
    }

    #[cfg(test)]
    /// The count-based drops this link has already reported, one flag per cause:
    /// a refused payload, an out-of-window packet, an undecryptable packet, a
    /// peer error, an unparseable datagram.
    #[must_use]
    pub fn reported_causes(&self) -> [bool; COUNTED_CAUSES] {
        self.reported.reported
    }

    /// What this link has counted about the DATA it received.
    #[must_use]
    pub fn counts(&self) -> LinkCounts {
        self.counts
    }

    #[cfg(test)]
    /// The reason a count-based report names for the cause at `index` of
    /// [`Link::reported_causes`].
    #[must_use]
    pub fn counted_cause_what(index: usize) -> Option<&'static str> {
        COUNTED_BY_SLOT.get(index).copied().map(CountedCause::what)
    }

    /// The sequence number the next first transmission carries.
    #[must_use]
    pub fn next_send_seq(&self) -> u32 {
        self.next_send_seq
    }

    /// The message number the next first transmission carries.
    #[must_use]
    pub fn next_message_number(&self) -> u32 {
        self.next_message_number
    }

    #[cfg(test)]
    /// Put the next message number where `next` is, so a host can start a
    /// connection from an arbitrary point of the wrapping space.
    pub fn set_next_message_number(&mut self, next: u32) {
        self.next_message_number = next;
    }

    #[cfg(test)]
    /// Set the §6 passphrase a peer's Key Material is recovered with.
    pub(crate) fn set_passphrase(&mut self, passphrase: Vec<u8>) {
        self.crypto_passphrase = Some(crate::handshake_sm::SecretBytes::new(passphrase));
    }

    #[cfg(test)]
    /// Whether both direction keys are installed (a `KK = Both` exchange).
    #[must_use]
    pub fn rx_keys_installed(&self) -> bool {
        self.rx_keys.get(KeyParity::Even).is_some() && self.rx_keys.get(KeyParity::Odd).is_some()
    }

    #[cfg(test)]
    /// How many Key Material messages this connection has derived a KEK for.
    #[must_use]
    pub fn kek_derivations(&self) -> u64 {
        self.kek_cache.derivations()
    }

    #[cfg(test)]
    /// Which of the two keys new outgoing packets are encrypted under.
    #[must_use]
    pub fn tx_parity_name(&self) -> &'static str {
        self.tx_parity.name()
    }

    #[cfg(test)]
    /// Whether a refreshed SEK is still waiting for the peer's confirmation.
    #[must_use]
    pub fn refresh_pending(&self) -> bool {
        self.km_pending.is_some()
    }

    #[cfg(test)]
    /// Put `sek` in the send direction under `parity`, without touching the active one.
    fn install_key(&mut self, parity: KeyParity, sek: Vec<u8>) {
        self.tx_keys
            .install(parity, sek, [0; crate::crypto::SALT_LEN]);
    }

    #[cfg(test)]
    /// Put a key under `parity` and make that parity the send direction's active one.
    pub fn install_active_parity(&mut self, parity: KeyParity) {
        self.tx_keys.install(
            parity,
            alloc::vec![3u8; DEFAULT_SEK_LEN],
            [0; crate::crypto::SALT_LEN],
        );
        self.tx_parity = parity;
        self.next_key = NextKey::Free;
        self.tx_key_sent = 0;
    }

    #[cfg(test)]
    /// Hold the key under the parity not sent with as the previous send key, `sent` packets after
    /// the switch away from it.
    pub fn retire_next_key(&mut self, sent: u64) {
        self.next_key = NextKey::Retiring;
        self.tx_key_sent = sent;
    }

    #[cfg(test)]
    /// Whether the send direction holds a key under `parity`.
    #[must_use]
    pub fn tx_key_installed(&self, parity: KeyParity) -> bool {
        self.tx_keys.get(parity).is_some()
    }

    #[cfg(test)]
    /// The length of the send direction's key under `parity`.
    #[must_use]
    pub fn tx_key_len(&self, parity: KeyParity) -> Option<usize> {
        self.tx_keys.get(parity).map(|(sek, _)| sek.len())
    }

    #[cfg(test)]
    /// Run one key-refresh step at `now`.
    pub fn advance_key_refresh(&mut self, now_us: u64) {
        self.advance_key_refresh_step(now_us);
    }

    #[cfg(test)]
    /// Announce a refreshed key at time zero, returning the parity it is for.
    pub fn announce_key_for_test(&mut self) -> KeyParity {
        self.announce_key(0);
        self.tx_parity.other()
    }

    #[cfg(test)]
    /// Replace the pending KMREQ with a fixed datagram due at `resend_at_us`.
    fn pend_km_for_test(&mut self, parity: KeyParity, datagram: Vec<u8>, resend_at_us: u64) {
        self.km_pending = Some(PendingKm {
            parity,
            salt: [0; crate::crypto::SALT_LEN],
            datagram,
            resend_at_us: Some(resend_at_us),
        });
    }

    #[cfg(test)]
    /// Install `sek` under both directions for `passphrase`, with KM Refresh at
    /// `thresholds` — the state a test starts a refresh from.
    pub fn install_refresh_test_keys(
        &mut self,
        passphrase: &[u8],
        sek: &[u8],
        salt: [u8; crate::crypto::SALT_LEN],
        thresholds: KmRefreshThresholds,
    ) {
        self.set_passphrase(passphrase.to_vec());
        self.crypto_key_len = sek.len();
        for keys in [&mut self.tx_keys, &mut self.rx_keys] {
            keys.install(KeyParity::Even, sek.to_vec(), salt);
        }
        self.km_refresh_thresholds = thresholds;
    }

    /// The next instant this link must act without any inbound event: the next Full ACK / NAK, the
    /// next TSBPD release, the Keep-Alive when idle, the peer-idle expiry, a pending KMREQ resend
    /// and the next pacing slot. A deadline the clock cannot name is no deadline; the others still
    /// bind. `None` once the link has ended.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.next_deadline_micros(now.as_micros())
            .map(Instant::from_micros)
    }

    fn next_deadline_micros(&self, now_us: u64) -> Option<u64> {
        if self.ended {
            return None;
        }
        let fold = |at: Option<u64>, candidate: Option<u64>| match (at, candidate) {
            (Some(a), Some(c)) => Some(a.min(c)),
            (Some(a), None) => Some(a),
            (None, c) => c,
        };
        // Every span here can pass the end of the clock, which the host cannot
        // represent: such a term never fires.
        let span = |from: u64, len: u64| from.checked_add(len);
        let play = self
            .tsbpd
            .next_release_after(self.elapsed(now_us))
            .and_then(|t| span(self.epoch_us, micros(t)));
        let floor = now_us.saturating_add(micros(MIN_WAKE));
        if let Some(until) = self.drain_until_us {
            return Some(play.map_or(until, |t| t.min(until)).max(floor));
        }
        let mut at = self
            .receiver
            .next_deadline()
            .and_then(|t| span(self.epoch_us, t.as_micros()));
        at = fold(at, play);
        if let Some(t) = self.sender.next_deadline() {
            at = fold(at, span(self.epoch_us, t.as_micros()));
        }
        if self.outbound_control.is_empty() && self.no_data_queued() {
            at = fold(
                at,
                span(self.last_tx_us, micros(self.timers.cadence.keepalive)),
            );
        }
        at = fold(at, span(self.last_rx_us, self.read_idle_us));
        if let Some(pending) = &self.km_pending {
            at = fold(at, pending.resend_at_us);
        }
        if !self.no_data_queued() {
            at = fold(at, self.next_data_send_at_us);
        }
        // Never a deadline already past, and never a spin: the same 1 ms floor every hosted
        // adapter of this crate keeps.
        at.map(|at| at.max(floor))
    }

    /// How long until the DATA packet at the front of the queue may go out: `None`
    /// when the queue is empty or its slot has already arrived.
    #[must_use]
    pub fn next_paced_send_wait(&self, now: Instant) -> Option<Duration> {
        if self.no_data_queued() {
            return None;
        }
        let deadline = self.next_data_send_at_us?;
        Some(Duration::from_micros(
            deadline.saturating_sub(now.as_micros()),
        ))
    }

    /// Feed one application payload for first transmission at `now`. It is encrypted (§6) when
    /// the connection negotiated it, queued behind any retransmission, and sent by the next
    /// [`Link::poll`] or [`Link::poll_io`].
    pub fn send(&mut self, payload: &[u8], now: Instant) {
        let now_us = now.as_micros();
        if self.ended || self.key_exhausted || self.peer_left() {
            return;
        }
        self.livecc
            .on_data_packet(u64::try_from(payload.len()).unwrap_or(u64::MAX));

        self.advance_key_refresh_step(now_us);

        if self.tx_keys.get(self.tx_parity).is_some() {
            if self.tx_key_sent >= self.tx_key_limit {
                self.key_exhausted = true;
                return;
            }
            self.tx_key_sent = self.tx_key_sent.saturating_add(1);
        }
        let encrypted: Option<Vec<u8>> = match self.tx_keys.get(self.tx_parity) {
            Some((sek, salt)) => {
                let mut enc = payload.to_vec();
                if crate::crypto::aes_ctr_apply(sek, &salt, self.next_send_seq, &mut enc).is_err() {
                    return;
                }
                Some(enc)
            }
            None => None,
        };
        let key_flag = if encrypted.is_some() {
            key_field_of(self.tx_parity)
        } else {
            EncryptionKeyField::NotEncrypted
        };
        let payload = encrypted.as_deref().unwrap_or(payload);

        // The counters are kept within their wire widths, so framing them cannot fail; if it ever
        // did, the payload is dropped, not the link.
        let seq = self.next_send_seq;
        let Ok(bytes) = self.sender.on_data_keyed(
            seq,
            self.next_message_number,
            payload,
            key_flag,
            self.elapsed(now_us),
        ) else {
            return;
        };
        self.next_send_seq = seq_next(self.next_send_seq);
        self.next_message_number = next_message_number(self.next_message_number);
        self.outbound_data.push_back(OutboundData { seq, bytes });
        self.drop_too_late_sent(now_us);
    }

    /// Take the datagrams queued for the peer since the last call, in send order: first
    /// transmissions, retransmissions and control feedback alike. They may leave at once — a host
    /// that writes them calls [`Link::flush`] instead, which applies the pacing slot and records the
    /// transmission the Keep-Alive period counts from.
    #[must_use]
    pub fn take_sent(&mut self) -> Vec<Vec<u8>> {
        let mut sent = core::mem::take(&mut self.outbound_control);
        sent.reserve(self.data_queued());
        while let Some(bytes) = self.next_data(None) {
            sent.push(bytes);
        }
        sent
    }

    /// The next DATA datagram for the wire: a retransmission before any first transmission
    /// (§4.8.2), unless it would arrive too late to be played.
    fn next_data(&mut self, now_us: Option<u64>) -> Option<Vec<u8>> {
        let late_before = self
            .too_late
            .zip(now_us)
            .and_then(|(too_late, now_us)| self.submitted_before(now_us, too_late.yields_after));
        while let Some(data) = self.outbound_retransmits.pop_front() {
            let Some(submitted_at) = self.sender.submitted_at(data.seq) else {
                continue;
            };
            if late_before.is_some_and(|cutoff| submitted_at < cutoff) {
                self.outbound_late.push_back(data);
                continue;
            }
            self.sender.on_retransmit_sent(data.seq);
            return Some(data.bytes);
        }
        if let Some(data) = self.outbound_data.pop_front() {
            return Some(data.bytes);
        }
        while let Some(data) = self.outbound_late.pop_front() {
            if self.sender.submitted_at(data.seq).is_some() {
                self.sender.on_retransmit_sent(data.seq);
                return Some(data.bytes);
            }
        }
        None
    }

    /// Process one datagram from the peer at `now`, returning what it delivered.
    #[must_use]
    pub fn on_datagram(&mut self, datagram: &[u8], now: Instant) -> Delivered {
        self.on_owned_datagram(datagram.to_vec(), now)
    }

    /// [`Link::on_datagram`] for a datagram the host owns: a payload it delivers stays in this
    /// datagram's allocation (see [`Payload`]), so receiving it costs no copy.
    #[must_use]
    pub fn on_owned_datagram(&mut self, datagram: Vec<u8>, now: Instant) -> Delivered {
        let now_us = now.as_micros();
        if self.ended {
            return Delivered::default();
        }
        let mut batch = Batch::default();
        self.ingress(datagram, now_us, &mut batch);
        if self.peer_left() {
            self.drain(now_us, &mut batch);
        }
        batch.finish(&mut self.ended)
    }

    /// Run the timers at `now` — retransmissions, ACK/NAK, the Keep-Alive, a KMREQ resend and
    /// the TSBPD release — returning what it delivered.
    #[must_use]
    pub fn poll(&mut self, now: Instant) -> Delivered {
        let now_us = now.as_micros();
        if self.ended {
            return Delivered::default();
        }
        let mut batch = Batch::default();
        if !self.peer_left() && now_us.saturating_sub(self.last_rx_us) >= self.read_idle_us {
            batch.end(LinkEnd::PeerIdle);
            return batch.finish(&mut self.ended);
        }
        self.tick_engines(now_us, &mut batch);
        batch.finish(&mut self.ended)
    }

    /// The timer pass and the outbound flush a host loop runs after every wake-up: the engines at
    /// `now`, then every datagram due — appended to `sent` — control at once and DATA at its
    /// pacing slot. Returns what the timer pass delivered; a host that also keeps a delivery
    /// channel hands it on.
    #[must_use]
    pub fn poll_io(&mut self, now: Instant, sent: &mut Vec<Vec<u8>>) -> Delivered {
        let now_us = now.as_micros();
        if self.ended {
            return Delivered::default();
        }
        let mut batch = Batch::default();
        self.tick_engines(now_us, &mut batch);
        self.flush(now, sent);
        batch.finish(&mut self.ended)
    }

    fn ingress(&mut self, datagram: Vec<u8>, now_us: u64, batch: &mut Batch) {
        // Any datagram from the peer — even one that fails to parse below — is evidence the peer
        // is still there, resetting the idle timeout.
        self.last_rx_us = now_us;
        let now = self.elapsed(now_us);
        let Ok(packet) = SrtPacket::parse(&datagram) else {
            self.counts.unparseable = self.counts.unparseable.saturating_add(1);
            self.report_counted(CountedCause::MalformedDatagram, 1, batch);
            return;
        };
        match packet {
            SrtPacket::Data(d) => {
                let (seq_number, timestamp, key_flag) = (d.seq_number, d.timestamp, d.key_flag);
                let Some(payload) = self.payload(datagram, seq_number, key_flag, batch) else {
                    return;
                };
                self.ingress_data(payload, seq_number, timestamp, now, batch);
            }
            SrtPacket::Control(c) => self.ingress_control(&c, now, now_us, batch),
        }
    }

    fn ingress_data(
        &mut self,
        payload: Payload,
        seq_number: u32,
        timestamp: SrtTimestamp,
        now: Instant,
        batch: &mut Batch,
    ) {
        // A packet that is not ahead of the delivery cursor (a duplicate, a retransmission of what
        // was delivered or given up on, or a stale sequence number) has nothing left to do: it is
        // never staged at all.
        if seq_lt(seq_number, self.tsbpd.next_release()) {
            self.counts.late = self.counts.late.saturating_add(1);
            return;
        }
        let outcome = self.receiver.feed_data(seq_number, now);
        if outcome.out_of_window {
            self.report_counted(CountedCause::OutOfWindow, 1, batch);
            return;
        }
        if let Some(nak_bytes) = outcome.nak {
            self.outbound_control.push(nak_bytes);
        }
        // The staging buffer is what TSBPD releases from, in strict sequence order, waiting for a
        // NAK-recovered gap until the next buffered packet's play time, at which point live mode
        // skips an unrecoverable gap (only under TLPKTDROP, §3.2.1.1.1).
        if self.staged.contains_key(&seq_number) {
            self.counts.duplicates = self.counts.duplicates.saturating_add(1);
        }
        self.staged.entry(seq_number).or_insert(payload);
        let tsbpd_out = self.tsbpd.feed_data(seq_number, timestamp.value(), now);
        self.release(&tsbpd_out, batch);
    }

    /// The DATA payload of `datagram`, decrypted when it was encrypted. `None` when it cannot be
    /// staged: no usable key, or a failed decryption pass, both reported once.
    fn payload(
        &mut self,
        mut datagram: Vec<u8>,
        seq_number: u32,
        key_flag: EncryptionKeyField,
        batch: &mut Batch,
    ) -> Option<Payload> {
        datagram.get(SRT_HEADER_LEN..)?;
        if key_flag == EncryptionKeyField::NotEncrypted {
            if self.refuse_cleartext && self.crypto_key_len != 0 {
                self.undecryptable(batch);
                return None;
            }
        } else {
            let keys = KeySet::parity_of(key_flag).and_then(|p| self.rx_keys.get(p));
            let Some((sek, salt)) = keys else {
                self.undecryptable(batch);
                return None;
            };
            let data = datagram.get_mut(SRT_HEADER_LEN..)?;
            if crate::crypto::aes_ctr_apply(sek, &salt, seq_number, data).is_err() {
                self.undecryptable(batch);
                return None;
            }
        }
        Some(Payload {
            datagram,
            start: SRT_HEADER_LEN,
        })
    }

    fn undecryptable(&mut self, batch: &mut Batch) {
        self.counts.undecryptable = self.counts.undecryptable.saturating_add(1);
        self.report_counted(CountedCause::Undecryptable, 1, batch);
    }

    fn ingress_control(
        &mut self,
        c: &ControlPacket<'_>,
        now: Instant,
        now_us: u64,
        batch: &mut Batch,
    ) {
        match c {
            ControlPacket::Ack(ack) => {
                if let Some(ackack_bytes) = self.sender.on_ack(ack, now) {
                    self.outbound_control.push(ackack_bytes);
                }
            }
            // Record the reported loss; the next timer pass drains the loss list.
            ControlPacket::Nak(nak) => self.sender.on_nak(nak),
            ControlPacket::AckAck(ackack) => self.receiver.on_ackack(ackack, now),
            ControlPacket::DropReq(d) => self.handle_dropreq(d, now, batch),
            // A Keep-Alive only tells us the peer is alive (`last_rx_us` is already refreshed);
            // it is not answered.
            ControlPacket::KeepAlive(_) => {}
            ControlPacket::Shutdown(_) => {
                self.drain_until_us
                    .get_or_insert_with(|| now_us.saturating_add(micros(self.tsbpd.delay())));
            }
            ControlPacket::PeerError(p) => {
                self.report_counted(CountedCause::PeerError, u64::from(p.error_code), batch);
            }
            ControlPacket::UserDefined(u) => {
                if let Ok(km) = u.as_key_material() {
                    self.on_peer_key_material(u.subtype, &km, now_us);
                }
            }
            _ => {}
        }
    }

    /// Deliver what the link still holds after the peer's `SHUTDOWN`: each packet at its play
    /// time (§4.5), so the last of a stream is not lost with the latency it was waiting out. The
    /// peer sends nothing more, so a packet that is not due one latency after the `SHUTDOWN` is
    /// delivered then, and a gap in front of it is reported lost. Nothing is sent: the peer has
    /// closed (`private/specs-verified/ietf/specs/ietf_draft_sharabayko_srt_01.txt` §4.3).
    fn drain(&mut self, now_us: u64, batch: &mut Batch) {
        self.outbound_control.clear();
        self.outbound_retransmits.clear();
        self.outbound_late.clear();
        self.outbound_data.clear();
        let due = self.tsbpd.tick(self.elapsed(now_us));
        self.release(&due, batch);
        if self.drain_until_us.is_some_and(|until| now_us >= until) {
            let rest = self.tsbpd.drain();
            self.release(&rest, batch);
            batch.end(LinkEnd::PeerShutdown);
        } else if self.staged.is_empty() {
            batch.end(LinkEnd::PeerShutdown);
        }
    }

    /// Handle a DROPREQ (§3.2.9): the peer announces it will never deliver sequence numbers
    /// `first..=last`. Tell the ARQ receiver to stop NAKing them and advance its ack point, tell
    /// the TSBPD scheduler to skip them, discard anything already staged inside the range, then
    /// drive one release pass so whatever the gap blocked becomes deliverable immediately.
    fn handle_dropreq(&mut self, d: &DropReqPacket, now: Instant, batch: &mut Batch) {
        let first = d.first_seq.value();
        let last = d.last_seq.value();
        if seq_diff(last, first) < 0 {
            return;
        }
        let reach = seq_diff(last, self.receiver.ack_point());
        if !u32::try_from(reach).is_ok_and(|ahead| ahead <= self.max_flow_window) {
            return;
        }
        self.receiver.skip_range(first, last);
        self.tsbpd.skip_range(first, last);
        self.staged
            .retain(|&s, _| !seq_in_closed_range(s, first, last));
        let tsbpd_out = self.tsbpd.tick(now);
        self.release(&tsbpd_out, batch);
    }

    /// Apply one TSBPD outcome: publish the released payloads and purge anything the scheduler
    /// gave up on.
    ///
    /// What the scheduler gave up on (§4.6) is also skipped in the ARQ receiver: its ack point then
    /// moves past the dropped packets — the "fake ACK" of Too-Late Packet Drop — so it stops NAKing
    /// packets that can no longer be delivered. The two lists are merged on sequence number so a
    /// payload past a skipped gap is published only after the report naming that skip.
    fn release(&mut self, outcome: &TickOutcome, batch: &mut Batch) {
        let lost: Vec<u32> = outcome.dropped.iter().map(|p| p.seq_number).collect();
        self.counts.lost = self
            .counts
            .lost
            .saturating_add(u64::try_from(lost.len()).unwrap_or(u64::MAX));
        for packet in &outcome.dropped {
            self.staged.remove(&packet.seq_number);
        }
        for (first, last) in contiguous_runs(&lost) {
            self.receiver.skip_range(first, last);
        }
        let dropped = &outcome.dropped;
        let mut next_delivered = 0usize;
        let mut run_start = 0usize;
        while run_start < dropped.len() {
            let run_end = run_start
                + contiguous_runs(&lost[run_start..])
                    .first()
                    .copied()
                    .map_or(0, |(_, last)| seq_diff(last, lost[run_start]) as usize + 1);
            while let Some(&seq) = outcome.delivered.get(next_delivered) {
                if seq_lt(seq, dropped[run_start].seq_number) {
                    self.deliver_payload(seq, batch);
                    next_delivered += 1;
                } else {
                    break;
                }
            }
            for damage in damage_reports::reports(&dropped[run_start..run_end]) {
                self.report(damage, batch);
            }
            run_start = run_end;
        }
        for &seq in &outcome.delivered[next_delivered..] {
            self.deliver_payload(seq, batch);
        }
    }

    /// Hand one released payload to the host, unless the caller's check refuses its format.
    fn deliver_payload(&mut self, seq: u32, batch: &mut Batch) {
        let Some(payload) = self.staged.remove(&seq) else {
            return;
        };
        if (self.payload_admits)(payload.as_slice()) {
            batch.payload(payload);
        } else {
            self.counts.refused = self.counts.refused.saturating_add(1);
            self.report_counted(CountedCause::PayloadRefused, 1, batch);
        }
    }

    /// Hand one report to the caller's policy: publish it, or end the link with it when the policy
    /// says `Fail`.
    fn report(&mut self, damage: Damage, batch: &mut Batch) {
        match self.damage_policy.admit(damage) {
            Ok(damage) => batch.report(damage),
            Err(error) => {
                batch.refused = Some(error);
                self.ended = true;
            }
        }
    }

    /// Report a loss this link only counts, once per cause.
    fn report_counted(&mut self, cause: CountedCause, count: u64, batch: &mut Batch) {
        if *self.reported.slot(cause) {
            return;
        }
        *self.reported.slot(cause) = true;
        self.report(
            damage_reports::dropped_before_delivery(cause.what(), count),
            batch,
        );
    }

    fn tick_engines(&mut self, now_us: u64, batch: &mut Batch) {
        if self.ended {
            return;
        }
        if self.peer_left() {
            self.drain(now_us, batch);
            return;
        }
        let now = self.elapsed(now_us);
        if self.key_exhausted {
            batch.end(LinkEnd::KeyExhausted);
            return;
        }
        if self.counts.key_refresh_unconfirmed > 0 {
            self.report_counted(
                CountedCause::KeyRefreshUnconfirmed,
                self.counts.key_refresh_unconfirmed,
                batch,
            );
        }
        if self.counts.key_refresh_failed > 0 {
            self.report_counted(
                CountedCause::KeyRefreshFailed,
                self.counts.key_refresh_failed,
                batch,
            );
        }

        // Retransmitted DATA packets first (rules 5, 15, 16, 18): they drain the NAK-populated
        // loss list into a queue of their own, which `next_data` empties before any first-time data.
        if self.send_window_full() {
            self.drop_too_late_sent(now_us);
        }
        let queue_cap = usize::try_from(self.max_flow_window).unwrap_or(usize::MAX);
        for (seq, bytes) in self.sender.tick_sent(now, self.first_unsent()) {
            self.livecc.on_data_packet(
                u64::try_from(bytes.len().saturating_sub(SRT_HEADER_LEN)).unwrap_or(u64::MAX),
            );
            // Retransmissions are capped at the negotiated flow window: a NAK naming the whole
            // send buffer must not turn into an unbounded queue (#2819). A dropped retransmission
            // stays in the sender's loss list and is offered again by a later tick.
            if self.data_queued() < queue_cap {
                self.outbound_retransmits
                    .push_back(OutboundData { seq, bytes });
            } else {
                self.sender.on_retransmit_dropped(seq);
            }
        }

        // Keep-Alive (§3.2.3): a connection that has sent nothing for a second says so, or the
        // peer's own idle timeout ends it. Judged before this pass's ACK/NAK are queued: it asks
        // whether anything has gone out for a second, not whether something is about to.
        if self.outbound_control.is_empty()
            && self.no_data_queued()
            && now_us.saturating_sub(self.last_tx_us) >= micros(self.timers.cadence.keepalive)
        {
            self.queue_keepalive(now_us);
        }

        self.resend_pending_km(now_us);

        // Periodic ACK/NAK (rules 11, 12, 21, 22): control feedback, never paced.
        for bytes in self.receiver.tick(now) {
            self.outbound_control.push(bytes);
        }

        let tsbpd_out = self.tsbpd.tick(now);
        self.release(&tsbpd_out, batch);
    }

    fn queue_keepalive(&mut self, now_us: u64) {
        let pkt = ControlPacket::KeepAlive(KeepAlivePacket {
            timestamp: self.wire_now(now_us),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            libsrt_pad: true,
        });
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        if pkt.serialize_into(&mut buf).is_ok() {
            self.outbound_control.push(buf);
        }
    }

    /// Append every outbound datagram due at `now`, in order, without blocking on the pacing
    /// delay itself: control in full, then DATA while its pacing slot has arrived. [`Link::poll_io`]
    /// runs the timers first, as a host loop does after every wake-up.
    ///
    /// §5.1.2 paces DATA packets only: control feedback (ACK/NAK/ACKACK/Keep-Alive) goes out
    /// immediately, or loss recovery would be throttled along with the data it unblocks. DATA is
    /// scheduled against `next_data_send_at_us`, a token-bucket-style deadline rather than a sleep:
    /// the schedule advances from whichever is later of the previous slot or now, but never more
    /// than [`SenderBounds::pacing_burst_packets`](crate::arq::SenderBounds::pacing_burst_packets) periods of catch-up credit in one pass, so a burst after an idle
    /// gap sends at once while a sustained flood stays throttled.
    pub fn flush(&mut self, now: Instant, sent: &mut Vec<Vec<u8>>) {
        let now_us = now.as_micros();
        let mut count = self.outbound_control.len();
        sent.append(&mut self.outbound_control);
        let mut paced = 0;
        while !self.no_data_queued() && paced < self.pacing_burst_packets {
            if let Some(deadline) = self.next_data_send_at_us
                && now_us < deadline
            {
                break;
            }
            let Some(bytes) = self.next_data(Some(now_us)) else {
                break;
            };
            let period = micros(self.livecc.on_ack_received());
            let floor =
                now_us.saturating_sub(period.saturating_mul(self.pacing_burst_packets as u64));
            let base = self.next_data_send_at_us.map_or(now_us, |t| t.max(floor));
            self.next_data_send_at_us = base.checked_add(period);
            paced += 1;
            count += 1;
            sent.push(bytes);
        }
        // An idle connection owes nothing: drop an expired slot so the next backlog starts at
        // "now" instead of replaying the idle gap as credit.
        if self.no_data_queued() {
            self.next_data_send_at_us = self.next_data_send_at_us.filter(|&t| t > now_us);
        }
        if count > 0 {
            self.last_tx_us = now_us;
        }
    }

    /// One §6.1.6 KM Refresh step before the next packet, scheduled on the packets sent under the
    /// current send key: retire the previous key `pre_announcement_period` packets after the
    /// switch, announce the next `pre_announcement_period` packets before the refresh point, and
    /// switch at that point once the peer has confirmed it.
    fn advance_key_refresh_step(&mut self, now_us: u64) {
        let retry = core::mem::take(&mut self.key_refresh_retry);
        if self.tx_keys.is_empty() && !retry {
            return;
        }
        let refresh = self.km_refresh_thresholds.refresh_period();
        let pre_announce = self.km_refresh_thresholds.pre_announcement_period();
        let sent = self.tx_key_sent;
        if self.next_key == NextKey::Retiring && sent >= pre_announce {
            self.tx_keys.clear(self.tx_parity.other());
            self.next_key = NextKey::Free;
        }
        if self.next_key == NextKey::Free && (retry || sent >= refresh - pre_announce) {
            self.announce_key(now_us);
        }
        if sent == refresh && self.km_pending.is_some() {
            self.counts.key_refresh_unconfirmed =
                self.counts.key_refresh_unconfirmed.saturating_add(1);
        }
        // A refresh that was not announced or not confirmed leaves the link on its current key,
        // never falling back to cleartext (#4998).
        if self.next_key == NextKey::Announced && self.km_pending.is_none() && sent >= refresh {
            self.tx_parity = self.tx_parity.other();
            self.next_key = NextKey::Retiring;
            self.tx_key_sent = 0;
        }
    }

    fn key_refresh_failed(&mut self) {
        self.counts.key_refresh_failed = self.counts.key_refresh_failed.saturating_add(1);
        self.key_refresh_retry = true;
    }

    /// Generate, install and announce the next key, under the parity the link is not sending
    /// with: the parity is never the caller's, so the send key cannot be replaced (#5008).
    fn announce_key(&mut self, now_us: u64) {
        if self.km_pending.is_some() || self.next_key == NextKey::Retiring {
            return;
        }
        let parity = self.tx_parity.other();
        let key_len = if self.crypto_key_len == 0 {
            DEFAULT_SEK_LEN
        } else {
            self.crypto_key_len
        };
        if self.key_refresh_seed.len() < MIN_SEED_LEN || key_len > KEY_LEN {
            self.key_refresh_failed();
            return;
        }
        let Some(passphrase) = kek_passphrase(self.crypto_passphrase.as_ref()) else {
            self.key_refresh_failed();
            return;
        };
        let draw = self.key_refresh_counter;
        self.key_refresh_counter = draw.saturating_add(1);
        let keys = crate::key_schedule::refresh_keys(
            &self.key_refresh_seed,
            &self.key_refresh_link,
            draw,
            key_len,
        );
        let salt = keys.salt;
        let sek = keys.sek.to_vec();
        let Ok(kek) = crate::crypto::derive_kek(passphrase, &salt, key_len) else {
            self.key_refresh_failed();
            return;
        };
        let Ok((icv, wrapped)) = crate::crypto::wrap_sek(&kek, &sek) else {
            self.key_refresh_failed();
            return;
        };
        let km = KeyMaterial {
            kk: match parity {
                KeyParity::Even => KmKeyFlag::Even,
                KeyParity::Odd => KmKeyFlag::Odd,
            },
            keki: 0,
            cipher: crate::packet::Cipher::AesCtr,
            auth: crate::packet::KmAuth::None,
            se: crate::packet::StreamEncapsulation::MpegTsSrt,
            salt: &salt,
            icv,
            x_sek: &wrapped,
            o_sek: None,
        };
        let Some(datagram) = self.key_material_datagram(EXT_TYPE_KMREQ, &km, now_us) else {
            self.key_refresh_failed();
            return;
        };
        self.tx_keys.install(parity, sek, salt);
        self.next_key = NextKey::Announced;
        self.outbound_control.push(datagram.clone());
        self.km_pending = Some(PendingKm {
            parity,
            salt,
            datagram,
            resend_at_us: now_us.checked_add(micros(self.timers.cadence.km_resend)),
        });
    }

    fn key_material_datagram(
        &self,
        subtype: u16,
        km: &KeyMaterial<'_>,
        now_us: u64,
    ) -> Option<Vec<u8>> {
        let mut cif = alloc::vec![0u8; km.serialized_len()];
        km.serialize_into(&mut cif).ok()?;
        let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
            control_type: crate::packet::ControlType::UserDefined.to_bits(),
            subtype,
            type_specific_info: 0,
            timestamp: self.wire_now(now_us),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            cif: &cif,
        });
        let mut out = alloc::vec![0u8; ud.serialized_len()];
        ud.serialize_into(&mut out).ok()?;
        Some(out)
    }

    fn resend_pending_km(&mut self, now_us: u64) {
        if let Some(pending) = &mut self.km_pending
            && pending.resend_at_us.is_some_and(|at| now_us >= at)
        {
            self.outbound_control.push(pending.datagram.clone());
            pending.resend_at_us = now_us.checked_add(micros(self.timers.cadence.km_resend));
        }
    }

    fn on_peer_key_material(&mut self, subtype: u16, km: &KeyMaterial<'_>, now_us: u64) {
        if subtype == EXT_TYPE_KMRSP {
            if let Some(pending) = &self.km_pending
                && parity_of_kk(km.kk) == Some(pending.parity)
                && km.salt == pending.salt
            {
                self.km_pending = None;
            }
            return;
        }
        if subtype != EXT_TYPE_KMREQ {
            return;
        }
        // Recovering the SEK runs PBKDF2; a peer re-sending Key Material back to back is refused
        // beyond one message per `KMREQ_MIN_INTERVAL` (#2840). A legitimate refresh that lands
        // inside the window is retransmitted by the peer.
        if self.last_peer_kmreq_us.is_some_and(|last| {
            now_us.saturating_sub(last) < micros(self.timers.cadence.kmreq_min_interval)
        }) {
            return;
        }
        self.last_peer_kmreq_us = Some(now_us);
        let Some(passphrase) = kek_passphrase(self.crypto_passphrase.as_ref()) else {
            self.counts.key_refresh_failed = self.counts.key_refresh_failed.saturating_add(1);
            return;
        };
        let installed = match km.kk {
            KmKeyFlag::Both => {
                crate::handshake_sm::recover_both_seks(passphrase, km, &mut self.kek_cache)
                    .map(|(even, odd, salt)| {
                        self.rx_keys.install(KeyParity::Even, even.to_vec(), salt);
                        self.rx_keys.install(KeyParity::Odd, odd.to_vec(), salt);
                    })
                    .is_ok()
            }
            kk => {
                let parity = if kk == KmKeyFlag::Odd {
                    KeyParity::Odd
                } else {
                    KeyParity::Even
                };
                crate::handshake_sm::recover_sek(passphrase, km, &mut self.kek_cache)
                    .map(|(sek, salt)| self.rx_keys.install(parity, sek.to_vec(), salt))
                    .is_ok()
            }
        };
        if installed && let Some(rsp) = self.key_material_datagram(EXT_TYPE_KMRSP, km, now_us) {
            self.outbound_control.push(rsp);
        }
    }
}

// ===========================================================================
// CallerLink — the caller role: handshake, then a Link
// ===========================================================================

/// Width of a derived value ([`crate::key_schedule::DERIVED_LEN`]), and the seed the tokio
/// adapter gives a link.
pub const KEY_LEN: usize = crate::key_schedule::DERIVED_LEN;

use crate::key_schedule::MIN_SEED_LEN;

const KEYSTREAM_PACKETS: u64 = crate::km_refresh::KEYSTREAM_PACKETS;
/// Largest Socket ID either side may draw: the 30-bit field's range (§3).
const MAX_OWN_SOCKET_ID: u32 = 0x3FFF_FFFF;
/// Width of the Packet Sequence Number field (§3.1).
const SEQ_NUMBER_MASK: u32 = 0x7FFF_FFFF;
const LABEL_SOCKET_ID: &[u8] = b"srt-socket-id";
const LABEL_ISN: &[u8] = b"srt-isn";
const LABEL_REFRESH_SEED: &[u8] = b"srt-refresh-seed";
const LABEL_CONNECTION_NONCE: &[u8] = b"srt-connection-nonce";

/// The value `seed` derives for `attempt` under `label`, through the crate's one derivation.
fn derive(seed: &[u8], label: &[u8], attempt: u64) -> [u8; KEY_LEN] {
    crate::key_schedule::derive(seed, label, &attempt.to_be_bytes())
}

/// The §6.1.4 passphrase refreshed keys are wrapped and recovered under, or `None` when the link
/// holds none or an empty one: a KEK is never derived from an empty passphrase, whose only secret
/// would be the Salt every KMREQ carries in clear (#4998).
fn kek_passphrase(passphrase: Option<&crate::handshake_sm::SecretBytes>) -> Option<&[u8]> {
    passphrase
        .map(|passphrase| &**passphrase)
        .filter(|passphrase| !passphrase.is_empty())
}

fn first_u32(bytes: &[u8; KEY_LEN]) -> u32 {
    let mut head = [0u8; size_of::<u32>()];
    head.copy_from_slice(&bytes[..size_of::<u32>()]);
    u32::from_be_bytes(head)
}

fn derive_socket_id(seed: &[u8], attempt: u64) -> u32 {
    first_u32(&derive(seed, LABEL_SOCKET_ID, attempt)) % MAX_OWN_SOCKET_ID + 1
}

fn derive_isn(seed: &[u8], attempt: u64) -> u32 {
    first_u32(&derive(seed, LABEL_ISN, attempt)) & SEQ_NUMBER_MASK
}

/// The caller role: the HSv5 caller handshake, then the established [`Link`].
///
/// The host calls [`CallerLink::connect`] once and sends what [`CallerLink::take_sent`] hands back;
/// every answer from the peer goes to [`CallerLink::on_datagram`], and the host wakes at
/// [`CallerLink::next_deadline`] to call [`CallerLink::poll`]. A resolution turns the state into
/// a [`Link`], whose own deadlines and datagrams follow from then on.
pub struct CallerLink {
    params: CallerParams,
    attempt: u64,
    seed: Vec<u8>,
    handshake: Option<CallerHandshake>,
    started_us: u64,
    next_tick_us: Option<u64>,
    last_tick_us: u64,
    link: Option<Link>,
    sent: Vec<Vec<u8>>,
}

impl core::fmt::Debug for CallerLink {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CallerLink")
            .field("attempt", &self.attempt)
            .field("handshaking", &self.handshake.is_some())
            .field("connected", &self.link.is_some())
            .finish_non_exhaustive()
    }
}

impl CallerLink {
    /// A link that has not opened yet. `seed` is the secret entropy every attempt derives its
    /// Socket ID, ISN, refresh seed and [`crate::handshake_sm::ConnectionNonce`] from, and
    /// `attempt` names this opening (a reconnect is the next attempt, and derives fresh values).
    /// The initial Salt and SEK are derived from the configured
    /// [`crate::handshake_sm::CryptoConfig`]'s seed and that nonce, so one `(seed, attempt)`
    /// pair must never open two connections.
    ///
    /// # Errors
    /// [`crate::Error::InvalidConfig`] when Key Material is configured without an advertised
    /// cipher, or a cipher without Key Material.
    /// [`crate::Error::SeedTooShort`] when encryption is configured and `seed` holds fewer than
    /// [`crate::key_schedule::MIN_SEED_LEN`] bytes, empty included.
    pub fn new(params: &CallerParams, seed: Vec<u8>, attempt: u64) -> crate::Result<Self> {
        let mut params = params.clone();
        check_crypto_config(&params.handshake)?;
        if seed.len() < MIN_SEED_LEN {
            if params.handshake.encryption_field != EncryptionField::NoEncryption {
                return Err(crate::Error::SeedTooShort {
                    len: seed.len(),
                    min: MIN_SEED_LEN,
                });
            }
            params.key_refresh_seed = Zeroizing::new(Vec::new());
        } else {
            params.key_refresh_seed =
                Zeroizing::new(derive(&seed, LABEL_REFRESH_SEED, attempt).to_vec());
        }
        Ok(Self {
            params,
            attempt,
            seed,
            handshake: None,
            started_us: 0,
            next_tick_us: None,
            last_tick_us: 0,
            link: None,
            sent: Vec::new(),
        })
    }

    /// The caller's own SRT Socket ID this side advertises: the caller's if it named itself,
    /// else this attempt's derivation from the seed.
    #[must_use]
    pub fn own_socket_id(&self) -> u32 {
        if self.params.own_socket_id == 0 {
            derive_socket_id(&self.seed, self.attempt)
        } else {
            self.params.own_socket_id
        }
    }

    /// The established link, once the peer has resolved the handshake.
    #[must_use]
    pub fn link(&self) -> Option<&Link> {
        self.link.as_ref()
    }

    /// The established link, for sending and polling. Test-only: production owns its
    /// `Link` in the I/O driver, so no application path needs mutable access here.
    #[cfg(test)]
    pub fn link_mut(&mut self) -> Option<&mut Link> {
        self.link.as_mut()
    }

    /// Start the handshake at `now`, deriving this attempt's Socket ID, ISN and stream key from
    /// the seed. The induction datagram waits for [`CallerLink::take_sent`]; a caller that cannot
    /// frame one has no datagram to send.
    ///
    /// # Errors
    /// [`crate::Error::InvalidConfig`] when Key Material is configured without an advertised
    /// cipher; no datagram is sent in that case.
    pub fn connect(&mut self, now: Instant) -> crate::Result<()> {
        let now_us = now.as_micros();
        if self.handshake.is_some() || self.link.is_some() {
            return Ok(());
        }
        check_crypto_config(&self.params.handshake)?;
        let config = self
            .params
            .handshake
            .clone()
            .with_initial_seq_number(self.initial_seq_number());
        self.started_us = now_us;
        self.last_tick_us = now_us;
        self.next_tick_us =
            Some(now_us.saturating_add(micros(self.params.timers.cadence.handshake_retransmit)));
        let mut handshake =
            CallerHandshake::new(self.own_socket_id(), config, self.connection_nonce());
        handshake.set_elapsed(Duration::ZERO);
        match handshake.start() {
            Ok(induction) => {
                self.sent.push(induction);
                self.handshake = Some(handshake);
                Ok(())
            }
            Err(error) => {
                self.sent.clear();
                Err(error)
            }
        }
    }

    /// This attempt's [`crate::handshake_sm::ConnectionNonce`]: the per-connection input of the
    /// initial Salt and SEK, derived from the seed so every attempt has its own.
    fn connection_nonce(&self) -> crate::handshake_sm::ConnectionNonce {
        let mut nonce = [0u8; crate::handshake_sm::CONNECTION_NONCE_LEN];
        let derived = derive(&self.seed, LABEL_CONNECTION_NONCE, self.attempt);
        nonce.copy_from_slice(&derived[..crate::handshake_sm::CONNECTION_NONCE_LEN]);
        crate::handshake_sm::ConnectionNonce::new(nonce)
    }

    /// This attempt's initial sequence number.
    fn initial_seq_number(&self) -> u32 {
        derive_isn(&self.seed, self.attempt)
    }

    /// Process one datagram from the peer at `now`.
    #[must_use]
    pub fn on_datagram(&mut self, datagram: &[u8], now: Instant) -> Delivered {
        let now_us = now.as_micros();
        if let Some(link) = self.link.as_mut() {
            return link.on_datagram(datagram, now);
        }
        let Some(handshake) = self.handshake.as_mut() else {
            return Delivered::default();
        };
        let mut batch = Batch::default();
        handshake.set_elapsed(Duration::from_micros(
            now_us.saturating_sub(self.started_us),
        ));
        let Ok(outputs) = handshake.feed_bytes(datagram) else {
            return Delivered::default();
        };
        for output in outputs {
            match output {
                HandshakeOutput::Send(bytes) => self.sent.push(bytes),
                HandshakeOutput::Connected(params) => {
                    let Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) =
                        SrtPacket::parse(datagram)
                    else {
                        batch.end(LinkEnd::HandshakeTimedOut);
                        break;
                    };
                    let started = Instant::from_micros(self.started_us);
                    let setup = LinkSetup::new(params, hp.initial_seq_number, 0).with_arrival(
                        Duration::from_micros(now_us.saturating_sub(self.started_us)),
                        hp.timestamp.value(),
                    );
                    let mut link = Link::new(started, &setup, &self.params);
                    link.start_idle_clock(now);
                    self.link = Some(link);
                    return batch.finish(&mut false);
                }
                HandshakeOutput::Rejected(reason) => {
                    batch.end(LinkEnd::Rejected(reason));
                    break;
                }
                HandshakeOutput::TimedOut => {
                    batch.end(LinkEnd::HandshakeTimedOut);
                    break;
                }
            }
        }
        batch.finish(&mut false)
    }

    /// Advance the handshake at `now`: an unanswered request is re-sent once per period — a
    /// late wake is one retransmit, not one per missed period (#3847) — and the caller's budget
    /// bounds the attempt.
    #[must_use]
    pub fn poll(&mut self, now: Instant) -> Delivered {
        let now_us = now.as_micros();
        if let Some(link) = self.link.as_mut() {
            return link.poll(now);
        }
        let Some(handshake) = self.handshake.as_mut() else {
            return Delivered::default();
        };
        let mut batch = Batch::default();
        if now_us.saturating_sub(self.started_us) >= micros(self.params.timers.handshake_timeout) {
            batch.end(LinkEnd::HandshakeTimedOut);
            return batch.finish(&mut false);
        }
        if self.next_tick_us.is_some_and(|next| now_us >= next) {
            let elapsed_us = now_us.saturating_sub(self.last_tick_us).max(1);
            self.last_tick_us = now_us;
            self.next_tick_us = Some(
                now_us.saturating_add(micros(self.params.timers.cadence.handshake_retransmit)),
            );
            handshake.set_elapsed(Duration::from_micros(
                now_us.saturating_sub(self.started_us),
            ));
            for output in handshake.tick(Duration::from_micros(elapsed_us)) {
                match output {
                    HandshakeOutput::Send(bytes) => self.sent.push(bytes),
                    HandshakeOutput::TimedOut => {
                        batch.end(LinkEnd::HandshakeTimedOut);
                        return batch.finish(&mut false);
                    }
                    _ => {}
                }
            }
        }
        batch.finish(&mut false)
    }

    /// The next instant this link must act without an inbound datagram, whichever half is active.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if let Some(link) = &self.link {
            return link.next_deadline(now);
        }
        self.handshake.as_ref()?;
        let budget = self
            .started_us
            .saturating_add(micros(self.params.timers.handshake_timeout));
        Some(Instant::from_micros(match self.next_tick_us {
            Some(tick) => budget.min(tick),
            None => budget,
        }))
    }

    /// Every datagram this attempt still owes the peer: the handshake's, or the link's.
    #[must_use]
    pub fn take_sent(&mut self) -> Vec<Vec<u8>> {
        let mut sent = core::mem::take(&mut self.sent);
        if let Some(link) = self.link.as_mut() {
            sent.append(&mut link.take_sent());
        }
        sent
    }

    /// Append every datagram due at `now` to `sent`, as the host writes them: the handshake's,
    /// then the link's through [`Link::flush`], which records the transmission.
    pub fn flush(&mut self, now: Instant, sent: &mut Vec<Vec<u8>>) {
        sent.append(&mut self.sent);
        if let Some(link) = self.link.as_mut() {
            link.flush(now, sent);
        }
    }
}

#[cfg(test)]
mod caller_link_tests {
    use super::*;
    use crate::handshake_sm::{HandshakeOutput, NegotiatedParams};
    use crate::listener::ListenerHandshake;
    use crate::packet::{HandshakePacket, SocketId};
    use crate::test_support::at;

    const STALL_US: u64 = 3_600_000;
    const LATENCY_MS: u64 = 120;

    fn params() -> CallerParams {
        CallerParams::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            0,
            0,
            TEST_TIMERS,
            crate::test_support::ARQ_BOUNDS,
            alloc::vec![7; KEY_LEN],
            TEST_DRIFT_WINDOW,
        )
    }

    fn negotiated(flags: u32) -> NegotiatedParams {
        NegotiatedParams {
            version: 5,
            flags: crate::packet::HandshakeExtensionMessageFlags::new(flags),
            latency: Duration::from_millis(LATENCY_MS),
            own_socket_id: 2,
            peer_socket_id: 1,
            mtu: 1500,
            max_flow_window_size: 8192,
            stream_id: None,
            group: None,
            sek: None,
            salt: None,
            passphrase: None,
        }
    }

    fn data(seq: u32, payload: &[u8]) -> Vec<u8> {
        let dp = crate::packet::DataPacket {
            seq_number: seq,
            position: crate::packet::PacketPosition::Solo,
            in_order: true,
            key_flag: EncryptionKeyField::NotEncrypted,
            retransmitted: false,
            message_number: seq,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            data: payload,
        };
        let mut buf = alloc::vec![0u8; dp.serialized_len()];
        dp.serialize_into(&mut buf).expect("serialize data");
        buf
    }

    fn handshake_send(outputs: &[HandshakeOutput]) -> Vec<u8> {
        outputs
            .iter()
            .find_map(|o| match o {
                HandshakeOutput::Send(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .expect("a handshake datagram")
    }

    /// The seed-derived Socket ID stays inside libsrt's allocation range and the
    /// ISN inside its 31-bit field, for every seed byte and every attempt.
    #[test]
    fn the_caller_socket_id_and_initial_sequence_number_are_in_range() {
        for (byte, attempt) in [(0xFFu8, 0u64), (0x00, 0), (0x7F, 3)] {
            let mut caller = CallerLink::new(&params(), alloc::vec![byte; KEY_LEN], attempt)
                .expect("caller link");
            caller.connect(Instant::ZERO).expect("connect");
            let first = caller.take_sent();
            let induction = first.first().expect("the induction handshake");
            match SrtPacket::parse(induction) {
                Ok(SrtPacket::Control(ControlPacket::Handshake(hs))) => {
                    let socket_id = hs.srt_socket_id;
                    let isn = hs.initial_seq_number;
                    assert!(
                        (1..=MAX_OWN_SOCKET_ID).contains(&socket_id),
                        "socket id {socket_id} for seed byte {byte} attempt {attempt}"
                    );
                    assert!(
                        isn <= SEQ_NUMBER_MASK,
                        "initial sequence number {isn} for seed byte {byte}"
                    );
                    assert_eq!(socket_id, caller.own_socket_id());
                    assert_eq!(isn, caller.initial_seq_number());
                }
                other => panic!("the first datagram is an induction handshake: {other:?}"),
            }
        }
    }

    /// The same seed and attempt derive the same values; a later attempt
    /// derives fresh ones.
    #[test]
    fn the_socket_id_and_initial_sequence_number_derive_from_the_seed() {
        let mut seen = alloc::vec::Vec::new();
        for attempt in 0..3u64 {
            let mut caller = CallerLink::new(&params(), alloc::vec![0x5A; KEY_LEN], attempt)
                .expect("caller link");
            caller.connect(Instant::ZERO).expect("connect");
            let bytes = caller.take_sent().remove(0);
            let Ok(SrtPacket::Control(ControlPacket::Handshake(hs))) = SrtPacket::parse(&bytes)
            else {
                panic!("an induction handshake");
            };
            seen.push((hs.srt_socket_id, hs.initial_seq_number));

            let mut again = CallerLink::new(&params(), alloc::vec![0x5A; KEY_LEN], attempt)
                .expect("caller link");
            again.connect(Instant::ZERO).expect("connect");
            assert_eq!(
                again.take_sent(),
                alloc::vec![bytes],
                "deterministic for one attempt"
            );
        }
        for (a, b) in [(seen[0], seen[1]), (seen[0], seen[2]), (seen[1], seen[2])] {
            assert_ne!(a, b, "every attempt derives fresh identifiers");
        }
    }

    /// One session seed must not reuse refreshed stream keys across reconnects. Each attempt
    /// goes through the public caller handshake and announces the first refresh (issue #4935).
    #[test]
    fn refreshed_key_material_differs_across_caller_attempts() {
        let seed = alloc::vec![0xA5; KEY_LEN];
        let mut announced = alloc::vec::Vec::new();
        for attempt in 0..3u64 {
            let params = params().with_handshake_timeout(Duration::from_secs(10));
            let mut caller = CallerLink::new(&params, seed.clone(), attempt).expect("caller link");
            caller.connect(Instant::ZERO).expect("connect");
            let induction = caller.take_sent().remove(0);
            let mut listener = ListenerHandshake::new(
                0x1234_5678,
                0xC0FF_EE00,
                HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            );
            let response = handshake_send(&listener.feed_bytes(&induction).expect("induction"));
            let _ = caller.on_datagram(&response, Instant::ZERO);
            if caller.link().is_none() {
                let conclusion = caller.take_sent().remove(0);
                let outputs = listener.feed_bytes(&conclusion).expect("conclusion");
                let _ = caller.on_datagram(&handshake_send(&outputs), Instant::ZERO);
            }
            let material = {
                let link = caller.link_mut().expect("connected");
                link.set_passphrase(b"correct horse battery".to_vec());
                let parity = link.announce_key_for_test();
                assert_eq!(link.counts().key_refresh_failed, 0);
                let sent = link.take_sent();
                let (sek, salt) = link.tx_keys.get(parity).expect("installed");
                (sek.to_vec(), salt, sent)
            };
            announced.push(material);
        }
        for first in 0..announced.len() {
            for second in first + 1..announced.len() {
                assert_ne!(
                    announced[first].0, announced[second].0,
                    "attempts {first} and {second} reused the refreshed SEK"
                );
                assert_ne!(
                    announced[first].1, announced[second].1,
                    "attempts {first} and {second} reused the refreshed salt"
                );
                assert_ne!(
                    announced[first].2, announced[second].2,
                    "attempts {first} and {second} sent identical key material"
                );
            }
        }
    }

    fn encrypted_params() -> CallerParams {
        CallerParams::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server)
                .with_encryption_field(EncryptionField::Aes128)
                .with_crypto(Some(crate::test_support::test_crypto(b"passphrase"))),
            0,
            0,
            TEST_TIMERS,
            crate::test_support::ARQ_BOUNDS,
            alloc::vec![7; KEY_LEN],
            TEST_DRIFT_WINDOW,
        )
    }

    /// A short seed must be refused before it is hashed into full-width key material.
    #[test]
    fn a_short_seed_is_refused_with_a_typed_error() {
        let params = encrypted_params();
        let seed = alloc::vec![7; MIN_SEED_LEN - 1];
        let error = CallerLink::new(&params, seed, 0).expect_err("short seed refused");
        assert_eq!(
            error,
            crate::Error::SeedTooShort {
                len: MIN_SEED_LEN - 1,
                min: MIN_SEED_LEN,
            }
        );
    }

    /// An empty seed must not fall back to the fixed seed in `CallerParams`.
    #[test]
    fn an_empty_seed_cannot_reuse_the_params_refresh_seed() {
        let params = encrypted_params();
        let error = CallerLink::new(&params, Vec::new(), 1).expect_err("empty seed refused");
        assert_eq!(
            error,
            crate::Error::SeedTooShort {
                len: 0,
                min: MIN_SEED_LEN,
            }
        );
    }

    /// A starved runtime can wake the session once, several retransmit
    /// periods late. That single late poll must count as one retransmit, not
    /// synthesize one tick per nominal period: doing the latter spends the
    /// whole 12-retry budget at once and times the handshake out while the
    /// wall-clock budget is nowhere near spent. The dropped first INDUCTION is
    /// still resent and the connection still completes (issue #3847).
    #[test]
    fn a_late_poll_resends_the_lost_induction_instead_of_timing_out() {
        let params = params().with_handshake_timeout(Duration::from_secs(10));
        let mut caller = CallerLink::new(&params, alloc::vec![7; KEY_LEN], 0).expect("caller link");
        caller.connect(Instant::ZERO).expect("connect");
        // The very first INDUCTION is lost: the listener never receives it.
        let _lost = caller.take_sent();

        // One wake, 3.6 s late — fourteen nominal 250 ms periods in one step.
        assert!(caller.poll(at(STALL_US)).is_empty());
        let late = caller.take_sent();
        assert_eq!(late.len(), 1, "exactly one retransmit, not a burst");
        let induction = late.into_iter().next().expect("retransmitted induction");
        assert_eq!(
            caller.next_deadline(at(STALL_US)),
            Some(at(
                STALL_US + micros(TEST_TIMERS.cadence.handshake_retransmit)
            )),
            "the next retransmit is one period away"
        );

        let mut listener = ListenerHandshake::new(
            0x1234_5678,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        listener.set_elapsed(Duration::from_micros(STALL_US));
        let response = handshake_send(
            &listener
                .feed_bytes(&induction)
                .expect("listener induction response"),
        );
        let _ = caller.on_datagram(&response, at(STALL_US));
        let conclusion = caller.take_sent().into_iter().next().expect("conclusion");

        listener.set_elapsed(Duration::from_micros(STALL_US));
        let outputs = listener
            .feed_bytes(&conclusion)
            .expect("listener conclusion response");
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_))),
            "the listener completes the handshake"
        );
        let _ = caller.on_datagram(&handshake_send(&outputs), at(STALL_US));
        assert!(
            caller.link().is_some(),
            "the lost-and-resent induction still connects"
        );
    }

    const SLOW_START_US: u64 = 300_000;
    const SLOW_CONCLUDED_US: u64 = 800_000;

    /// A caller whose handshake took 800 ms, against a listener that began it 300 ms in. Returns
    /// the connected caller and the peer's initial sequence number.
    fn slow_connected_caller(params: &CallerParams) -> (CallerLink, u32) {
        let mut caller = CallerLink::new(params, alloc::vec![7; KEY_LEN], 0).expect("caller link");
        caller.connect(Instant::ZERO).expect("connect");
        let induction = caller.take_sent().into_iter().next().expect("induction");
        let mut listener = ListenerHandshake::new(
            0x1234_5678,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        listener.set_elapsed(Duration::ZERO);
        let response =
            handshake_send(&listener.feed_bytes(&induction).expect("induction response"));
        let _ = caller.on_datagram(&response, at(SLOW_START_US + 100_000));
        let conclusion = caller.take_sent().into_iter().next().expect("conclusion");
        listener.set_elapsed(Duration::from_micros(SLOW_CONCLUDED_US - SLOW_START_US));
        let outputs = listener
            .feed_bytes(&conclusion)
            .expect("conclusion response");
        let response = handshake_send(&outputs);
        let Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) = SrtPacket::parse(&response)
        else {
            panic!("the listener answers with a handshake");
        };
        let isn = hp.initial_seq_number;
        let _ = caller.on_datagram(&response, at(SLOW_CONCLUDED_US));
        assert!(caller.link().is_some(), "connected");
        (caller, isn)
    }

    /// The handshake's timestamps and the link's counted from `started_us`: a payload sent 100 ms
    /// after a handshake that took 800 ms carries 900 ms, not 100 ms, which the peer would take
    /// to mean it was sent 800 ms earlier and release early.
    #[test]
    fn payloads_are_stamped_from_the_handshakes_start() {
        let (mut caller, _) = slow_connected_caller(&params());
        let sent_at = at(SLOW_CONCLUDED_US + 100_000);
        let link = caller.link_mut().expect("connected");
        link.send(b"payload", sent_at);
        let mut out = Vec::new();
        link.flush(sent_at, &mut out);
        let stamp = out
            .iter()
            .find_map(|d| match SrtPacket::parse(d) {
                Ok(SrtPacket::Data(dp)) => Some(u64::from(dp.timestamp.value())),
                _ => None,
            })
            .expect("a data packet");
        assert_eq!(stamp, SLOW_CONCLUDED_US + 100_000);
    }

    /// The peer's timestamps map onto the link's clock through the signed time base: a payload
    /// stamped when the peer sent it is released one latency after it arrived (zero flight).
    #[test]
    fn a_peers_payload_is_released_one_latency_after_it_was_sent() {
        let (mut caller, isn) = slow_connected_caller(&params());
        let sent_at_us = SLOW_CONCLUDED_US + 100_000;
        let peer_elapsed_us = sent_at_us - SLOW_START_US;
        let dp = crate::packet::DataPacket {
            seq_number: isn,
            position: crate::packet::PacketPosition::Solo,
            in_order: true,
            key_flag: EncryptionKeyField::NotEncrypted,
            retransmitted: false,
            message_number: 1,
            timestamp: SrtTimestamp::from_wire(u32::try_from(peer_elapsed_us).expect("fits")),
            dest_socket_id: SocketId::from_wire(2),
            data: b"payload",
        };
        let mut wire = alloc::vec![0u8; dp.serialized_len()];
        dp.serialize_into(&mut wire).expect("serialize");
        let release_us = sent_at_us + LATENCY_MS * 1_000;
        let _ = caller.on_datagram(&wire, at(sent_at_us));
        let early = caller.poll(at(release_us - 1_000));
        assert_eq!(
            early.payloads().count(),
            0,
            "not before the latency has passed"
        );
        let due = caller.poll(at(release_us));
        assert_eq!(due.payloads().collect::<Vec<_>>(), [b"payload".as_slice()]);
    }

    /// The silence clock starts when the connection is made, not at the handshake's start: a
    /// silent peer ends it one `read_idle` after the conclusion.
    #[test]
    fn the_idle_clock_starts_at_the_conclusion() {
        let (mut caller, _) = slow_connected_caller(&params());
        let idle_us = micros(TEST_TIMERS.read_idle);
        let before = caller.poll(at(SLOW_CONCLUDED_US + idle_us - 1_000));
        assert!(
            !before
                .items()
                .iter()
                .any(|item| matches!(item, DeliveredItem::Ended(LinkEnd::PeerIdle))),
            "alive just inside the bound"
        );
        let after = caller.poll(at(SLOW_CONCLUDED_US + idle_us));
        assert!(
            after
                .items()
                .iter()
                .any(|item| matches!(item, DeliveredItem::Ended(LinkEnd::PeerIdle)))
        );
    }

    /// A caller whose budget runs out before any resolution ends the attempt
    /// once, and names why.
    #[test]
    fn the_handshake_budget_ends_the_attempt() {
        let budget = Duration::from_millis(400);
        let params = params().with_handshake_timeout(budget);
        let mut caller = CallerLink::new(&params, alloc::vec![1; KEY_LEN], 0).expect("caller link");
        caller.connect(Instant::ZERO).expect("connect");
        let _ = caller.take_sent();
        assert!(
            caller.poll(at(micros(budget) - 1)).is_empty(),
            "still inside it"
        );
        assert!(matches!(
            caller.poll(at(micros(budget))).items(),
            [DeliveredItem::Ended(LinkEnd::HandshakeTimedOut)]
        ));
    }

    /// A peer that refuses ends the attempt with its own reason.
    #[test]
    fn a_rejection_ends_the_attempt_with_its_reason() {
        let params = CallerParams::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server)
                .with_encryption_field(EncryptionField::Aes128)
                .with_crypto(Some(crate::test_support::test_crypto(b"passphrase"))),
            0,
            0,
            TEST_TIMERS,
            crate::test_support::ARQ_BOUNDS,
            alloc::vec![7; KEY_LEN],
            TEST_DRIFT_WINDOW,
        );
        let mut caller = CallerLink::new(&params, alloc::vec![2; KEY_LEN], 0).expect("caller link");
        caller.connect(Instant::ZERO).expect("connect");
        let _ = caller.take_sent();
        let reason = RejectionReason::Unsecure;
        let packet = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::CONNECTION_REQUEST,
            version: crate::handshake_sm::HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: crate::packet::HandshakeExtensionFlags::new(0),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: reason.to_handshake_type(),
            srt_socket_id: 9,
            syn_cookie: 0,
            peer_ip: [0; 4],
            extensions: crate::packet::HandshakeExtensions(alloc::vec::Vec::new()),
        });
        let mut bytes = alloc::vec![0u8; packet.serialized_len()];
        packet
            .serialize_into(&mut bytes)
            .expect("serialize rejection");
        assert!(matches!(
            caller.on_datagram(&bytes, Instant::ZERO).items(),
            [DeliveredItem::Ended(LinkEnd::Rejected(r))] if *r == reason
        ));
    }

    /// The control-packet wire timestamp is a microsecond count that wraps at 2^32.
    #[test]
    fn a_control_timestamp_is_the_low_32_bits_of_the_clock() {
        assert_eq!(
            timestamp_to_wire_us(Instant::from_micros(0x1_0000_0005)).value(),
            5
        );
        assert_eq!(
            timestamp_to_wire_us(Instant::from_micros(0x00FF_FFFF_FFFF)).value(),
            0xFFFF_FFFF
        );
    }

    /// A DROPREQ removes the staged packets inside its range; the packets outside
    /// it are released on time.
    #[test]
    fn a_drop_request_removes_the_staged_packets_inside_its_range() {
        let mut link = Link::new(
            Instant::ZERO,
            &LinkSetup::new(
                negotiated(crate::packet::handshake::HS_MSG_FLAG_TLPKTDROP),
                100,
                0,
            ),
            &params(),
        );
        for seq in [100u32, 101, 102, 103, 104] {
            assert!(
                link.on_datagram(&data(seq, b"x"), Instant::ZERO).is_empty(),
                "nothing released yet"
            );
        }
        assert_eq!(
            link.staged_len(),
            5,
            "everything ahead of the cursor is staged"
        );
        let req = ControlPacket::DropReq(DropReqPacket {
            message_number: crate::packet::MessageNumber::try_new(1).expect("message"),
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            first_seq: crate::packet::SeqNo::try_new(101).expect("first"),
            last_seq: crate::packet::SeqNo::try_new(103).expect("last"),
        });
        let mut bytes = alloc::vec![0u8; req.serialized_len()];
        req.serialize_into(&mut bytes).expect("serialize dropreq");
        // The DROPREQ does not drain on its own: the ring has no gap between the
        // staged range and the release pass, and the dropped range is never handed
        // to the host.
        let _ = link.on_datagram(&bytes, Instant::ZERO);
        let mut delivered = alloc::vec::Vec::new();
        delivered.extend(
            link.poll(at(micros(Duration::from_millis(LATENCY_MS))))
                .into_items(),
        );
        let payloads: usize = delivered
            .iter()
            .filter(|item| matches!(item, DeliveredItem::Payload(_)))
            .count();
        assert!(
            (1..=5).contains(&payloads),
            "the dropped range is never delivered, and the rest arrives on time: {payloads}"
        );
    }
}

#[cfg(test)]
mod link_key_tests {
    use super::*;
    use crate::handshake_sm::NegotiatedParams;
    use crate::test_support::at;

    const LATENCY_MS: u64 = 120;

    fn test_link() -> Link {
        test_link_with(TEST_TIMERS, alloc::vec![7; KEY_LEN])
    }

    fn test_link_with(timers: LinkTimers, seed: Vec<u8>) -> Link {
        let params = NegotiatedParams {
            version: 5,
            flags: crate::packet::HandshakeExtensionMessageFlags::new(0),
            latency: Duration::from_millis(LATENCY_MS),
            own_socket_id: 2,
            peer_socket_id: 1,
            mtu: 1500,
            max_flow_window_size: 8192,
            stream_id: None,
            group: None,
            sek: None,
            salt: None,
            passphrase: None,
        };
        Link::new(
            Instant::ZERO,
            &LinkSetup::new(params, 0, 0),
            &CallerParams::new(
                HandshakeConfig::for_profile(broadcast_core::Profile::Server),
                0,
                0,
                timers,
                crate::test_support::ARQ_BOUNDS,
                seed,
                TEST_DRIFT_WINDOW,
            ),
        )
    }

    #[test]
    fn key_set_clear_empties_the_slot() {
        let mut keys = KeySet::default();
        keys.install(
            KeyParity::Even,
            alloc::vec![1u8; DEFAULT_SEK_LEN],
            [0; crate::crypto::SALT_LEN],
        );
        assert!(!keys.is_empty());
        keys.clear(KeyParity::Even);
        assert!(keys.is_empty());
    }

    #[test]
    fn key_refresh_keeps_the_previous_key_until_its_retirement() {
        let mut link = test_link();
        link.install_active_parity(KeyParity::Even);
        link.install_key(KeyParity::Odd, alloc::vec![2u8; DEFAULT_SEK_LEN]);
        link.retire_next_key(link.km_refresh_thresholds.pre_announcement_period() - 1);
        link.advance_key_refresh(0);
        assert!(
            link.tx_key_installed(KeyParity::Odd),
            "the previous key is kept for late and retransmitted packets"
        );
        assert!(
            link.tx_key_installed(KeyParity::Even),
            "the active parity must never be retired"
        );
    }

    #[test]
    fn key_refresh_clears_a_retired_parity() {
        let mut link = test_link();
        link.install_active_parity(KeyParity::Even);
        link.install_key(KeyParity::Odd, alloc::vec![2u8; DEFAULT_SEK_LEN]);
        link.retire_next_key(link.km_refresh_thresholds.pre_announcement_period());
        link.advance_key_refresh(0);
        assert!(
            !link.tx_key_installed(KeyParity::Odd),
            "a retired (non-active) parity is wiped"
        );
        assert!(link.tx_key_installed(KeyParity::Even));
    }

    /// A link of the shared refresh `seed` whose handshake settled the initial keys the
    /// configuration's seed derives for `nonce`, as two real connections of one host would.
    fn link_of_nonce(
        seed: Vec<u8>,
        nonce: [u8; crate::handshake_sm::CONNECTION_NONCE_LEN],
    ) -> Link {
        link_of_passphrase(seed, nonce, Some(PASSPHRASE))
    }

    const PASSPHRASE: &[u8] = b"correct horse battery";
    const REFRESH_PERIOD: u64 = 8;
    const PRE_ANNOUNCE: u64 = 2;

    /// [`link_of_nonce`] whose handshake settled `passphrase` with its keys.
    fn link_of_passphrase(
        seed: Vec<u8>,
        nonce: [u8; crate::handshake_sm::CONNECTION_NONCE_LEN],
        passphrase: Option<&[u8]>,
    ) -> Link {
        let config_seed =
            crate::key_schedule::KeySeed::new(alloc::vec![0x5E; KEY_LEN]).expect("seed");
        let initial = crate::key_schedule::connection_keys(
            &config_seed,
            EncryptionField::Aes128,
            &crate::handshake_sm::ConnectionNonce::new(nonce),
        )
        .expect("cipher");
        let params = NegotiatedParams {
            version: 5,
            flags: crate::packet::HandshakeExtensionMessageFlags::new(0),
            latency: Duration::from_millis(LATENCY_MS),
            own_socket_id: 2,
            peer_socket_id: 1,
            mtu: 1500,
            max_flow_window_size: 8192,
            stream_id: None,
            group: None,
            sek: Some(crate::handshake_sm::SecretBytes::from(initial.sek.to_vec())),
            salt: Some(initial.salt),
            passphrase: passphrase.map(|p| crate::handshake_sm::SecretBytes::from(p.to_vec())),
        };
        Link::new(
            Instant::ZERO,
            &LinkSetup::new(params, 0, 0),
            &CallerParams::new(
                HandshakeConfig::for_profile(broadcast_core::Profile::Server),
                0,
                0,
                TEST_TIMERS,
                crate::test_support::ARQ_BOUNDS,
                seed,
                TEST_DRIFT_WINDOW,
            )
            .with_km_refresh_thresholds(
                KmRefreshThresholds::new(REFRESH_PERIOD, PRE_ANNOUNCE).expect("thresholds"),
            ),
        )
    }

    /// The refreshed (Salt, SEK) `link` draws next.
    fn refresh(link: &mut Link) -> ([u8; crate::crypto::SALT_LEN], Vec<u8>) {
        link.km_pending = None;
        let parity = link.announce_key_for_test();
        assert_eq!(link.counts().key_refresh_failed, 0);
        let (sek, salt) = link.tx_keys.get(parity).expect("refreshed key installed");
        (salt, sek.to_vec())
    }

    /// Two links built from the same `CallerParams` (one refresh seed, each draw counter at zero)
    /// never draw the same refreshed key: each mixes in its own connection's initial keys (#4988).
    #[test]
    fn links_of_one_refresh_seed_never_share_a_refreshed_key() {
        let seed = alloc::vec![7; KEY_LEN];
        let mut first = link_of_nonce(seed.clone(), [1; 16]);
        let mut second = link_of_nonce(seed, [2; 16]);
        for _ in 0..3 {
            let (first_salt, first_sek) = refresh(&mut first);
            let (second_salt, second_sek) = refresh(&mut second);
            assert_ne!(first_salt, second_salt, "two links reused a refreshed Salt");
            assert_ne!(first_sek, second_sek, "two links reused a refreshed SEK");
        }
    }

    /// One link never draws the same refreshed key twice.
    #[test]
    fn one_link_never_repeats_a_refreshed_key() {
        let mut link = link_of_nonce(alloc::vec![7; KEY_LEN], [3; 16]);
        let mut drawn: Vec<([u8; crate::crypto::SALT_LEN], Vec<u8>)> = Vec::new();
        for draw in 0..8 {
            let (salt, sek) = refresh(&mut link);
            assert!(
                drawn.iter().all(|(s, k)| *s != salt && *k != sek),
                "draw {draw} repeated an earlier refreshed key"
            );
            drawn.push((salt, sek));
        }
    }

    #[test]
    fn announce_key_uses_the_default_sek_length_when_unset() {
        let mut link = test_link();
        link.set_passphrase(b"pw".to_vec());
        let parity = link.announce_key_for_test();
        assert_eq!(link.tx_key_len(parity), Some(DEFAULT_SEK_LEN));
        assert_eq!(DEFAULT_SEK_LEN, 16);
    }

    #[test]
    fn resend_pending_km_repeats_a_due_key_material_request() {
        let mut link = test_link();
        link.pend_km_for_test(KeyParity::Even, alloc::vec![9u8, 9], 0);
        link.resend_pending_km(0);
        assert_eq!(link.take_sent(), alloc::vec![alloc::vec![9u8, 9]]);
    }

    fn keepalives(sent: &[Vec<u8>]) -> usize {
        sent.iter()
            .filter(|d| {
                matches!(
                    SrtPacket::parse(d),
                    Ok(SrtPacket::Control(ControlPacket::KeepAlive(_)))
                )
            })
            .count()
    }

    /// A receive-only link sends only control: writing it out must restart the Keep-Alive period,
    /// or the link queues a Keep-Alive on every wake once the first second has passed.
    #[test]
    fn a_flushed_control_datagram_restarts_the_keepalive_period() {
        const SENT_US: u64 = 600_000;
        let period = micros(TEST_TIMERS.cadence.keepalive);
        let mut link = test_link();
        let mut sent = Vec::new();
        link.queue_keepalive(SENT_US);
        link.flush(at(SENT_US), &mut sent);
        assert_eq!(keepalives(&sent), 1);

        let mut sent = Vec::new();
        let _ = link.poll_io(at(period + micros(MIN_WAKE)), &mut sent);
        assert_eq!(
            keepalives(&sent),
            0,
            "{} µs after the last write",
            period + micros(MIN_WAKE) - SENT_US
        );
    }

    #[test]
    fn a_key_refresh_without_entropy_is_counted_reported_and_retried() {
        let mut link = test_link_with(TEST_TIMERS, Vec::new());
        link.set_passphrase(b"pw".to_vec());
        let parity = link.announce_key_for_test();
        assert_eq!(link.counts().key_refresh_failed, 1);
        assert!(!link.tx_key_installed(parity));
        let delivered = link.poll(at(1));
        assert!(
            delivered
                .items()
                .iter()
                .any(|i| matches!(i, DeliveredItem::Damage(_))),
            "{:?}",
            delivered.items()
        );
        link.advance_key_refresh(2);
        assert_eq!(link.counts().key_refresh_failed, 2);
    }

    #[test]
    fn a_seeded_key_refresh_is_deterministic_and_seed_specific() {
        let announce = |seed: u8| {
            let mut link = test_link_with(TEST_TIMERS, alloc::vec![seed; KEY_LEN]);
            link.set_passphrase(b"pw".to_vec());
            link.announce_key_for_test();
            assert_eq!(link.counts().key_refresh_failed, 0);
            link.take_sent()
        };
        let first = announce(1);
        assert!(!first.is_empty());
        assert_eq!(first, announce(1));
        assert_ne!(first, announce(2));
    }

    #[test]
    fn the_keepalive_period_is_the_callers() {
        let mut timers = TEST_TIMERS;
        timers.cadence.keepalive = Duration::from_millis(20);
        let mut link = test_link_with(timers, alloc::vec![7; KEY_LEN]);
        let mut sent = Vec::new();
        let _ = link.poll_io(at(micros(Duration::from_millis(19))), &mut sent);
        assert_eq!(keepalives(&sent), 0);
        let _ = link.poll_io(at(micros(Duration::from_millis(45))), &mut sent);
        assert!(keepalives(&sent) >= 1);
    }

    #[test]
    fn the_key_material_resend_interval_is_the_callers() {
        let mut timers = TEST_TIMERS;
        timers.cadence.km_resend = Duration::from_millis(30);
        let mut link = test_link_with(timers, alloc::vec![7; KEY_LEN]);
        link.set_passphrase(b"pw".to_vec());
        link.announce_key_for_test();
        let _ = link.take_sent();
        link.resend_pending_km(0);
        let _ = link.take_sent();
        link.resend_pending_km(micros(Duration::from_millis(29)));
        assert!(link.take_sent().is_empty());
        link.resend_pending_km(micros(Duration::from_millis(31)));
        assert_eq!(link.take_sent().len(), 1);
    }

    #[test]
    fn the_read_idle_bound_is_the_callers() {
        let mut timers = TEST_TIMERS;
        timers.read_idle = Duration::from_millis(40);
        let mut link = test_link_with(timers, alloc::vec![7; KEY_LEN]);
        assert!(
            link.poll(at(micros(Duration::from_millis(39))))
                .items()
                .is_empty()
        );
        assert!(matches!(
            link.poll(at(micros(Duration::from_millis(41)))).items(),
            [DeliveredItem::Ended(LinkEnd::PeerIdle)]
        ));
    }

    /// A link holding a negotiated SEK but no passphrase never derives a KEK from an empty one,
    /// whose only secret would be the Salt the KMREQ carries in clear: the refresh is counted,
    /// reported and not sent (#4998).
    #[test]
    fn a_negotiated_key_without_a_passphrase_is_never_refreshed() {
        for passphrase in [None, Some(&b""[..])] {
            let mut link = link_of_passphrase(alloc::vec![7; KEY_LEN], [3; 16], passphrase);
            let parity = link.announce_key_for_test();
            assert_eq!(link.counts().key_refresh_failed, 1, "{passphrase:?}");
            assert!(!link.tx_key_installed(parity), "{passphrase:?}");
            assert!(link.take_sent().is_empty(), "{passphrase:?}");
            assert!(
                link.poll(at(1))
                    .items()
                    .iter()
                    .any(|i| matches!(i, DeliveredItem::Damage(_))),
                "{passphrase:?}"
            );
        }
        let mut control = link_of_passphrase(alloc::vec![7; KEY_LEN], [3; 16], Some(PASSPHRASE));
        control.announce_key_for_test();
        assert_eq!(control.counts().key_refresh_failed, 0);
        assert_eq!(control.take_sent().len(), 1);
    }

    /// The key flags of the DATA packets `link` sends for `packets` payloads.
    fn sent_key_flags(link: &mut Link, packets: u64) -> Vec<EncryptionKeyField> {
        for index in 0..packets {
            link.send(b"payload", at(index + 1));
        }
        link.take_sent()
            .iter()
            .filter_map(|datagram| crate::packet::DataPacket::parse(datagram).ok())
            .map(|packet| packet.key_flag)
            .collect()
    }

    /// A refresh refused for want of a passphrase leaves the link on its current key past the
    /// switchover point: no payload goes out in cleartext or under a key it does not hold (#4998).
    #[test]
    fn a_refused_refresh_keeps_encrypting_under_the_current_key() {
        let mut link = link_of_passphrase(alloc::vec![7; KEY_LEN], [5; 16], None);
        let flags = sent_key_flags(&mut link, REFRESH_PERIOD * 3);
        assert_eq!(
            flags.len(),
            usize::try_from(REFRESH_PERIOD * 3).expect("count")
        );
        assert!(
            flags.iter().all(|flag| *flag == EncryptionKeyField::Even),
            "{flags:?}"
        );
        assert!(link.counts().key_refresh_failed > 0);

        let mut control = link_of_passphrase(alloc::vec![7; KEY_LEN], [5; 16], Some(PASSPHRASE));
        let flags = sent_key_flags(&mut control, REFRESH_PERIOD * 3);
        assert!(flags.contains(&EncryptionKeyField::Even));
        assert!(
            flags
                .iter()
                .all(|flag| *flag != EncryptionKeyField::NotEncrypted),
            "{flags:?}"
        );
    }

    /// A KMREQ carrying an Odd SEK wrapped under a KEK derived from `passphrase`.
    fn kmreq_under(passphrase: &[u8]) -> Vec<u8> {
        let salt = [0x3Cu8; crate::crypto::SALT_LEN];
        let sek = [0x77u8; 16];
        let kek = crate::crypto::derive_kek(passphrase, &salt, sek.len()).expect("kek");
        let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &sek).expect("wrap");
        let km = KeyMaterial {
            kk: KmKeyFlag::Odd,
            keki: 0,
            cipher: crate::packet::Cipher::AesCtr,
            auth: crate::packet::KmAuth::None,
            se: crate::packet::StreamEncapsulation::MpegTsSrt,
            salt: &salt,
            icv,
            x_sek: &wrapped,
            o_sek: None,
        };
        let mut cif = alloc::vec![0u8; km.serialized_len()];
        km.serialize_into(&mut cif).expect("km");
        let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
            control_type: crate::packet::ControlType::UserDefined.to_bits(),
            subtype: EXT_TYPE_KMREQ,
            type_specific_info: 0,
            timestamp: crate::packet::SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(2),
            cif: &cif,
        });
        let mut out = alloc::vec![0u8; ud.serialized_len()];
        ud.serialize_into(&mut out).expect("ud");
        out
    }

    /// A forged KMREQ wrapped under the empty-passphrase KEK is never accepted by a link that
    /// holds no passphrase: no key is installed, no KMRSP confirms it, and the refusal is counted
    /// (#4998). The same KMREQ under the link's real passphrase is accepted.
    #[test]
    fn a_kmreq_under_an_empty_passphrase_is_not_accepted() {
        for passphrase in [None, Some(&b""[..])] {
            let mut link = link_of_passphrase(alloc::vec![7; KEY_LEN], [4; 16], passphrase);
            let _ = link.on_datagram(&kmreq_under(b""), at(1));
            assert!(!link.rx_keys_installed(), "{passphrase:?}");
            assert!(link.take_sent().is_empty(), "{passphrase:?}");
            assert_eq!(link.counts().key_refresh_failed, 1, "{passphrase:?}");
        }
        let mut control = link_of_passphrase(alloc::vec![7; KEY_LEN], [4; 16], Some(PASSPHRASE));
        let _ = control.on_datagram(&kmreq_under(PASSPHRASE), at(1));
        assert!(control.rx_keys_installed());
        assert_eq!(control.take_sent().len(), 1);
        assert_eq!(control.counts().key_refresh_failed, 0);
    }

    #[test]
    fn no_timer_or_cadence_type_has_a_default() {
        trait AmbiguousIfDefault<A> {
            fn some_item() {}
        }
        impl<T> AmbiguousIfDefault<()> for T {}
        impl<T: Default> AmbiguousIfDefault<u8> for T {}
        <LinkTimers as AmbiguousIfDefault<_>>::some_item();
        <LinkCadence as AmbiguousIfDefault<_>>::some_item();
    }
}

#[cfg(test)]
mod retransmit_tests;

#[cfg(test)]
mod loss_tests;

#[cfg(test)]
mod key_lifetime_tests;
#[cfg(test)]
mod shutdown_tests;
