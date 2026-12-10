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
//! # Skew
//!
//! A hole in the sequence numbers is waited on for [`MergeBounds::max_skew`],
//! measured from the arrival of the first packet held behind it: the copy on
//! a slower path arrives within the instantaneous path differential `PD`
//! (§7). [`ReceiverClass::max_path_differential`] gives Table 1's bound for
//! each receiver class, and [`MergeBounds::for_profile`] uses it. A path
//! delayed by more than `max_skew` fills no hole: its copies arrive after the
//! hole was given up and are discarded, so the output is the leading path's.
//! The merger's output is in order but its timing varies by up to `max_skew`
//! while a hole is waited on; the caller's playout delay (`PT`, §7) covers it.
//!
//! The receiver establishes `PT` at startup (§7): the merger collects
//! arrivals for `max_skew` from the first (or until it holds `max_held`, or
//! a quarter of the sequence space) and starts the output at the earliest
//! packet of the first arrival's SSRC, so a packet that reached every path
//! later than its successor is not lost at the start.
//!
//! # Correlation
//!
//! A copy is recognised by its RTP sequence number, carried onto an unbounded
//! count by [`rtp_packet::ReorderBuffer`]. Once the stream's timestamps have
//! advanced, the merger also predicts each packet's position from its RTP
//! timestamp and resolves the 16-bit sequence number to the candidate nearest
//! that prediction (Annex A), so a window of more than half the sequence
//! space (an HBR stream on a high-skew path) still matches copies correctly,
//! and a copy delayed by a whole number of sequence wraps is recognised as
//! stale rather than placed in the future. This relies on the RTP timestamp
//! advancing with the sequence number, as it does in the input streams §4.5
//! names (ST 2022-1 to -6, ST 2110-20/-30/-40, AES67).
//!
//! # What this merger reports
//!
//! - [`MergeOutput::Lost`]: a run of packets no path delivered in time, one
//!   report per run, given up when its wait expired or at
//!   [`finish`](broadcast_core::stage::Stage::finish).
//!   It converts into a `Degraded` [`Damage`] of kind `MediaUnitDropped`.
//! - [`MergeOutput::Damage`], `Informational`, `MediaUnitDropped`: a datagram
//!   that is not an RTP packet; and a path whose datagrams fall outside the
//!   window (more than `max_held` packets away from the output, or another
//!   SSRC), once each time the path leaves the window, since the other paths
//!   still carry the stream.
//! - [`MergeOutput::Damage`], `Degraded`, `Resynchronised`: no path delivered
//!   a packet inside the window for `max_skew` and one outside it arrived (the
//!   sender restarted or every path was cut); the merger restarts on it after
//!   giving up what it held.
//! - A datagram fed for a path the merger was not built with is an error,
//!   not a report: that is the caller's mistake, not the input's.
//!
//! Spec: SMPTE ST 2022-7:2019 §4, §6, §7 Table 1 and Annex A,
//! `private/specs-verified/smpte/st2022/st2022-7-hitless.md`
//! (`private/specs/smpte_st2022-7_2019_seamless_protection_switching.pdf`).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::modular::{Modulus, Unwrapper};
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use rtp_packet::seq::RTP_SEQ_MOD;
use rtp_packet::{ReorderBuffer, RtpPacket, SeqNo, Ssrc};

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

/// [`Profile::Embedded`]'s packet hold: 1 Ki packets, a class A wait at
/// 100 000 packets per second. Provisional until measured.
pub const HELD_PACKETS_EMBEDDED: usize = 1_024;
/// [`Profile::Device`]'s packet hold: 8 Ki packets, a class C SBR wait at
/// about 18 000 packets per second. Provisional until measured.
pub const HELD_PACKETS_DEVICE: usize = 8_192;
/// [`Profile::Server`]'s packet hold: 64 Ki packets, a class C HBR wait for
/// a 3 Gbit/s ST 2022-6 stream at 270 packets per millisecond (Annex A).
/// Provisional until measured.
pub const HELD_PACKETS_SERVER: usize = 65_536;
/// [`Profile::Headend`]'s packet hold: 256 Ki packets, the Annex A 300 ms
/// window of a 3 Gbit/s stream several times over. Provisional until
/// measured.
pub const HELD_PACKETS_HEADEND: usize = 262_144;

const SEQ_MODULUS: Modulus = Modulus::new::<{ u16::BITS }>();
/// The most arrivals collected at startup: they are ordered by sequence
/// number alone, which is unambiguous only within half the 16-bit space
/// (RFC 3550 §5.1, ST 2022-7 Annex A); a quarter leaves that margin to loss.
const STARTUP_PACKETS: usize = (RTP_SEQ_MOD / 4) as usize;
const TIMESTAMP_SPACE: Modulus = Modulus::new::<{ u32::BITS }>();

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
    /// are held behind holes at once. Size it to cover `max_skew` at the
    /// stream's packet rate: a packet further ahead is dropped as outside
    /// the window.
    pub max_held: usize,
}

