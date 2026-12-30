//! RTP reception over datagrams: which SSRC is followed, whether a sequence
//! number is valid, the reorder buffer bounded by packets, bytes and time,
//! restarts, loss counting and the reports of what was dropped.
//!
//! RFC 3550 §5.1, §8.2 and Appendix A.1
//! (`private/specs-verified/ietf/specs/rfc3550_rtp.txt`, transcribed in
//! `private/specs-verified/rtp/rtp-packet/rtp-header.md`). Every packet kept
//! is its payload bytes alone: what payload a packet carries, and whether it
//! is acceptable at all, is the caller's filter. The caller passes its own
//! `now`, states every bound in [`IngestLimits`] and reports what was dropped as
//! [`Damage`].

use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::damage::{Damage, DamageKind, MediaTimeRange, Severity};
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;

use crate::reorder::ReorderBuffer;
use crate::seq::{SeqValidity, SeqVerdict};
use crate::source::{Discarded, SourceLimits, SourceSelector, Verdict};

/// Sequence numbers are counted one per RTP packet (RFC 3550 §5.1), so the
/// time base a reported run is measured in is one tick per packet.
const RTP_TIMESCALE: Timescale = broadcast_core::timescale!(1 << 16);

/// What a held packet waits for with: the time it arrived for the reorder
/// wait, and the payload that will be delivered.
#[derive(Clone)]
struct Waiting {
    arrived: Instant,
    payload: Vec<u8>,
}

/// Embedded: 32 packets held for reordering on a LAN.
const INGEST_REORDER_PACKETS_EMBEDDED: usize = 32;
/// Device: 64 packets held for reordering.
const INGEST_REORDER_PACKETS_DEVICE: usize = 64;
/// Server: 128, about 190 ms of a 10 Mbit/s stream, the value the origin always used.
const INGEST_REORDER_PACKETS_SERVER: usize = 128;
/// Headend: 256 packets held for reordering.
const INGEST_REORDER_PACKETS_HEADEND: usize = 256;
/// Embedded: 1 MiB held for reordering.
const INGEST_REORDER_BYTES_EMBEDDED: usize = 1 << 20;
/// Device: 2 MiB held for reordering.
const INGEST_REORDER_BYTES_DEVICE: usize = 2 << 20;
/// Server: 4 MiB, the value the origin always used.
const INGEST_REORDER_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB held for reordering.
const INGEST_REORDER_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 50 ms for a missing packet. No run-time cost: a timing or retry count.
const INGEST_REORDER_WAIT_EMBEDDED: Duration = Duration::from_millis(50);
/// Device: 80 ms for a missing packet.
const INGEST_REORDER_WAIT_DEVICE: Duration = Duration::from_millis(80);
/// Server: 100 ms, the value the origin always used.
const INGEST_REORDER_WAIT_SERVER: Duration = Duration::from_millis(100);
/// Headend: 100 ms for a missing packet.
const INGEST_REORDER_WAIT_HEADEND: Duration = Duration::from_millis(100);
/// Every profile: the SSRC probation the UDP/RTP source has always used (RFC 3550 §A.1's
/// `MIN_SEQUENTIAL` plus one, [`crate::source::SourceLimits::probation`] default is 2).
const INGEST_SOURCE_PROBATION: core::num::NonZeroU8 =
    core::num::NonZeroU8::MIN.saturating_add(3 - 1);

/// A packet of another source held while that source is on probation.
type Held = (u16, Vec<u8>);

/// The caller's bounds for an [`Ingest`]; there is no default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IngestLimits {
    /// Most packets the reorder buffer holds while it waits for a missing one.
    pub reorder_packets: usize,
    /// Most bytes the reorder buffer holds, whatever `reorder_packets` allows:
    /// reaching it gives up on every held packet.
    pub reorder_bytes: usize,
    /// Longest a held packet waits for the missing one before the gap is given
    /// up on.
    pub reorder_wait: Duration,
    /// When a source of another SSRC takes over, and how much is held of such
    /// sources until then.
    pub source: SourceLimits,
}

