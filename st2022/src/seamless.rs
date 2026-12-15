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
//! arrivals for `max_skew` from the first (or until it holds `max_held`
//! distinct packets, or a quarter of the sequence space, or that many
//! arrivals per path), takes the SSRC
//! that sent most of them and the path its first packet came on, and starts
//! the output at that path's earliest packet, no further back than the
//! number of packets the path delivered.
//!
//! # Placement
//!
//! The 16-bit sequence number repeats every 65 536 packets, so it places a
//! packet only relative to something. The merger never places a packet
//! relative to another path's position. Each path has its own extended
//! sequence count, carried forward from that path's own arrivals: a packet
//! lies between a quarter of the space behind and three quarters ahead of
//! the newest packet the same path delivered (a path delivers in order but
//! for local reordering, and may lose a run). A path keeps its count across
//! a silence while the stream cannot have sent three quarters of the space
//! meanwhile: the merged stream advanced by less than that minus the two
//! windows a path can swing against the others, or the silence was shorter
//! than that many packets take at the bounds' rate (`max_held` packets per
//! `max_skew`). Otherwise the path joins again.
//!
//! A path's count is tied to the merged stream's by what §6 makes normative:
//! a copy is identical, header and payload, to the datagram it copies. A
//! path joining the stream (every path but the first at startup, a path back
//! from a long silence) is on trial: each sequence-number reading of its
//! packets that puts them within the window, one per wrap, is open. A
//! reading is confirmed when one of the path's datagrams equals the stream's
//! datagram at the same position and no other open reading fits the same
//! datagram (an ambiguity is reported and waits for a distinguishing one) (a held one byte for byte, a delivered one
//! by two CRC-32s, of the datagram read forwards and backwards, kept for
//! the last window of positions while a path is on trial and for
//! `max_skew` after startup), and refuted when it differs.
//! Only a confirmed path's packets are merged. A path on trial for a
//! position the stream has not reached keeps up to a window of its packets
//! and they are merged the moment it is confirmed; it is confirmed within
//! its lag or lead, so a path inside the class is usable `PD` after it
//! appears. A path with every reading refuted, or with none inside the
//! window, is not a copy of this stream within the window: it is reported,
//! its datagrams are dropped, and it is tried again after `max_skew`. A path
//! lagging by whole wraps of the sequence space is the case this exists for:
//! its stale datagrams carry the live stream's sequence numbers and nothing
//! in the RTP header of one packet tells them apart.
//!
//! Annex A (informative, its fifth paragraph) proposes the RTP timestamp
//! for the window wider than half the sequence space: either matching the
//! packets of two paths by their timestamps, or extending the sequence
//! number by the timestamp difference between the paths. The
//! merger does not read the timestamp, for any window. The timestamp cannot
//! separate two readings one wrap apart inside one video frame (every packet
//! of a frame shares it): an 8K 60p ST 2110-20 stream sends about 69 000
//! packets per frame at 4.1 million packets per second, so class A's 10 ms
//! is a 41 000-packet lag whose two readings, 41 000 behind and 24 536
//! ahead, lie in the same frame more often than not. RFC 3550 §5.1 also lets
//! the timestamp jump in either direction while the sequence number
//! continues. Copy identity decides these cases for any frame length and
//! window, including one wider than the whole sequence space: a datagram
//! that also matches one wrap away, or whose only match is an alias behind
//! the output while its true reading lies ahead, waits for a distinguishing
//! copy and is reported until then. No Table 1 class, packet rate or frame
//! size is refused.
//!
//! What the sequence number cannot give is stated, not guessed: a run lost
//! on every path at once of three quarters of the sequence space or more
//! (49 152 packets) is counted modulo the space when the stream resumes on a
//! path that kept its count, and a stream that resumes after every path lost
//! its count is adopted as a new stream (below).
//!
//! # Late copies
//!
//! A copy that arrives after its datagram's `PT` cannot be used (§7). The
//! merger remembers the datagrams it emitted (two CRC-32s each, as above),
//! across resynchronisations, for one wrap of output positions (every
//! packet emitted or reported lost counting one) and for four times
//! `max_skew + max_gap` of arrival time, the silence on every path after
//! which the counts are dropped (above). Inside both bounds no two
//! datagrams of one stream share a sequence number, and no silence can have
//! restarted the stream, so a datagram equal to one of them is that
//! datagram again (§6): it is never used again, from any path, before or
//! after a resynchronisation, and its path is reported. Beyond either bound
//! an identical datagram carries nothing that tells it from a sender
//! replaying or restarting with the same sequence numbers and timestamps
//! (Annex A: the sequence number places nothing beyond a wrap): it is
//! adopted only as a new stream, during an outage, and reported as below.
//!
//! The two CRC-32s are linear codes, not a cryptographic hash: two different
//! datagrams share both by accident about once in 2^64, but whoever controls
//! a datagram's payload can build one whose fingerprints equal a remembered
//! datagram's, and the merger then drops it as a late copy, fresh content
//! included. The merger holds no key to prevent that, so it is a stated
//! limit: every path is trusted to carry the one sender's stream (§6). A
//! held datagram (one not yet emitted) is compared byte for byte.
//!
//! # Adopting a new stream
//!
//! A packet of another SSRC is not a copy. The merger adopts another stream
//! (a restarted sender, or this SSRC from a path that is not a confirmed
//! copy) only after RFC 3550 §A.1 validation ([`rtp_packet::SeqValidity`],
//! `MIN_SEQUENTIAL` sequential packets on one path) and only during an
//! outage: no new packet of the stream for [`SeamlessMerger::outage_after`],
//! or no path left that kept its count. `outage_after` is `max_skew` plus
//! `MIN_SEQUENTIAL` times a recent packet gap: the gap between consecutive
//! packets, taken at once when it grows and decaying in proportion to
//! elapsed time over one second when it shrinks (a bounded memory of the
//! sender's own idle between frames), never above [`MergeBounds::max_gap`]. A restarted sender is therefore
//! adopted at its second packet arriving `max_skew + 2 x max_gap` or more
//! after the old stream's last, whatever pauses came before, and its output
//! starts one startup window later. Datagrams whose marker and payload type
//! spell an RTCP packet type (RFC 5761 §4: 72 to 76 with the marker set) are
//! RTCP sharing the port, not media.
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
//!   that is not RTP, an RTCP packet, a packet beyond the window that no
//!   second packet followed, and (named `RTP path`) a path that left the
//!   stream: its datagrams carry another SSRC, lie further behind than the
//!   window, or are not copies of the stream within the window. Once each
//!   time the path leaves. A path entering trial after startup is reported
//!   (named `RTP path trial`); [`SeamlessMerger::confirmed_paths`] says which
//!   paths are confirmed copies.
//! - [`MergeOutput::Damage`], `Degraded`, `Resynchronised`: the merger
//!   adopted another stream after an outage and started again; what it held
//!   was given up first. Ordinals restart, and every restart is reported:
//!   output on either side of one is in source order, never across it.
//! - A datagram fed for a path the merger was not built with is an error,
//!   not a report: that is the caller's mistake, not the input's.
//!
//! Spec: SMPTE ST 2022-7:2019 §4, §6, §7 Table 1 and Annex A,
//! `private/specs-verified/smpte/st2022/st2022-7-hitless.md`
//! (`private/specs/smpte_st2022-7_2019_seamless_protection_switching.pdf`);
//! RFC 3550 §5.1, §6.4.1 and §A.1,
//! `private/specs-verified/ietf/specs/rfc3550_rtp.txt`; RFC 5761 §4,
//! `private/specs-verified/ietf/webrtc-runtime/rfc5761-rtcp-mux.md`.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::crc32_mpeg2;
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
/// 1080p60 ST 2022-6 stream of ST 2022-7:2019 Annex A (its second
/// paragraph gives the rate per millisecond).
pub const PACKET_RATE_SERVER: u64 = 270_000;

/// [`Profile::Headend`]'s packet rate: the Annex A stream as for
/// [`Profile::Server`], the highest packet rate ST 2022-7 names. A faster
/// stream (UHD ST 2110-20, 12G-SDI over ST 2022-6) states its own rate
/// through [`MergeBounds::for_stream`].
pub const PACKET_RATE_HEADEND: u64 = PACKET_RATE_SERVER;

/// How far behind the newest packet of its own path a packet may lie and
/// still be read as that older packet: a quarter of the sequence space.
/// RFC 3550 §A.1 reads only `MAX_MISORDER` packets back; a path of this
/// merger is also read after a silence, so it gets the quarter.
const REORDER_SPAN: i64 = (SEQ_SPACE.half() / 2).cast_signed();
/// How far ahead of the newest packet of its own path a packet is still
/// placed by its sequence number: the rest of the space, three quarters.
const FORWARD_SPAN: i64 = SEQ_SPACE.modulus().cast_signed() - REORDER_SPAN;
/// The sequence space as a signed step between two readings of one number.
const WRAP: i64 = SEQ_SPACE.modulus().cast_signed();
/// The most distinct packets collected at startup: one path's packets are
/// ordered within [`REORDER_SPAN`] of each other.
const STARTUP_PACKETS: usize = REORDER_SPAN.cast_unsigned() as usize;
/// How far from a position the nearest reading of a sequence number lies
/// at most: half the sequence space.
const NEAREST_SPAN: i64 = SEQ_SPACE.half().cast_signed();
/// A path's lag against the others can go from one window behind to one
/// window ahead: two windows.
const LAG_SWING: i64 = 2;
/// How long the packet-gap estimate remembers a longer gap: the estimate
/// decays in proportion to elapsed time over this period, so a sender's idle
/// between frames is not lost after a few packets of the next burst.
const GAP_DECAY_PERIOD: Duration = Duration::from_secs(1);
/// How many stated gaps of global silence lose every path's count: a long
/// all-path outage can carry the sequence number past the window, while a
/// sender's ordinary idle fits in one stated gap.
const OUTAGE_COUNT_GAPS: u32 = 4;
/// The largest window accepted: 2^24 packets is about 256 wraps of the
/// 16-bit sequence space, far above every Table 1 class at its listed rate
/// (class C HBR at 4.1 Mpps needs about 615 000).
const MAX_HELD: usize = 1 << 24;
/// How many positions of the output the datagrams it emitted are remembered
/// for, across a resynchronisation: one wrap of the sequence space, inside
/// which no two datagrams of one stream share a sequence number, so two
/// equal fingerprints there are one datagram and its late copy.
const EMITTED_SPAN: u64 = SEQ_SPACE.modulus();
const RTP_DATAGRAM: &str = "RTP datagram";
const RTCP_PACKET: &str = "RTCP packet";
const RTP_SEQUENCE: &str = "RTP sequence";
const RTP_PATH: &str = "RTP path";
const RTP_PATH_TRIAL: &str = "RTP path trial";
const RTP_COPY_AMBIGUOUS: &str = "RTP copy ambiguous";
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
    /// oldest holes until it fits; a path further behind is no part of the
    /// stream.
    pub max_held: usize,
    /// The longest interval between consecutive packets the outage timeout
    /// allows for ([`SeamlessMerger::outage_after`]): a stream whose packets
    /// are further apart than this reads as silent between them, so a
    /// validated stream of another SSRC arriving in such a gap is adopted.
    pub max_gap: Duration,
}

