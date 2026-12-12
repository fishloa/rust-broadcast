//! One reassembler for a payload unit carried across TS packets: a PSI
//! section (ISO/IEC 13818-1 §2.4.4), a T2-MI packet (ETSI TS 102 773 §6.1.1)
//! or a ULE SNDU (RFC 4326 §3, §6, §7) all travel as a byte stream cut into
//! TS payloads, with `payload_unit_start_indicator` and a one-byte pointer
//! naming where the first unit of the packet starts.
//!
//! [`UnitReassembler`] is that shared core: PUSI plus `pointer_field`, the
//! legal-duplicate discard of ISO/IEC 13818-1 §2.4.3.3, a synced flag (nothing
//! is accepted before the first PUSI) and a caller-supplied maximum unit
//! size. What differs per format is a [`Framing`] (how long the unit that
//! starts at the front of the buffer is, and when the rest of a payload is
//! stuffing) and three typed options: [`AfterContinuation`], [`PointerCheck`]
//! and the maximum size.
//!
//! The rules each format's specification states, and which option follows
//! (T2-MI: `private/specs-verified/dvb/dvb-t2mi/ts-102-773-6-1-1-ts-carriage.md`, which
//! also records that the duplicate discard is ISO/IEC 13818-1's, not clause
//! 6.1.1's):
//! - *Duplicate packets* (ISO/IEC 13818-1 §2.4.3.3: exactly two consecutive
//!   packets of one PID with the same counter and the same bytes): a legal
//!   repeat carries nothing new, so all three discard it. ULE had no such rule
//!   in its reassembler; sections discarded on the counter alone and only a
//!   continuation ([`Duplicates::ContinuationOnly`]).
//! - *Stuffing*: PSI allows `0xFF` after the last section of a payload
//!   (§2.4.4); ULE pads with `0xFF`/End Indicator (RFC 4326 §3, §4.3); T2-MI
//!   has "no need for unnecessary stuffing" in the payload and pads in the
//!   adaptation field instead (TS 102 773 §6.1.1). This is the [`Framing`]'s [`UnitLength::Stuffing`].
//! - *Where a unit may start*: only at the pointer of a PUSI packet for PSI
//!   and ULE ([`AfterContinuation::DiscardRest`]); T2-MI packets are packed
//!   back to back and a lenient receiver keeps parsing after one ends inside
//!   a continuation ([`AfterContinuation::ParseRest`]).
//! - *Pointer consistency*: RFC 4326 §7.2.1 requires the pointer to equal the
//!   bytes the unit in progress still needs ([`PointerCheck::MatchRemaining`]);
//!   PSI and T2-MI treat the pointer as authoritative and the bytes before it
//!   as the tail of the unit in progress ([`PointerCheck::Authoritative`]).

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use bytes::{Bytes, BytesMut};

use crate::ts::ContinuityCounter;

/// What [`UnitReassembler::feed`] did with a payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fed {
    /// The payload was processed.
    Accepted,
    /// The payload repeated the previous packet and was discarded.
    Duplicate,
}

impl Fed {
    /// The outcome's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Duplicate => "duplicate",
        }
    }
}
broadcast_core::impl_spec_display!(Fed);

/// What a [`Framing`] knows about the unit starting at the front of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnitLength {
    /// The unit is this many bytes in all, header included.
    Total(usize),
    /// Too few bytes to know yet.
    NeedMore,
    /// The buffer starts with stuffing: the rest of the payload carries no
    /// unit.
    Stuffing,
}

impl UnitLength {
    /// The variant's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Total(_) => "total",
            Self::NeedMore => "need_more",
            Self::Stuffing => "stuffing",
        }
    }
}
broadcast_core::impl_spec_display!(UnitLength);

/// How one format delimits its units.
pub trait Framing {
    /// The unit that starts at `buf[0]`; `buf` is never empty.
    fn length(&self, buf: &[u8]) -> UnitLength;
}

/// Whether a continuation (non-PUSI) packet may start a unit: the bytes left
/// after the unit in progress completes, or the whole payload when none is in
/// progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AfterContinuation {
    /// No: only a PUSI packet's pointer starts a unit; the rest is stuffing.
    DiscardRest,
    /// Yes: keep parsing units back to back, also from a continuation that
    /// arrives with no unit in progress.
    ParseRest,
}

