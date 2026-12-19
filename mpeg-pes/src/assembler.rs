//! Per-PID PES reassembly from TS payloads.
//!
//! In PES-over-TS there is no `pointer_field` (ISO/IEC 13818-1 §2.4.3.2): a TS
//! packet with `payload_unit_start_indicator = 1` commences with the first
//! byte of a PES packet, and continuation packets (`PUSI = 0`) carry the next
//! bytes. A PES packet is delimited two ways (§2.4.3.6, §2.4.3.7):
//! - a non-zero `PES_packet_length` states the bytes after the length field,
//!   so the unit is complete at `6 + PES_packet_length` bytes, as soon as
//!   those bytes are in;
//! - `PES_packet_length = 0` (video only) leaves the length open: the packet
//!   runs until the next PUSI or the end of stream.
//!
//! Every payload-bearing packet carries a `continuity_counter`
//! (§2.4.3.3): a legal duplicate (the same counter and the same bytes as the
//! previous packet) is discarded, and a skipped counter — or under the
//! pointer-less start a counter repeated with different bytes — is a gap in
//! which packets were lost: the PES in progress is discarded, never spliced
//! with what follows, and the next PUSI starts a fresh packet.
//!
//! The reassembly is [`mpeg_ts::unit::UnitReassembler`] with the PES framing
//! ([`PesFraming`]: `packet_start_code_prefix`, `stream_id`, `PES_packet_length`
//! over this crate's own constants), pointer-less unit starts and
//! [`OnGap::Discard`], or [`OnGap::HandOut`] under which the bytes of the
//! discarded unit also come out of [`PesAssembler::pop_lost`]. Everything it
//! drops is reported as a [`broadcast_core::damage::Damage`] through
//! [`PesAssembler::take_damage`].

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use mpeg_ts::unit::{
    AfterContinuation, Continuity, Duplicates, Fed, Framing, Loss, OnGap, PointerCheck, UnitLength,
    UnitOptions, UnitReassembler, UnitStart,
};

/// What a reported loss is about, in the format's own terms.
const WHAT: &str = "PES packet";

/// PES packet framing for [`UnitReassembler`].
#[derive(Debug)]
struct PesFraming;

impl Framing for PesFraming {
    fn length(&self, buf: &[u8]) -> UnitLength {
        if buf.len() < crate::packet::MIN_LEN {
            return UnitLength::NeedMore;
        }
        match crate::packet::framed_total(buf) {
            Some(total) => UnitLength::Total(total),
            None => UnitLength::OpenEnded,
        }
    }

    /// PES over TS stuffs in the adaptation field, never in the payload
    /// (§2.4.3.6): bytes past a finished PES belong to no packet.
    fn stuffs_payload(&self) -> bool {
        false
    }
}

/// Reassembles PES packets for a single PID from successive TS payloads.
///
/// Feed each TS packet's payload with its `payload_unit_start_indicator` and
/// the packet's [`Continuity`]; completed PES packets are taken with
/// [`pop`](Self::pop) (one packet can complete a bounded PES and start the
/// next). Call [`flush`](Self::flush) at end of stream for an unbounded one.
/// The returned bytes are ready for [`crate::PesPacket::parse`].
///
/// Rules (ISO/IEC 13818-1 §2.4.3.2, §2.4.3.3, §2.4.3.6, §2.4.3.7, each
/// tested):
/// - payload before the first PUSI is ignored;
/// - a bounded PES (`PES_packet_length` non-zero) is handed out as soon as
///   `6 + PES_packet_length` bytes are in;
/// - payload bytes after a completed bounded PES and before the next PUSI
///   are dropped and reported: PES over TS stuffs in the adaptation field,
///   not in the payload;
/// - a PUSI that arrives while a bounded PES is still short of its stated
///   length drops the short unit and reports it;
/// - an unbounded PES (`PES_packet_length = 0`) is handed out at the next
///   PUSI or at [`flush`](Self::flush);
/// - a continuity gap drops the PES in progress and reports it (under
///   [`OnGap::HandOut`] its bytes are also handed out by
///   [`pop_lost`](Self::pop_lost)); a legal duplicate packet (same counter,
///   same bytes, no `discontinuity_indicator`) is discarded silently;
/// - a unit that would pass the caller's `max_unit_size` is discarded and
///   reported, and nothing accumulates until the next PUSI restarts it. The
///   cap is the caller's, with no library default.
///
/// Every loss is a [`Damage`] of [`Severity::Degraded`], drained with
/// [`take_damage`](Self::take_damage): a dropped unit as
/// [`DamageKind::MediaUnitDropped`], trailing bytes skipped as
/// [`DamageKind::Resynchronised`], the cap as [`DamageKind::LimitReached`].
#[derive(Debug)]
pub struct PesAssembler {
    inner: UnitReassembler<PesFraming>,
    max_unit_size: usize,
    damage: VecDeque<Damage>,
}

