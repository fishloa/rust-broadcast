//! SMPTE ST 2022-7:2019 seamless protection switching: a sans-IO merger that
//! reconstructs one RTP stream from two or more redundant copies of it.
//!
//! Every path carries copies of the same RTP datagrams with identical RTP
//! header and payload (§4.3, §6). [`SeamlessMerger`] takes the datagrams of
//! all paths as they arrive and emits the reconstructed output stream (§4.8)
//! in sequence order: the first copy of each datagram to arrive is used, any
//! later copy is discarded. The selection method is the implementer's (§7,
//! Note); this one adds no delay while the stream is whole and holds packets
//! only behind a hole.
//!
//! # Skew and window
//!
//! A hole in the sequence numbers is waited on for [`MergeBounds::max_skew`],
//! measured from the arrival of the first packet held behind it: the copy on
//! a slower path arrives within the instantaneous path differential `PD`
//! (§7). [`ReceiverClass::max_path_differential`] gives Table 1's bound. While
//! a hole waits, the packets after it are held; [`MergeBounds::max_held`] is
//! that window in packets, `ceil(PD x R)` for a stream of at most `R`
//! packets per second ([`MergeBounds::for_stream`]). A packet further ahead
//! than the window gives up the oldest holes until it fits (each reported
//! with its true size), so an undersized window costs early give-ups, never
//! silently dropped packets. A path delayed by more than `max_skew` fills no
//! hole: its copies arrive after the hole was given up and are discarded. The
//! output is in order but its timing varies by up to `max_skew` while a hole
//! waits; the caller's playout delay (`PT`, §7) covers it.
//!
//! The receiver establishes `PT` at startup (§7): the merger collects
//! distinct packets for `max_skew` from the first arrival (or until it holds
//! `max_held` of them, or a quarter of the sequence space), takes the SSRC
//! that sent most of them, and starts the output at its earliest packet no
//! further back than the number of packets collected, so a packet that
//! reached every path later than its successor is not lost at the start and
//! a stale copy cannot move the start back.
//!
//! # Correlation
//!
//! A copy is recognised by its RTP sequence number, carried onto an unbounded
//! count by [`rtp_packet::ReorderBuffer`]. That alone is unambiguous while the
//! window spans at most half the 16-bit sequence space. Only when
//! [`MergeBounds::max_held`] exceeds that (Annex A's class C HBR case) does
//! the merger also predict each packet's position from its RTP timestamp,
//! using the rate learnt from the packets it delivered, and take the
//! sequence-number candidate nearest the prediction (Annex A). The rate is
//! re-learnt after a timestamp discontinuity, and a forward timestamp jump
//! (RFC 3550 §5.1 lets the timestamp jump while the sequence number
//! continues) never moves a packet a wrap further ahead than its sequence
//! number puts it. The prediction is good to within the number of packets
//! that share one timestamp, so a stream whose packets of one timestamp
//! reach a quarter of the sequence space (a video frame of 16 384 packets or
//! more, ST 2110-20 at 4K 4:4:4 and above) is merged with a window of at
//! most a quarter of the space instead (as is any stream before its rate is
//! known): holes are given up sooner, and each is reported. A path lagging
//! within one such frame by more than half the space carries copies no RTP
//! header field can tell apart (every one shares the frame's timestamp); a
//! path lagging by a whole frame or more is recognised as stale.
//!
//! # Adopting a new stream
//!
//! A packet of another SSRC, or of this SSRC but outside the window, is not a
//! copy. The merger adopts it only after RFC 3550 §A.1 validation
//! ([`rtp_packet::SeqValidity`], `MIN_SEQUENTIAL` sequential packets) and,
//! for another SSRC or a packet behind the window, only once no packet
//! inside the window has arrived for [`SeamlessMerger::outage_after`]: the
//! larger of `max_skew` and `MIN_SEQUENTIAL` times the longest gap seen
//! between new packets, so a receiver class shorter than the packet interval
//! does not read every gap as an outage. Datagrams whose marker and payload
//! type spell an RTCP packet type (RFC 5761 §4: 72 to 76 with the marker set)
//! are RTCP sharing the port, not media.
//!
//! # What this merger reports
//!
//! - [`MergeOutput::Lost`]: a run of packets no path delivered in time, one
//!   report per run with its count, given up when its wait expired, when a
//!   packet beyond the window needed the room, or at
//!   [`finish`](broadcast_core::stage::Stage::finish). It converts into a
//!   `Degraded` [`Damage`] of kind `MediaUnitDropped` with the run's ordinal
//!   and count. Every sequence number between two delivered packets is
//!   either delivered or in exactly one `Lost`.
//! - [`MergeOutput::Damage`], `Informational`, `MediaUnitDropped`: a datagram
//!   that is not RTP, an RTCP packet, and a path whose datagrams fall behind
//!   the window or carry another SSRC, once each time the path leaves.
//! - [`MergeOutput::Damage`], `Degraded`, `Resynchronised`: the merger
//!   adopted another stream (sender restart, new SSRC) after an outage and
//!   started again; what it held was given up first.
//! - A datagram fed for a path the merger was not built with is an error,
//!   not a report: that is the caller's mistake, not the input's.
//!
//! Spec: SMPTE ST 2022-7:2019 §4, §6, §7 Table 1 and Annex A,
//! `private/specs-verified/smpte/st2022/st2022-7-hitless.md`
//! (`private/specs/smpte_st2022-7_2019_seamless_protection_switching.pdf`);
//! RFC 3550 §5.1 and §A.1, `private/specs-verified/ietf/specs/rfc3550_rtp.txt`;
//! RFC 5761 §4, `private/specs-verified/ietf/webrtc-runtime/rfc5761-rtcp-mux.md`.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::modular::{Modulus, Unwrapper};
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::units::{BITS_PER_BYTE, NANOS_PER_SEC};
use rtp_packet::payload::mp2t::MAX_PAYLOAD as TS_OVER_RTP_PAYLOAD;
use rtp_packet::rtcp::{PT_APP, PT_SENDER_REPORT};
use rtp_packet::seq::{MIN_SEQUENTIAL, SEQ_SPACE};
use rtp_packet::{ReorderBuffer, RtpPacket, SeqNo, SeqValidity, SeqVerdict, Ssrc};

/// The lowest payload bit rate of a class HBR stream, 270 Mbit/s (ST
/// 2022-7:2019 §4.1; below it the stream is class SBR, §4.2).
pub const HBR_MIN_PAYLOAD_BITS_PER_SECOND: u64 = 270_000_000;

/// Class A (low-skew) path differential bound, `PD <= 10ms` for SBR and HBR
/// streams (ST 2022-7:2019 §7 Table 1).
pub const CLASS_A_PATH_DIFFERENTIAL: Duration = Duration::from_millis(10);

/// Class B (moderate-skew) path differential bound, `PD <= 50ms` for SBR and
/// HBR streams (ST 2022-7:2019 §7 Table 1).
pub const CLASS_B_PATH_DIFFERENTIAL: Duration = Duration::from_millis(50);

/// Class C (high-skew) path differential bound for class SBR streams,
/// `PD <= 450ms` (ST 2022-7:2019 §7 Table 1).
pub const CLASS_C_SBR_PATH_DIFFERENTIAL: Duration = Duration::from_millis(450);

/// Class C (high-skew) path differential bound for class HBR streams,
/// `PD <= 150ms` (ST 2022-7:2019 §7 Table 1).
pub const CLASS_C_HBR_PATH_DIFFERENTIAL: Duration = Duration::from_millis(150);

/// Class D (ultra low-skew) path differential bound, `PD <= 150µsec` for SBR
/// and HBR streams (ST 2022-7:2019 §7 Table 1).
pub const CLASS_D_PATH_DIFFERENTIAL: Duration = Duration::from_micros(150);

/// The shortest packet time of ST 2110-30 audio, 125 µs (conformance levels
/// B, BX, C and CX, ST 2110-30:2025 Tables 2 and 3,
/// `private/specs-verified/smpte/st2110/st2110-30-audio.md`).
pub const SHORTEST_AUDIO_PACKET_TIME: Duration = Duration::from_micros(125);