impl AfterContinuation {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::DiscardRest => "discard_rest",
            Self::ParseRest => "parse_rest",
        }
    }
}
broadcast_core::impl_spec_display!(AfterContinuation);

/// How a PUSI packet's pointer is judged against the unit in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PointerCheck {
    /// The pointer is authoritative: the bytes before it are the tail of the
    /// unit in progress.
    Authoritative,
    /// The pointer must equal the bytes the unit in progress still needs when
    /// its length is known; otherwise the partial unit is discarded.
    MatchRemaining,
}

impl PointerCheck {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Authoritative => "authoritative",
            Self::MatchRemaining => "match_remaining",
        }
    }
}
broadcast_core::impl_spec_display!(PointerCheck);

/// Which legal duplicates (ISO/IEC 13818-1 §2.4.3.3) are discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Duplicates {
    /// Every duplicate packet.
    Any,
    /// Only a duplicate continuation (non-PUSI) packet: a repeated unit start
    /// is processed again, which is harmless where a repeated whole unit is
    /// (PSI sections are version-gated downstream) and keeps a looping or
    /// synthetic source that repeats a start packet working.
    ContinuationOnly,
}

impl Duplicates {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::ContinuationOnly => "continuation_only",
        }
    }
}
broadcast_core::impl_spec_display!(Duplicates);

/// What a continuity gap (a `continuity_counter` that skips at least one value,
/// ISO/IEC 13818-1 §2.4.3.3) does to the unit in
/// progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnGap {
    /// Nothing: the packets are joined as if none was lost.
    Ignore,
    /// The unit in progress is discarded and the reassembler waits for the
    /// next PUSI, because a unit spliced across the loss is never valid.
    Discard,
}

impl OnGap {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Discard => "discard",
        }
    }
}
broadcast_core::impl_spec_display!(OnGap);

/// A packet's continuity information, for the duplicate discard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Continuity {
    counter: ContinuityCounter,
    discontinuity: bool,
}

impl Continuity {
    /// The packet's `continuity_counter` and its adaptation-field
    /// `discontinuity_indicator` (an unchanged counter is legal when set).
    #[must_use]
    pub const fn new(counter: ContinuityCounter, discontinuity: bool) -> Self {
        Self {
            counter,
            discontinuity,
        }
    }
}

/// The largest forward `continuity_counter` distance that is not a loss: `0` is
/// a repeat and `1` the next packet, so `2` or more means a packet went missing
/// (ISO/IEC 13818-1 §2.4.3.3).
const LOST_PACKET_DISTANCE: u8 = 1;

/// The reassembler's per-format settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitOptions {
    after_continuation: AfterContinuation,
    pointer_check: PointerCheck,
    duplicates: Duplicates,
    on_gap: OnGap,
    max_unit_size: NonZeroUsize,
}

impl UnitOptions {
    /// Settings for a format; `max_unit_size` is the largest unit (header
    /// included) the format can carry, so the buffer is bounded by it.
    #[must_use]
    pub const fn new(
        after_continuation: AfterContinuation,
        pointer_check: PointerCheck,
        duplicates: Duplicates,
        max_unit_size: NonZeroUsize,
    ) -> Self {
        Self {
            after_continuation,
            pointer_check,
            duplicates,
            on_gap: OnGap::Ignore,
            max_unit_size,
        }
    }

    /// These settings with a continuity gap handled as `on_gap` (the default
    /// is [`OnGap::Ignore`]).
    #[must_use]
    pub const fn with_on_gap(mut self, on_gap: OnGap) -> Self {
        self.on_gap = on_gap;
        self
    }
}

use crate::ts::{TS_PACKET_SIZE, TsHeader};

/// Largest payload a TS packet can carry: the 188-byte packet minus its
/// 4-byte header (ISO/IEC 13818-1 §2.4.3.2).
const MAX_TS_PAYLOAD_LEN: usize = TS_PACKET_SIZE - TsHeader::serialized_len();