impl PesAssembler {
    /// A new, empty assembler that discards any PES growing past
    /// `max_unit_size` bytes.
    #[must_use]
    pub fn new(max_unit_size: usize) -> Self {
        Self::with_on_gap(max_unit_size, OnGap::Discard)
    }

    /// A new, empty assembler like [`new`](Self::new) whose continuity-gap
    /// policy is `on_gap` (ISO/IEC 13818-1 §2.4.3.3): [`OnGap::Discard`], the
    /// default, discards the unit a gap caught, and [`OnGap::HandOut`] does
    /// the same and also hands its bytes out through
    /// [`pop_lost`](Self::pop_lost) so the caller can read what the damaged
    /// unit carried (but never deliver it as a packet). [`OnGap::Ignore`]
    /// splices the packets either side of the loss into one unit; it is not
    /// a valid PES reassembly, and `new` does not use it.
    #[must_use]
    pub fn with_on_gap(max_unit_size: usize, on_gap: OnGap) -> Self {
        let max = NonZeroUsize::new(max_unit_size).unwrap_or(NonZeroUsize::MIN);
        Self {
            inner: UnitReassembler::new(
                PesFraming,
                UnitOptions::new(
                    AfterContinuation::DiscardRest,
                    PointerCheck::Authoritative,
                    Duplicates::Any,
                    max,
                )
                .with_on_gap(on_gap)
                .with_unit_start(UnitStart::Direct),
            ),
            max_unit_size: max.get(),
            damage: VecDeque::new(),
        }
    }

    /// The configured cap, in bytes.
    #[must_use]
    pub fn max_unit_size(&self) -> usize {
        self.max_unit_size
    }

    /// Bytes currently buffered in the in-progress unit.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Bytes allocated for the in-progress unit: what the buffer holds in
    /// memory, which may exceed [`len`](Self::len) after a unit was handed
    /// out.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.inner.capacity()
    }

    /// Whether the in-progress unit buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Whether a unit is currently in progress (started by a PUSI).
    #[must_use]
    pub fn is_started(&self) -> bool {
        self.inner.is_synced()
    }

    /// Feed one TS packet's payload for this PID.
    ///
    /// `payload_unit_start` is the packet's `payload_unit_start_indicator`;
    /// `continuity` is its `continuity_counter` and adaptation-field
    /// `discontinuity_indicator` (§2.4.3.3), `None` when the caller has none
    /// (no duplicate discard and no gap detection then). Completed PES
    /// packets are taken with [`pop`](Self::pop), not returned here.
    pub fn feed(
        &mut self,
        payload_unit_start: bool,
        payload: &[u8],
        continuity: Option<Continuity>,
    ) {
        let fed = self.inner.feed(payload, payload_unit_start, continuity);
        if fed == Fed::Duplicate {
            return;
        }
        while let Some(loss) = self.inner.take_loss() {
            self.damage.push_back(report(loss));
        }
    }

    /// The next complete PES packet, if any.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        self.inner.pop().map(|unit| unit.to_vec())
    }

    /// The next damaged PES packet, under [`OnGap::HandOut`]: the bytes of a
    /// packet a continuity gap caught, or (since #5053) of a bounded packet
    /// that closed short of its stated length — at the next
    /// `payload_unit_start` or at [`flush`](Self::flush) — as received, in
    /// the order the losses occurred. A damaged packet is never one of the
    /// packets [`pop`](Self::pop) returns, and each one is also reported
    /// through [`take_damage`](Self::take_damage) as its loss; `None` under
    /// any other [`OnGap`].
    pub fn pop_lost(&mut self) -> Option<Vec<u8>> {
        self.inner.pop_lost().map(|unit| unit.to_vec())
    }

    /// Take the reports of everything dropped since the last call, in order.
    pub fn take_damage(&mut self) -> Vec<Damage> {
        self.damage.drain(..).collect()
    }

    /// Take the final buffered PES at end of stream, if any, and reset. Only
    /// an unbounded unit (`PES_packet_length` 0, ISO/IEC 13818-1 §2.4.3.7) is
    /// legitimately complete at end of stream, so only it is handed out. A
    /// bounded unit the stream ended short of its stated length (or a
    /// truncated fixed header) is dropped and reported through
    /// [`take_damage`](Self::take_damage) as a short unit with the bytes it
    /// held; a bounded unit that reached its length was already handed out by
    /// [`pop`](Self::pop), so nothing of it is buffered here.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        let unit = self.inner.take_buffered();
        self.inner.reset();
        if unit.is_empty() {
            return None;
        }
        match PesFraming.length(&unit) {
            UnitLength::OpenEnded => Some(unit.to_vec()),
            UnitLength::Total(total) if unit.len() >= total => Some(unit.to_vec()),
            _ => {
                self.damage.push_back(report(Loss::ShortUnit(unit.len())));
                self.inner.hand_out_lost(unit);
                None
            }
        }
    }
}