/// [`Profile::Embedded`]'s packet rate: 8 000 packets per second, one ST
/// 2110-30 / AES67 audio stream at [`SHORTEST_AUDIO_PACKET_TIME`].
pub const PACKET_RATE_EMBEDDED: u64 = NANOS_PER_SEC / SHORTEST_AUDIO_PACKET_TIME.as_nanos() as u64;

/// [`Profile::Device`]'s packet rate: 25 646 packets per second, the fastest
/// class SBR stream (just under 270 Mbit/s, §4.2) carried as ST 2022-2
/// MPEG-2 TS over RTP with seven TS packets (1316 octets) per datagram
/// (RFC 2250 §2, `rtp_packet::payload::mp2t::MAX_PAYLOAD`).
pub const PACKET_RATE_DEVICE: u64 =
    HBR_MIN_PAYLOAD_BITS_PER_SECOND.div_ceil(TS_OVER_RTP_PAYLOAD as u64 * BITS_PER_BYTE as u64);

/// [`Profile::Server`]'s packet rate: 270 000 packets per second, the 3 Gbit/s
/// 1080p60 ST 2022-6 stream of ST 2022-7:2019 Annex A ("270 packets
/// (approximately) each millisecond").
pub const PACKET_RATE_SERVER: u64 = 270_000;

/// [`Profile::Headend`]'s packet rate: the Annex A stream as for
/// [`Profile::Server`], the highest packet rate ST 2022-7 names. A faster
/// stream (UHD ST 2110-20, 12G-SDI over ST 2022-6) states its own rate
/// through [`MergeBounds::for_stream`].
pub const PACKET_RATE_HEADEND: u64 = PACKET_RATE_SERVER;

/// Packets of one timestamp from which the timestamp no longer predicts a
/// packet's position within half the sequence space: a quarter of it, the
/// other quarter left to the rate estimate (RFC 3550 §5.1, Annex A).
const PREDICTION_RUN_LIMIT: u64 = SEQ_SPACE.half() / 2;
/// The most distinct packets collected at startup: they are ordered by
/// sequence number alone, unambiguous only within half the space; a quarter
/// leaves that margin to loss.
const STARTUP_PACKETS: usize = PREDICTION_RUN_LIMIT as usize;
/// The candidate slots a merger keeps beyond its window: this stream's
/// packets beyond the window, and a stream it may adopt.
const CANDIDATE_SLOTS: usize = 2;
const TIMESTAMP_SPACE: Modulus = Modulus::new::<{ u32::BITS }>();
const RTP_DATAGRAM: &str = "RTP datagram";
const RTCP_PACKET: &str = "RTCP packet";
const RTP_SEQUENCE: &str = "RTP sequence";
const MARKER_BIT: u8 = 0x80;

/// A receiver classification by the path differential it absorbs (ST
/// 2022-7:2019 §7 Table 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReceiverClass {
    /// Class A: low-skew, intra-facility links.
    A,
    /// Class B: moderate-skew, short-haul links.
    B,
    /// Class C: high-skew, long-haul or special-circumstance links.
    C,
    /// Class D: ultra low-skew, physical-layer LAN redundancy (new in the
    /// 2019 edition).
    D,
}

impl ReceiverClass {
    /// The Table 1 label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::A => "Class A: Low-Skew",
            Self::B => "Class B: Moderate-Skew",
            Self::C => "Class C: High-Skew",
            Self::D => "Class D: Ultra Low-Skew",
        }
    }

    /// The largest path differential `PD` a receiver of this class must
    /// absorb for a stream of class `stream` (§7 Table 1).
    #[must_use]
    pub const fn max_path_differential(self, stream: StreamClass) -> Duration {
        match (self, stream) {
            (Self::A, _) => CLASS_A_PATH_DIFFERENTIAL,
            (Self::B, _) => CLASS_B_PATH_DIFFERENTIAL,
            (Self::C, StreamClass::Sbr) => CLASS_C_SBR_PATH_DIFFERENTIAL,
            (Self::C, StreamClass::Hbr) => CLASS_C_HBR_PATH_DIFFERENTIAL,
            (Self::D, _) => CLASS_D_PATH_DIFFERENTIAL,
        }
    }
}

broadcast_core::impl_spec_display!(ReceiverClass);

/// A stream classification by payload bit rate (ST 2022-7:2019 §4.1, §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StreamClass {
    /// Class SBR: payload bit rate below 270 Mbit/s.
    Sbr,
    /// Class HBR: payload bit rate of 270 Mbit/s or more.
    Hbr,
}

impl StreamClass {
    /// The class of a stream whose payload bit rate is `bits_per_second`.
    #[must_use]
    pub const fn from_payload_bit_rate(bits_per_second: u64) -> Self {
        if bits_per_second >= HBR_MIN_PAYLOAD_BITS_PER_SECOND {
            Self::Hbr
        } else {
            Self::Sbr
        }
    }

    /// The §4 label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Sbr => "class SBR",
            Self::Hbr => "class HBR",
        }
    }
}

broadcast_core::impl_spec_display!(StreamClass);

/// The merger's holds: how long a hole is waited on and how many packets may
/// wait behind holes at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MergeBounds {
    /// How long a hole is waited on, from the arrival of the first packet
    /// held behind it: the path differential the merger absorbs.
    pub max_skew: Duration,
    /// How far, in packets, a datagram may lie from the next output packet
    /// and still belong to the window, which also bounds how many packets
    /// are held behind holes at once. A packet further ahead gives up the
    /// oldest holes until it fits.
    pub max_held: usize,
}

impl MergeBounds {
    /// The bounds for a `class` receiver of a `stream` stream of at most
    /// `packets_per_second`: `max_skew` is Table 1's `PD` and `max_held` is
    /// `ceil(PD x packets_per_second)`, every packet that can arrive while
    /// one hole waits.
    #[must_use]
    pub fn for_stream(class: ReceiverClass, stream: StreamClass, packets_per_second: u64) -> Self {
        let max_skew = class.max_path_differential(stream);
        let packets = (max_skew.as_nanos() * u128::from(packets_per_second))
            .div_ceil(u128::from(NANOS_PER_SEC));
        Self {
            max_skew,
            max_held: usize::try_from(packets).unwrap_or(usize::MAX),
        }
    }

    /// The `profile` preset for a `class` receiver of a `stream` stream:
    /// [`for_stream`](Self::for_stream) at the profile's packet rate
    /// ([`PACKET_RATE_EMBEDDED`], [`PACKET_RATE_DEVICE`],
    /// [`PACKET_RATE_SERVER`], [`PACKET_RATE_HEADEND`]).
    #[must_use]
    pub fn for_profile(profile: Profile, class: ReceiverClass, stream: StreamClass) -> Self {
        Self::for_stream(
            class,
            stream,
            profile.select(
                PACKET_RATE_EMBEDDED,
                PACKET_RATE_DEVICE,
                PACKET_RATE_SERVER,
                PACKET_RATE_HEADEND,
            ),
        )
    }

    /// The most packets a merger under these bounds holds at once: the
    /// window, plus the RFC 3550 §A.1 `MIN_SEQUENTIAL` packets it validates
    /// beyond the window and as many of a stream it may adopt.
    #[must_use]
    pub fn max_waiting(&self) -> usize {
        self.max_held
            .saturating_add(CANDIDATE_SLOTS * usize::from(MIN_SEQUENTIAL))
    }

    /// Replace [`Self::max_skew`].
    #[must_use]
    pub const fn with_max_skew(mut self, value: Duration) -> Self {
        self.max_skew = value;
        self
    }

    /// Replace [`Self::max_held`].
    #[must_use]
    pub const fn with_max_held(mut self, value: usize) -> Self {
        self.max_held = value;
        self
    }
}

/// One of the redundant paths feeding a [`SeamlessMerger`], `0..paths`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathId(usize);

impl PathId {
    /// The path at `index`.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    /// The path's index.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// Why a [`SeamlessMerger`] refused a configuration or an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MergeError {
    /// The merger was asked to merge no path.
    #[error("a seamless merger needs at least one path")]
    ZeroPaths,
    /// [`MergeBounds::max_held`] is zero, so no packet could wait for a copy.
    #[error("a seamless merger needs max_held of at least one packet")]
    ZeroHeld,
    /// [`MergeBounds::max_skew`] is longer than the monotonic clock can
    /// count, so no wait could ever end.
    #[error("max_skew {max_skew:?} is beyond the clock's range")]
    #[non_exhaustive]
    SkewOutOfRange {
        /// The refused wait.
        max_skew: Duration,
    },
    /// A datagram was fed for a path outside `0..paths`.
    #[error("path {path:?} is outside the merger's {paths} paths")]
    #[non_exhaustive]
    UnknownPath {
        /// The path fed.
        path: PathId,
        /// How many paths the merger has.
        paths: usize,
    },
}