/// The previous payload-bearing packet, kept for the legal-duplicate check
/// (ISO/IEC 13818-1 §2.4.3.3). A TS payload never exceeds
/// [`MAX_TS_PAYLOAD_LEN`], so the common case needs no allocation. The heap
/// tail exists only for a caller that feeds a slice longer than a TS payload
/// directly to this public API, whose duplicate semantics must stay intact.
#[derive(Debug)]
struct LastPayload {
    counter: ContinuityCounter,
    inline_len: usize,
    inline: [u8; MAX_TS_PAYLOAD_LEN],
    tail: Vec<u8>,
}

impl LastPayload {
    fn new(counter: ContinuityCounter, payload: &[u8]) -> Self {
        let inline_len = payload.len().min(MAX_TS_PAYLOAD_LEN);
        let mut inline = [0u8; MAX_TS_PAYLOAD_LEN];
        inline[..inline_len].copy_from_slice(&payload[..inline_len]);
        Self {
            counter,
            inline_len,
            inline,
            tail: payload[inline_len..].to_vec(),
        }
    }

    fn matches(&self, counter: ContinuityCounter, payload: &[u8]) -> bool {
        if self.counter != counter {
            return false;
        }
        if !self.tail.is_empty() {
            return self.inline_len + self.tail.len() == payload.len()
                && self.inline[..self.inline_len] == payload[..self.inline_len]
                && self.tail == payload[self.inline_len..];
        }
        self.inline_len == payload.len() && self.inline[..self.inline_len] == *payload
    }
}

/// Reassembles units of one format from the payloads of one PID's packets.
#[derive(Debug)]
pub struct UnitReassembler<F> {
    framing: F,
    options: UnitOptions,
    buf: BytesMut,
    ready: VecDeque<Bytes>,
    synced: bool,
    last: Option<LastPayload>,
    discarded_partials: u64,
}

impl<F: Framing> UnitReassembler<F> {
    /// A reassembler for `framing` with the caller's `options`.
    #[must_use]
    pub fn new(framing: F, options: UnitOptions) -> Self {
        Self {
            framing,
            options,
            buf: BytesMut::new(),
            ready: VecDeque::new(),
            synced: false,
            last: None,
            discarded_partials: 0,
        }
    }

    /// Feed one packet's payload and its PUSI flag. An empty continuation (a
    /// packet with no payload) changes nothing, so the counter reference of the
    /// last payload-bearing packet survives it. With `continuity`, a legal
    /// duplicate of the previous payload (same counter, identical bytes, no
    /// discontinuity) is discarded.
    pub fn feed(&mut self, payload: &[u8], pusi: bool, continuity: Option<Continuity>) -> Fed {
        match continuity {
            Some(c) => {
                let duplicate = !c.discontinuity
                    && self
                        .last
                        .as_ref()
                        .is_some_and(|last| last.matches(c.counter, payload));
                let gap = !c.discontinuity
                    && self.last.as_ref().is_some_and(|last| {
                        c.counter.forward_distance_from(last.counter) > LOST_PACKET_DISTANCE
                    });
                self.last = Some(LastPayload::new(c.counter, payload));
                if gap && self.options.on_gap == OnGap::Discard {
                    if self.synced && !self.buf.is_empty() {
                        self.discarded_partials = self.discarded_partials.saturating_add(1);
                    }
                    self.buf.clear();
                    self.synced = false;
                }
                if duplicate && (!pusi || self.options.duplicates == Duplicates::Any) {
                    return Fed::Duplicate;
                }
            }
            None if payload.is_empty() && !pusi => return Fed::Accepted,
            None => self.last = None,
        }
        if pusi {
            self.feed_start(payload);
        } else {
            self.feed_continuation(payload);
        }
        Fed::Accepted
    }

    fn feed_start(&mut self, payload: &[u8]) {
        let Some((&pointer, rest)) = payload.split_first() else {
            self.buf.clear();
            self.synced = false;
            return;
        };
        let pointer = usize::from(pointer);
        if self.synced && !self.buf.is_empty() && pointer > 0 {
            let consistent = match self.options.pointer_check {
                PointerCheck::Authoritative => true,
                PointerCheck::MatchRemaining => match self.framing.length(&self.buf) {
                    UnitLength::Total(total) => {
                        let remaining = total.saturating_sub(self.buf.len());
                        remaining == 0 || remaining == pointer
                    }
                    _ => true,
                },
            };
            if !consistent {
                self.buf.clear();
            } else {
                let tail = pointer.min(rest.len());
                if self.buf.len() + tail > self.options.max_unit_size.get() {
                    self.buf.clear();
                } else {
                    self.buf.extend_from_slice(&rest[..tail]);
                    self.drain();
                }
            }
        }
        self.buf.clear();
        if pointer > rest.len() {
            self.synced = false;
            return;
        }
        self.synced = true;
        let fresh = &rest[pointer..];
        if fresh.len() > self.options.max_unit_size.get() {
            self.synced = false;
            return;
        }
        self.buf.extend_from_slice(fresh);
        self.drain();
    }

