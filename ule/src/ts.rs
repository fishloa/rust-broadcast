//! SNDU → MPEG-2 TS packet mapping and reassembly (RFC 4326 §3, §4.3, §6, §7).
//!
//! A ULE Encapsulator maps SNDUs into the 184-byte payload of MPEG-2 TS
//! packets on a single PID (TS Logical Channel). An SNDU may be carried whole,
//! fragmented across several packets, or packed two-or-more-to-a-packet. This
//! module provides:
//!
//! - [`UleReceiver`] — a de-fragmenting reassembler. Feed it the 184-byte
//!   payload of each TS packet on the ULE PID (with that packet's PUSI flag)
//!   and it yields each complete SNDU's bytes, validated to length and ready to
//!   hand to [`crate::Sndu::parse`].
//!
//! The receiver follows the §7 reassembly rules: it idles until a PUSI=1
//! packet, locates the first SNDU via the 1-byte Payload Pointer (§6.1),
//! accumulates bytes across PUSI=0 continuations, and stops a packet's walk at
//! an End Indicator / 0xFF padding (§4.3).

use alloc::vec::Vec;

use mpeg_ts::ts::ContinuityCounter;
use mpeg_ts::unit::{
    AfterContinuation, Continuity, Duplicates, Fed, Framing, PointerCheck, UnitLength, UnitOptions,
    UnitReassembler,
};

use crate::sndu::{
    BASE_HEADER_LEN, D_BIT_MASK, END_INDICATOR_LENGTH, LENGTH_MASK, PADDING_BYTE, is_end_indicator,
};

/// The number of TS-packet payload bytes when AFC = `01` (payload only): the
/// 188-byte packet minus its 4-byte header (RFC 4326 §3).
pub const TS_PAYLOAD_LEN: usize = 184;

/// How an SNDU is delimited: a `D` bit and a 15-bit `Length` after which the
/// type field and PDU follow (RFC 4326 §4); the End Indicator and a lone
/// trailing `0xFF` are padding (§4.3). A bare `0xFF` first byte is not padding
/// by itself: a `D=1` SNDU with `Length` in `0x7F00..=0x7FFE` also starts with
/// it (ULE-W3, #1120).
struct SnduFraming;

impl Framing for SnduFraming {
    fn length(&self, buf: &[u8]) -> UnitLength {
        if is_end_indicator(buf) || (buf.len() == 1 && buf[0] == PADDING_BYTE) {
            return UnitLength::Stuffing;
        }
        if buf.len() < BASE_HEADER_LEN {
            return UnitLength::NeedMore;
        }
        let first = u16::from_be_bytes([buf[0], buf[1]]);
        if (first & LENGTH_MASK) == END_INDICATOR_LENGTH && (first & D_BIT_MASK) != 0 {
            return UnitLength::Stuffing;
        }
        UnitLength::Total(BASE_HEADER_LEN + usize::from(first & LENGTH_MASK))
    }
}

/// Largest SNDU: the base header and a full 15-bit `Length`.
const MAX_SNDU_LEN: usize = BASE_HEADER_LEN + LENGTH_MASK as usize;

/// A de-fragmenting ULE receiver (RFC 4326 §7).
///
/// Stateful across TS packets on one PID. Hand it each packet's payload via
/// [`UleReceiver::push`]; it returns the complete SNDUs that finished in that
/// packet. The receiver is a [`mpeg_ts::unit::UnitReassembler`] with SNDU
/// framing; an SNDU may start only at the Payload Pointer of a PUSI=1 packet
/// ([`AfterContinuation::DiscardRest`], §6/§7) and that pointer must equal the
/// bytes the SNDU in progress still needs ([`PointerCheck::MatchRemaining`],
/// §7.2.1).
pub struct UleReceiver {
    inner: UnitReassembler<SnduFraming>,
}

impl Default for UleReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl UleReceiver {
    /// Create an idle receiver.
    pub fn new() -> Self {
        Self {
            inner: UnitReassembler::new(
                SnduFraming,
                UnitOptions::new(
                    AfterContinuation::DiscardRest,
                    PointerCheck::MatchRemaining,
                    Duplicates::Any,
                    core::num::NonZeroUsize::MIN.saturating_add(MAX_SNDU_LEN - 1),
                ),
            ),
        }
    }

    /// Reset to the Idle State (e.g. after a CC discontinuity, §7.3).
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// `true` if the receiver is mid-SNDU (a fragment is buffered).
    pub fn in_reassembly(&self) -> bool {
        self.inner.is_synced() && !self.inner.is_empty()
    }

