//! One reassembler for a payload unit carried across TS packets: a PSI
//! section (ISO/IEC 13818-1 §2.4.4), a T2-MI packet (ETSI TS 102 773 §6.1.1),
//! a ULE SNDU (RFC 4326 §3, §6, §7) or a PES packet (§2.4.3.6) all travel as
//! a byte stream cut into TS payloads. A PSI, T2-MI or ULE packet with
//! `payload_unit_start_indicator` opens with a one-byte pointer naming where
//! the first unit of the packet starts ([`UnitStart::Pointer`]); a PES packet
//! carrier has no pointer (§2.4.3.2: with `payload_unit_start_indicator` set,
//! the payload commences with the first byte of the unit) and uses
//! [`UnitStart::Direct`].
//!
//! [`UnitReassembler`] is that shared core: PUSI, the pointer field where the
//! format has one, the legal-duplicate discard of ISO/IEC 13818-1 §2.4.3.3, a
//! synced flag (nothing is accepted before the first PUSI), continuity-gap
//! handling and a caller-supplied maximum unit size. What differs per format
//! is a [`Framing`] (how long the unit that starts at the front of the buffer
//! is, and when the rest of a payload is stuffing) and the typed options
//! [`UnitOptions`] carries: where a unit starts, [`AfterContinuation`],
//! [`PointerCheck`], [`Duplicates`], [`OnGap`] and the maximum size.
//!
//! The rules each format's specification states, and which option follows
//! (T2-MI: `private/specs-verified/dvb/dvb-t2mi/ts-102-773-6-1-1-ts-carriage.md`, which
//! also records that the duplicate discard is ISO/IEC 13818-1's, not clause
//! 6.1.1's; PES: ISO/IEC 13818-1 §2.4.3.2, §2.4.3.6, §2.4.3.7):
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
//!   a continuation ([`AfterContinuation::ParseRest`]); a PES packet starts at
//!   the first byte of a PUSI payload and never in a continuation (§2.4.3.2,
//!   [`UnitStart::Direct`]).
//! - *Pointer consistency*: RFC 4326 §7.2.1 requires the pointer to equal the
//!   bytes the unit in progress still needs ([`PointerCheck::MatchRemaining`]);
//!   PSI and T2-MI treat the pointer as authoritative and the bytes before it
//!   as the tail of the unit in progress ([`PointerCheck::Authoritative`]).
//! - *A length that is open until the next unit start*: the [`Framing`]'s
//!   [`UnitLength::OpenEnded`] (PES with `PES_packet_length` 0, §2.4.3.7) is
//!   closed by the next PUSI ([`UnitReassembler::close_open_unit`]) or
//!   [`UnitReassembler::flush`].
//! - *Bytes dropped after a unit ended*: a PES payload carries no stuffing
//!   (§2.4.3.6: the adaptation field pads a PES over TS), so payload bytes
//!   past a finished bounded unit and before the next PUSI are dropped and
//!   reported under [`UnitStart::Direct`].
//!
//! Every loss is retained as a [`Loss`] report until the caller takes it
//! ([`UnitReassembler::take_loss`]).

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
    /// The unit's length is not announced: it runs on until the next unit
    /// start closes it (a PES packet with `PES_packet_length` 0, ISO/IEC
    /// 13818-1 §2.4.3.7), or until it passes the maximum unit size.
    OpenEnded,
}

impl UnitLength {
    /// The variant's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Total(_) => "total",
            Self::NeedMore => "need_more",
            Self::Stuffing => "stuffing",
            Self::OpenEnded => "open_ended",
        }
    }
}
broadcast_core::impl_spec_display!(UnitLength);

/// Where a unit starts in a PUSI packet's payload.
///
/// ISO/IEC 13818-1 §2.4.3.2 gives `payload_unit_start_indicator` two meanings:
/// for transport-stream section data (PSI, T2-MI, ULE) the first byte of the
/// payload is a `pointer_field` (§2.4.4); for PES packet data it is not, and
/// the payload commences with the first byte of the PES packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnitStart {
    /// The payload opens with a one-byte `pointer_field`: the number of bytes
    /// after it that still belong to the unit in progress (§2.4.4.2), and the
    /// first unit of the packet starts right after them.
    Pointer,
    /// No pointer field: the payload commences with the first byte of a unit
    /// (§2.4.3.2).
    Direct,
}