    fn feed_continuation(&mut self, payload: &[u8]) {
        if !self.synced
            || (self.buf.is_empty()
                && self.options.after_continuation == AfterContinuation::DiscardRest)
        {
            return;
        }
        let max = self.options.max_unit_size.get();
        let take = match self.options.after_continuation {
            AfterContinuation::ParseRest => payload.len(),
            AfterContinuation::DiscardRest => match self.framing.length(&self.buf) {
                UnitLength::Total(total) => total.saturating_sub(self.buf.len()),
                _ => max.saturating_sub(self.buf.len()),
            }
            .min(payload.len()),
        };
        if self.buf.len() + take > max {
            self.buf.clear();
            self.synced = false;
            return;
        }
        self.buf.extend_from_slice(&payload[..take]);
        self.drain();
    }

    fn drain(&mut self) {
        let max = self.options.max_unit_size.get();
        while !self.buf.is_empty() {
            match self.framing.length(&self.buf) {
                UnitLength::NeedMore => break,
                UnitLength::Stuffing => {
                    self.buf.clear();
                    break;
                }
                UnitLength::Total(total) => {
                    if total == 0 || total > max {
                        self.buf.clear();
                        self.synced = false;
                        break;
                    }
                    if self.buf.len() < total {
                        break;
                    }
                    let unit = self.buf.split_to(total).freeze();
                    self.ready.push_back(unit);
                }
            }
        }
    }

    /// The next complete unit.
    pub fn pop(&mut self) -> Option<Bytes> {
        self.ready.pop_front()
    }

    /// Bytes buffered for the unit in progress.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether no unit is in progress.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// How many units in progress a continuity gap has discarded (always `0`
    /// under [`OnGap::Ignore`]).
    #[must_use]
    pub const fn discarded_partials(&self) -> u64 {
        self.discarded_partials
    }

    /// Whether a PUSI has been seen and framing is trusted.
    #[must_use]
    pub fn is_synced(&self) -> bool {
        self.synced
    }