impl MergeBounds {
    /// The bounds for a `class` receiver of a `stream` stream of at most
    /// `packets_per_second`: `max_skew` is Table 1's `PD` and `max_held` is
    /// `ceil(PD x packets_per_second)`, every packet that can arrive while
    /// one hole waits. `max_gap` is the longer of `PD` and the packet
    /// interval at that rate; a stream sent in bursts or only now and then
    /// states its longest gap with [`with_max_gap`](Self::with_max_gap).
    #[must_use]
    pub fn for_stream(class: ReceiverClass, stream: StreamClass, packets_per_second: u64) -> Self {
        let max_skew = class.max_path_differential(stream);
        let packets = (max_skew.as_nanos() * u128::from(packets_per_second))
            .div_ceil(u128::from(NANOS_PER_SEC));
        let interval = NANOS_PER_SEC
            .checked_div(packets_per_second)
            .map_or(max_skew, Duration::from_nanos);
        Self {
            max_skew,
            max_held: usize::try_from(packets).unwrap_or(usize::MAX),
            max_gap: max_skew.max(interval),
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

    /// The most packets a merger of `paths` paths under these bounds holds
    /// at once: the window behind a hole, plus for every path a window of
    /// packets on trial (or collected at startup), one more, and the RFC
    /// 3550 §A.1 `MIN_SEQUENTIAL` packets it validates. A confirmed path
    /// holds no trial but may validate two runs of `MIN_SEQUENTIAL`, one of
    /// another stream and one of its own packets beyond the window; that is
    /// within the same share because `MIN_SEQUENTIAL` never exceeds a window
    /// of one plus one.
    #[must_use]
    pub fn max_waiting(&self, paths: usize) -> usize {
        let per_path = self
            .max_held
            .saturating_add(1)
            .saturating_add(usize::from(MIN_SEQUENTIAL));
        self.max_held.saturating_add(paths.saturating_mul(per_path))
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

    /// Replace [`Self::max_gap`].
    #[must_use]
    pub const fn with_max_gap(mut self, value: Duration) -> Self {
        self.max_gap = value;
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
    /// [`MergeBounds::max_held`] is beyond the range stream positions are
    /// counted in (two windows must fit a signed 64-bit count).
    #[error("max_held {max_held} is beyond the range positions are counted in")]
    #[non_exhaustive]
    HeldOutOfRange {
        /// The refused window.
        max_held: usize,
    },
    /// [`MergeBounds::max_held`] is far beyond any Table 1 class: opening
    /// one reading per wrap would make a join unbounded.
    #[error("max_held {max_held} is beyond the class-derived limit {limit}")]
    #[non_exhaustive]
    HeldTooLarge {
        /// The refused window.
        max_held: usize,
        /// The largest window accepted.
        limit: usize,
    },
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
    ssrc: Ssrc,
    arrived: Instant,
}

/// The arrivals collected while the merger establishes where the output
/// starts.
#[derive(Debug)]
struct Startup<D> {
    until: Instant,
    latest: Instant,
    pending: Vec<Held<D>>,
    distinct: BTreeSet<(u32, u16)>,
}

/// What the merger keeps of a datagram it delivered, to match a later copy
/// against: its CRC-32 read forwards and read backwards. Two different
/// datagrams share one CRC about once in 2^32; the two readings are
/// different codes, so they share both about once in 2^64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Fingerprint {
    forward: u32,
    backward: u32,
}

impl Fingerprint {
    fn of(bytes: &[u8]) -> Self {
        let backward = bytes.iter().rev().fold(crc32_mpeg2::INIT, |state, byte| {
            crc32_mpeg2::update(state, core::slice::from_ref(byte))
        });
        Self {
            forward: crc32_mpeg2::compute(bytes),
            backward: crc32_mpeg2::finish(backward),
        }
    }
}

/// A path's newest packets outside the stream, kept while RFC 3550 §A.1
/// validation decides whether they move the stream ahead (`beyond`, the
/// position of the newest one on a confirmed path) or start a stream to
/// adopt.
#[derive(Debug)]
struct Run<D> {
    ssrc: Ssrc,
    validity: SeqValidity,
    packets: VecDeque<Held<D>>,
    beyond: Option<i64>,
}

/// A path on trial: its own count runs from `next` under the reading
/// nearest the stream when it appeared, and each reading `wrap` sequence
/// spaces away from that (`first..=last`, less the refuted) is still open.
#[derive(Debug)]
struct Joining<D> {
    next: i64,
    first: i64,
    last: i64,
    refuted: BTreeSet<i64>,
    trial: BTreeMap<i64, Held<D>>,
    ambiguous: bool,
}

impl<D> Joining<D> {
    fn open(&self) -> impl Iterator<Item = i64> + '_ {
        (self.first..=self.last).filter(|wrap| !self.refuted.contains(wrap))
    }

    /// Drop the packets on trial that every open reading puts before the
    /// position `expected`.
    fn prune(&mut self, expected: i64) {
        let furthest = self.open().max().unwrap_or(self.first).saturating_mul(WRAP);
        while self
            .trial
            .first_key_value()
            .is_some_and(|(key, _)| key.saturating_add(furthest) < expected)
        {
            self.trial.pop_first();
        }
    }
}

#[derive(Debug)]
enum Standing<D> {
    /// Not seen, or its count was lost.
    Idle,
    /// On trial.
    Joining(Joining<D>),
    /// A confirmed copy of the stream; `next` is the position after its
    /// newest packet.
    Member { next: i64 },
    /// Not a copy of the stream within the window; tried again at `retry`.
    Rejected { retry: Instant },
}

#[derive(Debug)]
struct Path<D> {
    standing: Standing<D>,
    run: Option<Run<D>>,
    beyond_run: Option<Run<D>>,
    in_stream: bool,
    seen: Option<Instant>,
    edge_seen: i64,
    excess_reported: bool,
}

/// The ST 2022-7 merger: redundant RTP paths in, one RTP stream out. See the
/// [module docs](self).
///
/// `D` is the caller's datagram type (`Vec<u8>`, `bytes::Bytes`, ...); the
/// merger reads the datagram through `AsRef<[u8]>` and hands the chosen one
/// back unchanged.
#[derive(Debug)]
pub struct SeamlessMerger<D> {
    bounds: MergeBounds,
    window: i64,
    buffer: ReorderBuffer<Held<D>>,
    origin: SeqNo,
    startup: Option<Startup<D>>,
    ssrc: Option<Ssrc>,
    paths: Vec<Path<D>>,
    edge: i64,
    last_new: Option<Instant>,
    newest: Option<(i64, Instant)>,
    gap: Duration,
    delivered: BTreeMap<i64, (Fingerprint, Instant)>,
    emitted: VecDeque<(u64, Fingerprint)>,
    emitted_prints: BTreeMap<Fingerprint, (u64, Instant)>,
    passed_before: u64,
    match_until: Option<Instant>,
    out: VecDeque<MergeOutput<D>>,
}

impl<D: AsRef<[u8]>> SeamlessMerger<D> {
    /// A merger of `paths` redundant paths under `bounds`.
    ///
    /// # Errors
    ///
    /// [`MergeError::ZeroPaths`] for no path, [`MergeError::ZeroHeld`] when
    /// `bounds.max_held` is zero, [`MergeError::HeldOutOfRange`] when it is
    /// beyond the range positions are counted in,
    /// [`MergeError::SkewOutOfRange`] when `bounds.max_skew` is beyond the
    /// range of [`Instant`].
    pub fn new(paths: usize, bounds: MergeBounds) -> Result<Self, MergeError> {
        if paths == 0 {
            return Err(MergeError::ZeroPaths);
        }
        if bounds.max_held == 0 {
            return Err(MergeError::ZeroHeld);
        }
        if bounds.max_held > MAX_HELD {
            return Err(MergeError::HeldTooLarge {
                max_held: bounds.max_held,
                limit: MAX_HELD,
            });
        }
        let Some(window) = i64::try_from(bounds.max_held)
            .ok()
            .filter(|window| window.checked_mul(LAG_SWING).is_some())
        else {
            return Err(MergeError::HeldOutOfRange {
                max_held: bounds.max_held,
            });
        };
        if Instant::ZERO.checked_add(bounds.max_skew).is_none() {
            return Err(MergeError::SkewOutOfRange {
                max_skew: bounds.max_skew,
            });
        }
        Ok(Self {
            bounds,
            window,
            buffer: ReorderBuffer::new(),
            origin: SeqNo::new(0),
            startup: None,
            ssrc: None,
            paths: (0..paths)
                .map(|_| Path {
                    standing: Standing::Idle,
                    run: None,
                    beyond_run: None,
                    in_stream: true,
                    seen: None,
                    edge_seen: 0,
                    excess_reported: false,
                })
                .collect(),
            edge: 0,
            last_new: None,
            newest: None,
            gap: Duration::ZERO,
            delivered: BTreeMap::new(),
            emitted: VecDeque::new(),
            emitted_prints: BTreeMap::new(),
            passed_before: 0,
            match_until: None,
            out: VecDeque::new(),
        })
    }

    #[cfg(test)]
    fn joining_trial_len(&self, path: usize) -> usize {
        match &self.paths[path].standing {
            Standing::Joining(joining) => joining.trial.len(),
            _ => 0,
        }
    }

    #[cfg(test)]
    fn delivered_len(&self) -> usize {
        self.delivered.len()
    }

    /// How many packets wait: behind holes, for the output to start, on
    /// trial, for validation as a new stream, or for validation beyond the
    /// window on a confirmed path. Never more than
    /// [`MergeBounds::max_waiting`].
    #[must_use]
    pub fn held(&self) -> usize {
        let waiting = |path: &Path<D>| {
            let trial = match &path.standing {
                Standing::Joining(joining) => joining.trial.len(),
                _ => 0,
            };
            trial
                + path.run.as_ref().map_or(0, |run| run.packets.len())
                + path.beyond_run.as_ref().map_or(0, |run| run.packets.len())
        };
        self.buffer.held_len()
            + self.startup.as_ref().map_or(0, |s| s.pending.len())
            + self.paths.iter().map(waiting).sum::<usize>()
    }

    /// Which paths are confirmed copies of the stream, in path order: a
    /// `false` is a path on trial, rejected, or not seen.
    #[must_use]
    pub fn confirmed_paths(&self) -> Vec<bool> {
        self.paths
            .iter()
            .map(|path| matches!(path.standing, Standing::Member { .. }))
            .collect()
    }

    /// The bounds the merger was built with.
    #[must_use]
    pub fn bounds(&self) -> MergeBounds {
        self.bounds
    }

    /// How long no new packet of the stream must arrive before the merger
    /// adopts another stream: `max_skew` plus `MIN_SEQUENTIAL` times the
    /// recent packet gap, which never exceeds [`MergeBounds::max_gap`].
    #[must_use]
    pub fn outage_after(&self) -> Duration {
        self.bounds
            .max_skew
            .saturating_add(self.gap.saturating_mul(u32::from(MIN_SEQUENTIAL)))
    }

    fn arrive(&mut self, path: PathId, datagram: D, now: Instant) -> Result<(), MergeError> {
        if path.0 >= self.paths.len() {
            return Err(MergeError::UnknownPath {
                path,
                paths: self.paths.len(),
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
    /// the output starts (`PT` is set at startup, §7), or until enough
    /// distinct sequence numbers, or that many arrivals per path, are held.
    fn begin_startup(&mut self, first: Vec<Held<D>>) {
        self.ssrc = None;
        self.last_new = None;
        self.newest = None;
        self.gap = Duration::ZERO;
        self.delivered.clear();
        self.match_until = None;
        for path in &mut self.paths {
            path.standing = Standing::Idle;
            path.run = None;
            path.beyond_run = None;
            path.seen = None;
        }
        let Some(arrived) = first.first().map(|held| held.arrived) else {
            return;
        };
        self.startup = Some(Startup {
            until: arrived.checked_add(self.bounds.max_skew).unwrap_or(arrived),
            latest: arrived,
            pending: Vec::new(),
            distinct: BTreeSet::new(),
        });
        for held in first {
            self.collect(held);
        }
    }

    fn collect(&mut self, held: Held<D>) {
        if self.late_copy(&held, self.passed()) {
            return;
        }
        let Some(startup) = &mut self.startup else {
            return;
        };
        startup.latest = startup.latest.max(held.arrived);
        startup.distinct.insert((held.ssrc.get(), held.seq.get()));
        startup.pending.push(held);
        let enough = self.bounds.max_held.min(STARTUP_PACKETS);
        if startup.distinct.len() >= enough
            || startup.pending.len() >= enough.saturating_mul(self.paths.len())
        {
            self.end_startup();
        }
    }

    /// Start the output on the SSRC that sent most of the collected packets
    /// (the first to arrive on a tie), at the earliest packet of the path
    /// its first packet came on (no
    /// further back than that path's packet count), then place every
    /// collected arrival: that path's first and in sequence order, so the
    /// others are matched against it.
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
            .min_by_key(|held| (core::cmp::Reverse(sent.get(&held.ssrc.get())), held.arrived))
        else {
            return;
        };
        let (ssrc, reference) = (first.ssrc, first.path);
        self.origin = first.seq;
        let mut next = 0;
        let mut own = Vec::new();
        for held in pending
            .iter()
            .filter(|held| held.ssrc == ssrc && held.path == reference)
        {
            let label = self.label_from(next - REORDER_SPAN, held.seq);
            next = next.max(label.saturating_add(1));
            own.push((label, held.seq));
        }
        let reach = i64::try_from(own.len()).unwrap_or(REORDER_SPAN);
        let start = own
            .iter()
            .filter(|(label, _)| *label >= -reach)
            .min_by_key(|(label, _)| *label)
            .copied();
        let (start, origin) = start.unwrap_or((0, self.origin));
        self.origin = origin;
        self.passed_before = self.passed();
        self.buffer.restart(self.origin.get());
        self.ssrc = Some(ssrc);
        self.edge = 0;
        self.last_new = Some(latest);
        self.paths[reference.0].standing = Standing::Member { next: 0 };
        if self.paths.len() > 1 {
            self.match_until = latest.checked_add(self.bounds.max_skew);
        }
        let (mine, others): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|held| held.ssrc == ssrc && held.path == reference);
        let mut mine: Vec<(i64, Held<D>)> = own
            .into_iter()
            .map(|(label, _)| label.saturating_sub(start))
            .zip(mine)
            .collect();
        mine.sort_by_key(|(label, _)| *label);
        self.paths[reference.0].seen = Some(latest);
        for (label, held) in mine {
            self.member(held, label);
        }
        for held in others {
            self.place(held);
        }
    }

    /// The position congruent to `seq` in `low..low + 65536`.
    fn label_from(&self, low: i64, seq: SeqNo) -> i64 {
        let at_low = SEQ_SPACE.add_signed(u64::from(self.origin.get()), low);
        low.saturating_add(
            SEQ_SPACE
                .forward(at_low, u64::from(seq.get()))
                .cast_signed(),
        )
    }

    /// The position of the next output packet.
    fn expected(&self) -> i64 {
        self.buffer.expected_ext().cast_signed()
    }

    fn held_at(&self, label: i64) -> Option<&Held<D>> {
        self.buffer.get(u64::try_from(label).ok()?)
    }

    /// Whether the path's own count still places its next packet: the
    /// stream cannot have sent [`FORWARD_SPAN`] packets since its last one.
    fn keeps_count(&self, index: usize, now: Instant) -> bool {
        let path = &self.paths[index];
        let Some(seen) = path.seen else {
            return true;
        };
        let advanced = self.edge.saturating_sub(path.edge_seen);
        if advanced.saturating_add(self.window.saturating_mul(LAG_SWING)) < FORWARD_SPAN {
            return true;
        }
        let allowance = self.bounds.max_skew.saturating_add(self.bounds.max_gap);
        now.saturating_duration_since(seen) <= allowance
    }

    /// How long a silence on every path loses every count: the sequence
    /// number can have moved past the window meanwhile.
    fn count_lost_after(&self) -> Duration {
        self.bounds
            .max_skew
            .saturating_add(self.bounds.max_gap)
            .saturating_mul(OUTAGE_COUNT_GAPS)
    }

    fn is_live_member(&self, index: usize, now: Instant) -> bool {
        matches!(self.paths[index].standing, Standing::Member { .. })
            && self.paths[index].seen.is_some()
            && self.keeps_count(index, now)
    }

    /// No new packet of the stream for `outage_after`, or no confirmed path
    /// that still keeps its count.
    fn in_outage(&self, now: Instant) -> bool {
        self.last_new
            .is_none_or(|last| now.saturating_duration_since(last) >= self.outage_after())
            || !(0..self.paths.len()).any(|index| self.is_live_member(index, now))
    }

    fn place(&mut self, held: Held<D>) {
        if self.ssrc != Some(held.ssrc) {
            self.outside(held, true);
            return;
        }
        let index = held.path.0;
        let now = held.arrived;
        if self
            .last_new
            .is_some_and(|last| now.saturating_duration_since(last) > self.count_lost_after())
        {
            // Every path was silent past the sender's stated gap. Nothing
            // received since then carries a count across it: the next
            // packets join as a new stream (or report the whole loss).
            if self
                .paths
                .iter()
                .any(|path| matches!(path.standing, Standing::Member { .. }))
            {
                for path in &mut self.paths {
                    path.standing = Standing::Idle;
                    path.run = None;
                    path.beyond_run = None;
                }
            }
            self.outside(held, true);
            return;
        }
        match self.paths[index].standing {
            Standing::Rejected { retry } if now < retry => {
                self.outside(held, false);
                return;
            }
            Standing::Rejected { .. } => {
                self.paths[index].standing = Standing::Idle;
                self.drop_beyond_run(index);
            }
            Standing::Member { next } if !self.keeps_count(index, now) => {
                let successor = self.label_from(next - REORDER_SPAN, held.seq) == next;
                let alone = !(0..self.paths.len())
                    .any(|other| other != index && self.is_live_member(other, now));
                if !(successor && alone) {
                    self.paths[index].standing = Standing::Idle;
                    self.drop_beyond_run(index);
                }
            }
            Standing::Joining(_) if !self.keeps_count(index, now) => {
                self.paths[index].standing = Standing::Idle;
                self.drop_beyond_run(index);
            }
            _ => {}
        }
        self.paths[index].seen = Some(now);
        self.paths[index].edge_seen = self.edge;
        match self.paths[index].standing {
            Standing::Member { next } => {
                let label = self.label_from(next - REORDER_SPAN, held.seq);
                self.observe_gap(label, now);
                self.member(held, label);
            }
            _ => self.join(held),
        }
    }

    /// Take the interval at once when consecutive packets of a confirmed
    /// path arrive, before any outage decision is made: a sender's idle
    /// between bursts is a packet gap, not an outage. The estimate decays in
    /// proportion to elapsed time and never exceeds `max_gap`.
    fn observe_gap(&mut self, label: i64, now: Instant) {
        if let Some((previous, at)) = self.newest
            && label == previous.saturating_add(1)
        {
            let gap = now.saturating_duration_since(at);
            let elapsed = gap.as_nanos().min(GAP_DECAY_PERIOD.as_nanos());
            let decayed = (self.gap.as_nanos() * (GAP_DECAY_PERIOD.as_nanos() - elapsed))
                / GAP_DECAY_PERIOD.as_nanos();
            let decayed = Duration::from_nanos(u64::try_from(decayed).unwrap_or(u64::MAX));
            self.gap = gap.max(decayed).min(self.bounds.max_gap);
        }
    }

    /// A packet of a confirmed path, at its position in the stream.
    fn member(&mut self, held: Held<D>, label: i64) {
        let index = held.path.0;
        let distance = label.saturating_sub(self.expected());
        if distance > self.window {
            self.beyond(held, label);
            return;
        }
        if let Standing::Member { next } = &mut self.paths[index].standing {
            *next = (*next).max(label.saturating_add(1));
        }
        if distance < -self.window {
            self.report_excess(index);
            return;
        }
        let copy = distance < 0 || self.held_at(label).is_some();
        if copy && distance < 0 && self.in_outage(held.arrived) {
            self.depart(index);
            return;
        }
        if copy && distance < 0 {
            let original = self
                .held_at(label)
                .map(|held| held.arrived)
                .or_else(|| self.delivered.get(&label).map(|(_, at)| *at));
            if original
                .is_some_and(|at| held.arrived.saturating_duration_since(at) > self.bounds.max_skew)
            {
                self.report_excess(index);
            }
            return;
        }
        if copy && self.in_outage(held.arrived) {
            self.outside(held, true);
            return;
        }
        if !copy
            && self.remembers_earlier_streams()
            && self.late_copy(&held, self.passed_before.saturating_add_signed(label))
        {
            self.report_excess(index);
            return;
        }
        self.paths[index].in_stream = true;
        if !copy {
            self.paths[index].excess_reported = false;
        }
        self.drop_run(index);
        self.drop_beyond_run(index);
        if !copy {
            self.new_packet(held, label, distance);
        }
    }

    /// The first copy of the packet at `label`, inside the window.
    fn new_packet(&mut self, held: Held<D>, label: i64, distance: i64) {
        let now = held.arrived;
        self.last_new = self.last_new.max(Some(now));
        self.newest = Some((label, now));
        self.edge = self.edge.max(label);
        let verdicts = self.match_trials(&held, label);
        if distance == 0 {
            self.release(held);
            self.drain();
        } else {
            self.buffer.hold(distance, held);
        }
        for (index, wrap, same, label) in verdicts {
            self.settle(index, wrap, same, label, now);
        }
    }

    /// Whether the positions delivered are being recorded for paths to be
    /// matched against: a path is on trial, or the startup's `max_skew` has
    /// not passed (a path inside the class appears within it).
    fn matching(&self, now: Instant) -> bool {
        self.match_until.is_some_and(|until| now < until)
            || self
                .paths
                .iter()
                .any(|path| matches!(path.standing, Standing::Joining(_)))
    }

    /// Record the stream's datagram at `label` and compare it with what the
    /// paths on trial hold for that position under each open reading.
    fn match_trials(&mut self, held: &Held<D>, label: i64) -> Vec<(usize, i64, bool, i64)> {
        let mut verdicts = Vec::new();
        if !self.matching(held.arrived) {
            self.delivered.clear();
            return verdicts;
        }
        let bytes = held.datagram.as_ref();
        self.delivered
            .insert(label, (Fingerprint::of(bytes), held.arrived));
        let oldest = self.expected().saturating_sub(self.window);
        while self
            .delivered
            .first_key_value()
            .is_some_and(|(at, _)| *at < oldest)
        {
            self.delivered.pop_first();
        }
        for (index, path) in self.paths.iter().enumerate() {
            let Standing::Joining(joining) = &path.standing else {
                continue;
            };
            for wrap in joining.open() {
                let key = label.saturating_sub(wrap.saturating_mul(WRAP));
                if let Some(trial) = joining.trial.get(&key) {
                    verdicts.push((index, wrap, trial.datagram.as_ref() == bytes, label));
                }
            }
        }
        verdicts
    }

    /// Apply one comparison to a path on trial: a match confirms the
    /// reading, a difference refutes it.
    fn settle(&mut self, index: usize, wrap: i64, same: bool, label: i64, now: Instant) {
        let expected = self.expected();
        let Standing::Joining(joining) = &mut self.paths[index].standing else {
            return;
        };
        if joining.refuted.contains(&wrap) {
            return;
        }
        if same {
            if joining.ambiguous && joining.open().count() > 1 && label <= expected {
                return;
            }
            joining.ambiguous = false;
            self.admit(index, wrap);
            return;
        }
        joining.refuted.insert(wrap);
        if joining.open().count() <= 1 {
            joining.ambiguous = false;
        }
        if joining.open().next().is_none() {
            self.reject(index, now);
            return;
        }
        let expected = self.expected();
        if let Standing::Joining(joining) = &mut self.paths[index].standing {
            joining.prune(expected);
        }
    }

    /// The path is a copy of the stream under the reading `wrap`: it joins,
    /// and the packets it held on trial are placed.
    fn admit(&mut self, index: usize, wrap: i64) {
        let standing = core::mem::replace(&mut self.paths[index].standing, Standing::Idle);
        let Standing::Joining(joining) = standing else {
            self.paths[index].standing = standing;
            return;
        };
        let shift = wrap.saturating_mul(WRAP);
        self.paths[index].standing = Standing::Member {
            next: joining.next.saturating_add(shift),
        };
        self.paths[index].in_stream = true;
        for (key, held) in joining.trial {
            self.member(held, key.saturating_add(shift));
        }
    }

    /// The path is not a copy of the stream within the window.
    fn reject(&mut self, index: usize, now: Instant) {
        self.paths[index].standing = Standing::Rejected {
            retry: now.checked_add(self.bounds.max_skew).unwrap_or(now),
        };
        self.depart(index);
    }

    fn depart(&mut self, index: usize) {
        if core::mem::replace(&mut self.paths[index].in_stream, false) {
            self.paths[index].excess_reported = true;
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_PATH,
            );
        }
    }

    /// A packet of this SSRC on a path that is not confirmed: put the path
    /// on trial, compare the packet with the stream under every open
    /// reading, and keep it for the readings the stream has not reached.
    fn join(&mut self, held: Held<D>) {
        let index = held.path.0;
        let now = held.arrived;
        let expected = self.expected();
        let (low, high) = (
            expected.saturating_sub(self.window),
            expected.saturating_add(self.window),
        );
        let entering = !matches!(self.paths[index].standing, Standing::Joining(_));
        let late = self.match_until.is_none_or(|until| now >= until);
        if entering {
            let nearest = self.label_from(expected - NEAREST_SPAN, held.seq);
            self.paths[index].standing = Standing::Joining(Joining {
                next: nearest,
                first: -(nearest.saturating_sub(low)).div_euclid(WRAP),
                last: high.saturating_sub(nearest).div_euclid(WRAP),
                refuted: BTreeSet::new(),
                trial: BTreeMap::new(),
                ambiguous: false,
            });
        }
        if entering && late {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_PATH_TRIAL,
            );
        }
        let Standing::Joining(joining) = &self.paths[index].standing else {
            return;
        };
        let base = self.label_from(joining.next - REORDER_SPAN, held.seq);
        let bytes = held.datagram.as_ref();
        let mut print = None;
        let mut matches = Vec::new();
        let mut refuted = Vec::new();
        let mut reachable = false;
        let mut wanted = false;
        let mut unseen_ahead = false;
        let mut matching_label = None;
        for wrap in joining.open() {
            let label = base.saturating_add(wrap.saturating_mul(WRAP));
            let same = if let Some(delivered) = self.delivered.get(&label) {
                Some(delivered.0 == *print.get_or_insert_with(|| Fingerprint::of(bytes)))
            } else {
                self.held_at(label)
                    .map(|other| other.datagram.as_ref() == bytes)
            };
            match same {
                Some(true) => {
                    matches.push(wrap);
                    matching_label = Some(label);
                    wanted = true;
                }
                Some(false) => refuted.push(wrap),
                None => {
                    reachable |= (low..=high).contains(&label);
                    unseen_ahead |= label > expected;
                    wanted |= (expected..=high).contains(&label);
                }
            }
        }
        let past_alias = matching_label.is_some_and(|label| label <= expected) && unseen_ahead;
        let Standing::Joining(joining) = &mut self.paths[index].standing else {
            return;
        };
        joining.next = joining.next.max(base.saturating_add(1));
        let mut report_ambiguity = false;
        if matches.len() > 1 || past_alias {
            if !joining.ambiguous {
                joining.ambiguous = true;
                report_ambiguity = true;
            }
        } else if let Some(&wrap) = matches.first() {
            joining.ambiguous = false;
            self.admit(index, wrap);
            self.member(held, base.saturating_add(wrap.saturating_mul(WRAP)));
            return;
        }
        joining.refuted.extend(refuted);
        if joining.open().next().is_none() || (!reachable && joining.trial.is_empty()) {
            self.reject(index, now);
            self.outside(held, false);
            return;
        }
        joining.prune(expected);
        if self.in_outage(now) {
            self.outside(held, false);
            return;
        }
        if report_ambiguity {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_COPY_AMBIGUOUS,
            );
        }
        self.drop_run(index);
        self.drop_beyond_run(index);
        let Standing::Joining(joining) = &mut self.paths[index].standing else {
            return;
        };
        if wanted {
            joining.trial.insert(base, held);
            if joining.trial.len() > self.bounds.max_held.saturating_add(1) {
                joining.trial.pop_first();
            }
        }
    }

    /// A packet of a confirmed path further ahead than the window: after
    /// RFC 3550 §A.1 validation the oldest holes are given up until it fits.
    fn beyond(&mut self, held: Held<D>, label: i64) {
        let index = held.path.0;
        self.drop_run(index);
        if !self.offer_into(held, Some(label), true) {
            return;
        }
        let Some(run) = self.paths[index].beyond_run.take() else {
            return;
        };
        let first = i64::try_from(run.packets.len())
            .map_or(label, |count| label.saturating_sub(count).saturating_add(1));
        self.make_room(label);
        for (held, label) in run.packets.into_iter().zip(first..) {
            self.member(held, label);
        }
    }

    /// A packet that is no part of the stream: another SSRC, a path that is
    /// not a confirmed copy, or anything that is not new during an outage.
    /// Its path's run is validated (RFC 3550 §A.1) and, in an outage,
    /// adopted as the stream.
    fn outside(&mut self, held: Held<D>, departs: bool) {
        let index = held.path.0;
        if self.late_copy(&held, self.passed()) {
            self.report_excess(index);
            return;
        }
        let now = held.arrived;
        let ssrc = held.ssrc;
        if departs {
            self.depart(index);
        }
        if !self.offer_into(held, None, false) {
            return;
        }
        if !self.in_outage(now) {
            return;
        }
        let mut adopted: Vec<Held<D>> = Vec::new();
        for path in &mut self.paths {
            if path.run.as_ref().is_some_and(|run| run.ssrc == ssrc) {
                adopted.extend(path.run.take().into_iter().flat_map(|run| run.packets));
            }
        }
        adopted.sort_by_key(|held| held.arrived);
        self.flush();
        self.report(Severity::Degraded, DamageKind::Resynchronised, RTP_SEQUENCE);
        self.begin_startup(adopted);
    }

    /// Add `held` to the run that validates it, starting a new run when it
    /// does not continue the old one. Whether RFC 3550 §A.1 validation now
    /// accepts the run. A packet beyond the window keeps its own run: an
    /// unrelated datagram on the same path must not reset the count that
    /// places it.
    fn offer_into(&mut self, held: Held<D>, beyond: Option<i64>, is_beyond: bool) -> bool {
        let index = held.path.0;
        let slot = if is_beyond {
            &self.paths[index].beyond_run
        } else {
            &self.paths[index].run
        };
        let continues = slot.as_ref().is_some_and(|run| {
            run.ssrc == held.ssrc
                && run
                    .packets
                    .back()
                    .is_some_and(|last| last.seq.wrapping_next() == held.seq)
        });
        if !continues {
            if is_beyond {
                let run = self.paths[index].beyond_run.take();
                self.report_dropped_run(run);
            } else {
                self.drop_run(index);
            }
            let mut validity = SeqValidity::default();
            validity.new_source(held.seq.get());
            let run = Run {
                ssrc: held.ssrc,
                validity,
                packets: VecDeque::new(),
                beyond: None,
            };
            if is_beyond {
                self.paths[index].beyond_run = Some(run);
            } else {
                self.paths[index].run = Some(run);
            }
        }
        let run = if is_beyond {
            self.paths[index].beyond_run.as_mut()
        } else {
            self.paths[index].run.as_mut()
        };
        let Some(run) = run else {
            return false;
        };
        let verdict = run.validity.update_seq(held.seq.get());
        run.beyond = beyond;
        run.packets.push_back(held);
        while run.packets.len() > usize::from(MIN_SEQUENTIAL) {
            run.packets.pop_front();
        }
        matches!(verdict, SeqVerdict::Valid { .. })
    }

    /// Discard a path's run. A packet beyond the window that was never
    /// validated, and whose position the output has neither passed nor
    /// holds, is content the output never got, so its discard is reported; a
    /// stream not adopted
    /// needs no report here, its path's departure was reported.
    fn drop_run(&mut self, index: usize) {
        let run = self.paths[index].run.take();
        self.report_dropped_run(run);
    }

    fn drop_beyond_run(&mut self, index: usize) {
        let beyond = self.paths[index].beyond_run.take();
        self.report_dropped_run(beyond);
    }

    fn report_dropped_run(&mut self, run: Option<Run<D>>) {
        let Some(run) = run else {
            return;
        };
        if run
            .beyond
            .is_some_and(|label| label >= self.expected() && self.held_at(label).is_none())
        {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_DATAGRAM,
            );
        }
    }