/// A datagram of the reconstructed output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPacket<D> {
    datagram: D,
    path: PathId,
    seq: SeqNo,
    ordinal: u64,
    arrived: Instant,
}

impl<D> MergedPacket<D> {
    /// The datagram, as fed.
    #[must_use]
    pub fn datagram(&self) -> &D {
        &self.datagram
    }

    /// The datagram, as fed, consuming the packet.
    #[must_use]
    pub fn into_datagram(self) -> D {
        self.datagram
    }

    /// The path whose copy was used.
    #[must_use]
    pub fn path(&self) -> PathId {
        self.path
    }

    /// Its RTP sequence number.
    #[must_use]
    pub fn seq(&self) -> SeqNo {
        self.seq
    }

    /// Its position, counted from the packet the merger started (or last
    /// resynchronised) on: one more than the packet or loss run before it.
    #[must_use]
    pub fn ordinal(&self) -> u64 {
        self.ordinal
    }

    /// When the copy used arrived.
    #[must_use]
    pub fn arrived(&self) -> Instant {
        self.arrived
    }
}

/// A run of consecutive packets no path delivered in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loss {
    first: SeqNo,
    count: u64,
    ordinal: u64,
}

impl Loss {
    /// The sequence number of the first packet lost.
    #[must_use]
    pub fn first(&self) -> SeqNo {
        self.first
    }

    /// How many packets were lost.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The position of the first packet lost, counted as
    /// [`MergedPacket::ordinal`] is.
    #[must_use]
    pub fn ordinal(&self) -> u64 {
        self.ordinal
    }
}

impl From<Loss> for Damage {
    fn from(loss: Loss) -> Self {
        Damage::new(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            RTP_DATAGRAM,
        )
        .with_ordinal(loss.ordinal)
        .with_count(loss.count)
    }
}

/// What a [`SeamlessMerger`] emits, in output order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeOutput<D> {
    /// The next datagram of the reconstructed stream.
    Packet(MergedPacket<D>),
    /// Packets no path delivered in time, between the packets around it.
    Lost(Loss),
    /// Something the merger skipped (see the module's report list).
    Damage(Damage),
}

/// One datagram as it arrived, with the RTP header fields the merger reads.
#[derive(Debug)]
struct Held<D> {
    datagram: D,
    path: PathId,
    seq: SeqNo,
    timestamp: u32,
    ssrc: Ssrc,
    arrived: Instant,
}

/// The distinct packets collected while the merger establishes where the
/// output starts.
#[derive(Debug)]
struct Startup<D> {
    until: Instant,
    latest: Instant,
    pending: Vec<Held<D>>,
    seen: BTreeSet<(u32, u16)>,
}

/// Packets outside the window, kept while RFC 3550 §A.1 validation decides
/// whether they start a stream to adopt.
#[derive(Debug)]
struct Candidate<D> {
    ssrc: Ssrc,
    validity: SeqValidity,
    packets: VecDeque<Held<D>>,
}

#[derive(Debug, Clone, Copy)]
struct TimelinePoint {
    ext: u64,
    position: i128,
}

/// A stretch of the stream between timestamp discontinuities: its first
/// and latest placed packets.
#[derive(Debug, Clone, Copy)]
struct Segment {
    first: TimelinePoint,
    latest: TimelinePoint,
    latest_raw: u32,
}

impl Segment {
    /// The position this stretch's timestamp rate predicts for `timestamp`.
    fn predict(&self, timestamp: u32) -> Option<i128> {
        let ticks = self.latest.position - self.first.position;
        let packets = i128::from(self.latest.ext) - i128::from(self.first.ext);
        if ticks <= 0 || packets <= 0 {
            return None;
        }
        let offset =
            i128::from(TIMESTAMP_SPACE.signed(u64::from(self.latest_raw), u64::from(timestamp)));
        Some(i128::from(self.latest.ext) + offset * packets / ticks)
    }
}

/// The stream's timestamp rate, learnt from the new packets placed inside
/// the window, to predict a packet's position from its RTP timestamp
/// (Annex A). A discontinuity starts a new stretch; the one before it is
/// kept, so a copy sent before the jump but arriving after it is still
/// placed.
#[derive(Debug)]
struct TimestampRate {
    unwrapper: Unwrapper,
    current: Option<Segment>,
    previous: Option<Segment>,
    run: u64,
    longest_run: u64,
}

impl TimestampRate {
    fn new() -> Self {
        Self {
            unwrapper: Unwrapper::new(TIMESTAMP_SPACE),
            current: None,
            previous: None,
            run: 0,
            longest_run: 0,
        }
    }

    fn observe(&mut self, ext: u64, timestamp: u32) {
        let off = |predicted: Option<i128>| {
            predicted
                .map(|p| (p - i128::from(ext)).unsigned_abs() > u128::from(PREDICTION_RUN_LIMIT))
        };
        if off(self.predict(timestamp)) == Some(true) {
            if off(self.predict_previous(timestamp)) == Some(false) {
                return;
            }
            self.unwrapper = Unwrapper::new(TIMESTAMP_SPACE);
            self.previous = self.current.take();
        }
        let same = self.current.is_some_and(|c| c.latest_raw == timestamp);
        self.run = if same { self.run + 1 } else { 1 };
        self.longest_run = self.longest_run.max(self.run);
        let point = TimelinePoint {
            ext,
            position: self.unwrapper.unwrap(u64::from(timestamp)),
        };
        let first = self.current.map_or(point, |c| c.first);
        self.current = Some(Segment {
            first,
            latest: point,
            latest_raw: timestamp,
        });
    }

    /// The position the current stretch predicts for `timestamp`, or `None`
    /// while there is no rate or packets sharing one timestamp make it too
    /// coarse.
    fn predict(&self, timestamp: u32) -> Option<i128> {
        if self.long_runs() {
            return None;
        }
        self.current?.predict(timestamp)
    }

    /// The position the stretch before the last discontinuity predicts.
    fn predict_previous(&self, timestamp: u32) -> Option<i128> {
        if self.long_runs() {
            return None;
        }
        self.previous?.predict(timestamp)
    }

    /// Whether packets sharing one timestamp have made the prediction too
    /// coarse (a video frame of a quarter of the sequence space or more).
    fn long_runs(&self) -> bool {
        self.longest_run >= PREDICTION_RUN_LIMIT
    }

    fn can_predict(&self) -> bool {
        self.predict(0).is_some() || self.predict_previous(0).is_some()
    }

    fn is_behind(&self, timestamp: u32) -> bool {
        self.current.is_some_and(|c| {
            TIMESTAMP_SPACE.signed(u64::from(c.latest_raw), u64::from(timestamp)) < 0
        })
    }
}

/// The ST 2022-7 merger: redundant RTP paths in, one RTP stream out. See the
/// [module docs](self).
///
/// `D` is the caller's datagram type (`Vec<u8>`, `bytes::Bytes`, ...); the
/// merger reads the RTP header through `AsRef<[u8]>` and hands the chosen
/// datagram back unchanged.
#[derive(Debug)]
pub struct SeamlessMerger<D> {
    bounds: MergeBounds,
    window: u64,
    paths: usize,
    buffer: ReorderBuffer<Held<D>>,
    startup: Option<Startup<D>>,
    ssrc: Option<Ssrc>,
    rate: TimestampRate,
    ahead: Option<Candidate<D>>,
    adopt: Option<Candidate<D>>,
    path_in_window: Vec<bool>,
    last_in_window: Option<Instant>,
    last_new: Option<Instant>,
    longest_gap: Duration,
    out: VecDeque<MergeOutput<D>>,
}