impl UnitStart {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pointer => "pointer",
            Self::Direct => "direct",
        }
    }
}
broadcast_core::impl_spec_display!(UnitStart);

/// How one format delimits its units.
pub trait Framing {
    /// The unit that starts at `buf[0]`; `buf` is never empty.
    fn length(&self, buf: &[u8]) -> UnitLength;

    /// Whether a payload carrier that declares a complete unit also says that
    /// the payload's remaining bytes, after a unit ended and before the next
    /// PUSI, are padding rather than garbage. `false` (the default) is the
    /// section and datagram world: PSI sections and ULE SNDUs are followed by
    /// `0xFF` stuffing the [`Framing`] reports as [`UnitLength::Stuffing`],
    /// and T2-MI packets are packed back to back. Under
    /// [`UnitStart::Direct`] with `false`, bytes the reassembler cannot
    /// assign to any unit are dropped and reported as [`Loss::TrailingBytes`].
    fn stuffs_payload(&self) -> bool {
        true
    }
}

/// What a [`UnitReassembler`] dropped and reported, one report per event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Loss {
    /// A continuity gap (a `continuity_counter` that skipped at least one
    /// value with no `discontinuity_indicator`, ISO/IEC 13818-1 §2.4.3.3)
    /// caught a unit in progress; its bytes were discarded, so no unit is
    /// spliced across the lost packets. Carries the bytes discarded.
    GapDiscardedUnit(usize),
    /// A PUSI arrived while a bounded unit was still short of its length; the
    /// bytes received so far were discarded. Carries the bytes received.
    ShortUnit(usize),
    /// Payload bytes after a unit ended (or after the last unit of a payload)
    /// that belong to no unit, under a framing that does not stuff the
    /// payload ([`Framing::stuffs_payload`] `false`). Carries the byte count.
    TrailingBytes(usize),
    /// A unit passed the maximum unit size and was discarded. Carries the
    /// byte count it had reached. With [`AfterContinuation::DiscardRest`] the
    /// rest of that payload is dropped as trailing bytes; with
    /// [`AfterContinuation::ParseRest`] it is parsed for units, which is what
    /// a unit that declares its length elsewhere needs.
    OverCap(usize),
}

impl Loss {
    /// The report's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::GapDiscardedUnit(_) => "gap_discarded_unit",
            Self::ShortUnit(_) => "short_unit",
            Self::TrailingBytes(_) => "trailing_bytes",
            Self::OverCap(_) => "over_cap",
        }
    }

    /// The bytes the report carries.
    #[must_use]
    pub fn bytes(&self) -> usize {
        match self {
            Self::GapDiscardedUnit(bytes)
            | Self::ShortUnit(bytes)
            | Self::TrailingBytes(bytes)
            | Self::OverCap(bytes) => *bytes,
        }
    }
}
broadcast_core::impl_spec_display!(Loss);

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
    /// Like [`Discard`](Self::Discard) — the unit is never handed out as a
    /// complete one by [`UnitReassembler::pop`], is reported as
    /// [`Loss::GapDiscardedUnit`], and the reassembler waits for the next
    /// PUSI — but the bytes it held are handed out through
    /// [`UnitReassembler::pop_lost`] so the caller can read what the damaged
    /// unit carried (e.g. the parameter sets of a probing video track).
    HandOut,
}

impl OnGap {
    /// The option's name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Discard => "discard",
            Self::HandOut => "hand_out",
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
    unit_start: UnitStart,
    after_continuation: AfterContinuation,
    pointer_check: PointerCheck,
    duplicates: Duplicates,
    on_gap: OnGap,
    max_unit_size: NonZeroUsize,
}