    /// Give up the oldest holes, reporting each, until the position `label`
    /// lies inside the window.
    fn make_room(&mut self, label: i64) {
        while label.saturating_sub(self.expected()) > self.window {
            if self.buffer.held_len() > 0 {
                self.skip_hole();
            } else {
                let target = label.saturating_sub(self.window);
                self.skip_to(target.cast_unsigned());
            }
        }
    }

    fn release(&mut self, held: Held<D>) {
        let ext = self.buffer.expected_ext();
        self.emit(ext, held);
        self.buffer.advance();
    }

    fn drain(&mut self) {
        let mut ext = self.buffer.expected_ext();
        let mut released = Vec::new();
        self.buffer.drain(|held| released.push(held));
        for held in released {
            self.emit(ext, held);
            ext = ext.saturating_add(1);
        }
    }

    fn emit(&mut self, ext: u64, held: Held<D>) {
        let at = self.passed_before.saturating_add(ext);
        let print = Fingerprint::of(held.datagram.as_ref());
        self.forget_emitted(at);
        self.emitted_prints.insert(print, (at, held.arrived));
        self.emitted.push_back((at, print));
        self.out.push_back(MergeOutput::Packet(MergedPacket {
            datagram: held.datagram,
            path: held.path,
            seq: held.seq,
            ordinal: ext,
            arrived: held.arrived,
        }));
    }