impl<D: AsRef<[u8]>> SeamlessMerger<D> {
    /// A merger of `paths` redundant paths under `bounds`.
    ///
    /// # Errors
    ///
    /// [`MergeError::ZeroPaths`] for no path, [`MergeError::ZeroHeld`] when
    /// `bounds.max_held` is zero, [`MergeError::SkewOutOfRange`] when
    /// `bounds.max_skew` is beyond the range of [`Instant`].
    pub fn new(paths: usize, bounds: MergeBounds) -> Result<Self, MergeError> {
        if paths == 0 {
            return Err(MergeError::ZeroPaths);
        }
        if bounds.max_held == 0 {
            return Err(MergeError::ZeroHeld);
        }
        if Instant::ZERO.checked_add(bounds.max_skew).is_none() {
            return Err(MergeError::SkewOutOfRange {
                max_skew: bounds.max_skew,
            });
        }
        Ok(Self {
            bounds,
            window: u64::try_from(bounds.max_held).unwrap_or(u64::MAX),
            paths,
            buffer: ReorderBuffer::new(),
            startup: None,
            ssrc: None,
            rate: TimestampRate::new(),
            ahead: None,
            adopt: None,
            path_in_window: alloc::vec![true; paths],
            last_in_window: None,
            last_new: None,
            longest_gap: Duration::ZERO,
            out: VecDeque::new(),
        })
    }

    /// How many packets wait: behind holes, for the output to start, or for
    /// validation as a new stream.
    #[must_use]
    pub fn held(&self) -> usize {
        self.buffer.held_len()
            + self.startup.as_ref().map_or(0, |s| s.pending.len())
            + [&self.ahead, &self.adopt]
                .iter()
                .filter_map(|slot| slot.as_ref())
                .map(|c| c.packets.len())
                .sum::<usize>()
    }

    /// The bounds the merger was built with.
    #[must_use]
    pub fn bounds(&self) -> MergeBounds {
        self.bounds
    }

    /// How long no packet inside the window must arrive before the merger
    /// adopts another stream: the larger of `max_skew` and `MIN_SEQUENTIAL`
    /// times the longest gap seen between new packets.
    #[must_use]
    pub fn outage_after(&self) -> Duration {
        self.bounds
            .max_skew
            .max(self.longest_gap.saturating_mul(u32::from(MIN_SEQUENTIAL)))
    }