impl UnitOptions {
    /// Settings for a format whose carrier opens a PUSI payload with a
    /// `pointer_field`; `max_unit_size` is the largest unit (header
    /// included) the format can carry, so the buffer is bounded by it.
    #[must_use]
    pub const fn new(
        after_continuation: AfterContinuation,
        pointer_check: PointerCheck,
        duplicates: Duplicates,
        max_unit_size: NonZeroUsize,
    ) -> Self {
        Self {
            unit_start: UnitStart::Pointer,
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

    /// These settings with a unit starting where `unit_start` says (the
    /// default is [`UnitStart::Pointer`]).
    #[must_use]
    pub const fn with_unit_start(mut self, unit_start: UnitStart) -> Self {
        self.unit_start = unit_start;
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
    lost: VecDeque<Bytes>,
    losses: VecDeque<Loss>,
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
            lost: VecDeque::new(),
            losses: VecDeque::new(),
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
                        let distance = c.counter.forward_distance_from(last.counter);
                        // A counter that skips a value lost packets. Under
                        // `UnitStart::Direct` (PES over TS) a counter repeated
                        // with different bytes is a loss too: it is not the
                        // legal duplicate of ISO/IEC 13818-1 §2.4.3.3 (same
                        // counter *and* same bytes) but a continuity error, and
                        // no packet of it may be joined to the unit in progress.
                        // The pointer world keeps accepting such a packet as
                        // data: `SectionReassembler`'s gap is only a skipped
                        // counter (`a_repeated_counter_with_different_bytes_is_
                        // not_a_legal_duplicate`).
                        distance > LOST_PACKET_DISTANCE
                            || (distance == 0
                                && self.options.unit_start == UnitStart::Direct
                                && !last.matches(c.counter, payload))
                    });
                self.last = Some(LastPayload::new(c.counter, payload));
                // Under `UnitStart::Direct` a PUSI payload opens with the first
                // byte of a unit (§2.4.3.2), so a PUSI closes the unit in
                // progress itself (`feed_start_direct` hands out an open-ended
                // unit, reports a short bounded one); a counter jump before it
                // is a seam between units, not truncation of the previous one.
                // Under `UnitStart::Pointer` the pointer tail belongs to the
                // unit in progress, so a gap there really did lose its bytes.
                let gap_truncates = gap
                    && self.options.on_gap != OnGap::Ignore
                    && !(pusi && self.options.unit_start == UnitStart::Direct);
                if gap_truncates {
                    self.discard_for_gap();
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

    /// A continuity gap with [`OnGap::Discard`] or [`OnGap::HandOut`]: the
    /// unit in progress is discarded (handed out through
    /// [`pop_lost`](Self::pop_lost) under `HandOut`) and reported, and nothing
    /// is accepted until the next PUSI.
    fn discard_for_gap(&mut self) {
        if self.synced && !self.buf.is_empty() {
            self.discarded_partials = self.discarded_partials.saturating_add(1);
            self.losses
                .push_back(Loss::GapDiscardedUnit(self.buf.len()));
            if self.options.on_gap == OnGap::HandOut {
                let unit = self.buf.split().freeze();
                self.lost.push_back(unit);
            }
        }
        self.buf.clear();
        self.synced = false;
    }

    fn feed_start(&mut self, payload: &[u8]) {
        match self.options.unit_start {
            UnitStart::Pointer => self.feed_start_with_pointer(payload),
            UnitStart::Direct => self.feed_start_direct(payload),
        }
    }

    /// A PUSI payload without a pointer field (ISO/IEC 13818-1 §2.4.3.2): the
    /// payload commences with the first byte of a unit. A unit in progress is
    /// closed first: an open-ended one is handed out, a bounded one still
    /// short of its length is discarded and reported.
    fn feed_start_direct(&mut self, payload: &[u8]) {
        self.close_for_start();
        self.begin_and_push(payload);
    }

    /// Close the unit in progress, as a unit start does: an open-ended unit
    /// is handed out and a bounded unit short of its length is discarded and
    /// reported.
    fn close_for_start(&mut self) {
        if self.synced && !self.buf.is_empty() {
            match self.framing.length(&self.buf) {
                UnitLength::OpenEnded => {
                    let unit = self.buf.split().freeze();
                    self.ready.push_back(unit);
                }
                UnitLength::Total(total) if total > 0 && total <= self.buf.len() => {
                    self.drain();
                }
                _ => {
                    let buffered = self.buf.len();
                    self.losses.push_back(Loss::ShortUnit(buffered));
                    if self.options.on_gap == OnGap::HandOut {
                        let unit = self.buf.split().freeze();
                        self.lost.push_back(unit);
                    }
                }
            }
        }
        self.buf.clear();
    }

    /// Sync on a fresh unit with `payload` as its first bytes.
    fn begin_and_push(&mut self, payload: &[u8]) {
        let max = self.options.max_unit_size.get();
        if payload.len() > max {
            self.synced = false;
            self.losses.push_back(Loss::OverCap(payload.len()));
            return;
        }
        self.synced = true;
        self.buf.extend_from_slice(payload);
        let leftover = self.drain();
        self.discard_leftover(leftover);
    }

    /// The bytes left in the buffer after a unit finished: reported as
    /// trailing bytes where the carrier stuffs its payload nowhere
    /// ([`Framing::stuffs_payload`] false), dropped; under
    /// [`AfterContinuation::ParseRest`] they are parsed as further units.
    fn discard_leftover(&mut self, leftover: Bytes) {
        if leftover.is_empty() {
            return;
        }
        if self.options.after_continuation == AfterContinuation::ParseRest && self.synced {
            let max = self.options.max_unit_size.get();
            let mut rest = leftover;
            while !rest.is_empty() && self.synced {
                let UnitLength::Total(total) = self.framing.length(&rest) else {
                    break;
                };
                if total == 0 || total > max {
                    break;
                }
                if total > rest.len() {
                    self.buf.extend_from_slice(&rest);
                    let skipped = self.drain();
                    self.report_trailing(skipped.len());
                    return;
                }
                let unit = rest.split_to(total);
                self.ready.push_back(unit);
            }
            if !rest.is_empty() {
                self.buf.extend_from_slice(&rest);
                let skipped = self.drain();
                self.report_trailing(skipped.len());
            }
            return;
        }
        self.report_trailing(leftover.len());
    }

    /// Bytes after a unit ended inside a payload (or a payload that carries
    /// no unit) and before the next PUSI, on a carrier that stuffs no
    /// payload bytes: they belong to no unit and are reported.
    fn report_trailing(&mut self, bytes: usize) {
        if bytes > 0
            && self.options.unit_start == UnitStart::Direct
            && self.options.after_continuation == AfterContinuation::DiscardRest
            && !self.framing.stuffs_payload()
        {
            self.losses.push_back(Loss::TrailingBytes(bytes));
        }
    }

    fn feed_start_with_pointer(&mut self, payload: &[u8]) {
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
                    self.losses.push_back(Loss::OverCap(self.buf.len() + tail));
                    self.buf.clear();
                } else {
                    self.buf.extend_from_slice(&rest[..tail]);
                    let leftover = self.drain();
                    self.discard_leftover(leftover);
                }
            }
        }
        self.buf.clear();
        if pointer > rest.len() {
            self.synced = false;
            return;
        }
        self.begin_and_push(&rest[pointer..]);
    }

    fn feed_continuation(&mut self, payload: &[u8]) {
        if !self.synced {
            return;
        }
        if self.buf.is_empty() && self.options.after_continuation == AfterContinuation::DiscardRest
        {
            self.report_trailing(payload.len());
            return;
        }
        if self.options.after_continuation == AfterContinuation::ParseRest {
            self.append_parse_rest(payload);
            return;
        }
        let max = self.options.max_unit_size.get();
        let take = match self.framing.length(&self.buf) {
            UnitLength::Total(total) => total.saturating_sub(self.buf.len()),
            UnitLength::NeedMore | UnitLength::Stuffing => max.saturating_sub(self.buf.len()),
            UnitLength::OpenEnded => payload.len(),
        }
        .min(payload.len());
        if self.buf.len() + take > max {
            let buffered = self.buf.len() + take;
            self.buf.clear();
            self.synced = false;
            self.losses.push_back(Loss::OverCap(buffered));
            return;
        }
        self.buf.extend_from_slice(&payload[..take]);
        let leftover = self.drain();
        if !self.synced {
            self.report_trailing(payload.len());
        } else {
            self.discard_leftover(leftover);
            self.report_trailing(payload.len() - take);
        }
    }

    /// Parse the payload back to back after the unit in progress (a T2-MI or
    /// ULE carrier): complete units are handed out, the rest stays buffered.
    fn append_parse_rest(&mut self, payload: &[u8]) {
        let max = self.options.max_unit_size.get();
        if self.buf.len() + payload.len() > max {
            self.over_cap();
            self.buf.extend_from_slice(payload);
            let leftover = self.drain();
            self.discard_leftover(leftover);
            return;
        }
        self.buf.extend_from_slice(payload);
        let leftover = self.drain();
        self.discard_leftover(leftover);
    }

    /// Hand out every complete unit in the buffer and return how many bytes
    /// were left over after the last unit that finished (they have been
    /// removed from the buffer, ready to be dealt with by the caller).
    /// Under the pointer world a unit is followed by the framing's stuffing,
    /// which the [`Framing`] reads itself, so leftovers stay put there: the
    /// caller decides what they mean.
    fn drain(&mut self) -> Bytes {
        let max = self.options.max_unit_size.get();
        let mut leftover = Bytes::new();
        while !self.buf.is_empty() {
            match self.framing.length(&self.buf) {
                UnitLength::NeedMore | UnitLength::OpenEnded => break,
                UnitLength::Stuffing => {
                    self.buf.clear();
                    break;
                }
                UnitLength::Total(total) => {
                    if total == 0 || total > max {
                        let buffered = self.buf.len();
                        self.buf.clear();
                        self.synced = false;
                        self.losses.push_back(Loss::OverCap(buffered.max(total)));
                        break;
                    }
                    if self.buf.len() < total {
                        // Reserve the announced unit length once it is known
                        // (a bounded PES states `PES_packet_length` in its
                        // first bytes), so the unit is assembled without
                        // regrowing the buffer.
                        self.buf.reserve(total - self.buf.len());
                        break;
                    }
                    let unit = self.buf.split_to(total).freeze();
                    self.ready.push_back(unit);
                    if self.unit_ends_payload() && !self.buf.is_empty() {
                        leftover = self.buf.split().freeze();
                        break;
                    }
                }
            }
        }
        leftover
    }

    /// Whether the payload bytes after a unit that finished are garbage
    /// rather than a next unit or stuffing: only a stuffless carrier that
    /// parses nothing after a unit ([`UnitStart::Direct`] with
    /// [`AfterContinuation::DiscardRest`]).
    fn unit_ends_payload(&self) -> bool {
        self.options.unit_start == UnitStart::Direct
            && self.options.after_continuation == AfterContinuation::DiscardRest
            && !self.framing.stuffs_payload()
    }

    fn over_cap(&mut self) {
        let buffered = self.buf.len();
        self.losses.push_back(Loss::OverCap(buffered));
        match self.options.after_continuation {
            AfterContinuation::DiscardRest => {
                self.buf.clear();
                self.synced = false;
            }
            AfterContinuation::ParseRest => {
                self.buf.clear();
                let leftover = self.drain();
                self.discard_leftover(leftover);
            }
        }
    }

    /// Hand out the open-ended unit in progress as complete: called when a
    /// unit start arrives (a bounded framing declares a complete unit itself,
    /// so nothing is handed out). Does nothing when the unit in progress is
    /// empty or its framing has a length.
    pub fn close_open_unit(&mut self) {
        if self.synced
            && !self.buf.is_empty()
            && self.framing.length(&self.buf) == UnitLength::OpenEnded
        {
            let unit = self.buf.split().freeze();
            self.ready.push_back(unit);
        }
    }

    /// The next complete unit.
    pub fn pop(&mut self) -> Option<Bytes> {
        self.ready.pop_front()
    }

    /// The next damaged unit, under [`OnGap::HandOut`]: the bytes of a unit
    /// a continuity gap caught ([`Loss::GapDiscardedUnit`]) or, for a framing
    /// with a declared length, of a bounded unit that closed short
    /// ([`Loss::ShortUnit`]), as received, in the order the losses occurred.
    /// A damaged unit is never one of the units [`pop`](Self::pop) returns,
    /// and each one was already reported as its [`Loss`]; `None` under any
    /// other [`OnGap`].
    pub fn pop_lost(&mut self) -> Option<Bytes> {
        self.lost.pop_front()
    }

    /// Put the bytes of a unit the caller has already taken out (and
    /// reported as a loss) into the [`pop_lost`](Self::pop_lost) queue, under
    /// [`OnGap::HandOut`]: for a damaged unit discarded outside the
    /// reassembler (a bounded unit closed short at end of stream).
    pub fn hand_out_lost(&mut self, unit: Bytes) {
        if self.options.on_gap == OnGap::HandOut {
            // Copy only the bytes the unit holds: a buffer handed in from a
            // caller may carry a large reserved capacity the queue would keep.
            self.lost.push_back(Bytes::copy_from_slice(&unit));
        }
    }

    /// The next loss report, in the order the losses happened.
    pub fn take_loss(&mut self) -> Option<Loss> {
        self.losses.pop_front()
    }

    /// The open-ended unit in progress, if any, at end of stream: it is handed
    /// out as complete and the framing state is kept (as a unit start does,
    /// which leaves the unit that follows not started). `None` when no unit
    /// is in progress or the unit's framing has a length, since a bounded
    /// unit short of its length is not a complete unit.
    pub fn flush(&mut self) -> Option<Bytes> {
        if self.synced
            && !self.buf.is_empty()
            && self.framing.length(&self.buf) == UnitLength::OpenEnded
        {
            Some(self.buf.split().freeze())
        } else {
            None
        }
    }

    /// Bytes buffered for the unit in progress.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Bytes allocated for the unit in progress: what the buffer holds in
    /// memory, which may exceed [`len`](Self::len).
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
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
        core::mem::take(&mut self.buf).freeze()
    }

    /// Discard the bytes of the unit in progress, leaving the sync state
    /// alone.
    pub fn drop_buffered(&mut self) {
        self.buf.clear();
    }

    /// Append bytes to the unit in progress and hand out any unit they
    /// complete, as a continuation packet would; nothing is accepted while
    /// the reassembler is not synced.
    pub fn push_buffered(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if self.buf.len() > self.options.max_unit_size.get() {
            self.over_cap();
        } else {
            let leftover = self.drain();
            self.discard_leftover(leftover);
        }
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

    /// Units of `n + 1` bytes: the first byte `n` says how many bytes follow;
    /// `0` opens an open-ended unit.
    struct Sized;

    impl Framing for Sized {
        fn length(&self, buf: &[u8]) -> UnitLength {
            match buf[0] {
                0 => UnitLength::OpenEnded,
                n => UnitLength::Total(usize::from(n) + 1),
            }
        }

        fn stuffs_payload(&self) -> bool {
            false
        }
    }

    fn direct(max: usize) -> UnitReassembler<Sized> {
        direct_with_gap(max, OnGap::Discard)
    }

    fn direct_with_gap(max: usize, on_gap: OnGap) -> UnitReassembler<Sized> {
        UnitReassembler::new(
            Sized,
            UnitOptions::new(
                AfterContinuation::DiscardRest,
                PointerCheck::Authoritative,
                Duplicates::Any,
                NonZeroUsize::MIN.saturating_add(max - 1),
            )
            .with_on_gap(on_gap)
            .with_unit_start(UnitStart::Direct),
        )
    }

    fn drain_sized(r: &mut UnitReassembler<Sized>) -> Vec<Vec<u8>> {
        core::iter::from_fn(|| r.pop())
            .map(|b| b.to_vec())
            .collect()
    }

    fn take_losses(r: &mut UnitReassembler<Sized>) -> Vec<Loss> {
        core::iter::from_fn(|| r.take_loss()).collect()
    }

    #[test]
    fn direct_start_begins_a_unit_at_the_first_payload_byte() {
        let mut r = direct(64);
        r.feed(&[2, 0xAA, 0xBB, 0xCC], true, cc(0));
        assert_eq!(drain_sized(&mut r), vec![vec![2, 0xAA, 0xBB]]);
        assert!(r.is_empty());
        assert_eq!(
            take_losses(&mut r),
            [Loss::TrailingBytes(1)],
            "the byte after a complete unit belongs to no unit"
        );
        r.feed(&[1, 0xDD], true, cc(1));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xDD]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_continuation_before_the_first_start_is_ignored_silently() {
        let mut r = direct(64);
        r.feed(&[1, 1], false, cc(0));
        assert!(drain_sized(&mut r).is_empty());
        assert_eq!(
            take_losses(&mut r),
            Vec::<Loss>::new(),
            "before the first PUSI nothing is accepted and nothing is reported"
        );
        r.feed(&[1, 9], true, cc(1));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 9]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn bytes_after_a_complete_unit_before_the_next_start_are_dropped_and_reported() {
        let mut r = direct(64);
        r.feed(&[1, 7, 0xEE, 0xEF, 0xF0], true, cc(0));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 7]]);
        assert_eq!(take_losses(&mut r), [Loss::TrailingBytes(3)]);
        r.feed(&[0xDD, 0xDE], false, cc(1));
        assert!(drain_sized(&mut r).is_empty());
        assert_eq!(take_losses(&mut r), [Loss::TrailingBytes(2)]);
        r.feed(&[1, 8], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 8]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_duplicate_packet_is_discarded_with_no_loss() {
        let mut r = direct(64);
        r.feed(&[4, 1, 2], true, cc(0));
        assert_eq!(r.feed(&[4, 1, 2], true, cc(0)), Fed::Duplicate);
        assert_eq!(r.len(), 3);
        assert_eq!(r.feed(&[3, 4], false, cc(1)), Fed::Accepted);
        assert_eq!(r.feed(&[3, 4], false, cc(1)), Fed::Duplicate);
        assert_eq!(
            drain_sized(&mut r),
            vec![vec![4, 1, 2, 3, 4]],
            "the unit completes at the byte its first byte declares"
        );
        r.feed(&[1, 5], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 5]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_gap_mid_unit_discards_it_and_reports_once() {
        let mut r = direct(64);
        r.feed(&[9, 1, 2, 3], true, cc(0));
        assert_eq!(r.len(), 4);
        r.feed(&[4, 5], false, cc(2));
        assert!(r.is_empty());
        assert_eq!(
            take_losses(&mut r),
            [Loss::GapDiscardedUnit(4)],
            "the unit in progress is dropped; the packets until the next PUSI are ignored"
        );
        r.feed(&[6, 7, 8, 9], false, cc(3));
        assert!(drain_sized(&mut r).is_empty());
        assert_eq!(
            take_losses(&mut r),
            Vec::<Loss>::new(),
            "a continuation while not synced is ignored silently"
        );
        r.feed(&[1, 0xAA], true, cc(4));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_gap_mid_unit_under_hand_out_hands_it_out_through_pop_lost_and_not_pop() {
        let mut r = direct_with_gap(64, OnGap::HandOut);
        r.feed(&[9, 1, 2, 3], true, cc(0));
        r.feed(&[4, 5], false, cc(2));
        assert!(
            drain_sized(&mut r).is_empty(),
            "a unit a gap caught is never a complete unit"
        );
        assert_eq!(
            r.pop_lost().as_deref(),
            Some(&[9, 1, 2, 3][..]),
            "its bytes up to the gap are handed out"
        );
        assert!(r.pop_lost().is_none(), "once per gap, not once per packet");
        assert_eq!(take_losses(&mut r), [Loss::GapDiscardedUnit(4)]);
        r.feed(&[6, 7, 8, 9], false, cc(3));
        assert!(r.pop_lost().is_none());
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
        r.feed(&[1, 0xAA], true, cc(4));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
        assert!(r.pop_lost().is_none());
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_gap_under_discard_hands_nothing_out_through_pop_lost() {
        let mut r = direct(64);
        r.feed(&[9, 1, 2, 3], true, cc(0));
        r.feed(&[4, 5], false, cc(2));
        assert!(r.pop_lost().is_none());
        assert_eq!(take_losses(&mut r), [Loss::GapDiscardedUnit(4)]);
    }

    #[test]
    fn under_a_direct_start_a_repeated_counter_with_other_bytes_is_a_gap() {
        // ISO/IEC 13818-1 §2.4.3.3: only an identical repeat is a legal
        // duplicate; a repeated counter with different bytes is a continuity
        // error (the demux classifies it as a gap), so under `UnitStart::Direct`
        // (PES over TS) it loses the unit in progress rather than being joined
        // to it.
        let mut r = direct_with_gap(64, OnGap::HandOut);
        r.feed(&[9, 1, 2, 3], true, cc(0));
        r.feed(&[3, 4], false, cc(1));
        assert_eq!(r.len(), 6);
        // Same counter as the packet before, different bytes.
        r.feed(&[5, 6], false, cc(1));
        assert!(r.is_empty());
        assert_eq!(
            r.pop_lost().as_deref(),
            Some(&[9, 1, 2, 3, 3, 4][..]),
            "the bytes up to the continuity error, both packets"
        );
        assert_eq!(take_losses(&mut r), [Loss::GapDiscardedUnit(6)]);
        r.feed(&[1, 0xAA], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
    }

    #[test]
    fn an_open_ended_unit_ends_at_the_next_start() {
        let mut r = direct(64);
        r.feed(&[0, 1, 2], true, cc(0));
        r.feed(&[3, 4], false, cc(1));
        assert!(drain_sized(&mut r).is_empty());
        assert_eq!(r.len(), 5);
        r.feed(&[1, 9], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![0, 1, 2, 3, 4], vec![1, 9]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn an_open_ended_unit_flushes_at_end_of_stream() {
        let mut r = direct(64);
        r.feed(&[0, 1, 2], true, cc(0));
        r.feed(&[3, 4], false, cc(1));
        assert_eq!(r.flush().as_deref(), Some(&[0, 1, 2, 3, 4][..]));
        assert!(r.is_empty());
        assert!(r.flush().is_none());
    }

    #[test]
    fn a_start_while_a_bounded_unit_is_short_discards_it_and_reports_it() {
        let mut r = direct(64);
        r.feed(&[9, 1, 2], true, cc(0));
        r.feed(&[1, 0xAA], true, cc(1));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
        assert_eq!(take_losses(&mut r), [Loss::ShortUnit(3)]);
    }

    #[test]
    fn a_declared_unit_over_the_cap_is_discarded_and_reported() {
        let mut r = direct(8);
        r.feed(&[8, 1, 2, 3], true, cc(0));
        assert!(r.is_empty());
        assert_eq!(
            take_losses(&mut r),
            [Loss::OverCap(9)],
            "the declared length of 9 exceeds the cap of 8"
        );
        r.feed(&[4, 5, 6, 7], false, cc(1));
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
        r.feed(&[1, 0xAA], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn a_unit_of_exactly_the_cap_is_kept() {
        let mut r = direct(8);
        r.feed(&[7, 1, 2, 3], true, cc(0));
        r.feed(&[4, 5, 6, 7], false, cc(1));
        assert_eq!(drain_sized(&mut r), vec![vec![7, 1, 2, 3, 4, 5, 6, 7]]);
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
    }

    #[test]
    fn an_open_ended_unit_over_the_cap_is_discarded_and_reported() {
        let mut r = direct(8);
        r.feed(&[0, 1, 2, 3, 4], true, cc(0));
        assert_eq!(take_losses(&mut r), Vec::<Loss>::new());
        assert_eq!(r.len(), 5);
        r.feed(&[5, 6, 7, 8], false, cc(1));
        assert_eq!(take_losses(&mut r), [Loss::OverCap(9)]);
        assert!(r.is_empty());
        r.feed(&[1, 0xAA], true, cc(2));
        assert_eq!(drain_sized(&mut r), vec![vec![1, 0xAA]]);
    }
}