    /// Positions of the output passed since the merger started, across
    /// every resynchronisation: each packet emitted or reported lost.
    fn passed(&self) -> u64 {
        self.passed_before
            .saturating_add(self.buffer.expected_ext())
    }

    /// Forget the datagrams emitted a wrap of the sequence space or more
    /// before the position `now`.
    fn forget_emitted(&mut self, now: u64) {
        while let Some(&(at, print)) = self.emitted.front()
            && at.saturating_add(EMITTED_SPAN) <= now
        {
            self.emitted.pop_front();
            if self
                .emitted_prints
                .get(&print)
                .is_some_and(|(stored, _)| *stored == at)
            {
                self.emitted_prints.remove(&print);
            }
        }
    }

    /// Whether `held`, at the output position `at`, equals a datagram the
    /// output emitted less than a wrap of the sequence space before it and
    /// arrives no later than [`Self::count_lost_after`] after it: a copy
    /// arriving after that datagram's `PT` (ST 2022-7:2019 §7), which no path
    /// may source again, before or after a resynchronisation (§6: a copy is
    /// identical, header and payload). Later than that, a silence on every
    /// path would have lost the count, so an identical datagram is a sender
    /// replaying or restarting, not a copy.
    fn late_copy(&mut self, held: &Held<D>, at: u64) -> bool {
        self.forget_emitted(self.passed());
        let horizon = self.count_lost_after();
        !self.emitted_prints.is_empty()
            && self
                .emitted_prints
                .get(&Fingerprint::of(held.datagram.as_ref()))
                .is_some_and(|(emitted, arrived)| {
                    emitted.saturating_add(EMITTED_SPAN) > at
                        && held.arrived.saturating_duration_since(*arrived) <= horizon
                })
    }