impl MergeBounds {
    /// The `profile` preset for a `class` receiver of a `stream` stream:
    /// `max_skew` from Table 1, `max_held` the profile's packet budget.
    #[must_use]
    pub const fn for_profile(profile: Profile, class: ReceiverClass, stream: StreamClass) -> Self {
        Self {
            max_skew: class.max_path_differential(stream),
            max_held: profile.select(
                HELD_PACKETS_EMBEDDED,
                HELD_PACKETS_DEVICE,
                HELD_PACKETS_SERVER,
                HELD_PACKETS_HEADEND,
            ),
        }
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

    /// The position of the first packet lost, counted from the packet the
    /// merger started (or last resynchronised) on.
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
    }
}

const RTP_DATAGRAM: &str = "RTP datagram";
const RTP_SEQUENCE: &str = "RTP sequence";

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

/// The arrivals collected while the merger establishes where the output
/// starts.
#[derive(Debug)]
struct Startup<D> {
    until: Instant,
    pending: Vec<Held<D>>,
}

#[derive(Debug, Clone, Copy)]
struct TimelinePoint {
    ext: u64,
    position: i128,
}

/// The delivered stream's timestamp rate, learnt from the first and the
/// latest packet delivered, to predict a packet's position from its RTP
/// timestamp (Annex A).
#[derive(Debug)]
struct TimestampRate {
    unwrapper: Unwrapper,
    first: Option<TimelinePoint>,
    latest: Option<(TimelinePoint, u32)>,
}

impl TimestampRate {
    fn new() -> Self {
        Self {
            unwrapper: Unwrapper::new(TIMESTAMP_SPACE),
            first: None,
            latest: None,
        }
    }

    fn observe(&mut self, ext: u64, timestamp: u32) {
        let point = TimelinePoint {
            ext,
            position: self.unwrapper.unwrap(u64::from(timestamp)),
        };
        self.first.get_or_insert(point);
        self.latest = Some((point, timestamp));
    }

    fn predict(&self, timestamp: u32) -> Option<i128> {
        let first = self.first?;
        let (latest, latest_raw) = self.latest?;
        let ticks = latest.position - first.position;
        let packets = i128::from(latest.ext - first.ext);
        if ticks <= 0 || packets == 0 {
            return None;
        }
        let offset =
            i128::from(TIMESTAMP_SPACE.signed(u64::from(latest_raw), u64::from(timestamp)));
        Some(i128::from(latest.ext) + offset * packets / ticks)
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
    path_in_window: Vec<bool>,
    last_in_window: Option<Instant>,
    out: VecDeque<MergeOutput<D>>,
}

impl<D: AsRef<[u8]>> SeamlessMerger<D> {
    /// A merger of `paths` redundant paths under `bounds`.
    ///
    /// # Errors
    ///
    /// [`MergeError::ZeroPaths`] for no path, [`MergeError::ZeroHeld`] when
    /// `bounds.max_held` is zero.
    pub fn new(paths: usize, bounds: MergeBounds) -> Result<Self, MergeError> {
        if paths == 0 {
            return Err(MergeError::ZeroPaths);
        }
        if bounds.max_held == 0 {
            return Err(MergeError::ZeroHeld);
        }
        Ok(Self {
            bounds,
            window: u64::try_from(bounds.max_held).unwrap_or(u64::MAX),
            paths,
            buffer: ReorderBuffer::new(),
            startup: None,
            ssrc: None,
            rate: TimestampRate::new(),
            path_in_window: vec![true; paths],
            last_in_window: None,
            out: VecDeque::new(),
        })
    }

    /// How many packets wait: behind holes, or for the output to start.
    #[must_use]
    pub fn held(&self) -> usize {
        self.buffer.held_len() + self.startup.as_ref().map_or(0, |s| s.pending.len())
    }

    /// The bounds the merger was built with.
    #[must_use]
    pub fn bounds(&self) -> MergeBounds {
        self.bounds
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
        let (seq, timestamp, ssrc) = (packet.sequence_number, packet.timestamp, packet.ssrc);
        let held = Held {
            datagram,
            path,
            seq,
            timestamp,
            ssrc,
            arrived: now,
        };
        if let Some(startup) = &mut self.startup {
            startup.pending.push(held);
            if startup.pending.len() >= self.bounds.max_held.min(STARTUP_PACKETS) {
                self.end_startup();
            }
        } else if self.ssrc.is_none() {
            self.begin_startup(held);
        } else {
            self.place(held);
        }
        Ok(())
    }