impl IngestLimits {
    /// The [`broadcast_core::Profile`] preset: the per-profile reorder bounds the
    /// UDP/RTP source has always used (packets, bytes and wait) and the source rule
    /// of [`SourceLimits::for_profile`]; replace any field with its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            reorder_packets: profile.select(
                INGEST_REORDER_PACKETS_EMBEDDED,
                INGEST_REORDER_PACKETS_DEVICE,
                INGEST_REORDER_PACKETS_SERVER,
                INGEST_REORDER_PACKETS_HEADEND,
            ),
            reorder_bytes: profile.select(
                INGEST_REORDER_BYTES_EMBEDDED,
                INGEST_REORDER_BYTES_DEVICE,
                INGEST_REORDER_BYTES_SERVER,
                INGEST_REORDER_BYTES_HEADEND,
            ),
            reorder_wait: profile.select(
                INGEST_REORDER_WAIT_EMBEDDED,
                INGEST_REORDER_WAIT_DEVICE,
                INGEST_REORDER_WAIT_SERVER,
                INGEST_REORDER_WAIT_HEADEND,
            ),
            source: SourceLimits::for_profile(profile).with_probation(INGEST_SOURCE_PROBATION),
        }
    }

    /// Replace [`Self::reorder_packets`].
    #[must_use]
    pub const fn with_reorder_packets(mut self, reorder_packets: usize) -> Self {
        self.reorder_packets = reorder_packets;
        self
    }

    /// Replace [`Self::reorder_bytes`].
    #[must_use]
    pub const fn with_reorder_bytes(mut self, reorder_bytes: usize) -> Self {
        self.reorder_bytes = reorder_bytes;
        self
    }

    /// Replace [`Self::reorder_wait`].
    #[must_use]
    pub const fn with_reorder_wait(mut self, reorder_wait: Duration) -> Self {
        self.reorder_wait = reorder_wait;
        self
    }

    /// Replace [`Self::source`].
    #[must_use]
    pub const fn with_source(mut self, source: SourceLimits) -> Self {
        self.source = source;
        self
    }
}

/// The report for a skipped run of sequence numbers: `ordinal` is the first
/// sequence number (as the extended count) and the media time its packet-tick span.
fn skipped_run_damage(skipped: &crate::reorder::Skipped) -> Damage {
    let start = i64::try_from(skipped.from_ext).unwrap_or(i64::MAX);
    let end = i64::try_from(skipped.to_ext).unwrap_or(i64::MAX);
    Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        "RTP packet run (reorder buffer skipped)",
    )
    .with_ordinal(skipped.from_ext)
    .with_media_time(MediaTimeRange::new(RTP_TIMESCALE, start, end))
}

/// The report for packets of a source that is not followed.
fn source_discarded_damage(packets: u32) -> Damage {
    Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Informational,
        "RTP packets of a source that is not followed",
    )
    .with_ordinal(u64::from(packets))
}

/// The report for packets still held for reordering when the socket was replaced.
fn held_on_reset_damage(held: usize) -> Damage {
    Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        "RTP packets held for reordering when the socket was replaced",
    )
    .with_ordinal(u64::try_from(held).unwrap_or(u64::MAX))
}

/// The counters of reception.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct IngestStats {
    /// Datagrams handed to [`Ingest::push`].
    pub datagrams: u64,
    /// Datagrams the caller's filter refused.
    pub malformed: u64,
    /// Packets given up on as lost.
    pub lost: u64,
    /// Packets that filled a hole and were put back in place.
    pub reordered: u64,
    /// Duplicates of a held packet.
    pub duplicates: u64,
    /// Packets behind the delivery point, or of a source not followed, unless
    /// the source was adopted and its packets delivered.
    pub late: u64,
    /// Times the sequence space was restarted by a new source, a backward jump
    /// beyond the window or a sequence restart.
    pub resyncs: u64,
}