    fn arrive(&mut self, path: PathId, datagram: D, now: Instant) -> Result<(), MergeError> {
        if path.0 >= self.paths {
            return Err(MergeError::UnknownPath {
                path,
                paths: self.paths,
            });
        }
        let Ok(packet) = RtpPacket::parse(datagram.as_ref()) else {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_DATAGRAM,
            );
            return Ok(());
        };
        let marker = if packet.marker { MARKER_BIT } else { 0 };
        if (PT_SENDER_REPORT..=PT_APP).contains(&(marker | packet.payload_type)) {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTCP_PACKET,
            );
            return Ok(());
        }
        let held = Held {
            seq: packet.sequence_number,
            timestamp: packet.timestamp,
            ssrc: packet.ssrc,
            datagram,
            path,
            arrived: now,
        };
        if self.startup.is_some() {
            self.collect(held);
        } else if self.ssrc.is_none() {
            self.begin_startup(alloc::vec![held]);
        } else {
            self.place(held);
        }
        Ok(())
    }

    /// Collect arrivals for `max_skew` from the first before choosing where
    /// the output starts, so a packet whose copies all came later than its
    /// successor's is not lost at startup (`PT` is set at startup, §7).
    fn begin_startup(&mut self, first: Vec<Held<D>>) {
        self.ssrc = None;
        self.ahead = None;
        self.adopt = None;
        self.last_new = None;
        self.longest_gap = Duration::ZERO;
        let Some(arrived) = first.first().map(|held| held.arrived) else {
            return;
        };
        self.startup = Some(Startup {
            until: arrived.checked_add(self.bounds.max_skew).unwrap_or(arrived),
            latest: arrived,
            pending: Vec::new(),
            seen: BTreeSet::new(),
        });
        for held in first {
            self.collect(held);
        }
    }

    fn collect(&mut self, held: Held<D>) {
        let Some(startup) = &mut self.startup else {
            return;
        };
        startup.latest = startup.latest.max(held.arrived);
        if startup.seen.insert((held.ssrc.get(), held.seq.get())) {
            startup.pending.push(held);
        }
        if startup.pending.len() >= self.bounds.max_held.min(STARTUP_PACKETS) {
            self.end_startup();
        }
    }

    /// Start the output at the earliest packet of the SSRC that sent most of
    /// the collected packets, no further back than their number, then place
    /// every collected arrival in turn.
    fn end_startup(&mut self) {
        let Some(Startup {
            pending, latest, ..
        }) = self.startup.take()
        else {
            return;
        };
        let mut sent: BTreeMap<u32, usize> = BTreeMap::new();
        for held in &pending {
            *sent.entry(held.ssrc.get()).or_default() += 1;
        }
        let Some(first) = pending
            .iter()
            .max_by_key(|held| (sent.get(&held.ssrc.get()), core::cmp::Reverse(held.arrived)))
        else {
            return;
        };
        let ssrc = first.ssrc;
        let reach = u64::try_from(sent.get(&ssrc.get()).copied().unwrap_or(0)).unwrap_or(u64::MAX);
        let from_first =
            |seq: SeqNo| SEQ_SPACE.signed(u64::from(first.seq.get()), u64::from(seq.get()));
        let earliest = pending
            .iter()
            .filter(|held| held.ssrc == ssrc && from_first(held.seq).unsigned_abs() <= reach)
            .map(|held| held.seq)
            .min_by_key(|seq| from_first(*seq))
            .unwrap_or(first.seq);
        self.buffer.restart(earliest.get());
        self.ssrc = Some(ssrc);
        self.rate = TimestampRate::new();
        self.last_in_window = Some(latest);
        for held in pending {
            self.place(held);
        }
    }

    fn place(&mut self, held: Held<D>) {
        if self.ssrc != Some(held.ssrc) {
            self.outside(held, false);
            return;
        }
        let distance = self.distance(held.seq, held.timestamp);
        if distance.unsigned_abs() <= self.effective_window() {
            self.inside(held, distance);
        } else {
            let ahead = distance > 0 && !self.rate.is_behind(held.timestamp);
            self.outside(held, ahead);
        }
    }

    fn inside(&mut self, held: Held<D>, distance: i64) {
        let index = held.path.0;
        self.last_in_window = self.last_in_window.max(Some(held.arrived));
        self.path_in_window[index] = true;
        let new = distance == 0 || (distance > 0 && !self.buffer.holds(distance));
        if new {
            if let Some(previous) = self.last_new {
                self.longest_gap = self
                    .longest_gap
                    .max(held.arrived.saturating_duration_since(previous));
            }
            self.last_new = Some(held.arrived);
            let ext = self.buffer.ext_ahead(distance);
            self.rate.observe(ext, held.timestamp);
        }
        if distance == 0 {
            self.release(held);
            self.drain();
        } else if new {
            self.buffer.hold(distance, held);
        }
    }

    /// A packet that is not a copy inside the window. `ahead`: this SSRC,
    /// further ahead than the window, timestamp not behind the output.
    fn outside(&mut self, held: Held<D>, ahead: bool) {
        let index = held.path.0;
        let at = held.arrived;
        if !ahead && core::mem::replace(&mut self.path_in_window[index], false) {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_DATAGRAM,
            );
        }
        if !self.offer(held, ahead) {
            return;
        }
        if ahead {
            if let Some(candidate) = self.ahead.take() {
                if let Some(furthest) = candidate.packets.back() {
                    self.make_room(furthest.seq, furthest.timestamp);
                }
                for held in candidate.packets {
                    self.place_made_room(held);
                }
            }
            return;
        }
        let outage = self
            .last_in_window
            .is_none_or(|last| at.saturating_duration_since(last) >= self.outage_after());
        if outage && let Some(candidate) = self.adopt.take() {
            self.flush();
            self.report(Severity::Degraded, DamageKind::Resynchronised, RTP_SEQUENCE);
            self.begin_startup(candidate.packets.into_iter().collect());
        }
    }

    /// Keep `held` as part of a candidate: this stream's packets beyond the
    /// window (`ahead`) or a stream to adopt, each in its own slot so one
    /// cannot reset the other's validation. Whether RFC 3550 §A.1
    /// validation now accepts the candidate.
    fn offer(&mut self, held: Held<D>, ahead: bool) -> bool {
        let slot = if ahead { &self.ahead } else { &self.adopt };
        let continues = slot.as_ref().is_some_and(|c| {
            c.ssrc == held.ssrc
                && c.packets
                    .back()
                    .is_some_and(|last| last.seq.wrapping_next() == held.seq)
        });
        if !continues {
            if ahead {
                self.drop_ahead();
            }
            let mut validity = SeqValidity::default();
            validity.new_source(held.seq.get());
            let fresh = Some(Candidate {
                ssrc: held.ssrc,
                validity,
                packets: VecDeque::new(),
            });
            if ahead {
                self.ahead = fresh;
            } else {
                self.adopt = fresh;
            }
        }
        let slot = if ahead {
            &mut self.ahead
        } else {
            &mut self.adopt
        };
        let Some(candidate) = slot else {
            return false;
        };
        let verdict = candidate.validity.update_seq(held.seq.get());
        candidate.packets.push_back(held);
        while candidate.packets.len() > usize::from(MIN_SEQUENTIAL) {
            candidate.packets.pop_front();
        }
        matches!(verdict, SeqVerdict::Valid { .. })
    }

    /// Discard the packets beyond the window that were never validated:
    /// content the output never got, so the discard is reported. A stream
    /// not adopted needs no report here; its path's departure was reported.
    fn drop_ahead(&mut self) {
        if self.ahead.take().is_some_and(|c| !c.packets.is_empty()) {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_DATAGRAM,
            );
        }
    }

    /// Give up the oldest holes, reporting each, until the packet `seq` lies
    /// inside the window.
    fn make_room(&mut self, seq: SeqNo, timestamp: u32) {
        loop {
            let distance = self.distance(seq, timestamp);
            let window = self.effective_window();
            let Ok(beyond) = u64::try_from(distance) else {
                break;
            };
            if beyond <= window {
                break;
            }
            if self.buffer.held_len() > 0 {
                self.skip_hole();
            } else {
                let target = self.buffer.expected_ext().saturating_add(beyond - window);
                self.skip_to(target);
            }
        }
    }

    fn place_made_room(&mut self, held: Held<D>) {
        let distance = self.distance(held.seq, held.timestamp);
        if distance.unsigned_abs() <= self.effective_window() {
            self.inside(held, distance);
        } else {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_DATAGRAM,
            );
        }
    }

    /// The window in packets, at most a quarter of the sequence space unless
    /// the timestamp prediction can resolve more: a packet just beyond it
    /// must still read as ahead, with the margin RFC 3550 §A.1 validation
    /// needs, before its sequence number wraps to look behind.
    fn effective_window(&self) -> u64 {
        if self.rate.can_predict() {
            self.window
        } else {
            self.window.min(PREDICTION_RUN_LIMIT)
        }
    }

    /// The packet's signed distance from the next output packet: its
    /// sequence number's nearest reading, moved by whole wraps where the
    /// timestamp says so. A move forward is taken only for a window wider
    /// than half the space, and only for a packet the sequence number puts
    /// behind or while the held packets already span half the space (Annex
    /// A); otherwise a forward timestamp jump (RFC 3550 §5.1) would push a
    /// packet a wrap ahead. A move back marks a copy delayed by whole wraps
    /// as stale. A prediction further from the sequence number than the
    /// window plus one wrap comes from across a timestamp discontinuity and
    /// is not used: such a copy is taken by its sequence number, so a path
    /// lagging by more than that (far beyond any Table 1 class) is not told
    /// from the stream.
    fn distance(&self, seq: SeqNo, timestamp: u32) -> i64 {
        let near = self.buffer.distance(seq.get());
        let stale = near - SEQ_SPACE.modulus().cast_signed();
        let predictions = [
            self.rate.predict(timestamp),
            self.rate.predict_previous(timestamp),
        ];
        if predictions.iter().all(Option::is_none) {
            let frame_behind = self.rate.long_runs() && near > 0 && self.rate.is_behind(timestamp);
            return if frame_behind { stale } else { near };
        }
        let expected = i128::from(self.buffer.expected_ext());
        let plausible = self.window.saturating_add(SEQ_SPACE.modulus());
        let Some(reference) = predictions
            .into_iter()
            .flatten()
            .filter_map(|predicted| i64::try_from(predicted - expected).ok())
            .find(|reference| (reference - near).unsigned_abs() <= plausible)
        else {
            return near;
        };
        let raw = u64::from(seq.get().wrapping_sub(self.buffer.expected()));
        let spans_half = self.buffer.held_len() as u64 >= SEQ_SPACE.half();
        let forward_allowed = self.window >= SEQ_SPACE.half() && (near < 0 || spans_half);
        match SEQ_SPACE.extend_near(reference, raw) {
            Some(resolved) if resolved < near || (resolved > near && forward_allowed) => resolved,
            _ => near,
        }
    }

    fn release(&mut self, held: Held<D>) {
        let ext = self.buffer.expected_ext();
        Self::emit(&mut self.out, ext, held);
        self.buffer.advance();
    }

    fn drain(&mut self) {
        let Self { buffer, out, .. } = self;
        let mut ext = buffer.expected_ext();
        buffer.drain(|held| {
            Self::emit(out, ext, held);
            ext = ext.saturating_add(1);
        });
    }

    fn emit(out: &mut VecDeque<MergeOutput<D>>, ext: u64, held: Held<D>) {
        out.push_back(MergeOutput::Packet(MergedPacket {
            datagram: held.datagram,
            path: held.path,
            seq: held.seq,
            ordinal: ext,
            arrived: held.arrived,
        }));
    }

    /// Give up the packets before the extended count `target`, reporting
    /// them, and release what follows.
    fn skip_to(&mut self, target: u64) {
        let skipped = self.buffer.skip_to(target);
        if skipped.lost() > 0 {
            self.out.push_back(MergeOutput::Lost(Loss {
                first: SeqNo::new(skipped.from_seq),
                count: skipped.lost(),
                ordinal: skipped.from_ext,
            }));
        }
        self.drain();
    }

    /// Give up the hole before the first held packet and release what
    /// follows it.
    fn skip_hole(&mut self) {
        if let Some((ext, _)) = self.buffer.first_held() {
            self.skip_to(ext);
        }
    }

    fn flush(&mut self) {
        while self.buffer.held_len() > 0 {
            self.skip_hole();
        }
    }

    fn report(&mut self, severity: Severity, kind: DamageKind, what: &'static str) {
        self.out
            .push_back(MergeOutput::Damage(Damage::new(kind, severity, what)));
    }
}

impl<D: AsRef<[u8]>> Stage for SeamlessMerger<D> {
    type In<'a> = (PathId, D);
    type Out = MergeOutput<D>;
    type Error = MergeError;

    fn feed(&mut self, (path, datagram): (PathId, D), now: Instant) -> Result<(), MergeError> {
        self.arrive(path, datagram, now)
    }

    fn poll(&mut self) -> Option<MergeOutput<D>> {
        self.out.pop_front()
    }

    fn finish(&mut self) -> Result<(), MergeError> {
        self.end_startup();
        self.flush();
        self.drop_ahead();
        self.adopt = None;
        Ok(())
    }

    fn next_deadline(&self) -> Option<Instant> {
        if let Some(startup) = &self.startup {
            return Some(startup.until);
        }
        let (_, held) = self.buffer.first_held()?;
        held.arrived.checked_add(self.bounds.max_skew)
    }