    /// Whether a datagram emitted before the current stream was adopted is
    /// still remembered. Within one stream a new position never equals one
    /// emitted less than a wrap before it (their sequence numbers differ).
    fn remembers_earlier_streams(&self) -> bool {
        self.emitted
            .front()
            .is_some_and(|(at, _)| *at < self.passed_before)
    }

    /// A path's copies arrive too late to be used: reported once each time
    /// the path starts doing so.
    fn report_excess(&mut self, index: usize) {
        if !core::mem::replace(&mut self.paths[index].excess_reported, true) {
            self.report(
                Severity::Informational,
                DamageKind::MediaUnitDropped,
                RTP_PATH,
            );
        }
    }

    /// Give up the packets before the extended count `target`, reporting
    /// them, and release what follows.
    fn skip_to(&mut self, target: u64) {
        let skipped = self.buffer.skip_to(target);
        if skipped.lost() > 0 {
            let extended = SEQ_SPACE.add_signed(
                u64::from(self.origin.get()),
                i64::try_from(skipped.from_ext).unwrap_or(i64::MAX),
            );
            let first =
                SeqNo::new(u16::try_from(extended & u64::from(u16::MAX)).unwrap_or_default());
            self.out.push_back(MergeOutput::Lost(Loss {
                first,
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
        for index in 0..self.paths.len() {
            self.drop_run(index);
            self.drop_beyond_run(index);
            if matches!(self.paths[index].standing, Standing::Joining(_)) {
                self.paths[index].standing = Standing::Idle;
            }
        }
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

    /// A datagram of the stream: its payload is its sequence number.
    fn rtp(seq: u16, ssrc: u32) -> Vec<u8> {
        let mut d = vec![0x80, 97];
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&(u32::from(seq) * STEP).to_be_bytes());
        d.extend_from_slice(&ssrc.to_be_bytes());
        d.extend_from_slice(&seq.to_be_bytes());
        d
    }

    /// A datagram with the stream's sequence number and SSRC that is no
    /// copy of the stream's: what a path lagging by whole wraps delivers.
    fn stale(seq: u16) -> Vec<u8> {
        let mut d = rtp(seq, SSRC);
        d.extend_from_slice(b"stale");
        d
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

    fn feed_stale(m: &mut SeamlessMerger<Vec<u8>>, path: usize, seq: u16, ms: u64) {
        m.feed((PathId::new(path), stale(seq)), at(ms)).unwrap();
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Packet(u16, usize),
        Lost(u16, u64),
        Damage(DamageKind, Severity, &'static str),
    }

    const DEPARTED: Seen = Seen::Damage(
        DamageKind::MediaUnitDropped,
        Severity::Informational,
        RTP_PATH,
    );
    const DROPPED: Seen = Seen::Damage(
        DamageKind::MediaUnitDropped,
        Severity::Informational,
        RTP_DATAGRAM,
    );
    const RESYNC: Seen = Seen::Damage(DamageKind::Resynchronised, Severity::Degraded, RTP_SEQUENCE);
    const TRIAL: Seen = Seen::Damage(
        DamageKind::MediaUnitDropped,
        Severity::Informational,
        RTP_PATH_TRIAL,
    );

    fn drain(m: &mut SeamlessMerger<Vec<u8>>) -> Vec<Seen> {
        let mut seen = Vec::new();
        while let Some(o) = m.poll() {
            seen.push(match o {
                MergeOutput::Packet(p) => Seen::Packet(p.seq().get(), p.path().get()),
                MergeOutput::Lost(l) => Seen::Lost(l.first().get(), l.count()),
                MergeOutput::Damage(d) => Seen::Damage(d.kind(), d.severity(), d.what()),
            });
        }
        seen
    }

    /// A merger past its startup, having delivered `FIRST` from path 0, with
    /// every path confirmed by its copy of `FIRST`.
    fn started(paths: usize, held: usize) -> SeamlessMerger<Vec<u8>> {
        let mut m = merger(paths, bounds(held));
        feed(&mut m, 0, FIRST, 0);
        for path in 1..paths {
            feed(&mut m, path, FIRST, SKEW - 1);
        }
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(FIRST, 0)]);
        m
    }

    /// A two-path merger past its startup on path 0 alone, at a time when
    /// path 1 can no longer be matched against what was delivered before it
    /// appeared.
    fn started_on_one_path(held: usize) -> SeamlessMerger<Vec<u8>> {
        let mut m = merger(2, bounds(held));
        feed(&mut m, 0, FIRST, 0);
        m.on_deadline(at(SKEW)).unwrap();
        feed(&mut m, 0, 101, 3 * SKEW);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(FIRST, 0), Seen::Packet(101, 0)]
        );
        m
    }

    #[test]
    fn startup_waits_max_skew_and_starts_at_the_first_paths_earliest_packet() {
        let mut m = merger(2, bounds(16));
        feed(&mut m, 0, 102, 0);
        feed(&mut m, 0, 101, 1);
        assert_eq!(m.next_deadline(), Some(at(SKEW)));
        feed(&mut m, 1, 100, 4);
        feed(&mut m, 1, 101, 5);
        assert_eq!(m.held(), 4);
        m.on_deadline(at(SKEW - 1)).unwrap();
        assert_eq!(drain(&mut m), []);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(101, 0), Seen::Packet(102, 0)],
            "100 came only on the other path, before the first path's start"
        );
        assert_eq!(m.next_deadline(), None);
        assert_eq!(m.held(), 0);
    }