/// One call's released payloads and the damage reports of what it gave up on.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PushOut {
    /// Payloads from before a discontinuity, if the call had one.
    pub tail: Vec<Vec<u8>>,
    /// Payloads released in order.
    pub payloads: Vec<Vec<u8>>,
    /// The sequence space restarted.
    pub discontinuity: bool,
    /// Damage reports of what the call gave up on.
    pub damage: Vec<Damage>,
}

/// RTP reception: sender choice, sequence validity, the reorder buffer bounded
/// by packets, bytes and time, restarts, takeover, loss counting and damage.
pub struct Ingest {
    limits: IngestLimits,
    source: SourceSelector<Held>,
    buffer: ReorderBuffer<Waiting>,
    held_bytes: usize,
    validity: SeqValidity,
    stats: IngestStats,
    discontinuity: bool,
    tail: Vec<Vec<u8>>,
    damage: Vec<Damage>,
}

impl Ingest {
    /// A receiver that has heard nothing.
    #[must_use]
    pub fn new(limits: IngestLimits) -> Self {
        Self {
            limits,
            source: SourceSelector::new(limits.source),
            buffer: ReorderBuffer::new(),
            held_bytes: 0,
            validity: SeqValidity::default(),
            stats: IngestStats::default(),
            discontinuity: false,
            tail: Vec::new(),
            damage: Vec::new(),
        }
    }

    /// The counters so far.
    #[must_use]
    pub fn stats(&self) -> IngestStats {
        self.stats
    }

    /// Forget the followed source, the held packets and the validity state,
    /// as when the socket is replaced. What was held is reported.
    pub fn reset(&mut self) -> PushOut {
        let held = self.source.reset();
        self.report_discarded(held);
        if self.buffer.held_len() != 0 {
            self.damage
                .push(held_on_reset_damage(self.buffer.held_len()));
        }
        self.buffer.clear_held();
        self.held_bytes = 0;
        self.validity = SeqValidity::default();
        self.discontinuity = false;
        self.finish(Vec::new())
    }

    /// Hand one datagram's packet, with the sequence number and SSRC it
    /// carries, to the receiver.
    #[inline]
    pub fn push(&mut self, seq: u16, ssrc: u32, payload: &[u8], now: Instant) -> PushOut {
        self.stats.datagrams = self.stats.datagrams.saturating_add(1);
        let mut out = Vec::new();
        self.push_rtp(seq, ssrc, payload, now, &mut out);
        self.finish(out)
    }

    /// A datagram the caller's filter refused: counted, nothing held changes.
    pub fn refuse(&mut self) -> PushOut {
        self.stats.datagrams = self.stats.datagrams.saturating_add(1);
        self.stats.malformed = self.stats.malformed.saturating_add(1);
        self.finish(Vec::new())
    }

    /// Release the packets that have waited their reorder wait, up to `now`.
    #[inline]
    pub fn poll(&mut self, now: Instant) -> PushOut {
        let mut out = Vec::new();
        while let Some((ext, oldest)) = self.buffer.first_held() {
            let waited = now.saturating_duration_since(oldest.arrived);
            if waited < self.limits.reorder_wait {
                break;
            }
            self.skip_to(ext);
            self.drain(&mut out);
        }
        self.finish(out)
    }