    /// Feed one TS packet's payload (`payload` = the bytes after the 4-byte TS
    /// header, length [`TS_PAYLOAD_LEN`] in practice) and its `pusi` flag.
    /// Returns every SNDU that completed within this packet, as owned byte
    /// vectors (header..CRC inclusive).
    ///
    /// On a malformed Payload Pointer or an inconsistent length the partial
    /// SNDU is dropped and the receiver re-enters the Idle State (§7), but the
    /// already-completed SNDUs from this packet are still returned.
    pub fn push(&mut self, payload: &[u8], pusi: bool) -> Vec<Vec<u8>> {
        let _ = self.inner.feed(payload, pusi, None);
        self.completed()
    }

    /// Like [`push`](Self::push), additionally taking the packet's
    /// `continuity_counter` (and adaptation-field `discontinuity_indicator`):
    /// a legal repeat of the previous packet (same counter, identical payload;
    /// ISO/IEC 13818-1 §2.4.3.3) is discarded rather than appended twice, and
    /// reported as [`Fed::Duplicate`] alongside the SNDUs completed (none).
    pub fn push_with_continuity(
        &mut self,
        payload: &[u8],
        pusi: bool,
        counter: ContinuityCounter,
        discontinuity: bool,
    ) -> (Fed, Vec<Vec<u8>>) {
        let fed = self
            .inner
            .feed(payload, pusi, Some(Continuity::new(counter, discontinuity)));
        (fed, self.completed())
    }