    /// Collect arrivals for `max_skew` from the first before choosing where
    /// the output starts, so a packet whose copies all came later than its
    /// successor's is not lost at startup (`PT` is set at startup, §7).
    fn begin_startup(&mut self, first: Held<D>) {
        self.ssrc = None;
        let until = first
            .arrived
            .checked_add(self.bounds.max_skew)
            .unwrap_or(first.arrived);
        self.startup = Some(Startup {
            until,
            pending: vec![first],
        });
    }

    /// Start the output at the earliest packet of the first arrival's
    /// stream, then place every collected arrival in turn.
    fn end_startup(&mut self) {
        let Some(Startup { pending, .. }) = self.startup.take() else {
            return;
        };
        let Some(first) = pending.first() else {
            return;
        };
        let ssrc = first.ssrc;
        let from_first =
            |seq: SeqNo| SEQ_MODULUS.signed(u64::from(first.seq.get()), u64::from(seq.get()));
        let earliest = pending
            .iter()
            .filter(|held| held.ssrc == ssrc && from_first(held.seq).unsigned_abs() <= self.window)
            .map(|held| held.seq)
            .min_by_key(|seq| from_first(*seq))
            .unwrap_or(first.seq);
        self.buffer.restart(earliest.get());
        self.ssrc = Some(ssrc);
        self.rate = TimestampRate::new();
        self.last_in_window = pending.iter().map(|held| held.arrived).max();
        for held in pending {
            self.place(held);
        }
    }

    fn place(&mut self, held: Held<D>) {
        let index = held.path.0;
        let Some(distance) = self.in_window_distance(held.seq, held.timestamp, held.ssrc) else {
            let outage = self.last_in_window.is_none_or(|at| {
                held.arrived.saturating_duration_since(at) >= self.bounds.max_skew
            });
            if outage {
                self.flush();
                self.report(Severity::Degraded, DamageKind::Resynchronised, RTP_SEQUENCE);
                self.begin_startup(held);
            } else if core::mem::replace(&mut self.path_in_window[index], false) {
                self.report(
                    Severity::Informational,
                    DamageKind::MediaUnitDropped,
                    RTP_DATAGRAM,
                );
            }
            return;
        };
        self.last_in_window = Some(held.arrived);
        self.path_in_window[index] = true;
        if distance == 0 {
            self.release(held);
            self.drain();
        } else if distance > 0 && !self.buffer.holds(distance) {
            self.buffer.hold(distance, held);
        }
    }

    /// The packet's signed distance from the next output packet, or `None`
    /// when it lies outside the window.
    fn in_window_distance(&self, seq: SeqNo, timestamp: u32, ssrc: Ssrc) -> Option<i64> {
        if self.ssrc != Some(ssrc) {
            return None;
        }
        let near = i128::from(self.buffer.distance(seq.get()));
        let space = i128::from(SEQ_MODULUS.modulus());
        let distance = match self.rate.predict(timestamp) {
            Some(predicted) => {
                let predicted = predicted - i128::from(self.buffer.expected_ext());
                let wraps = (predicted - near + i128::from(SEQ_MODULUS.half())).div_euclid(space);
                near + wraps * space
            }
            None => near,
        };
        let distance = i64::try_from(distance).ok()?;
        (distance.unsigned_abs() <= self.window).then_some(distance)
    }

    fn release(&mut self, held: Held<D>) {
        let ext = self.buffer.expected_ext();
        Self::emit(&mut self.rate, &mut self.out, ext, held);
        self.buffer.advance();
    }

    fn drain(&mut self) {
        let Self {
            buffer, rate, out, ..
        } = self;
        let mut ext = buffer.expected_ext();
        buffer.drain(|held| {
            Self::emit(rate, out, ext, held);
            ext = ext.saturating_add(1);
        });
    }

    fn emit(rate: &mut TimestampRate, out: &mut VecDeque<MergeOutput<D>>, ext: u64, held: Held<D>) {
        rate.observe(ext, held.timestamp);
        out.push_back(MergeOutput::Packet(MergedPacket {
            datagram: held.datagram,
            path: held.path,
            seq: held.seq,
            arrived: held.arrived,
        }));
    }