    #[test]
    fn startup_ends_early_when_max_held_distinct_packets_arrived() {
        let mut m = merger(2, bounds(2));
        feed(&mut m, 0, 101, 0);
        feed(&mut m, 1, 101, 0);
        feed(&mut m, 1, 101, 0);
        assert_eq!(m.held(), 3);
        assert_eq!(drain(&mut m), [], "a second copy is not a second packet");
        feed(&mut m, 0, 100, 1);
        assert_eq!(drain(&mut m), [Seen::Packet(100, 0), Seen::Packet(101, 0)]);

        let mut m = merger(2, bounds(2));
        for _ in 0..3 {
            feed(&mut m, 0, 101, 0);
        }
        assert_eq!(drain(&mut m), [], "repeats are not distinct packets");
        feed(&mut m, 0, 101, 0);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(101, 0)],
            "but only two arrivals per path are collected"
        );
        assert_eq!(m.held(), 0);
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
            [Seen::Packet(101, 0), Seen::Packet(102, 0), DEPARTED]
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
        assert_eq!(
            drain(&mut m),
            [DEPARTED, Seen::Packet(101, 1)],
            "B's copy of 100 is 11 ms late, outside class A, so B is reported"
        );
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
                m.feed((PathId::new(1), rtp(0, SSRC)), ns(0)).unwrap();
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
        assert_eq!(m.held(), 1);
        feed(&mut m, 0, 101, 12);
        assert_eq!(drain(&mut m), [DROPPED, Seen::Packet(101, 0)]);
        assert_eq!(m.held(), 0);
        feed(&mut m, 0, 102, 13);
        m.finish().unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(102, 0)]);
    }

    /// A stale datagram between two far packets of a confirmed path must not
    /// reset the validation that places them: the far pair advances the
    /// path's count, so the next packet is placed after it, not a wrap early.
    #[test]
    fn a_stale_datagram_does_not_reset_a_confirmed_paths_far_run() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 101, 11);
        assert_eq!(drain(&mut m), [Seen::Packet(101, 0)]);
        feed(&mut m, 0, 20_000, 11);
        m.feed((PathId::new(0), rtp(102, SSRC + 1)), at(11))
            .unwrap();
        feed(&mut m, 0, 20_001, 11);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [
                DEPARTED,
                Seen::Lost(102, 19_895),
                Seen::Lost(19_997, 3),
                Seen::Packet(20_000, 0),
                Seen::Packet(20_001, 0),
            ]
        );
    }

    #[test]
    fn a_far_packet_then_restart_on_one_path_is_adopted() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 101, 11);
        feed(&mut m, 0, 20_000, 12);
        let mut out = drain(&mut m);
        for i in 0..40u16 {
            m.feed(
                (PathId::new(0), rtp(7_000 + i, SSRC + 1)),
                at(20 + 50 * u64::from(i)),
            )
            .unwrap();
            m.on_deadline(at(20 + 50 * u64::from(i))).unwrap();
            out.extend(drain(&mut m));
        }
        m.on_deadline(at(100_000)).unwrap();
        out.extend(drain(&mut m));
        assert!(
            out.contains(&RESYNC),
            "never adopted: {out:?} held={}",
            m.held()
        );
    }

    #[test]
    fn a_far_packet_then_restart_on_two_paths_keeps_both_paths_packets() {
        let mut m = started(2, 4);
        feed(&mut m, 0, 20_000, 12);
        let restarted = |m: &mut SeamlessMerger<Vec<u8>>, path: usize, seq: u16, ms: u64| {
            m.feed((PathId::new(path), rtp(seq, SSRC + 1)), at(ms))
                .unwrap();
        };
        restarted(&mut m, 0, 7_000, 30);
        restarted(&mut m, 1, 7_000, 31);
        restarted(&mut m, 1, 7_001, 32);
        restarted(&mut m, 0, 7_001, 33);
        m.on_deadline(at(100)).unwrap();
        let out = drain(&mut m);
        assert!(out.contains(&Seen::Packet(7_000, 0)), "{out:?}");
    }

    /// The other path's copy of a packet beyond the window, left over when
    /// the first path's run made the room, was delivered: no report.
    #[test]
    fn a_packet_beyond_the_window_that_another_path_placed_is_not_reported() {
        let mut m = started(2, 3);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 106, 11);
        feed(&mut m, 1, 106, 11);
        feed(&mut m, 0, 107, 11);
        assert_eq!(
            drain(&mut m),
            [Seen::Lost(101, 1), Seen::Packet(102, 0), Seen::Lost(103, 1)]
        );
        assert_eq!(m.held(), 2 + 1);
        feed(&mut m, 1, 107, 11);
        assert_eq!(m.held(), 2);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(104, 2),
                Seen::Packet(106, 0),
                Seen::Packet(107, 0)
            ]
        );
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
        feed(&mut m, 0, u16::MAX - 1, 0);
        feed(&mut m, 1, u16::MAX - 1, 1);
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

    /// A path that appears after the startup is merged once one of its
    /// datagrams has matched the stream's at the same position, here one the
    /// stream delivered while the path was on trial.
    #[test]
    fn a_new_path_behind_is_merged_once_a_packet_of_it_matches() {
        let mut m = started_on_one_path(8);
        feed(&mut m, 1, 101, 31);
        feed(&mut m, 0, 102, 32);
        feed(&mut m, 0, 104, 33);
        feed(&mut m, 1, 103, 34);
        assert_eq!(
            drain(&mut m),
            [TRIAL, Seen::Packet(102, 0)],
            "nothing of path 1 has matched: its 103 waits"
        );
        assert_eq!(m.held(), 2);
        feed(&mut m, 1, 104, 35);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(103, 1), Seen::Packet(104, 0)],
            "its 104 equals the held one, so its 103 fills the hole"
        );
        feed(&mut m, 0, 106, 36);
        feed(&mut m, 1, 105, 37);
        assert_eq!(drain(&mut m), [Seen::Packet(105, 1), Seen::Packet(106, 0)]);
    }

    #[test]
    fn a_new_path_behind_is_matched_against_what_was_delivered() {
        let mut m = started_on_one_path(8);
        feed(&mut m, 1, 101, 31);
        feed(&mut m, 0, 102, 32);
        feed(&mut m, 1, 102, 33);
        feed(&mut m, 0, 104, 34);
        feed(&mut m, 1, 103, 35);
        assert_eq!(
            drain(&mut m),
            [
                TRIAL,
                Seen::Packet(102, 0),
                Seen::Packet(103, 1),
                Seen::Packet(104, 0)
            ]
        );
    }

    /// A new path ahead of the stream keeps its packets on trial until the
    /// stream reaches the first of them.
    #[test]
    fn a_new_path_ahead_is_merged_when_the_stream_reaches_it() {
        let mut m = started_on_one_path(8);
        feed(&mut m, 1, 103, 31);
        feed(&mut m, 1, 104, 32);
        assert_eq!(drain(&mut m), [TRIAL]);
        assert_eq!(m.held(), 2);
        assert_eq!(m.next_deadline(), None, "a trial sets no deadline");
        feed(&mut m, 0, 102, 33);
        assert_eq!(drain(&mut m), [Seen::Packet(102, 0)]);
        feed(&mut m, 0, 103, 34);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(103, 0), Seen::Packet(104, 1)],
            "103 matched: path 1's 104 is the stream's"
        );
        assert_eq!(m.held(), 0);
    }

    /// A path whose datagrams carry the stream's sequence numbers but are
    /// not copies (a lag of whole wraps) is reported once, never merged, and
    /// tried again only after `max_skew`.
    #[test]
    fn a_path_that_is_no_copy_is_reported_and_never_merged() {
        let mut m = started_on_one_path(8);
        feed_stale(&mut m, 1, 103, 31);
        feed(&mut m, 0, 102, 32);
        feed(&mut m, 0, 104, 33);
        feed(&mut m, 0, 105, 33);
        assert_eq!(drain(&mut m), [TRIAL, Seen::Packet(102, 0)]);
        feed_stale(&mut m, 1, 104, 34);
        assert_eq!(
            drain(&mut m),
            [DEPARTED],
            "its 104 differs from the held one"
        );
        assert_eq!(
            m.held(),
            3,
            "the hole's packets and the path's validation run"
        );
        feed_stale(&mut m, 1, 105, 35);
        feed_stale(&mut m, 1, 106, 36);
        assert!(
            matches!(m.paths[1].standing, Standing::Rejected { retry } if retry == at(34 + SKEW)),
            "not tried again before max_skew has passed"
        );
        m.on_deadline(at(43)).unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(103, 1),
                Seen::Packet(104, 0),
                Seen::Packet(105, 0)
            ],
            "the stale 103 filled nothing"
        );
        feed_stale(&mut m, 1, 108, 44);
        assert!(matches!(m.paths[1].standing, Standing::Joining(_)));
        feed(&mut m, 0, 106, 45);
        feed(&mut m, 0, 107, 45);
        feed(&mut m, 0, 108, 45);
        assert_eq!(
            drain(&mut m),
            [
                TRIAL,
                Seen::Packet(106, 0),
                Seen::Packet(107, 0),
                Seen::Packet(108, 0)
            ],
            "tried again after max_skew and refuted again"
        );
        assert_eq!(m.held(), 0);
    }

    /// An unconfirmed path's packet does not fill a hole by itself.
    #[test]
    fn a_packet_of_a_path_on_trial_fills_no_hole_until_the_path_is_confirmed() {
        let mut m = started_on_one_path(8);
        feed(&mut m, 0, 103, 31);
        feed(&mut m, 1, 102, 32);
        assert_eq!(drain(&mut m), [TRIAL]);
        m.on_deadline(at(41)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Lost(102, 1), Seen::Packet(103, 0)]);
    }

    /// With a window wider than half the sequence space a new path's
    /// packets have two readings inside it, one wrap apart. The reading
    /// ahead is refuted when the stream gets there, the one behind is
    /// confirmed when the path reaches what the stream delivered since.
    #[test]
    fn a_reading_one_wrap_away_is_settled_by_matching() {
        const WINDOW: usize = 40_000;
        const LAG: u64 = 39_000;
        let b = MergeBounds::for_stream(ReceiverClass::C, StreamClass::Hbr, PACKET_RATE_SERVER)
            .with_max_held(WINDOW);
        let us = |i: u64| Instant::from_micros(i);
        let indexed = |i: u64| {
            let mut d = rtp(i as u16, SSRC);
            d.extend_from_slice(&i.to_be_bytes());
            d
        };
        let mut m = merger(2, b);
        let mut out = Vec::new();
        let mut step = |m: &mut SeamlessMerger<Vec<u8>>, i: u64, skip: bool| {
            m.on_deadline(us(i)).unwrap();
            if !skip {
                m.feed((PathId::new(0), indexed(i)), us(i)).unwrap();
            }
            if i >= 200_000 + LAG {
                m.feed((PathId::new(1), indexed(i - LAG)), us(i)).unwrap();
            }
            out.extend(drain(m));
        };
        for i in 0..200_000 + LAG {
            step(&mut m, i, false);
        }
        let alias = 200_000 + 65_536;
        for i in 200_000 + LAG..alias {
            step(&mut m, i, false);
        }
        assert!(
            matches!(m.paths[1].standing, Standing::Joining(ref j) if j.open().count() == 2),
            "both readings are open"
        );
        assert_eq!(m.held(), (alias - 200_000 - LAG) as usize);
        step(&mut m, alias, false);
        assert!(
            matches!(m.paths[1].standing, Standing::Joining(ref j) if j.open().eq([-1])),
            "the reading ahead is refuted"
        );
        assert_eq!(m.held(), 0);
        let matched = 200_000 + 2 * LAG + 1;
        for i in alias + 1..matched {
            step(&mut m, i, false);
        }
        assert!(matches!(m.paths[1].standing, Standing::Joining(_)));
        step(&mut m, matched, false);
        assert!(
            matches!(m.paths[1].standing, Standing::Member { .. }),
            "the first packet the stream delivered after the path appeared"
        );
        let hole = matched + 5;
        for i in matched + 1..hole + LAG + 10 {
            step(&mut m, i, i == hole);
        }
        assert!(
            out.iter()
                .all(|seen| matches!(seen, Seen::Packet(..)) || *seen == TRIAL)
        );
        let filled = out
            .iter()
            .filter(|seen| matches!(seen, Seen::Packet(_, 1)))
            .count();
        assert_eq!(filled, 1, "path 1 filled the hole");
        assert_eq!(out.len() as u64, hole + LAG + 11);
    }

    /// A confirmed path keeps its count across a silence only while the
    /// stream cannot have sent three quarters of the sequence space: after
    /// that its next packet proves nothing by itself. Path 1 is silent while
    /// the stream advances `advance + 2` packets, with a window of 4.
    #[test]
    fn a_path_silent_for_three_quarters_of_the_space_joins_again() {
        const WINDOW: i64 = 4;
        let within = (FORWARD_SPAN - LAG_SWING * WINDOW - 2) as u64;
        for (advance, spacing, filled) in [
            (within - 1, 3 * MS, true),
            (within, MS, false),
            (within, 3 * MS, false),
        ] {
            let mut m = started(2, WINDOW as usize);
            let t0 = SKEW * MS;
            let ns = |i: u64| Instant::from_nanos(t0 + i * spacing);
            let seq = |i: u64| (u64::from(FIRST) + i) as u16;
            m.feed((PathId::new(0), rtp(seq(1), SSRC)), ns(1)).unwrap();
            m.feed((PathId::new(1), rtp(seq(1), SSRC)), ns(1)).unwrap();
            for i in 2..=advance + 1 {
                m.feed((PathId::new(0), rtp(seq(i), SSRC)), ns(i)).unwrap();
            }
            drain(&mut m);
            let resumed = ns(advance + 3);
            m.feed((PathId::new(0), rtp(seq(advance + 3), SSRC)), resumed)
                .unwrap();
            m.feed((PathId::new(1), rtp(seq(advance + 2), SSRC)), resumed)
                .unwrap();
            m.on_deadline(resumed.checked_add(m.bounds().max_skew).unwrap())
                .unwrap();
            let seen = drain(&mut m);
            let expected = if filled {
                vec![
                    Seen::Packet(seq(advance + 2), 1),
                    Seen::Packet(seq(advance + 3), 0),
                ]
            } else {
                vec![
                    TRIAL,
                    Seen::Lost(seq(advance + 2), 1),
                    Seen::Packet(seq(advance + 3), 0),
                ]
            };
            assert_eq!(seen, expected, "advance {advance} spacing {spacing}");
        }
    }

    /// The same bound in time: `max_held` packets per `max_skew` is the
    /// stream's rate, so a wide window makes a short silence a long run.
    #[test]
    fn a_stream_resuming_at_its_next_sequence_number_continues() {
        let b = bounds(40_000);
        for (silence, skipped, resync) in
            [(11 * MS, 1, false), (12 * MS, 0, false), (40 * MS, 1, true)]
        {
            let mut m = merger(1, b);
            let ns = Instant::from_nanos;
            m.feed((PathId::new(0), rtp(0, SSRC)), ns(0)).unwrap();
            m.on_deadline(at(SKEW)).unwrap();
            m.feed((PathId::new(0), rtp(1, SSRC)), at(SKEW)).unwrap();
            let resumed = SKEW * MS + silence;
            m.feed((PathId::new(0), rtp(2 + skipped, SSRC)), ns(resumed))
                .unwrap();
            m.feed((PathId::new(0), rtp(3 + skipped, SSRC)), ns(resumed + 1))
                .unwrap();
            m.finish().unwrap();
            let seen = drain(&mut m);
            assert_eq!(
                seen.contains(&RESYNC),
                resync,
                "silence {silence} skipped {skipped}: {seen:?}"
            );
            assert_eq!(
                seen.iter()
                    .filter(|s| matches!(s, Seen::Packet(..)))
                    .count(),
                4
            );
        }
    }

    #[test]
    fn a_datagram_that_is_not_rtp_is_reported_and_skipped() {
        let mut m = merger(1, bounds(8));
        m.feed((PathId::new(0), vec![0x80, 97, 0]), at(0)).unwrap();
        assert_eq!(drain(&mut m), [DROPPED]);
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
    fn a_merger_needs_a_path_a_countable_hold_and_a_countable_skew() {
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(0, bounds(8)).unwrap_err(),
            MergeError::ZeroPaths
        );
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(0)).unwrap_err(),
            MergeError::ZeroHeld
        );
        let beyond = i64::MAX as usize / 2 + 1;
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(beyond)).unwrap_err(),
            MergeError::HeldTooLarge {
                max_held: beyond,
                limit: MAX_HELD,
            }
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

    /// A window far above the Table 1 classes must be refused: opening one
    /// reading per wrap would make a join unbounded.
    /// A path that arrives after startup is on trial until a copy confirms
    /// it; a monitor must be able to tell that from two protected paths.
    #[test]
    fn a_path_on_trial_is_reported() {
        let mut m = merger(2, bounds(16));
        feed(&mut m, 0, FIRST, 0);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(FIRST, 0)]);
        feed(&mut m, 0, FIRST + 1, 30);
        assert_eq!(drain(&mut m), [Seen::Packet(FIRST + 1, 0)]);
        feed(&mut m, 1, FIRST + 2, 31);
        assert_eq!(
            drain(&mut m),
            [Seen::Damage(
                DamageKind::MediaUnitDropped,
                Severity::Informational,
                "RTP path trial"
            )]
        );
    }

    /// A copy whose datagram also matches one wrap away must not confirm a
    /// path on the first reading: the next differing datagram has to decide.
    #[test]
    fn an_ambiguous_confirmation_is_reported_and_waits() {
        let mut m = started_on_one_path(80_000);
        m.feed((PathId::new(1), rtp(900, SSRC)), at(31)).unwrap();
        let Standing::Joining(joining) = &m.paths[1].standing else {
            panic!("the first packet puts the path on trial");
        };
        let next = joining.next;
        let wraps: Vec<i64> = joining.open().take(2).collect();
        assert_eq!(wraps.len(), 2, "the window holds two readings");
        let d = rtp(777, SSRC);
        let base = m.label_from(next - REORDER_SPAN, SeqNo::new(777));
        let print = (Fingerprint::of(&d), at(31));
        for wrap in wraps {
            m.delivered.insert(base + wrap * WRAP, print);
        }
        m.feed((PathId::new(1), d), at(32)).unwrap();
        assert_eq!(
            m.confirmed_paths(),
            [true, false],
            "the path stays on trial"
        );
        assert_eq!(
            drain(&mut m),
            [
                TRIAL,
                Seen::Damage(
                    DamageKind::MediaUnitDropped,
                    Severity::Informational,
                    "RTP copy ambiguous"
                )
            ]
        );
    }

    /// rev-te4 N1: a leading path whose payload repeats every frame has an
    /// alias one wrap behind already in the stream. The alias alone must not
    /// confirm the path or replay old frames.
    #[test]
    fn a_leading_path_with_a_frame_alias_waits_for_a_distinguishing_copy() {
        let per_frame = 70_000u64;
        let pps = 4_100_000u64;
        let bounds = MergeBounds::for_stream(ReceiverClass::B, StreamClass::Hbr, pps);
        let gap = 1_000_000_000 / pps;
        let start = 136_000u64;
        let lead = 500i64;
        let n = start + 200_000;
        let mut arrivals = Vec::new();
        for i in 0..n {
            let frame = i / per_frame;
            let mut d = vec![0x80, 97];
            d.extend_from_slice(&(i as u16).to_be_bytes());
            d.extend_from_slice(&((frame as u32) * 1500).to_be_bytes());
            d.extend_from_slice(&SSRC.to_be_bytes());
            d.extend_from_slice(&frame.to_be_bytes());
            if !(i > start + 100_000 && i % 1000 == 7) {
                arrivals.push((i * gap, 0, d.clone()));
            }
            if i >= start {
                let t = ((i as i64 - lead) * gap as i64) as u64;
                arrivals.push((t, 1, d));
            }
        }
        arrivals.sort_by_key(|(t, _, _)| *t);
        let mut m = merger(2, bounds);
        let (mut out, mut lost, mut regress, mut ambiguous, mut last) =
            (0u64, 0u64, 0u64, 0usize, None);
        for (t, path, d) in arrivals {
            let now = Instant::from_nanos(t);
            while let Some(due) = m.next_deadline().filter(|due| *due <= now) {
                m.on_deadline(due).unwrap();
            }
            m.feed((PathId::new(path), d), now).unwrap();
            while let Some(output) = m.poll() {
                match output {
                    MergeOutput::Packet(packet) => {
                        out += 1;
                        let bytes: &[u8] = packet.datagram();
                        let frame = u64::from_be_bytes(bytes[12..20].try_into().unwrap());
                        if last.is_some_and(|previous| frame < previous) {
                            regress += 1;
                        }
                        last = Some(frame);
                    }
                    MergeOutput::Lost(loss) => lost += loss.count(),
                    MergeOutput::Damage(damage) if damage.what() == RTP_COPY_AMBIGUOUS => {
                        ambiguous += 1;
                    }
                    _ => {}
                }
            }
        }
        m.finish().unwrap();
        while let Some(MergeOutput::Lost(loss)) = m.poll() {
            lost += loss.count();
        }
        assert!(
            ambiguous >= 1,
            "the alias is reported before it is resolved"
        );
        assert_eq!(regress, 0, "no frame replay from the alias");
        assert_eq!(lost, 0, "B fills A's drops once it is confirmed");
        assert_eq!(out, n, "every source packet is emitted once");
    }

    /// Every reading refuted by a stream packet is rejected by `settle`,
    /// with the path report and the retry delay that follows.
    #[test]
    fn settle_rejects_when_the_last_reading_is_refuted() {
        let mut m = started_on_one_path(4);
        m.paths[1].standing = Standing::Joining(Joining {
            next: 100,
            first: 0,
            last: 0,
            refuted: BTreeSet::new(),
            trial: BTreeMap::new(),
            ambiguous: false,
        });
        m.paths[1].in_stream = true;
        m.settle(1, 0, false, 0, at(31));
        assert!(matches!(m.paths[1].standing, Standing::Rejected { retry } if retry == at(41)));
        assert_eq!(drain(&mut m), [DEPARTED]);
    }

    /// A path with no reading inside the window and nothing on trial is
    /// rejected by `join` itself, not left to accumulate packets.
    #[test]
    fn join_rejects_an_unreachable_path() {
        let mut m = started_on_one_path(4);
        let expected = m.expected();
        m.paths[1].standing = Standing::Joining(Joining {
            next: expected - 1000,
            first: 0,
            last: 0,
            refuted: BTreeSet::new(),
            trial: BTreeMap::new(),
            ambiguous: false,
        });
        m.paths[1].in_stream = true;
        let seq = SeqNo::new(FIRST + 500);
        let held = Held {
            datagram: rtp(seq.get(), SSRC),
            path: PathId::new(1),
            seq,
            ssrc: Ssrc::new(SSRC),
            arrived: at(31),
        };
        m.join(held);
        assert!(
            matches!(m.paths[1].standing, Standing::Rejected { .. }),
            "{:?}",
            m.paths[1].standing
        );
        assert_eq!(drain(&mut m), [DEPARTED]);
    }

    /// A path repeatedly on trial with packets the stream then refutes must
    /// not grow the trial or the delivered fingerprint map: `settle` prunes
    /// the trial and `match_trials` prunes delivered every cycle.
    #[test]
    fn rejected_retries_keep_the_trial_and_delivered_maps_bounded() {
        let mut m = started_on_one_path(4);
        for cycle in 0..40u64 {
            let seq = FIRST + 1 + cycle as u16;
            let at_ns = 31 + cycle * 20;
            feed_stale(&mut m, 1, seq, at_ns);
            feed(&mut m, 0, seq, at_ns + 1);
            drain(&mut m);
        }
        assert_eq!(
            m.joining_trial_len(1),
            0,
            "refuted trial packets are pruned"
        );
        assert!(
            m.delivered_len() <= m.bounds().max_held + 1,
            "delivered len {} exceeds the window {}",
            m.delivered_len(),
            m.bounds().max_held
        );
    }

    #[test]
    fn joining_prune_drops_readings_the_output_passed() {
        let mut joining = Joining {
            next: 100,
            first: 0,
            last: 0,
            refuted: BTreeSet::new(),
            trial: BTreeMap::new(),
            ambiguous: false,
        };
        for key in [0, 50, 95] {
            let held = Held {
                datagram: rtp(key as u16, SSRC),
                path: PathId::new(1),
                seq: SeqNo::new(key as u16),
                ssrc: Ssrc::new(SSRC),
                arrived: at(31),
            };
            joining.trial.insert(key, held);
        }
        joining.prune(100);
        assert!(joining.trial.is_empty(), "all three keys are behind 100");
    }

    #[test]
    fn match_trials_prunes_delivered_to_the_window() {
        let mut m = started_on_one_path(4);
        m.paths[1].standing = Standing::Joining(Joining {
            next: 100,
            first: 0,
            last: 0,
            refuted: BTreeSet::new(),
            trial: BTreeMap::new(),
            ambiguous: false,
        });
        for i in 0..100u64 {
            feed(&mut m, 0, FIRST + i as u16, 31 + i);
            drain(&mut m);
        }
        assert!(
            m.delivered_len() <= m.bounds().max_held + 1,
            "delivered len {} is not pruned",
            m.delivered_len()
        );
    }

    #[test]
    fn a_window_far_above_the_class_is_refused() {
        let huge = 1usize << 24;
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(huge + 1)).unwrap_err(),
            MergeError::HeldTooLarge {
                max_held: huge + 1,
                limit: huge,
            }
        );
        assert!(SeamlessMerger::<Vec<u8>>::new(2, bounds(huge)).is_ok());
    }

    #[test]
    fn a_path_outside_the_window_is_reported_once() {
        let mut m = started(2, 4);
        feed(&mut m, 1, 90, 11);
        feed(&mut m, 1, 91, 12);
        feed(&mut m, 0, 101, 13);
        assert_eq!(drain(&mut m), [DEPARTED, Seen::Packet(101, 0)]);
        feed(&mut m, 1, 99, 22);
        feed(&mut m, 1, 80, 23);
        assert_eq!(
            drain(&mut m),
            [],
            "a rejected path already left: it leaves again only after rejoining"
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

    /// A restarted sender on both paths: every path's validated packets
    /// start the new stream, so its first packet is not lost.
    #[test]
    fn an_adopted_stream_starts_with_what_every_path_held_of_it() {
        let mut m = started(2, 4);
        let restarted = |m: &mut SeamlessMerger<Vec<u8>>, path: usize, seq: u16, ms: u64| {
            m.feed((PathId::new(path), rtp(seq, SSRC + 1)), at(ms))
                .unwrap();
        };
        restarted(&mut m, 1, 7_000, 30);
        restarted(&mut m, 0, 7_000, 31);
        restarted(&mut m, 0, 7_001, 32);
        assert_eq!(drain(&mut m), [DEPARTED, DEPARTED, RESYNC]);
        assert_eq!(m.held(), 3);
        restarted(&mut m, 1, 7_001, 33);
        m.on_deadline(at(40)).unwrap();
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(7_000, 1), Seen::Packet(7_001, 1)],
            "the path of the first arrival is placed first"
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

    /// rev-te5 F1: a sender that replays byte-identical datagrams (a looped
    /// capture, a restart with fixed sequence numbers and timestamps) after
    /// a silence on every path long enough to lose the count is a new
    /// stream: adopted and reported, never dropped as late copies.
    #[test]
    fn identical_datagrams_after_a_silence_that_loses_the_count_are_a_new_stream() {
        let mut m = merger(1, bounds(16));
        for (i, seq) in (FIRST..FIRST + 300).enumerate() {
            feed(&mut m, 0, seq, i as u64);
        }
        m.on_deadline(at(400)).unwrap();
        let first = drain(&mut m);
        assert_eq!(first.len(), 300);
        let resume = 10_000;
        for (i, seq) in (FIRST..FIRST + 300).enumerate() {
            feed(&mut m, 0, seq, resume + i as u64);
        }
        m.finish().unwrap();
        let second = drain(&mut m);
        let packets: Vec<u16> = second
            .iter()
            .filter_map(|seen| match seen {
                Seen::Packet(seq, _) => Some(*seq),
                _ => None,
            })
            .collect();
        assert_eq!(packets, (FIRST..FIRST + 300).collect::<Vec<_>>());
        assert_eq!(second.iter().filter(|seen| **seen == RESYNC).count(), 1);
    }

    /// The late-copy memory is one wrap of output positions wide: a datagram
    /// emitted 65 535 positions earlier is a late copy, one emitted 65 536
    /// positions earlier is not.
    #[test]
    fn the_late_copy_memory_spans_exactly_one_wrap_of_positions() {
        let mut m = merger(1, bounds(16));
        let held = |seq: u16| Held {
            datagram: rtp(seq, SSRC),
            path: PathId::new(0),
            seq: SeqNo::new(seq),
            ssrc: Ssrc::new(SSRC),
            arrived: at(0),
        };
        m.emit(0, held(FIRST));
        assert!(m.late_copy(&held(FIRST), 65_535));
        assert!(!m.late_copy(&held(FIRST), 65_536));
        assert!(!m.late_copy(&held(FIRST + 1), 1));
    }

    /// rev-te5 F5: a datagram emitted again (after a resynchronisation) is
    /// remembered from its newer position; the older entry's expiry does not
    /// forget it.
    #[test]
    fn a_datagram_emitted_twice_is_remembered_from_its_newer_position() {
        let mut m = merger(1, bounds(16));
        let held = || Held {
            datagram: rtp(FIRST, SSRC),
            path: PathId::new(0),
            seq: SeqNo::new(FIRST),
            ssrc: Ssrc::new(SSRC),
            arrived: at(0),
        };
        m.emit(0, held());
        m.emit(10, held());
        m.passed_before = 65_536;
        assert!(m.late_copy(&held(), 65_540));
    }

    /// A late copy of the old stream's datagrams on another path, while the
    /// adopted stream is in an outage, is dropped and reported, never
    /// validated into a second adoption.
    #[test]
    fn a_late_copy_of_an_earlier_stream_is_not_adopted() {
        let mut m = merger(2, bounds(16));
        for (i, seq) in (FIRST..FIRST + 4).enumerate() {
            feed(&mut m, 0, seq, i as u64);
        }
        m.on_deadline(at(SKEW + 3)).unwrap();
        assert_eq!(drain(&mut m).len(), 4);
        let other = SSRC + 1;
        for (i, seq) in (5_000u16..5_004).enumerate() {
            m.feed((PathId::new(0), rtp(seq, other)), at(30 + i as u64))
                .unwrap();
        }
        m.on_deadline(at(50)).unwrap();
        let adopted = drain(&mut m);
        assert_eq!(adopted.iter().filter(|seen| **seen == RESYNC).count(), 1);
        m.feed((PathId::new(1), rtp(FIRST + 1, SSRC)), at(70))
            .unwrap();
        m.feed((PathId::new(1), rtp(FIRST + 2, SSRC)), at(70))
            .unwrap();
        m.on_deadline(at(75)).unwrap();
        assert_eq!(drain(&mut m), [DEPARTED]);
    }

    /// A confirmed path's packets behind the window still carry its own
    /// count forward: its next packets, half the space on, are placed there
    /// and not a wrap short.
    #[test]
    fn a_path_behind_the_window_keeps_its_own_count() {
        let mut m = started(2, 1);
        feed(&mut m, 1, 30_100, 20);
        feed(&mut m, 1, 30_101, 20);
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(101, 29_999),
                Seen::Packet(30_100, 1),
                Seen::Packet(30_101, 1)
            ]
        );
        feed(&mut m, 0, 30_098, 21);
        feed(&mut m, 0, 30_099, 21);
        drain(&mut m);
        feed(&mut m, 0, 60_100, 22);
        feed(&mut m, 0, 60_101, 22);
        assert_eq!(
            drain(&mut m),
            [
                Seen::Lost(30_102, 29_998),
                Seen::Packet(60_100, 0),
                Seen::Packet(60_101, 0)
            ]
        );
    }

    /// This SSRC resuming at a sequence number just behind the output reads
    /// as stale content: it is reported and dropped, never adopted during an
    /// outage. A restart whose count is ahead is still adopted (below).
    #[test]
    fn the_same_ssrc_restarting_behind_the_output_is_not_adopted() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 101, 11);
        feed(&mut m, 0, 98, 12);
        feed(&mut m, 0, 99, 13);
        assert_eq!(
            drain(&mut m),
            [Seen::Packet(101, 0)],
            "late copies while the stream is live"
        );
        assert_eq!(m.outage_after(), Duration::from_millis(3 * SKEW));
        feed(&mut m, 0, 98, 50);
        feed(&mut m, 0, 99, 51);
        assert_eq!(
            drain(&mut m),
            [DEPARTED],
            "the stale path leaves, but no stream is adopted"
        );
        m.on_deadline(at(60)).unwrap();
        assert_eq!(drain(&mut m), []);
    }

    /// RFC 3550 packet times longer than a class's `PD` do not read as an
    /// outage: `outage_after` follows the packet gap, up to `max_gap`.
    #[test]
    fn the_outage_timeout_covers_the_packet_interval() {
        let b = MergeBounds::for_stream(ReceiverClass::D, StreamClass::Sbr, 1_000);
        assert_eq!(b.max_gap, Duration::from_millis(1));
        let mut m = merger(2, b);
        assert_eq!(m.outage_after(), CLASS_D_PATH_DIFFERENTIAL);
        for seq in 0..10 {
            feed(&mut m, 0, seq, u64::from(seq));
            m.on_deadline(at(u64::from(seq))).unwrap();
        }
        assert_eq!(
            m.outage_after(),
            CLASS_D_PATH_DIFFERENTIAL + Duration::from_millis(2)
        );
        m.feed((PathId::new(1), rtp(7_000, SSRC + 1)), at(10))
            .unwrap();
        m.feed((PathId::new(1), rtp(7_001, SSRC + 1)), at(10))
            .unwrap();
        feed(&mut m, 0, 10, 10);
        let seen = drain(&mut m);
        assert!(!seen.contains(&RESYNC), "{seen:?}");
        assert_eq!(seen.last(), Some(&Seen::Packet(10, 0)));
    }

    /// The gap estimate takes a longer gap at once, never exceeds `max_gap`,
    /// and decays in proportion to elapsed time rather than to packet count:
    /// a bursty sender's idle between frames stays remembered through the
    /// next burst. Only consecutive positions count as packet intervals.
    #[test]
    fn the_packet_gap_estimate_is_capped_and_decays_with_time() {
        let ms = Duration::from_millis;
        let mut m = merger(1, bounds(4).with_max_gap(ms(1_000)));
        let observe = |m: &mut SeamlessMerger<Vec<u8>>, label: i64, at_ms: u64| {
            m.observe_gap(label, at(at_ms));
            m.newest = Some((label, at(at_ms)));
        };
        m.newest = Some((0, at(0)));
        observe(&mut m, 1, 32);
        assert_eq!(m.outage_after(), ms(SKEW + 2 * 32));
        observe(&mut m, 2, 64);
        assert_eq!(
            m.outage_after(),
            ms(SKEW + 2 * 32),
            "a second 32 ms interval keeps the estimate"
        );
        observe(&mut m, 3, 564);
        assert_eq!(m.outage_after(), ms(SKEW + 1_000), "capped by 2 x max_gap");
        for label in 4..504 {
            observe(&mut m, label, 564 + (label - 3) as u64);
        }
        let after_burst = m.outage_after();
        assert!(
            after_burst > ms(SKEW + 500) && after_burst < ms(SKEW + 700),
            "500 ms of 1 ms packets decay the 500 ms estimate: {after_burst:?}"
        );
        for label in 504..2_504 {
            observe(&mut m, label, 1_064 + (label - 503) as u64);
        }
        assert!(
            m.outage_after() < ms(SKEW + 100),
            "another 2 s of 1 ms packets decay it further: {:?}",
            m.outage_after()
        );
        let mut m = started(1, 4);
        m.newest = Some((i64::from(FIRST), at(SKEW)));
        m.observe_gap(i64::from(FIRST) + 1, at(5_000));
        assert_eq!(
            m.outage_after(),
            Duration::from_millis(3 * SKEW),
            "a 5 s pause counts as max_gap"
        );
        m.newest = Some((i64::from(FIRST) + 1, at(5_000)));
        m.observe_gap(i64::from(FIRST) - 2, at(5_001));
        assert_eq!(
            m.outage_after(),
            Duration::from_millis(3 * SKEW),
            "a gap across a loss is no packet interval"
        );
    }

    #[test]
    fn a_resynchronisation_gives_up_what_was_held() {
        let mut m = started(2, 4);
        feed(&mut m, 0, 102, 11);
        assert_eq!(m.outage_after(), Duration::from_millis(SKEW));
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
        let ms = Duration::from_millis;
        let table = [
            (ReceiverClass::A, StreamClass::Sbr, ms(10)),
            (ReceiverClass::A, StreamClass::Hbr, ms(10)),
            (ReceiverClass::B, StreamClass::Sbr, ms(50)),
            (ReceiverClass::B, StreamClass::Hbr, ms(50)),
            (ReceiverClass::C, StreamClass::Sbr, ms(450)),
            (ReceiverClass::C, StreamClass::Hbr, ms(150)),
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

    /// `max_held` is `ceil(PD x R)` for every profile, class and stream, and
    /// `max_gap` the longer of `PD` and the packet interval.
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
                assert_eq!(b.max_gap, b.max_skew, "{profile} {class} {stream}");
            }
        }
        let slow = MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 1_000);
        assert_eq!(
            (slow.max_held, slow.max_gap),
            (10, Duration::from_millis(10))
        );
        assert_eq!(
            MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 1_001).max_held,
            11
        );
        let sparse = MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 60);
        assert_eq!(sparse.max_gap, Duration::from_nanos(16_666_666));
        let none = MergeBounds::for_stream(ReceiverClass::A, StreamClass::Sbr, 0);
        assert_eq!((none.max_held, none.max_gap), (0, none.max_skew));
    }

    #[test]
    fn a_merger_never_holds_more_than_max_waiting() {
        let b = bounds(3);
        assert_eq!(b.max_waiting(1), 3 + 3 + 1 + 2);
        assert_eq!(b.max_waiting(2), 3 + 2 * (3 + 1 + 2));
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
        assert!(m.held() <= b.max_waiting(2));
    }

    /// A path on trial keeps at most a window of packets, one more than it
    /// can ever place.
    #[test]
    fn a_trial_keeps_at_most_a_window() {
        let mut m = started_on_one_path(3);
        for seq in [102, 103, 104, 105, 106, 107] {
            feed(&mut m, 1, seq, 31);
        }
        assert_eq!(
            m.held(),
            3 + 1,
            "107 lies beyond the window and is not kept"
        );
    }

    /// With a window wider than the sequence space a path has several
    /// readings ahead of the stream, and its packets are wanted under one or
    /// another for longer than a window: the trial still keeps one window.
    #[test]
    fn a_trial_with_several_readings_keeps_at_most_a_window() {
        const WINDOW: usize = 70_000;
        let mut m = started_on_one_path(WINDOW);
        for i in 0..75_000u32 {
            let seq = (u32::from(FIRST) + 60_000 + i) as u16;
            m.feed((PathId::new(1), stale(seq)), at(31)).unwrap();
        }
        assert!(matches!(m.paths[1].standing, Standing::Joining(ref j) if j.open().count() == 2));
        assert_eq!(m.held(), WINDOW + 1);
        assert!(m.held() <= bounds(WINDOW).max_waiting(2));
    }

    /// The first path's collected packets are placed in sequence order: the
    /// start, which arrived last, is delivered before the packets beyond the
    /// window make room.
    #[test]
    fn startup_places_the_first_path_in_sequence_order() {
        let mut m = merger(1, bounds(3));
        feed(&mut m, 0, 100, 0);
        feed(&mut m, 0, 101, 1);
        feed(&mut m, 0, 97, 2);
        m.finish().unwrap();
        assert_eq!(
            drain(&mut m),
            [
                Seen::Packet(97, 0),
                Seen::Lost(98, 2),
                Seen::Packet(100, 0),
                Seen::Packet(101, 0)
            ]
        );
    }

    /// A startup that collects more than one wrap of the sequence space
    /// keeps the packets whose sequence numbers repeat (fuzz artifact
    /// `crash-f3f7db81`: they were dropped as repeats and the run after them
    /// was counted a wrap short).
    #[test]
    fn startup_keeps_packets_a_wrap_apart() {
        let mut m = merger(1, bounds(131_072));
        for seq in [0, 1, 32_768, 32_769, 0, 1, 32_768, 32_769] {
            feed(&mut m, 0, seq, 0);
        }
        m.finish().unwrap();
        let pair = |first: u16| [Seen::Packet(first, 0), Seen::Packet(first + 1, 0)];
        let lost = |first: u16| [Seen::Lost(first, 32_766)];
        let expected: Vec<Seen> = [
            &pair(0)[..],
            &lost(2),
            &pair(32_768),
            &lost(32_770),
            &pair(0),
            &lost(2),
            &pair(32_768),
        ]
        .into_iter()
        .flatten()
        .map(|seen| match seen {
            Seen::Packet(seq, path) => Seen::Packet(*seq, *path),
            Seen::Lost(seq, count) => Seen::Lost(*seq, *count),
            Seen::Damage(kind, severity, what) => Seen::Damage(*kind, *severity, what),
        })
        .collect();
        assert_eq!(drain(&mut m), expected);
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
        assert_eq!(
            MergeError::HeldOutOfRange { max_held: 9 }.to_string(),
            "max_held 9 is beyond the range positions are counted in"
        );
    }
}