    fn completed(&mut self) -> Vec<Vec<u8>> {
        core::iter::from_fn(|| self.inner.pop())
            .map(|unit| unit.to_vec())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sndu::Sndu;
    use crate::type_field::TypeField;

    fn make_sndu(pdu: &[u8]) -> Vec<u8> {
        let s = Sndu::new(TypeField::EtherType(0x0800), None, pdu);
        let mut b = alloc::vec![0u8; s.serialized_len()];
        s.serialize_into(&mut b).unwrap();
        b
    }

    // An SNDU fragmented across two TS packet payloads reassembles correctly.
    #[test]
    fn fragmented_across_two_packets() {
        let pdu: Vec<u8> = (0u8..40).collect();
        let sndu = make_sndu(&pdu);
        assert!(sndu.len() > 20);

        let mut rx = UleReceiver::new();
        // Packet 1: PUSI=1, PP=0, carries the first 20 SNDU bytes.
        let mut p1 = alloc::vec![0x00u8];
        p1.extend_from_slice(&sndu[..20]);
        let done = rx.push(&p1, true);
        assert!(done.is_empty(), "still reassembling");
        assert!(rx.in_reassembly());

        // Packet 2: PUSI=0 continuation, rest of the SNDU + padding.
        let mut p2 = sndu[20..].to_vec();
        p2.extend_from_slice(&[0xFF, 0xFF]);
        let done = rx.push(&p2, false);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0], sndu);
        // And it parses.
        assert_eq!(Sndu::parse(&done[0]).unwrap().pdu(), &pdu[..]);
    }

    // Two SNDUs packed into one TS packet are both extracted.
    #[test]
    fn two_packed_sndus_one_packet() {
        let a = make_sndu(&[0xAA; 5]);
        let b = make_sndu(&[0xBB; 7]);

        let mut payload = alloc::vec![0x00u8]; // PP = 0
        payload.extend_from_slice(&a);
        payload.extend_from_slice(&b);
        payload.extend_from_slice(&[0xFF, 0xFF, 0xFF]); // End Indicator + pad

        let mut rx = UleReceiver::new();
        let done = rx.push(&payload, true);
        assert_eq!(done.len(), 2, "both packed SNDUs extracted");
        assert_eq!(done[0], a);
        assert_eq!(done[1], b);
    }

    // A continuing SNDU completes mid-packet, then a packed SNDU starts (PP>0).
    #[test]
    fn continuation_then_packed_with_pp() {
        let a = make_sndu(&[0x11; 30]); // will be fragmented
        let b = make_sndu(&[0x22; 4]); // packed after a completes

        let mut rx = UleReceiver::new();
        // Packet 1: PUSI=1 PP=0, first 15 bytes of `a`.
        let mut p1 = alloc::vec![0x00u8];
        p1.extend_from_slice(&a[..15]);
        assert!(rx.push(&p1, true).is_empty());

        // Packet 2: PUSI=1, PP = (rest of a) so the pointer lands on `b`.
        let rest_a = a.len() - 15;
        let mut p2 = alloc::vec![rest_a as u8];
        p2.extend_from_slice(&a[15..]); // completes a
        p2.extend_from_slice(&b); // packed b
        p2.push(0xFF);
        let done = rx.push(&p2, true);
        assert_eq!(done.len(), 2);
        assert_eq!(done[0], a);
        assert_eq!(done[1], b);
    }

    #[test]
    fn idle_until_pusi() {
        let mut rx = UleReceiver::new();
        // A continuation arriving while idle is discarded.
        let done = rx.push(&[0x01, 0x02, 0x03], false);
        assert!(done.is_empty());
        assert!(!rx.in_reassembly());
    }

    #[test]
    fn bad_payload_pointer_resets() {
        let mut rx = UleReceiver::new();
        // PP claims 200 but only a few bytes follow.
        let done = rx.push(&[200u8, 0x00, 0x10, 0x08, 0x00], true);
        assert!(done.is_empty());
        assert!(!rx.in_reassembly());
    }

    // RFC 4326 §7.2.1 payload-pointer consistency check: a PUSI=1 packet that
    // arrives mid-reassembly with a PP that does NOT equal the remaining bytes
    // in the partial SNDU must discard the partial and NOT emit garbage.
    //
    // Regression: without the PP consistency check the old code fed
    // `pp_region[..wrong_pp]` into `feed_continuation` regardless of mismatch,
    // silently contaminating the partial buffer with bytes from the wrong offset.
    // A subsequent continuation then "completed" the SNDU from the corrupted
    // partial, yielding a CRC-invalid blob.
    #[test]
    fn pusi_mid_reassembly_wrong_pp_discards_partial() {
        // Build a 54-byte SNDU (4-byte header + 46-byte PDU + 4-byte CRC).
        let pdu: Vec<u8> = (0u8..46).collect();
        let sndu = make_sndu(&pdu);
        assert_eq!(
            sndu.len(),
            54,
            "expected 54 bytes: 4 header + 46 PDU + 4 CRC"
        );

        let mut rx = UleReceiver::new();

        // Packet 1: PUSI=1, PP=0, start the SNDU (first 20 bytes).
        // After this: partial=sndu[..20], expected=54, remaining=34.
        let mut p1 = alloc::vec![0x00u8]; // PP=0
        p1.extend_from_slice(&sndu[..20]);
        let done = rx.push(&p1, true);
        assert!(done.is_empty());
        assert!(rx.in_reassembly(), "should be mid-reassembly after p1");

        // Packet 2: PUSI=1 with WRONG PP=5 (real remaining is 34).
        // Before the fix: feed_continuation appends 5 bytes of junk to partial
        // (partial now = sndu[..20] + [0xDE;5], len=25), leaving expected=54.
        // After the fix: the receiver detects PP≠remaining, resets, and walks
        // fresh SNDUs from pp_region[WRONG_PP..].
        const WRONG_PP: usize = 5;
        let mut p2 = alloc::vec![WRONG_PP as u8];
        // Junk in the pre-pointer region; p2 then ends with an End Indicator,
        // so no fresh SNDU should complete from this packet.
        p2.extend_from_slice(&[0xDEu8; WRONG_PP]);
        p2.extend_from_slice(&[0xFF, 0xFF]);

        let done2 = rx.push(&p2, true);
        assert!(done2.is_empty(), "no SNDUs should complete in p2");

        // Packet 3: PUSI=0 continuation.
        // Pre-fix: receiver still has the corrupted partial (len=25, expected=54);
        //   it feeds the correct tail bytes and "completes" a 54-byte blob whose
        //   content is garbage — sndu[..20] + 0xDE*5 + sndu[20..49] — and the
        //   CRC will NOT match.
        // Post-fix: receiver reset after p2, so this continuation is idle-discarded.
        let tail = &sndu[20..]; // correct continuation
        let done3 = rx.push(tail, false);

        for emitted in &done3 {
            // Any blob emitted from a corrupted partial will have a bad CRC.
            assert!(
                crate::sndu::Sndu::parse(emitted).is_ok(),
                "emitted SNDU has invalid CRC — corrupt partial was not discarded"
            );
        }

        // Post-fix: receiver reset after WRONG_PP mismatch; partial is gone.
        // The continuation (p3) was discarded because receiver is idle.
        // So done3 must be empty — if it's non-empty AND any item parses, that
        // means we got lucky with a coincidental valid CRC, which is astronomically
        // unlikely.  Assert it's empty for clarity.
        assert!(
            done3.is_empty(),
            "post-fix: idle receiver must discard the continuation (partial was reset)"
        );
    }

    /// ULE-W3 (audit issue #1120): a legal `D=1` SNDU with `Length` in
    /// `0x7F00..=0x7FFE` also has first byte `0xFF` — the receiver must not
    /// treat that alone as padding. Observed pre-fix: `push` returned no
    /// completed SNDUs (expected — a real one this large spans many
    /// packets), but `rx.in_reassembly()` was `false`, meaning the 4 header
    /// bytes were silently discarded as "padding" rather than buffered; the
    /// rest of that packet's continuation would then desync every following
    /// packing decision. Only the genuine 2-byte `0xFFFF` End Indicator (or a
    /// single trailing `0xFF` byte too short for any header) may stop the
    /// walk.
    #[test]
    fn leading_0xff_that_is_not_the_end_indicator_is_not_padding() {
        // D=1, Length=0x7F00 -> first u16 = 0x8000 | 0x7F00 = 0xFF00.
        // First byte 0xFF, second byte 0x00 -- NOT the 0xFFFF End Indicator.
        let region = [0xFFu8, 0x00, 0x08, 0x00];
        let mut payload = alloc::vec![0x00u8]; // PP = 0
        payload.extend_from_slice(&region);

        let mut rx = UleReceiver::new();
        let done = rx.push(&payload, true);
        assert!(done.is_empty(), "a header this large cannot complete yet");
        assert!(
            rx.in_reassembly(),
            "the 4 header bytes must be buffered as a real (if huge) SNDU start, not discarded as padding"
        );
    }

    /// The genuine 2-byte End Indicator still stops the walk.
    #[test]
    fn genuine_end_indicator_still_stops_the_walk() {
        let payload = [0x00u8, 0xFF, 0xFF]; // PP=0, then 0xFFFF End Indicator.
        let mut rx = UleReceiver::new();
        let done = rx.push(&payload, true);
        assert!(done.is_empty());
        assert!(!rx.in_reassembly(), "the End Indicator carries no SNDU");
    }

    /// A single trailing `0xFF` byte (too short for any header) is padding.
    #[test]
    fn single_trailing_0xff_byte_is_padding() {
        let payload = [0x00u8, 0xFF]; // PP=0, then one padding byte.
        let mut rx = UleReceiver::new();
        let done = rx.push(&payload, true);
        assert!(done.is_empty());
        assert!(!rx.in_reassembly());
    }

    /// ULE-W4 (audit issue #1120): non-padding bytes left over after a
    /// PUSI=0 continuation completes the partial SNDU must not be walked as
    /// a new packed SNDU — RFC 4326 §6/§7 only lets an SNDU start where a
    /// PUSI=1 packet's Payload Pointer says one does. Observed pre-fix: the
    /// leftover 4 bytes `[0x00, 0x01, 0x02, 0x03]` (decoding as a bogus
    /// `Length=1` header) were buffered as a NEW partial SNDU
    /// (`rx.in_reassembly()` became `true` again right after the real SNDU
    /// was emitted), corrupting every subsequent packing decision on the
    /// stream.
    #[test]
    fn trailing_garbage_after_pusi0_completion_is_not_a_new_sndu() {
        let sndu = make_sndu(&[0x11u8; 10]);

        let mut rx = UleReceiver::new();
        // Packet 1: PUSI=1, PP=0, first half of the SNDU.
        let split = sndu.len() / 2;
        let mut p1 = alloc::vec![0x00u8];
        p1.extend_from_slice(&sndu[..split]);
        assert!(rx.push(&p1, true).is_empty());
        assert!(rx.in_reassembly());

        // Packet 2: PUSI=0, rest of the SNDU + non-padding trailing garbage.
        let mut p2 = sndu[split..].to_vec();
        p2.extend_from_slice(&[0x00, 0x01, 0x02, 0x03]);
        let done = rx.push(&p2, false);

        assert_eq!(done, alloc::vec![sndu], "the real SNDU must still emit");
        assert!(
            !rx.in_reassembly(),
            "trailing garbage after a PUSI=0 completion must not start a new partial SNDU"
        );
    }

    /// A legally repeated continuation packet (same counter, identical
    /// payload) must not be appended twice (ISO/IEC 13818-1 2.4.3.3).
    #[test]
    fn a_duplicated_continuation_packet_yields_the_sndu_once() {
        let sndu = make_sndu(&[0x5A; 40]);
        let counter = |v| ContinuityCounter::try_new(v).expect("4-bit");
        let mut rx = UleReceiver::new();
        let mut first = alloc::vec![0x00u8];
        first.extend_from_slice(&sndu[..20]);
        assert!(
            rx.push_with_continuity(&first, true, counter(0), false)
                .1
                .is_empty()
        );
        assert!(
            rx.push_with_continuity(&sndu[20..30], false, counter(1), false)
                .1
                .is_empty()
        );
        let (fed, done) = rx.push_with_continuity(&sndu[20..30], false, counter(1), false);
        assert_eq!(fed, Fed::Duplicate);
        assert!(done.is_empty());
        let (_, done) = rx.push_with_continuity(&sndu[30..], false, counter(2), false);
        assert_eq!(done, [sndu]);
    }
}