    /// Forget the unit in progress and the sync state: nothing is accepted
    /// again until the next PUSI.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.synced = false;
    }

    /// Take the bytes of the unit in progress, leaving the sync state alone.
    pub fn take_buffered(&mut self) -> Bytes {
        self.buf.split().freeze()
    }

    /// Discard the bytes of the unit in progress, leaving the sync state
    /// alone.
    pub fn drop_buffered(&mut self) {
        self.buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Units of `1 + n` bytes: first byte `n`, `0xFF` is stuffing.
    struct Lengthed;

    impl Framing for Lengthed {
        fn length(&self, buf: &[u8]) -> UnitLength {
            match buf[0] {
                0xFF => UnitLength::Stuffing,
                n => UnitLength::Total(usize::from(n) + 1),
            }
        }
    }

    fn reasm(after: AfterContinuation, check: PointerCheck) -> UnitReassembler<Lengthed> {
        UnitReassembler::new(
            Lengthed,
            UnitOptions::new(
                after,
                check,
                Duplicates::Any,
                NonZeroUsize::MIN.saturating_add(63),
            ),
        )
    }

    fn cc(v: u8) -> Option<Continuity> {
        Some(Continuity::new(
            ContinuityCounter::try_new(v).expect("4-bit counter"),
            false,
        ))
    }

    fn drain(r: &mut UnitReassembler<Lengthed>) -> Vec<Vec<u8>> {
        core::iter::from_fn(|| r.pop())
            .map(|b| b.to_vec())
            .collect()
    }

    #[test]
    fn nothing_is_accepted_before_the_first_pusi() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[2, 1, 2], false, None);
        assert!(drain(&mut r).is_empty());
        r.feed(&[0, 2, 1, 2], true, None);
        assert_eq!(drain(&mut r), [[2, 1, 2]]);
    }

    #[test]
    fn a_legal_duplicate_continuation_is_discarded_once() {
        for after in [AfterContinuation::DiscardRest, AfterContinuation::ParseRest] {
            let mut r = reasm(after, PointerCheck::Authoritative);
            r.feed(&[0, 8, 1, 2], true, cc(0));
            r.feed(&[3, 4], false, cc(1));
            let repeat = r.feed(&[3, 4], false, cc(1));
            assert_eq!(repeat, Fed::Duplicate);
            r.feed(&[5, 6, 7, 8], false, cc(2));
            assert_eq!(drain(&mut r), [[8, 1, 2, 3, 4, 5, 6, 7, 8]], "{after}");
        }
    }

    #[test]
    fn a_repeated_counter_with_different_bytes_is_not_a_duplicate() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[0, 4, 1], true, cc(0));
        r.feed(&[2], false, cc(1));
        r.feed(&[3, 4], false, cc(1));
        assert_eq!(drain(&mut r), [[4, 1, 2, 3, 4]]);
    }

    #[test]
    fn a_discontinuity_makes_a_repeated_counter_legal_new_data() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[0, 3, 1], true, cc(0));
        let flagged = Some(Continuity::new(
            ContinuityCounter::try_new(0).expect("4-bit counter"),
            true,
        ));
        r.feed(&[1], false, flagged);
        assert!(drain(&mut r).is_empty());
        assert_eq!(r.len(), 3);
    }

    #[test]
    fn stuffing_after_a_unit_ends_the_payload() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[0, 1, 9, 0xFF, 0xFF, 0xFF], true, None);
        assert_eq!(drain(&mut r), [[1, 9]]);
        assert!(r.is_empty());
    }

    #[test]
    fn the_pointer_tail_completes_the_unit_in_progress_before_new_units_start() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[0, 3, 1], true, None);
        r.feed(&[2, 2, 3, 1, 7], true, None);
        assert_eq!(drain(&mut r), [vec![3, 1, 2, 3], vec![1, 7]]);
    }

    #[test]
    fn match_remaining_discards_a_partial_unit_whose_pointer_disagrees() {
        let mut strict = reasm(AfterContinuation::DiscardRest, PointerCheck::MatchRemaining);
        strict.feed(&[0, 5, 1], true, None);
        strict.feed(&[1, 2, 1, 8], true, None);
        assert_eq!(drain(&mut strict), [[1, 8]], "the partial unit is dropped");

        let mut lax = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        lax.feed(&[0, 5, 1], true, None);
        lax.feed(&[1, 2, 1, 8], true, None);
        assert_eq!(
            drain(&mut lax),
            [[1, 8]],
            "an incomplete tail is dropped too"
        );

        let mut agrees = reasm(AfterContinuation::DiscardRest, PointerCheck::MatchRemaining);
        agrees.feed(&[0, 5, 1], true, None);
        agrees.feed(&[4, 2, 3, 4, 5, 1, 8], true, None);
        assert_eq!(drain(&mut agrees), [vec![5, 1, 2, 3, 4, 5], vec![1, 8]]);
    }

    #[test]
    fn units_after_a_continuation_end_follow_the_option() {
        let mut discard = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        discard.feed(&[0, 3, 1], true, None);
        discard.feed(&[2, 3, 1, 9], false, None);
        assert_eq!(drain(&mut discard), [[3, 1, 2, 3]]);

        let mut parse = reasm(AfterContinuation::ParseRest, PointerCheck::Authoritative);
        parse.feed(&[0, 3, 1], true, None);
        parse.feed(&[2, 3, 1, 9], false, None);
        assert_eq!(drain(&mut parse), [vec![3, 1, 2, 3], vec![1, 9]]);
        parse.feed(&[1, 4], false, None);
        assert_eq!(
            drain(&mut parse),
            [[1, 4]],
            "a unit may start in a continuation"
        );
        discard.feed(&[1, 4], false, None);
        assert!(drain(&mut discard).is_empty());
    }

    #[test]
    fn a_pointer_past_the_payload_drops_sync_and_a_unit_over_the_cap_is_refused() {
        let mut r = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        r.feed(&[9, 1], true, None);
        assert!(!r.is_synced());
        r.feed(&[0, 200, 1], true, None);
        assert!(drain(&mut r).is_empty());
        assert!(!r.is_synced());
    }

    #[test]
    fn duplicate_decisions_follow_section_2_4_3_3() {
        for duplicates in [Duplicates::Any, Duplicates::ContinuationOnly] {
            for pusi in [false, true] {
                for discontinuity in [false, true] {
                    for same_bytes in [false, true] {
                        let mut state =
                            reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
                        state.options.duplicates = duplicates;
                        let first = Some(Continuity::new(cc(0).unwrap().counter, false));
                        let _ = state.feed(&[0, 3, 1], true, first);
                        let repeat = Some(Continuity::new(cc(0).unwrap().counter, discontinuity));
                        let payload = if same_bytes {
                            &[0, 3, 1][..]
                        } else {
                            &[0, 3, 2][..]
                        };
                        let expected = if !discontinuity
                            && same_bytes
                            && (!pusi || duplicates == Duplicates::Any)
                        {
                            Fed::Duplicate
                        } else {
                            Fed::Accepted
                        };
                        assert_eq!(
                            state.feed(payload, pusi, repeat),
                            expected,
                            "{duplicates:?} pusi={pusi} discont={discontinuity} same={same_bytes}"
                        );

                        let mut next =
                            reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
                        let _ = next.feed(&[0, 3, 1], true, first);
                        assert_eq!(
                            next.feed(
                                &[0, 3, 1],
                                false,
                                Some(Continuity::new(cc(1).unwrap().counter, false))
                            ),
                            Fed::Accepted,
                            "identical bytes under a different counter are new data"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_payload_longer_than_a_ts_packet_is_stored_in_full() {
        let mut state = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
        let long: Vec<u8> = (0..MAX_TS_PAYLOAD_LEN + 8).map(|i| i as u8).collect();
        let _ = state.feed(
            &long,
            true,
            Some(Continuity::new(cc(3).unwrap().counter, false)),
        );
        let last = state.last.as_ref().expect("a stored payload");
        assert_eq!(last.counter, cc(3).unwrap().counter);
        assert_eq!(last.inline_len, MAX_TS_PAYLOAD_LEN);
        assert_eq!(&last.inline[..], &long[..MAX_TS_PAYLOAD_LEN]);
        assert_eq!(&last.tail[..], &long[MAX_TS_PAYLOAD_LEN..]);

        assert_eq!(
            state.feed(
                &long,
                false,
                Some(Continuity::new(cc(3).unwrap().counter, false))
            ),
            Fed::Duplicate,
            "the full payload is compared, not just its inline part"
        );
        let mut shorter = long.clone();
        shorter.pop();
        assert_eq!(
            state.feed(
                &shorter,
                false,
                Some(Continuity::new(cc(3).unwrap().counter, false))
            ),
            Fed::Accepted,
            "a different length is not a duplicate"
        );
    }

    #[test]
    fn real_captures_duplicate_only_where_the_fixture_says_they_do() {
        for (fixture, expect_duplicates) in [
            ("ts/m6-single.ts", false),
            ("ts/m6-duplicate.ts", true),
            ("ts/france2.ts", false),
        ] {
            let bytes = test_fixtures::read(fixture);
            let mut state = reasm(AfterContinuation::DiscardRest, PointerCheck::Authoritative);
            let mut duplicates = 0;
            let mut packets = 0;
            for raw in bytes.chunks_exact(crate::ts::TS_PACKET_SIZE) {
                let Ok(packet) = crate::ts::TsPacket::parse(raw) else {
                    continue;
                };
                let Some(payload) = packet.payload else {
                    continue;
                };
                if packet.header.pusi {
                    packets += 1;
                }
                let discontinuity = packet
                    .adaptation_field()
                    .and_then(Result::ok)
                    .is_some_and(|field| field.discontinuity_indicator);
                if state.feed(
                    payload,
                    packet.header.pusi,
                    Some(Continuity::new(
                        packet.header.continuity_counter,
                        discontinuity,
                    )),
                ) == Fed::Duplicate
                {
                    duplicates += 1;
                }
            }
            assert!(packets > 0, "{fixture}: no PUSI packets");
            assert_eq!(
                duplicates > 0,
                expect_duplicates,
                "{fixture}: {duplicates} duplicates"
            );
        }
    }
}