    /// The earliest instant a held packet's wait is up.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let (_, first) = self.buffer.first_held()?;
        first.arrived.checked_add(self.limits.reorder_wait)
    }

    /// The SSRC being followed.
    #[must_use]
    pub fn source(&self) -> Option<u32> {
        self.source.current()
    }

    /// Packets held of sources that are on probation.
    #[must_use]
    pub fn held_source_packets(&self) -> usize {
        self.source.held_packets()
    }

    /// Packets held in the reorder buffer.
    #[must_use]
    pub fn held_packets(&self) -> usize {
        self.buffer.held_len()
    }

    /// The sequence number expected next.
    #[must_use]
    pub fn expected(&self) -> u16 {
        self.buffer.expected()
    }

    fn finish(&mut self, payloads: Vec<Vec<u8>>) -> PushOut {
        PushOut {
            tail: core::mem::take(&mut self.tail),
            payloads,
            discontinuity: core::mem::take(&mut self.discontinuity),
            damage: core::mem::take(&mut self.damage),
        }
    }

    #[inline]
    fn push_rtp(
        &mut self,
        seq: u16,
        ssrc: u32,
        payload: &[u8],
        now: Instant,
        out: &mut Vec<Vec<u8>>,
    ) {
        let admission = self.source.admit(ssrc, seq, || (seq, payload.to_vec()));
        self.report_discarded(admission.discarded);
        match admission.verdict {
            Verdict::First => {
                self.buffer.set_expected(seq);
                self.validity.new_source(seq);
                self.sequenced(seq, payload, now, out);
            }
            Verdict::Current => self.sequenced(seq, payload, now, out),
            Verdict::Switch(takeover) => {
                self.resync();
                self.stats.late = self
                    .stats
                    .late
                    .saturating_add(1)
                    .saturating_sub(u64::try_from(takeover.held.len()).unwrap_or(0));
                for (n, (held_seq, payload)) in takeover.held.iter().enumerate() {
                    if n == 0 {
                        self.buffer.set_expected(*held_seq);
                        self.validity.new_source(*held_seq);
                    }
                    self.sequenced(*held_seq, payload, now, out);
                }
            }
            _ => self.stats.late = self.stats.late.saturating_add(1),
        }
    }

    fn report_discarded(&mut self, discarded: Vec<Discarded>) {
        for source in discarded {
            self.damage.push(source_discarded_damage(source.packets));
        }
    }

    fn sequenced(&mut self, seq: u16, payload: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) {
        match self.validity.update_seq(seq) {
            SeqVerdict::WildJumpArmed => {
                self.stats.late = self.stats.late.saturating_add(1);
                return;
            }
            SeqVerdict::Valid { restarted: true } => {
                self.resync();
                self.buffer.set_expected(seq);
                self.validity.new_source(seq);
            }
            _ => {}
        }
        let delta = self.buffer.distance(seq);
        let window = i64::try_from(self.limits.reorder_packets).unwrap_or(i64::MAX);
        if delta < 0 {
            if -delta > window {
                self.resync();
                self.buffer.set_expected(seq);
                self.deliver(payload, out);
            } else {
                self.stats.late = self.stats.late.saturating_add(1);
            }
            return;
        }
        if delta == 0 {
            let filled_gap = self.buffer.held_len() != 0;
            self.deliver(payload, out);
            if filled_gap {
                self.stats.reordered = self.stats.reordered.saturating_add(1);
            }
            self.drain(out);
            return;
        }
        if delta > window {
            let target = self.buffer.ext_ahead(delta);
            self.give_up_all(out);
            self.skip_to(target);
            self.buffer.set_expected(seq);
            self.deliver(payload, out);
            return;
        }
        let ext = self.buffer.ext_ahead(delta);
        if self.buffer.holds(delta) {
            self.stats.duplicates = self.stats.duplicates.saturating_add(1);
            return;
        }
        if self.held_bytes.saturating_add(payload.len()) > self.limits.reorder_bytes {
            self.give_up_all(out);
            self.skip_to(ext);
            self.buffer.set_expected(seq);
            self.deliver(payload, out);
            return;
        }
        self.held_bytes = self.held_bytes.saturating_add(payload.len());
        self.buffer.hold(
            delta,
            Waiting {
                arrived: now,
                payload: payload.to_vec(),
            },
        );
    }

    fn deliver(&mut self, payload: &[u8], out: &mut Vec<Vec<u8>>) {
        out.push(payload.to_vec());
        self.buffer.advance();
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        let held_bytes = &mut self.held_bytes;
        self.buffer.drain(|held| {
            *held_bytes = held_bytes.saturating_sub(held.payload.len());
            out.push(held.payload);
        });
    }

    fn skip_to(&mut self, ext: u64) {
        let skipped = self.buffer.skip_to(ext);
        let gap = skipped.lost();
        self.stats.lost = self.stats.lost.saturating_add(gap);
        if gap > 0 {
            self.damage.push(skipped_run_damage(&skipped));
        }
    }

    fn give_up_all(&mut self, out: &mut Vec<Vec<u8>>) {
        while let Some((first, _)) = self.buffer.first_held() {
            self.skip_to(first);
            self.drain(out);
        }
    }

    fn resync(&mut self) {
        let mut tail = Vec::new();
        self.give_up_all(&mut tail);
        self.tail.append(&mut tail);
        self.buffer.restart(self.buffer.expected());
        self.held_bytes = 0;
        self.stats.resyncs = self.stats.resyncs.saturating_add(1);
        self.discontinuity = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use core::num::NonZeroU32;

    const SSRC_A: u32 = 0xA1A1_A1A1;
    const SSRC_B: u32 = 0xB2B2_B2B2;

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    fn limits(window: usize) -> IngestLimits {
        IngestLimits::for_profile(broadcast_core::Profile::Headend)
            .with_reorder_packets(window)
            .with_reorder_bytes(window * 188)
            .with_reorder_wait(Duration::from_millis(50))
            .with_source(
                SourceLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_probation(core::num::NonZeroU8::new(3).expect("non-zero"))
                    .with_silence(NonZeroU32::new(24).expect("non-zero")),
            )
    }

    fn numbered(ssrc: u32, number: u16) -> Vec<u8> {
        let mut body = vec![0u8; 188];
        body[4..8].copy_from_slice(&ssrc.to_be_bytes());
        body[8..10].copy_from_slice(&number.to_be_bytes());
        body
    }

    #[test]
    fn the_deadline_names_the_packet_poll_releases_not_the_oldest_arrival() {
        let mut ingest = Ingest::new(limits(8));
        ingest.push(100, SSRC_A, &numbered(SSRC_A, 100), at(0));
        ingest.push(103, SSRC_A, &numbered(SSRC_A, 103), at(0));
        ingest.push(102, SSRC_A, &numbered(SSRC_A, 102), at(30_000));
        let due = ingest.next_deadline().expect("two packets are held");
        assert_eq!(
            due,
            at(80_000),
            "the packet that goes first waits from its arrival"
        );
        assert!(
            ingest.poll(due).payloads.len() == 2,
            "poll releases at the deadline"
        );
    }

    #[test]
    fn a_sequence_restart_releases_the_new_run_without_a_loss() {
        let mut ingest = Ingest::new(limits(8));
        for n in 100..111u16 {
            ingest.push(n, SSRC_A, &numbered(SSRC_A, n), at(0));
        }
        let armed = ingest.push(5_000, SSRC_A, &numbered(SSRC_A, 5_000), at(0));
        assert!(armed.payloads.is_empty(), "the armed probe is dropped");
        let released = ingest.push(5_001, SSRC_A, &numbered(SSRC_A, 5_001), at(0));
        assert_eq!(released.payloads, vec![numbered(SSRC_A, 5_001)]);
        assert!(released.discontinuity, "a restart is a discontinuity");
        assert_eq!(ingest.stats().lost, 0, "the restart is not a gap");
        ingest.push(5_002, SSRC_A, &numbered(SSRC_A, 5_002), at(0));
        assert_eq!(ingest.stats().lost, 0);
        assert_eq!(ingest.stats().resyncs, 1);
    }

    #[test]
    fn a_packet_exactly_the_window_behind_is_late_and_one_further_resyncs() {
        let mut ingest = Ingest::new(limits(8));
        for n in 100..111u16 {
            ingest.push(n, SSRC_A, &numbered(SSRC_A, n), at(0));
        }
        assert_eq!(ingest.expected(), 111);
        let body = numbered(SSRC_A, 103);
        let late = ingest.push(103, SSRC_A, &body, at(0));
        assert!(late.payloads.is_empty());
        assert_eq!(ingest.stats().late, 1, "exactly the window behind is late");
        assert_eq!(ingest.stats().resyncs, 0);
        let resynced = ingest.push(102, SSRC_A, &body, at(0));
        assert_eq!(resynced.payloads, vec![body]);
        assert_eq!(ingest.stats().resyncs, 1, "past the window resyncs");
    }

    #[test]
    fn a_second_ssrc_must_send_a_run_of_packets_before_it_is_adopted() {
        let mut ingest = Ingest::new(limits(8));
        for n in 100..111u16 {
            ingest.push(n, SSRC_A, &numbered(SSRC_A, n), at(0));
        }
        for seq in [10u16, 20, 30] {
            let out = ingest.push(seq, SSRC_B, &numbered(SSRC_B, seq), at(0));
            assert!(out.payloads.is_empty());
        }
        assert_eq!(
            ingest.source(),
            Some(SSRC_A),
            "sequence numbers too far apart to be one run"
        );
        assert_eq!(ingest.stats().resyncs, 0);
        for seq in 200..202u16 {
            let out = ingest.push(seq, SSRC_B, &numbered(SSRC_B, seq), at(0));
            assert!(out.payloads.is_empty());
        }
        assert_eq!(ingest.stats().late, 5, "five held, none delivered yet");
        let out = ingest.push(202, SSRC_B, &numbered(SSRC_B, 202), at(0));
        let mut held = vec![10u16, 20, 30, 200, 201, 202];
        let want: Vec<Vec<u8>> = held.drain(..).map(|n| numbered(SSRC_B, n)).collect();
        assert_eq!(out.payloads, want, "everything held of it comes with it");
        assert!(out.discontinuity);
        assert_eq!(ingest.source(), Some(SSRC_B));
        assert_eq!(ingest.stats().late, 0, "all six were delivered");
        assert_eq!(ingest.stats().resyncs, 1);
    }

    fn play(packets: &[(u16, u32, Vec<u8>)]) -> Vec<(u32, u16)> {
        let mut ingest = Ingest::new(limits(8));
        let mut delivered = Vec::new();
        let take = |out: PushOut, delivered: &mut Vec<(u32, u16)>| {
            for payload in out.tail.iter().chain(&out.payloads) {
                delivered.push((
                    u32::from_be_bytes(payload[4..8].try_into().unwrap()),
                    u16::from_be_bytes(payload[8..10].try_into().unwrap()),
                ));
            }
        };
        for (seq, ssrc, body) in packets {
            take(ingest.push(*seq, *ssrc, body, at(0)), &mut delivered);
        }
        take(ingest.poll(at(u64::MAX / 2)), &mut delivered);
        ingest.reset();
        delivered
    }

    #[test]
    fn a_second_stream_on_the_port_is_reported_packet_for_packet() {
        let wire: Vec<_> = (0..1000u16)
            .flat_map(|n| {
                [
                    (n, SSRC_A, numbered(SSRC_A, n)),
                    (n, SSRC_B, numbered(SSRC_B, n)),
                ]
            })
            .collect();
        let delivered = play(&wire);
        assert_eq!(
            delivered,
            (0..1000)
                .map(|n| (u32::from_be_bytes([0xA1, 0xA1, 0xA1, 0xA1]), n))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn whatever_is_mixed_every_packet_is_delivered_or_reported_and_nothing_stalls() {
        for seed in 1..=300u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut below = |limit: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                usize::try_from(state >> 11).unwrap() % limit
            };
            let mut wire: Vec<(u16, u32, Vec<u8>)> = Vec::new();
            for life in 0..4u32 {
                let first = u16::try_from(below(50_000)).unwrap();
                let count = 100 + u16::try_from(below(200)).unwrap();
                let run = (first..first.wrapping_add(count))
                    .map(|n| (n, life + 1, numbered(life + 1, n)));
                let overlap = [0, 0, 2, 40, 200][below(5)].min(wire.len());
                let mut tail = wire.split_off(wire.len() - overlap).into_iter();
                for packet in run {
                    wire.push(packet);
                    wire.extend(tail.next());
                }
                wire.extend(tail);
            }
            let (lost, swapped, repeated, strays) = (
                [0, 0, 5][below(3)],
                [0, 10, 100][below(3)],
                [0, 10, 100][below(3)],
                [0, 0, 5][below(3)],
            );
            let mut sent = Vec::new();
            for packet in wire {
                if below(100) < strays {
                    let number = u16::try_from(below(1 << 16)).unwrap();
                    sent.push((number, 90 + u32::from(number % 3), numbered(90, number)));
                }
                if below(100) < lost {
                    continue;
                }
                if below(100) < repeated {
                    sent.push(packet.clone());
                }
                sent.push(packet);
            }
            let mut index = 1;
            while index < sent.len() {
                if below(100) < swapped {
                    sent.swap(index - 1, index);
                    index += 1;
                }
                index += 1;
            }
            let mut ingest = Ingest::new(limits(8));
            let mut delivered: Vec<(u32, u16)> = Vec::new();
            let mut discarded = 0u64;
            let mut waiting = 0usize;
            let mut longest_wait = 0usize;
            let take = |out: PushOut, delivered: &mut Vec<(u32, u16)>, discarded: &mut u64| {
                for damage in &out.damage {
                    if damage.what() == "RTP packets of a source that is not followed" {
                        *discarded += damage.location().ordinal().unwrap_or(0);
                    }
                }
                let before = delivered.len();
                for payload in out.tail.iter().chain(&out.payloads) {
                    delivered.push((
                        u32::from_be_bytes(payload[4..8].try_into().unwrap()),
                        u16::from_be_bytes(payload[8..10].try_into().unwrap()),
                    ));
                }
                delivered.len() > before
            };
            for (seq, ssrc, body) in &sent {
                waiting += 1;
                let out = ingest.push(*seq, *ssrc, body, at(0));
                if take(out, &mut delivered, &mut discarded) {
                    waiting = 0;
                }
                longest_wait = longest_wait.max(waiting);
            }
            let out = ingest.poll(at(u64::MAX / 2));
            take(out, &mut delivered, &mut discarded);
            let stats = ingest.stats();
            let mut once = delivered.clone();
            once.sort_unstable();
            once.dedup();
            assert_eq!(once.len(), delivered.len(), "seed {seed}: once each");
            let mut arrived: Vec<(u32, u16)> = sent.iter().map(|p| (p.1, p.0)).collect();
            arrived.sort_unstable();
            arrived.dedup();
            let gone = arrived.len() - once.len();
            let told = discarded + stats.late;
            assert!(gone as u64 <= told, "seed {seed}: {gone} gone, {told} told");
            assert!(
                longest_wait <= 2 * (24 + 8),
                "seed {seed}: nothing for {longest_wait} packets"
            );
        }
    }
}

#[cfg(test)]
mod profile_preset_tests {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn the_profile_preset_keeps_the_values_each_profile_always_had() {
        let cases = [
            (Profile::Embedded, 32, 1_048_576, Duration::from_millis(50)),
            (Profile::Device, 64, 2_097_152, Duration::from_millis(80)),
            (Profile::Server, 128, 4_194_304, Duration::from_millis(100)),
            (
                Profile::Headend,
                256,
                16_777_216,
                Duration::from_millis(100),
            ),
        ];
        for (profile, packets, bytes, wait) in cases {
            let limits = IngestLimits::for_profile(profile);
            assert_eq!(limits.reorder_packets, packets, "{profile:?}");
            assert_eq!(limits.reorder_bytes, bytes, "{profile:?}");
            assert_eq!(limits.reorder_wait, wait, "{profile:?}");
            assert_eq!(limits.source.probation.get(), 3, "{profile:?}");
        }
    }
}