    fn on_deadline(&mut self, now: Instant) -> Result<(), MergeError> {
        while let Some(due) = self.next_deadline().filter(|due| *due <= now) {
            if self.startup.as_ref().is_some_and(|s| s.until == due) {
                self.end_startup();
            } else {
                self.skip_hole();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    const SSRC: u32 = 0x1234_5678;
    const STEP: u32 = 48;
    const MS: u64 = 1_000_000;
    const SKEW: u64 = 10;
    const FIRST: u16 = 100;

    fn rtp_with(seq: u16, timestamp: u32, ssrc: u32) -> Vec<u8> {
        let mut d = vec![0x80, 97];
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&timestamp.to_be_bytes());
        d.extend_from_slice(&ssrc.to_be_bytes());
        d.extend_from_slice(&seq.to_be_bytes());
        d
    }

    fn rtp(seq: u16, ssrc: u32) -> Vec<u8> {
        rtp_with(seq, u32::from(seq) * STEP, ssrc)
    }

    fn at(ms: u64) -> Instant {
        Instant::from_nanos(ms * MS)
    }

    fn bounds(held: usize) -> MergeBounds {
        MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr)
            .with_max_skew(Duration::from_millis(SKEW))
            .with_max_held(held)
    }

    fn merger(paths: usize, b: MergeBounds) -> SeamlessMerger<Vec<u8>> {
        SeamlessMerger::new(paths, b).unwrap()
    }

    fn feed(m: &mut SeamlessMerger<Vec<u8>>, path: usize, seq: u16, ms: u64) {
        m.feed((PathId::new(path), rtp(seq, SSRC)), at(ms)).unwrap();
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Packet(u16, usize),
        Lost(u16, u64),
        Damage(DamageKind, Severity),
    }

    const DEPARTED: Seen = Seen::Damage(DamageKind::MediaUnitDropped, Severity::Informational);
    const RESYNC: Seen = Seen::Damage(DamageKind::Resynchronised, Severity::Degraded);

    fn drain(m: &mut SeamlessMerger<Vec<u8>>) -> Vec<Seen> {
        let mut seen = Vec::new();
        while let Some(o) = m.poll() {
            seen.push(match o {
                MergeOutput::Packet(p) => Seen::Packet(p.seq().get(), p.path().get()),
                MergeOutput::Lost(l) => Seen::Lost(l.first().get(), l.count()),
                MergeOutput::Damage(d) => Seen::Damage(d.kind(), d.severity()),
            });
        }
        seen
    }

    /// A merger past its startup, having delivered `FIRST` from path 0.
    fn started(paths: usize, held: usize) -> SeamlessMerger<Vec<u8>> {
        let mut m = merger(paths, bounds(held));
        feed(&mut m, 0, FIRST, 0);
        feed(&mut m, paths - 1, FIRST, SKEW - 1);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(FIRST, 0)]);
        m
    }

    #[test]
    fn startup_waits_max_skew_and_starts_at_the_earliest_packet() {
        let mut m = merger(2, bounds(16));
        feed(&mut m, 0, 101, 0);
        feed(&mut m, 0, 102, 1);
        assert_eq!(m.next_deadline(), Some(at(SKEW)));
        feed(&mut m, 1, 100, 4);
        assert_eq!(m.held(), 3);
        m.on_deadline(at(SKEW - 1)).unwrap();
        assert_eq!(drain(&mut m), []);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Packet(100, 1),
                Seen::Packet(101, 0),
                Seen::Packet(102, 0)
            ]
        );
        assert_eq!(m.next_deadline(), None);
    }

    #[test]
    fn startup_ends_early_when_max_held_distinct_packets_arrived() {
        let mut m = merger(2, bounds(2));
        feed(&mut m, 0, 101, 0);
        feed(&mut m, 1, 101, 0);
        assert_eq!(m.held(), 1, "a second copy is not a second packet");
        assert_eq!(drain(&mut m), []);
        feed(&mut m, 0, 100, 1);
        assert_eq!(drain(&mut m), [Seen::Packet(100, 0), Seen::Packet(101, 0)]);
    }

    #[test]
    fn startup_follows_the_ssrc_that_sent_most() {
        let mut m = merger(2, bounds(16));
        m.feed((PathId::new(1), rtp(7, SSRC + 1)), at(0)).unwrap();
        feed(&mut m, 0, 101, 1);
        feed(&mut m, 0, 102, 2);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [DEPARTED, Seen::Packet(101, 0), Seen::Packet(102, 0)]
        );
    }

    #[test]
    fn startup_ties_go_to_the_first_arrival() {
        let mut m = merger(2, bounds(16));
        feed(&mut m, 0, 101, 0);
        m.feed((PathId::new(1), rtp(7, SSRC + 1)), at(1)).unwrap();
        m.finish().unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(101, 0), DEPARTED]);
    }

    #[test]
    fn startup_reaches_back_no_further_than_the_packets_collected() {
        let mut m = merger(1, bounds(16));
        feed(&mut m, 0, 100, 0);
        feed(&mut m, 0, 90, 1);
        feed(&mut m, 0, 98, 2);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(98, 0), Seen::Lost(99, 1), Seen::Packet(100, 0)],
            "90 lies before the start, so it is no part of the output"
        );
    }

    #[test]
    fn the_first_copy_is_used_and_the_second_discarded() {
        let mut m = started(2, 16);
        feed(&mut m, 1, FIRST, 11);
        feed(&mut m, 1, 101, 12);
        feed(&mut m, 0, 101, 13);
        assert_eq!(drain(&mut m), [Seen::Packet(101, 1)]);
        assert_eq!(m.next_deadline(), None);
        feed(&mut m, 0, 103, 14);
        feed(&mut m, 1, 103, 15);
        feed(&mut m, 1, 102, 16);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(102, 1), Seen::Packet(103, 0)],
            "a held packet keeps its first copy"
        );
    }

    #[test]
    fn a_hole_waits_for_the_copy_on_another_path() {
        let mut m = started(2, 16);
        feed(&mut m, 0, 102, 12);
        assert_eq!(drain(&mut m), []);
        assert_eq!(m.held(), 1);
        assert_eq!(m.next_deadline(), Some(at(12 + SKEW)));
        m.on_deadline(at(21)).unwrap();
        feed(&mut m, 1, 101, 21);
        assert_eq!(drain(&mut m), [Seen::Packet(101, 1), Seen::Packet(102, 0)]);
        assert_eq!(m.held(), 0);
    }

    #[test]
    fn a_hole_no_path_fills_is_one_loss_when_its_wait_expires() {
        let mut m = started(2, 16);
        feed(&mut m, 0, 103, 13);
        feed(&mut m, 0, 104, 14);
        m.on_deadline(at(22)).unwrap();
        assert_eq!(drain(&mut m), []);
        m.on_deadline(at(23)).unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(101, 2),
                Seen::Packet(103, 0),
                Seen::Packet(104, 0)
            ]
        );
        feed(&mut m, 1, 101, 24);
        assert_eq!(
            drain(&mut m),
            [],
            "a copy arriving after the give-up is late"
        );
    }

    /// The deadline is exact: a copy one nanosecond before `max_skew` after
    /// the packet behind the hole fills it, one at `max_skew` does not, for
    /// every Table 1 maximum, at the 125 µs packet time.
    #[test]
    fn the_hole_wait_ends_exactly_at_max_skew() {
        let spacing = SHORTEST_AUDIO_PACKET_TIME.as_nanos() as u64;
        for (class, stream) in [
            (ReceiverClass::A, StreamClass::Sbr),
            (ReceiverClass::B, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Hbr),
            (ReceiverClass::D, StreamClass::Sbr),
        ] {
            let b = MergeBounds::for_stream(class, stream, PACKET_RATE_EMBEDDED);
            let skew = b.max_skew.as_nanos() as u64;
            for (late, filled) in [(skew - 1, true), (skew, false)] {
                let mut m = merger(2, b);
                let ns = |i: u64| Instant::from_nanos(i * spacing);
                m.feed((PathId::new(0), rtp(0, SSRC)), ns(0)).unwrap();
                m.on_deadline(Instant::from_nanos(skew)).unwrap();
                let start = skew.div_ceil(spacing) + 1;
                m.feed((PathId::new(0), rtp(1, SSRC)), ns(start)).unwrap();
                m.feed((PathId::new(0), rtp(3, SSRC)), ns(start + 1))
                    .unwrap();
                let copy = Instant::from_nanos((start + 1) * spacing + late);
                m.on_deadline(copy).unwrap();
                m.feed((PathId::new(1), rtp(2, SSRC)), copy).unwrap();
                let seen = drain(&mut m);
                let expected = if filled {
                    vec![
                        Seen::Packet(0, 0),
                        Seen::Packet(1, 0),
                        Seen::Packet(2, 1),
                        Seen::Packet(3, 0),
                    ]
                } else {
                    vec![
                        Seen::Packet(0, 0),
                        Seen::Packet(1, 0),
                        Seen::Lost(2, 1),
                        Seen::Packet(3, 0),
                    ]
                };
                assert_eq!(seen, expected, "{class} {stream} copy {late} ns after");
            }
        }
    }

    /// A packet beyond the window gives up the oldest holes, each reported
    /// with its true size, so every sequence number is delivered or lost.
    #[test]
    fn a_packet_beyond_the_window_gives_up_the_oldest_holes() {
        let mut m = started(1, 3);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 103, 11);
        feed(&mut m, 0, 105, 11);
        assert_eq!(
            drain(&mut m),
            [],
            "one packet beyond the window waits for a second"
        );
        assert_eq!(m.held(), 3);
        feed(&mut m, 0, 106, 11);
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(101, 1),
                Seen::Packet(102, 0),
                Seen::Packet(103, 0),
            ]
        );
        feed(&mut m, 0, 112, 12);
        feed(&mut m, 0, 113, 12);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(104, 1),
                Seen::Packet(105, 0),
                Seen::Packet(106, 0),
                Seen::Lost(107, 3),
                Seen::Lost(110, 2),
                Seen::Packet(112, 0),
                Seen::Packet(113, 0)
            ]
        );
    }

    #[test]
    fn another_stream_interleaved_does_not_stall_making_room() {
        let mut m = started(2, 3);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 103, 11);
        feed(&mut m, 0, 104, 11);
        feed(&mut m, 0, 106, 11);
        m.feed((PathId::new(1), rtp(500, SSRC + 1)), at(11))
            .unwrap();
        feed(&mut m, 0, 107, 11);
        assert_eq!(
            drain(&mut m),
            [
                DEPARTED,
                Seen::Lost(101, 1),
                Seen::Packet(102, 0),
                Seen::Packet(103, 0),
                Seen::Packet(104, 0),
            ]
        );
    }

    #[test]
    fn a_single_far_packet_is_not_adopted_and_its_discard_is_reported() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 9_000, 11);
        feed(&mut m, 0, 101, 12);
        assert_eq!(drain(&mut m), [Seen::Packet(101, 0)]);
        feed(&mut m, 0, 102, 13);
        m.finish().unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(102, 0), DEPARTED]);
    }

    #[test]
    fn a_far_ahead_packet_whose_timestamp_is_behind_is_stale() {
        let mut m = started(2, 4);
        m.feed((PathId::new(1), rtp_with(9_000, 0, SSRC)), at(11))
            .unwrap();
        m.feed((PathId::new(1), rtp_with(9_001, 0, SSRC)), at(12))
            .unwrap();
        feed(&mut m, 0, 101, 13);
        assert_eq!(drain(&mut m), [DEPARTED, Seen::Packet(101, 0)]);
    }

    #[test]
    fn finish_gives_up_every_hole() {
        let mut m = started(1, 8);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 105, 11);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(101, 1),
                Seen::Packet(102, 0),
                Seen::Lost(103, 2),
                Seen::Packet(105, 0)
            ]
        );
    }

    #[test]
    fn finish_during_startup_delivers_what_was_collected() {
        let mut m = merger(1, bounds(8));
        feed(&mut m, 0, 5, 0);
        feed(&mut m, 0, 3, 0);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(3, 0), Seen::Lost(4, 1), Seen::Packet(5, 0)]
        );
    }

    #[test]
    fn sequence_numbers_wrap() {
        let mut m = merger(2, bounds(8));
        let feed = |m: &mut SeamlessMerger<Vec<u8>>, path: usize, seq: u16, ms: u64| {
            let timestamp = u32::from(seq.wrapping_sub(u16::MAX - 1)) * STEP;
            m.feed((PathId::new(path), rtp_with(seq, timestamp, SSRC)), at(ms))
                .unwrap();
        };
        feed(&mut m, 0, u16::MAX - 1, 0);
        feed(&mut m, 0, 0, 5);
        m.on_deadline(at(SKEW)).unwrap();
        feed(&mut m, 1, u16::MAX, 12);
        feed(&mut m, 1, 1, 13);
        assert_eq!(
            drain(&mut m),
            [
                Seen::Packet(u16::MAX - 1, 0),
                Seen::Packet(u16::MAX, 1),
                Seen::Packet(0, 0),
                Seen::Packet(1, 1)
            ]
        );
    }

    #[test]
    fn a_datagram_that_is_not_rtp_is_reported_and_skipped() {
        let mut m = merger(1, bounds(8));
        m.feed((PathId::new(0), vec![0x80, 97, 0]), at(0)).unwrap();
        assert_eq!(drain(&mut m), [DEPARTED]);
        assert_eq!(m.held(), 0);
    }

    #[test]
    fn rtcp_sharing_the_port_is_reported_and_skipped() {
        let mut m = started(1, 8);
        for packet_type in PT_SENDER_REPORT..=PT_APP {
            let mut sr = vec![0x80, packet_type, 0, 6];
            sr.extend_from_slice(&SSRC.to_be_bytes());
            sr.extend_from_slice(&[0xAB; 20]);
            m.feed((PathId::new(0), sr), at(11)).unwrap();
        }
        assert_eq!(drain(&mut m).len(), 5);
        assert_eq!(m.held(), 0);
        let mut marked = rtp(101, SSRC);
        marked[1] = MARKER_BIT | 97;
        m.feed((PathId::new(0), marked), at(12)).unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(101, 0)],
            "a marked media packet is media"
        );
    }

    #[test]
    fn an_unknown_path_is_an_error() {
        let mut m = merger(2, bounds(8));
        let err = m.feed((PathId::new(2), rtp(1, SSRC)), at(0)).unwrap_err();
        assert_eq!(
            err,
            MergeError::UnknownPath {
                path: PathId::new(2),
                paths: 2
            }
        );
        assert_eq!(m.held(), 0);
    }

    #[test]
    fn a_merger_needs_a_path_a_hold_and_a_countable_skew() {
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(0, bounds(8)).unwrap_err(),
            MergeError::ZeroPaths
        );
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(0)).unwrap_err(),
            MergeError::ZeroHeld
        );
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(8).with_max_skew(Duration::MAX)).unwrap_err(),
            MergeError::SkewOutOfRange {
                max_skew: Duration::MAX
            }
        );
        let longest = Duration::from_nanos(u64::MAX);
        assert!(SeamlessMerger::<Vec<u8>>::new(2, bounds(8).with_max_skew(longest)).is_ok());
        assert_eq!(merger(2, bounds(8)).bounds(), bounds(8));
    }

    #[test]
    fn a_path_outside_the_window_is_reported_once_per_departure() {
        let mut m = started(2, 4);
        feed(&mut m, 1, 90, 11);
        feed(&mut m, 1, 91, 12);
        feed(&mut m, 0, 101, 13);
        assert_eq!(drain(&mut m), [DEPARTED, Seen::Packet(101, 0)]);
        feed(&mut m, 1, 99, 14);
        feed(&mut m, 1, 80, 15);
        assert_eq!(
            drain(&mut m),
            [DEPARTED],
            "a path back in the window is reported again when it leaves"
        );
    }

    #[test]
    fn another_ssrc_is_adopted_only_validated_and_after_an_outage() {
        let mut m = started(2, 4);
        let foreign = |m: &mut SeamlessMerger<Vec<u8>>, seq: u16, ms: u64| {
            m.feed((PathId::new(1), rtp(seq, SSRC + 1)), at(ms))
                .unwrap();
        };
        foreign(&mut m, 500, 11);
        foreign(&mut m, 501, 12);
        assert_eq!(
            drain(&mut m),
            [DEPARTED],
            "validated but the stream is live"
        );
        foreign(&mut m, 502, 18);
        assert_eq!(drain(&mut m), []);
        foreign(&mut m, 503, 19);
        assert_eq!(drain(&mut m), [RESYNC], "silent for max_skew since 9 ms");
        foreign(&mut m, 504, 20);
        m.on_deadline(at(29)).unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Packet(502, 1),
                Seen::Packet(503, 1),
                Seen::Packet(504, 1)
            ]
        );
    }

    #[test]
    fn one_packet_of_another_ssrc_is_never_adopted() {
        let mut m = started(2, 4);
        m.feed((PathId::new(1), rtp(500, SSRC + 1)), at(40))
            .unwrap();
        feed(&mut m, 0, 101, 41);
        assert_eq!(drain(&mut m), [DEPARTED, Seen::Packet(101, 0)]);
    }

    /// RFC 3550 packet times longer than a class's `PD` do not read as an
    /// outage: `outage_after` follows the longest gap between new packets.
    #[test]
    fn the_outage_timeout_covers_the_packet_interval() {
        let b = MergeBounds::for_stream(ReceiverClass::D, StreamClass::Sbr, PACKET_RATE_EMBEDDED);
        let mut m = merger(2, b);
        assert_eq!(m.outage_after(), CLASS_D_PATH_DIFFERENTIAL);
        for seq in 0..10 {
            feed(&mut m, 0, seq, u64::from(seq));
            m.on_deadline(at(u64::from(seq))).unwrap();
        }
        assert_eq!(m.outage_after(), Duration::from_millis(2));
        m.feed((PathId::new(1), rtp(7_000, SSRC + 1)), at(10))
            .unwrap();
        m.feed((PathId::new(1), rtp(7_001, SSRC + 1)), at(10))
            .unwrap();
        feed(&mut m, 0, 10, 10);
        let seen = drain(&mut m);
        assert!(!seen.contains(&RESYNC), "{seen:?}");
        assert_eq!(seen.last(), Some(&Seen::Packet(10, 0)));
    }

    #[test]
    fn a_resynchronisation_gives_up_what_was_held() {
        let mut m = started(2, 4);
        feed(&mut m, 0, 102, 11);
        assert_eq!(m.outage_after(), Duration::from_millis(22));
        m.feed((PathId::new(1), rtp(9_000, SSRC + 1)), at(20))
            .unwrap();
        m.feed((PathId::new(1), rtp(9_001, SSRC + 1)), at(33))
            .unwrap();
        assert_eq!(
            drain(&mut m),
            [DEPARTED, Seen::Lost(101, 1), Seen::Packet(102, 0), RESYNC]
        );
        m.on_deadline(at(43)).unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(9_000, 1), Seen::Packet(9_001, 1)]
        );
    }

    #[test]
    fn a_loss_converts_into_degraded_damage_with_its_ordinal_and_count() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 103, 11);
        m.finish().unwrap();
        let loss = core::iter::from_fn(|| m.poll())
            .find_map(|o| match o {
                MergeOutput::Lost(l) => Some(l),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (loss.first().get(), loss.count(), loss.ordinal()),
            (101, 2, 1)
        );
        let damage = Damage::from(loss);
        assert_eq!(damage.kind(), DamageKind::MediaUnitDropped);
        assert_eq!(damage.severity(), Severity::Degraded);
        assert_eq!(damage.what(), "RTP datagram");
        assert_eq!(damage.location().ordinal(), Some(1));
        assert_eq!(damage.location().count(), Some(2));
    }

    #[test]
    fn a_merged_packet_hands_back_the_datagram_its_ordinal_and_arrival() {
        let mut m = merger(1, bounds(4));
        feed(&mut m, 0, 7, 3);
        feed(&mut m, 0, 9, 3);
        m.finish().unwrap();
        let packets: Vec<_> = core::iter::from_fn(|| m.poll())
            .filter_map(|o| match o {
                MergeOutput::Packet(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(packets[0].arrived(), at(3));
        assert_eq!(packets[0].datagram(), &rtp(7, SSRC));
        assert_eq!(
            packets
                .iter()
                .map(MergedPacket::ordinal)
                .collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!(packets[0].clone().into_datagram(), rtp(7, SSRC));
    }

    #[test]
    fn table_1_bounds_per_class() {
        let table = [
            (
                ReceiverClass::A,
                StreamClass::Sbr,
                Duration::from_millis(10),
            ),
            (
                ReceiverClass::A,
                StreamClass::Hbr,
                Duration::from_millis(10),
            ),
            (
                ReceiverClass::B,
                StreamClass::Sbr,
                Duration::from_millis(50),
            ),
            (
                ReceiverClass::B,
                StreamClass::Hbr,
                Duration::from_millis(50),
            ),
            (
                ReceiverClass::C,
                StreamClass::Sbr,
                Duration::from_millis(450),
            ),
            (
                ReceiverClass::C,
                StreamClass::Hbr,
                Duration::from_millis(150),
            ),
            (
                ReceiverClass::D,
                StreamClass::Sbr,
                Duration::from_micros(150),
            ),
            (
                ReceiverClass::D,
                StreamClass::Hbr,
                Duration::from_micros(150),
            ),
        ];
        for (class, stream, pd) in table {
            assert_eq!(class.max_path_differential(stream), pd, "{class} {stream}");
            assert_eq!(
                MergeBounds::for_profile(Profile::Server, class, stream).max_skew,
                pd
            );
        }
    }

    #[test]
    fn profile_rates_are_their_cited_streams() {
        assert_eq!(PACKET_RATE_EMBEDDED, 8_000);
        assert_eq!(PACKET_RATE_DEVICE, 25_646);
        assert_eq!(PACKET_RATE_SERVER, 270_000);
        assert_eq!(PACKET_RATE_HEADEND, PACKET_RATE_SERVER);
    }

    /// `max_held` is `ceil(PD x R)` for every profile, class and stream.
    #[test]
    fn every_preset_window_is_ceil_pd_times_rate() {
        let expected = [
            (Profile::Embedded, [80, 400, 3_600, 1_200, 2]),
            (Profile::Device, [257, 1_283, 11_541, 3_847, 4]),
            (Profile::Server, [2_700, 13_500, 121_500, 40_500, 41]),
            (Profile::Headend, [2_700, 13_500, 121_500, 40_500, 41]),
        ];
        let cases = [
            (ReceiverClass::A, StreamClass::Sbr),
            (ReceiverClass::B, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Hbr),
            (ReceiverClass::D, StreamClass::Sbr),
        ];
        for (profile, windows) in expected {
            for ((class, stream), window) in cases.into_iter().zip(windows) {
                let b = MergeBounds::for_profile(profile, class, stream);
                assert_eq!(b.max_held, window, "{profile} {class} {stream}");
                assert_eq!(b.max_skew, class.max_path_differential(stream));
            }
        }
        assert_eq!(
            MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 1_000).max_held,
            10
        );
        assert_eq!(
            MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 1_001).max_held,
            11
        );
    }

    #[test]
    fn a_merger_never_holds_more_than_max_waiting() {
        let b = bounds(3);
        assert_eq!(b.max_waiting(), 7);
        let mut m = started(2, 3);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 103, 11);
        feed(&mut m, 0, 104, 11);
        feed(&mut m, 0, 106, 11);
        m.feed((PathId::new(1), rtp(500, SSRC + 1)), at(11))
            .unwrap();
        m.feed((PathId::new(1), rtp(501, SSRC + 1)), at(11))
            .unwrap();
        assert_eq!(m.held(), 3 + 1 + 2);
        assert!(m.held() <= b.max_waiting());
    }

    #[test]
    fn stream_class_splits_at_270_mbit() {
        assert_eq!(
            StreamClass::from_payload_bit_rate(269_999_999),
            StreamClass::Sbr
        );
        assert_eq!(
            StreamClass::from_payload_bit_rate(270_000_000),
            StreamClass::Hbr
        );
    }

    #[test]
    fn profiles_grow_the_hold() {
        let held = Profile::ALL
            .map(|p| MergeBounds::for_profile(p, ReceiverClass::C, StreamClass::Hbr).max_held);
        assert!(held.windows(2).all(|w| w[0] <= w[1]), "{held:?}");
    }

    #[test]
    fn labels() {
        assert_eq!(ReceiverClass::A.to_string(), "Class A: Low-Skew");
        assert_eq!(ReceiverClass::B.name(), "Class B: Moderate-Skew");
        assert_eq!(ReceiverClass::C.name(), "Class C: High-Skew");
        assert_eq!(ReceiverClass::D.name(), "Class D: Ultra Low-Skew");
        assert_eq!(StreamClass::Sbr.to_string(), "class SBR");
        assert_eq!(StreamClass::Hbr.name(), "class HBR");
        assert_eq!(PathId::new(3).get(), 3);
        assert_eq!(
            MergeError::ZeroPaths.to_string(),
            "a seamless merger needs at least one path"
        );
    }
}