/// One loss report for a PES packet dropped by the reassembly: a continuity
/// gap, a short bounded unit, trailing bytes past a completed bounded unit
/// (skipped bytes, [`DamageKind::Resynchronised`]), or the caller's cap, its
/// `count` the bytes dropped.
fn report(loss: Loss) -> Damage {
    let (kind, what) = match loss {
        Loss::OverCap(_) => (DamageKind::LimitReached, "PES packet: cap"),
        Loss::GapDiscardedUnit(_) => (DamageKind::MediaUnitDropped, "PES packet: continuity gap"),
        Loss::ShortUnit(_) => (DamageKind::MediaUnitDropped, "PES packet: short unit"),
        Loss::TrailingBytes(_) => (DamageKind::Resynchronised, "PES packet: trailing bytes"),
        _ => (DamageKind::MediaUnitDropped, WHAT),
    };
    Damage::new(kind, Severity::Degraded, what)
        .with_count(u64::try_from(loss.bytes()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PACKET_START_CODE_PREFIX, PesPacket};

    const TEST_CAP: usize = 1 << 24;

    fn cc(value: u8) -> Option<Continuity> {
        mpeg_ts::ContinuityCounter::try_new(value)
            .ok()
            .map(|counter| Continuity::new(counter, false))
    }

    fn pes(stream_id: u8, payload: &[u8]) -> Vec<u8> {
        let length = u16::try_from(payload.len() + 3).expect("test payload fits");
        let mut out = Vec::with_capacity(6 + usize::from(length));
        out.extend_from_slice(&PACKET_START_CODE_PREFIX);
        out.push(stream_id);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&[0x80, 0x00, 0x00]);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn reassembles_across_packets_and_flushes() {
        let first = pes(0xE0, &[0xAA, 0xBB]);
        let second = pes(0xC0, &[0x11]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &first[..7], cc(0));
        a.feed(false, &first[7..9], cc(1));
        a.feed(false, &first[9..], cc(2));
        assert_eq!(a.pop().as_deref(), Some(&first[..]));
        a.feed(true, &second, cc(3));
        assert_eq!(a.pop().as_deref(), Some(&second[..]));
        assert!(a.pop().is_none());
        assert!(a.flush().is_none());
    }

    #[test]
    fn ignores_continuation_before_first_start() {
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(false, &[0xDE, 0xAD], cc(0));
        assert!(a.pop().is_none());
        assert!(a.flush().is_none());
    }

    #[test]
    fn unbounded_unit_closes_at_next_start_and_at_flush() {
        let unbounded = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00, 0x42];
        let next = pes(0xC0, &[0x01]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &unbounded[..4], cc(0));
        a.feed(false, &unbounded[4..], cc(1));
        assert!(a.pop().is_none());
        a.feed(true, &next, cc(2));
        assert_eq!(a.pop().as_deref(), Some(&unbounded[..]));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));

        a.feed(true, &unbounded[..4], cc(3));
        a.feed(false, &unbounded[4..], cc(4));
        assert_eq!(a.flush().as_deref(), Some(&unbounded[..]));
        assert!(a.flush().is_none());
    }

    #[test]
    fn a_unit_over_the_cap_is_discarded_and_reported() {
        let mut a = PesAssembler::new(9);
        a.feed(true, &[0x00, 0x00, 0x01, 0xE0, 0x00, 0x00], cc(0));
        a.feed(false, &[0x80, 0x00, 0x00, 0x42], cc(1));
        assert!(a.is_empty());
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].kind(), DamageKind::LimitReached);
        assert!(a.pop().is_none());
    }

    #[test]
    fn a_unit_without_a_start_code_is_open_ended_not_bounded_by_its_bytes() {
        // 0xFFFF in the length field of a non-PES payload must not close the
        // unit 65541 bytes in: it is not a PES header (ISO/IEC 13818-1
        // §2.4.3.6), so the unit runs until the next PUSI.
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &[0xFF; 16], cc(0));
        assert!(a.pop().is_none());
        assert_eq!(a.len(), 16);
        let next = pes(0xC0, &[0x01]);
        a.feed(true, &next, cc(1));
        assert_eq!(a.pop().as_deref(), Some(&[0xFF; 16][..]));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));
    }

    #[test]
    fn a_gap_mid_pes_drops_the_unit_and_reports_it_once() {
        // A 100-byte bounded PES whose packets skip a continuity_counter
        // value: ISO/IEC 13818-1 §2.4.3.3 makes the packets after a gap
        // invalid for the unit in progress.
        let raw = pes(0xE0, &[0x11; 97]);
        assert_eq!(raw.len(), 106);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &raw[..50], cc(0));
        assert_eq!(a.len(), 50);
        // cc 0 -> cc 2: one packet lost; the unit in progress is dropped and
        // reported, and the packets until the next PUSI are ignored.
        a.feed(false, &raw[50..100], cc(2));
        assert!(a.is_empty());
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1, "one report for the dropped unit");
        assert!(damage[0].what().contains("gap"));
        assert!(a.pop().is_none());
        // A continuation after the gap is ignored silently (until the next PUSI).
        a.feed(false, &raw[100..], cc(3));
        assert!(a.pop().is_none());
        assert!(a.is_empty());
        assert_eq!(
            a.take_damage().len(),
            0,
            "a continuation while not synced is ignored, not reported"
        );
        // The next PUSI starts a clean unit.
        let next = pes(0xC0, &[0x01]);
        a.feed(true, &next, cc(4));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));
    }

    #[test]
    fn a_gap_under_hand_out_hands_the_unit_out_through_pop_lost_and_reports_it() {
        let raw = pes(0xE0, &[0x11; 97]);
        let mut a = PesAssembler::with_on_gap(TEST_CAP, OnGap::HandOut);
        a.feed(true, &raw[..50], cc(0));
        a.feed(false, &raw[50..100], cc(2));
        assert!(a.pop().is_none(), "a lost unit is never a complete packet");
        assert_eq!(
            a.pop_lost().as_deref(),
            Some(&raw[..50]),
            "its bytes up to the gap are handed out"
        );
        assert!(a.pop_lost().is_none());
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1, "still reported, as under Discard");
        assert!(damage[0].what().contains("gap"));
        assert_eq!(damage[0].location().count(), Some(50));
        // The next PUSI starts a clean unit; pop_lost holds nothing for it.
        let next = pes(0xC0, &[0x01]);
        a.feed(true, &next, cc(4));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));
        assert!(a.pop_lost().is_none());
    }

    #[test]
    fn a_gap_under_discard_hands_nothing_out_through_pop_lost() {
        let raw = pes(0xE0, &[0x11; 97]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &raw[..50], cc(0));
        a.feed(false, &raw[50..100], cc(2));
        assert!(a.pop_lost().is_none());
        assert!(a.pop().is_none());
        assert_eq!(a.take_damage().len(), 1);
    }

    #[test]
    fn a_legal_duplicate_packet_is_discarded_without_a_report() {
        let raw = pes(0xE0, &[0x22; 40]);
        assert_eq!(raw.len(), 49);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &raw[..30], cc(0));
        a.feed(false, &raw[30..45], cc(1));
        // The same counter and the same bytes: a legal duplicate (§2.4.3.3).
        a.feed(false, &raw[30..45], cc(1));
        assert_eq!(a.len(), 45, "the duplicate was not appended");
        assert!(a.take_damage().is_empty(), "a duplicate is not a loss");
        a.feed(false, &raw[45..], cc(2));
        assert_eq!(a.pop().as_deref(), Some(&raw[..]));
    }

    #[test]
    fn a_bounded_pes_ends_mid_packet_and_trailing_bytes_are_reported() {
        // PES_packet_length covers only the PES (9-byte fixed header + 8 bytes
        // = 17 declared after the prefix: length 11).
        let bounded = pes(0xBD, &[0x55; 5]);
        assert_eq!(bounded.len(), 14);
        let mut a = PesAssembler::new(TEST_CAP);
        // One PUSI payload: the PES, then 4 bytes that belong to no unit.
        let mut payload = bounded.clone();
        payload.extend_from_slice(&[0xEE; 4]);
        a.feed(true, &payload, cc(0));
        assert_eq!(
            a.pop().as_deref(),
            Some(&bounded[..]),
            "emitted at its length"
        );
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert!(damage[0].what().contains("trailing"));
        // A continuation before the next PUSI is trailing too.
        a.feed(false, &[0xDD; 10], cc(1));
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert!(damage[0].what().contains("trailing"));
        // The next PUSI starts the next unit.
        let next = pes(0xC0, &[0x66; 4]);
        a.feed(true, &next, cc(2));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));
    }

    #[test]
    fn two_small_bounded_pes_in_consecutive_packets_are_each_emitted() {
        let first = pes(0xBD, &[0x01; 6]);
        let second = pes(0xBD, &[0x02; 3]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &first, cc(0));
        assert_eq!(a.pop().as_deref(), Some(&first[..]));
        a.feed(true, &second, cc(1));
        assert_eq!(a.pop().as_deref(), Some(&second[..]));
        assert_eq!(a.take_damage().len(), 0, "nothing lost");
    }

    #[test]
    fn a_pusi_while_a_bounded_pes_is_short_drops_and_reports_it() {
        let bounded = pes(0xE0, &[0x11; 30]);
        let next = pes(0xC0, &[0x01, 0x02]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &bounded[..15], cc(0));
        a.feed(false, &bounded[15..25], cc(1));
        // PUSI arrives before the 6 + PES_packet_length bytes are in.
        a.feed(true, &next, cc(2));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert!(damage[0].what().contains("short"));
    }

    #[test]
    fn an_unbounded_pes_is_handed_out_on_the_next_pusi_and_on_flush() {
        let unbounded = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00, 0x42];
        let next = pes(0xC0, &[0x01]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &unbounded[..4], cc(0));
        a.feed(false, &unbounded[4..], cc(1));
        assert!(a.pop().is_none());
        a.feed(true, &next, cc(2));
        assert_eq!(a.pop().as_deref(), Some(&unbounded[..]));
        assert_eq!(a.pop().as_deref(), Some(&next[..]));

        a.feed(true, &unbounded[..4], cc(3));
        a.feed(false, &unbounded[4..], cc(4));
        assert_eq!(a.flush().as_deref(), Some(&unbounded[..]));
        assert!(a.flush().is_none());
    }

    #[test]
    fn the_cap_drops_and_reports_a_unit_past_it() {
        let mut a = PesAssembler::new(12);
        let unbounded = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00];
        a.feed(true, &unbounded, cc(0));
        a.feed(false, &[0x55; 4], cc(1));
        assert!(a.is_empty());
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].kind(), DamageKind::LimitReached);
    }

    #[test]
    fn a_bounded_pes_short_at_flush_is_dropped_and_reported() {
        // PES_packet_length 33 states 39 bytes in all; the stream ends after
        // 20: only an unbounded unit is complete at end of stream
        // (ISO/IEC 13818-1 §2.4.3.7), so the short bounded unit is dropped
        // and reported with the bytes it held.
        let raw = pes(0xE0, &[0x11; 30]);
        assert_eq!(raw.len(), 39);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &raw[..20], cc(0));
        assert_eq!(a.len(), 20);
        assert!(
            a.flush().is_none(),
            "a short bounded unit is not handed out"
        );
        let damage = a.take_damage();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].kind(), DamageKind::MediaUnitDropped);
        assert_eq!(damage[0].what(), "PES packet: short unit");
        assert_eq!(damage[0].location().count(), Some(20));
        assert!(a.flush().is_none());
        assert!(a.take_damage().is_empty());
    }

    #[test]
    fn an_unbounded_pes_at_flush_is_returned_with_no_damage() {
        let unbounded = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00, 0x42];
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &unbounded[..4], cc(0));
        a.feed(false, &unbounded[4..], cc(1));
        assert_eq!(a.flush().as_deref(), Some(&unbounded[..]));
        assert!(a.take_damage().is_empty());
        assert!(a.flush().is_none());
    }

    #[test]
    fn a_bounded_pes_exactly_complete_is_not_buffered_at_flush() {
        // The whole bounded PES arrives: it is handed out at its stated
        // length as soon as it is complete, so nothing is buffered for flush.
        let raw = pes(0xE0, &[0x11; 30]);
        let mut a = PesAssembler::new(TEST_CAP);
        a.feed(true, &raw, cc(0));
        assert_eq!(a.pop().as_deref(), Some(&raw[..]));
        assert!(a.is_empty());
        assert!(a.flush().is_none());
        assert!(a.take_damage().is_empty());
    }

    #[test]
    fn damaged_pes_byte_codec_round_trips() {
        let raw = pes(0xBD, &[0x20, 0x00, 0x01, 0x02, 0x03]);
        let parsed = PesPacket::parse(&raw).expect("valid PES");
        assert_eq!(parsed.payload, &[0x20, 0x00, 0x01, 0x02, 0x03]);
    }
}