    /// Give up the hole before the first held packet and release what
    /// follows it.
    fn skip_hole(&mut self) {
        let Some((ext, _)) = self.buffer.first_held() else {
            return;
        };
        let skipped = self.buffer.skip_to(ext);
        if skipped.lost() > 0 {
            self.out.push_back(MergeOutput::Lost(Loss {
                first: SeqNo::new(skipped.from_seq),
                count: skipped.lost(),
                ordinal: skipped.from_ext,
            }));
        }
        self.drain();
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

    const SSRC: u32 = 0x1234_5678;
    const STEP: u32 = 48;
    const MS: u64 = 1_000_000;
    const SKEW: u64 = 10;
    const FIRST: u16 = 100;

    fn rtp(seq: u16, ssrc: u32) -> Vec<u8> {
        let mut d = vec![0x80, 97];
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&(u32::from(seq) * STEP).to_be_bytes());
        d.extend_from_slice(&ssrc.to_be_bytes());
        d.extend_from_slice(&seq.to_be_bytes());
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
    fn startup_ends_early_when_max_held_arrived() {
        let mut m = merger(1, bounds(2));
        feed(&mut m, 0, 101, 0);
        feed(&mut m, 0, 100, 1);
        assert_eq!(drain(&mut m), [Seen::Packet(100, 0), Seen::Packet(101, 0)]);
    }

    #[test]
    fn startup_ignores_a_packet_further_behind_than_the_window() {
        let mut m = merger(1, bounds(4));
        feed(&mut m, 0, 100, 0);
        feed(&mut m, 0, 90, 1);
        feed(&mut m, 0, 97, 2);
        m.on_deadline(at(SKEW)).unwrap();
        assert_eq!(
            drain(&mut m),
            [
                DEPARTED,
                Seen::Packet(97, 0),
                Seen::Lost(98, 2),
                Seen::Packet(100, 0)
            ]
        );
    }

    #[test]
    fn startup_follows_the_first_arrivals_ssrc() {
        let mut m = merger(2, bounds(16));
        feed(&mut m, 0, 101, 0);
        m.feed((PathId::new(1), rtp(7, SSRC + 1)), at(1)).unwrap();
        m.finish().unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(101, 0), DEPARTED]);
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

    #[test]
    fn the_window_bounds_what_is_held() {
        let mut m = started(1, 3);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 103, 11);
        feed(&mut m, 0, 105, 11);
        assert_eq!(drain(&mut m), [DEPARTED]);
        assert_eq!(m.held(), 2);
        feed(&mut m, 0, 103, 11);
        assert_eq!(m.held(), 2, "a second copy of a held packet is not held");
        feed(&mut m, 0, 101, 11);
        assert_eq!(
            drain(&mut m),
            [
                Seen::Packet(101, 0),
                Seen::Packet(102, 0),
                Seen::Packet(103, 0)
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
    fn a_merger_needs_a_path_and_a_hold() {
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(0, bounds(8)).unwrap_err(),
            MergeError::ZeroPaths
        );
        assert_eq!(
            SeamlessMerger::<Vec<u8>>::new(2, bounds(0)).unwrap_err(),
            MergeError::ZeroHeld
        );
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
    fn another_ssrc_is_not_a_copy_until_the_stream_is_silent_for_max_skew() {
        let mut m = started(2, 4);
        m.feed((PathId::new(1), rtp(101, SSRC + 1)), at(18))
            .unwrap();
        assert_eq!(drain(&mut m), [DEPARTED]);
        m.feed((PathId::new(1), rtp(500, SSRC + 1)), at(19))
            .unwrap();
        assert_eq!(drain(&mut m), [RESYNC]);
        feed(&mut m, 0, 101, 21);
        m.on_deadline(at(30)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(500, 1), DEPARTED]);
    }

    #[test]
    fn a_resynchronisation_gives_up_what_was_held() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 102, 11);
        feed(&mut m, 0, 9_000, 21);
        assert_eq!(
            drain(&mut m),
            [Seen::Lost(101, 1), Seen::Packet(102, 0), RESYNC]
        );
        m.on_deadline(at(31)).unwrap();
        assert_eq!(drain(&mut m), [Seen::Packet(9_000, 0)]);
    }

    #[test]
    fn a_far_packet_inside_max_skew_is_dropped_not_adopted() {
        let mut m = started(1, 4);
        feed(&mut m, 0, 9_000, 9);
        feed(&mut m, 0, 101, 10);
        assert_eq!(drain(&mut m), [DEPARTED, Seen::Packet(101, 0)]);
    }

    #[test]
    fn a_loss_converts_into_degraded_damage_at_its_ordinal() {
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
    }

    #[test]
    fn a_merged_packet_hands_back_the_datagram_and_its_arrival() {
        let mut m = merger(1, bounds(4));
        feed(&mut m, 0, 7, 3);
        m.finish().unwrap();
        let Some(MergeOutput::Packet(p)) = m.poll() else {
            panic!("expected a packet");
        };
        assert_eq!(p.arrived(), at(3));
        assert_eq!(p.datagram(), &rtp(7, SSRC));
        assert_eq!(p.into_datagram(), rtp(7, SSRC));
    }

    #[test]
    fn a_wait_that_cannot_end_on_the_clock_ends_with_the_first_arrival() {
        let mut m = merger(1, bounds(4).with_max_skew(Duration::MAX));
        feed(&mut m, 0, 7, 3);
        assert_eq!(m.next_deadline(), Some(at(3)));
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
        assert!(held.windows(2).all(|w| w[0] < w[1]), "{held:?}");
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
