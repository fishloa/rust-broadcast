//! Where an access unit starts and ends in an RTP stream, and what a run of
//! lost packets leaves known about the units on each side of it.
//!
//! RTP states no unit number and no packet count, so a receiver has four facts:
//! the sequence number (RFC 3550 §5.1), the timestamp all packets of a unit
//! share, the marker bit that senders set on a unit's last packet, and what the
//! payload itself says about its place in the unit ([`UnitStart`]).
//!
//! # The rule
//!
//! After `n` lost packets the unit that was open (packets received, no marker)
//! is damaged: it lost its rest, or at least cannot be shown whole. The start of
//! the next packet's unit is ([`UnitHead`])
//!
//! - **lost** when that packet continues the open unit (same timestamp) or says
//!   itself that it is not a unit's first ([`UnitStart::Continues`]);
//! - **whole** when the packet opens a unit by definition
//!   ([`UnitStart::Opens`], [`UnitHead::Delimited`]); when the last lost packet is known to have ended
//!   its unit; or when exactly one packet was lost while a unit was open, in a
//!   stream seen to mark its unit ends: the lost packet is then the open unit's
//!   last one, so nothing of the next unit is missing;
//! - **unproven** otherwise. Two or more packets lost across a boundary may all
//!   belong to the earlier unit or may include the next unit's first packet,
//!   and a packet lost between two units may be a whole unit or the next one's
//!   first packet.
//!
//! A unit whose start is lost is discarded. One whose start is unproven is
//! delivered when its first slice is the picture's first (H.265
//! `first_slice_segment_in_pic_flag` 1, H.264 `first_mb_in_slice` 0): its slices
//! are then all there, and only what goes before them can be missing, that is
//! an access unit delimiter, SEI or parameter sets. It is reported all the same,
//! because nothing says whether anything is. With another first slice, or one
//! too short to read, it is discarded.
//!
//! A unit without slices is delivered, and reported, if it holds what goes before
//! slices: a sender may give parameter sets a packet and marker of their own.
//!
//! Every loss since the last packet that carried media counts, whatever arrived
//! in between without any (padding, a keep-alive).
//!
//! What this cannot see: a parameter set that changed in the gap. The slices are
//! then delivered with the old set of the same id in force, and decode wrongly
//! until the next set arrives.
//!
//! The marker counts as evidence only once the stream has set it, and no longer
//! once a unit was seen to end without it or to go on after it (RFC 6184 §5.1
//! forbids relying on it).
//!
//! The first packet of a source has no predecessor, so nothing shows a loss
//! before it ([`UnitHead::First`]). Its unit is discarded when it opens with a
//! slice and none of its slices is the picture's first; it is delivered without a
//! report otherwise. One that opens with a delimiter, a parameter set or SEI lost
//! no slice in front of it: those go before all slices of a picture (ITU-T H.264
//! §7.4.1.2.3, H.265 §7.4.2.4.4).
//!
//! # Field pictures
//!
//! An H.264 sender may put both fields of a frame in one unit, under one
//! timestamp and marker, and a delimiter in front of each. When the first field
//! is lost the second looks like a picture of its own, delimiter and first slice
//! included. So where a stream has units of two pictures, a unit with an unproven
//! or a delimited start that holds one picture is delivered only if that picture
//! is a frame. Telling a frame from a field takes the parameter sets:
//! `transmux`'s depacketiser has them. The whole-buffer readers here do not, look
//! for units of two pictures in the whole input, and discard any such unit when
//! they find one.
//!
//! # Arbitrary slice order
//!
//! An H.264 Baseline stream may send a picture's slices in any order, so a first
//! slice that is not the picture's first is no proof of loss there. Without a
//! loss nothing is discarded: a unit is judged by its slices only after a gap or
//! at the start of a source, and at the start one picture's first slice anywhere
//! in the unit is enough, or something that goes before slices in front. After a
//! gap, a unit with an unproven start whose first slice is another one is
//! discarded, whole or not.

/// What a packet's payload says about its place in its access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UnitStart {
    /// Nothing of the unit precedes this payload.
    Opens,
    /// The payload can be a unit's first, and can also follow another.
    MayOpen,
    /// Something of the unit precedes this payload.
    Continues,
}

impl UnitStart {
    /// A short, stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Opens => "opens the unit",
            Self::MayOpen => "may open the unit",
            Self::Continues => "continues the unit",
        }
    }
}

broadcast_core::impl_spec_display!(UnitStart);

/// What is known about the start of the access unit a packet belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UnitHead {
    /// Nothing before the packet is missing from the unit.
    Whole,
    /// The unit is the source's first: a loss before it would leave no trace.
    First,
    /// Packets were lost before this one, and an access unit delimiter opens it:
    /// nothing before it is missing, unless it is the second of two fields in one
    /// unit.
    Delimited,
    /// Packets were lost before this one and may have been of this unit.
    Unproven,
    /// The unit is known to lack something before the packet.
    Lost,
}

impl UnitHead {
    /// A short, stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Whole => "whole",
            Self::First => "first of its source",
            Self::Delimited => "delimited",
            Self::Unproven => "unproven",
            Self::Lost => "lost",
        }
    }
}

broadcast_core::impl_spec_display!(UnitHead);

#[derive(Debug, Clone, Copy)]
struct Loss {
    packets: u16,
    last_ended_unit: Option<bool>,
}

/// The access-unit boundaries of one RTP source, fed its packets in sequence
/// order and every gap between them. See the [module documentation](self) for
/// the rule it applies.
#[derive(Debug, Clone, Default)]
pub struct UnitBoundaries {
    started: bool,
    first_unit_ended: bool,
    open: Option<u32>,
    last_ended: Option<u32>,
    marker_seen: bool,
    marker_contradicted: bool,
    loss: Option<Loss>,
    judged: Option<UnitHead>,
}

impl UnitBoundaries {
    /// The state before a source's first packet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The state before packets whose first unit another reader has judged.
    #[must_use]
    pub fn resuming(head: UnitHead) -> Self {
        Self {
            judged: Some(head),
            ..Self::default()
        }
    }

    /// Note that `packets` packets are missing before the next one. Losses add up
    /// until a packet that carries media is [`received`](Self::received).
    ///
    /// `last_ended_unit` is the marker bit of the last missing packet where it
    /// is known, for a packet that arrived but could not be used.
    pub fn lost(&mut self, packets: u16, last_ended_unit: Option<bool>) {
        self.first_unit_ended = true;
        let before = self.loss.map_or(0, |loss| loss.packets);
        self.loss = Some(Loss {
            packets: before.saturating_add(packets),
            last_ended_unit,
        });
    }

    /// Note the next packet that carries media, and return what is known of the
    /// start of its unit. For a packet that follows another of its unit in
    /// sequence that is [`UnitHead::Whole`]: the answer that counts for a unit is
    /// its first packet's.
    #[must_use]
    pub fn received(&mut self, timestamp: u32, marker: bool, start: UnitStart) -> UnitHead {
        let loss = self.loss.take();
        let judged = self.judged.take();
        let head = match loss {
            Some(loss) => self.head_after(loss, timestamp, start),
            None if self.started => UnitHead::Whole,
            None => match judged {
                Some(head) => head,
                None if start == UnitStart::Continues => UnitHead::Lost,
                None => UnitHead::First,
            },
        };
        if loss.is_none() {
            let ended_unmarked = self.open.is_some_and(|open| open != timestamp);
            let went_on = self.open.is_none() && self.last_ended == Some(timestamp);
            self.marker_contradicted |= ended_unmarked || went_on;
            self.first_unit_ended |= ended_unmarked;
        }
        self.started = true;
        self.marker_seen |= marker;
        self.first_unit_ended |= marker;
        self.open = (!marker).then_some(timestamp);
        self.last_ended = marker.then_some(timestamp);
        head
    }

    /// Whether the open unit is known to lack its end when the stream stops
    /// here: the stream marks its unit ends and this one has not been marked.
    #[must_use]
    pub fn end_is_missing(&self) -> bool {
        self.open.is_some() && self.marks_ends() == Some(true)
    }

    /// Whether the source sets the marker on the last packet of each unit; `None`
    /// while it has not shown either.
    #[must_use]
    pub const fn marks_ends(&self) -> Option<bool> {
        if self.marker_contradicted {
            Some(false)
        } else if self.marker_seen {
            Some(true)
        } else {
            None
        }
    }

    /// Whether a late packet from before the first one received shows that the
    /// open unit lacks part of its start: it is of the same unit, and that unit is
    /// still the source's first.
    #[must_use]
    pub fn predates_first_unit(&self, timestamp: u32, marker: bool) -> bool {
        !self.first_unit_ended && !marker && self.open == Some(timestamp)
    }

    fn head_after(&self, loss: Loss, timestamp: u32, start: UnitStart) -> UnitHead {
        if self.open == Some(timestamp) || start == UnitStart::Continues {
            return UnitHead::Lost;
        }
        let whole = loss.last_ended_unit.unwrap_or_else(|| {
            self.open.is_some() && loss.packets == 1 && self.marks_ends() == Some(true)
        });
        if whole {
            UnitHead::Whole
        } else if start == UnitStart::Opens {
            UnitHead::Delimited
        } else {
            UnitHead::Unproven
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    const A: u32 = 100;
    const B: u32 = 200;
    const C: u32 = 300;

    /// A source whose first unit was marked, with a packet of unit `B` in hand.
    fn marked_and_open() -> UnitBoundaries {
        let mut b = UnitBoundaries::new();
        assert_eq!(b.received(A, true, UnitStart::MayOpen), UnitHead::First);
        assert_eq!(b.received(B, false, UnitStart::MayOpen), UnitHead::Whole);
        b
    }

    #[test]
    fn one_packet_lost_from_an_open_unit_spares_the_next() {
        let mut b = marked_and_open();
        b.lost(1, None);
        assert_eq!(b.received(C, true, UnitStart::MayOpen), UnitHead::Whole);
    }

    #[test]
    fn a_loss_that_may_reach_the_next_unit_leaves_its_start_unproven() {
        let mut two = marked_and_open();
        two.lost(2, None);
        assert_eq!(
            two.received(C, true, UnitStart::MayOpen),
            UnitHead::Unproven
        );

        let mut between_units = UnitBoundaries::new();
        let _ = between_units.received(A, true, UnitStart::MayOpen);
        between_units.lost(1, None);
        let head = between_units.received(B, true, UnitStart::MayOpen);
        assert_eq!(head, UnitHead::Unproven);

        let mut inside = marked_and_open();
        inside.lost(1, None);
        let same = inside.received(B, true, UnitStart::Opens);
        assert_eq!(same, UnitHead::Lost, "the same unit");
    }

    #[test]
    fn the_payload_and_a_readable_lost_marker_decide_before_the_count() {
        for (packets, ended, start, head) in [
            (2, None, UnitStart::Opens, UnitHead::Delimited),
            (2, Some(false), UnitStart::Opens, UnitHead::Delimited),
            (2, Some(true), UnitStart::MayOpen, UnitHead::Whole),
            (1, Some(false), UnitStart::MayOpen, UnitHead::Unproven),
            (1, None, UnitStart::Continues, UnitHead::Lost),
            (1, Some(true), UnitStart::Continues, UnitHead::Lost),
        ] {
            let mut b = marked_and_open();
            b.lost(packets, ended);
            assert_eq!(
                b.received(C, true, start),
                head,
                "{packets} {ended:?} {start}"
            );
        }
    }

    #[test]
    fn the_marker_is_no_evidence_before_it_is_seen_or_after_it_is_contradicted() {
        let one_lost_spares_the_next = |mut b: UnitBoundaries| {
            let _ = b.received(B, false, UnitStart::MayOpen);
            let trusted = b.end_is_missing();
            b.lost(1, None);
            let head = b.received(C, false, UnitStart::MayOpen);
            assert_eq!(head == UnitHead::Whole, trusted);
            trusted
        };
        let mut marked = UnitBoundaries::new();
        let _ = marked.received(A, true, UnitStart::MayOpen);
        assert!(one_lost_spares_the_next(marked.clone()));

        assert!(!one_lost_spares_the_next(UnitBoundaries::new()));

        let mut went_on = marked.clone();
        let _ = went_on.received(A, true, UnitStart::MayOpen);
        assert!(!one_lost_spares_the_next(went_on));

        let mut ended_unmarked = marked;
        let _ = ended_unmarked.received(50, false, UnitStart::MayOpen);
        assert!(!one_lost_spares_the_next(ended_unmarked));
    }

    #[test]
    fn a_loss_is_not_a_contradiction_of_the_marker() {
        let mut b = marked_and_open();
        b.lost(1, None);
        let _ = b.received(C, false, UnitStart::MayOpen);
        assert!(b.end_is_missing());
    }

    #[test]
    fn a_first_packet_is_a_start_unless_it_says_otherwise() {
        for (start, head) in [
            (UnitStart::Opens, UnitHead::First),
            (UnitStart::MayOpen, UnitHead::First),
            (UnitStart::Continues, UnitHead::Lost),
        ] {
            assert_eq!(UnitBoundaries::new().received(A, false, start), head);
        }
        let mut b = UnitBoundaries::new();
        let _ = b.received(A, false, UnitStart::MayOpen);
        let second = b.received(A, true, UnitStart::Continues);
        assert_eq!(second, UnitHead::Whole);
    }

    #[test]
    fn losses_add_up_until_media_arrives() {
        let mut b = marked_and_open();
        b.lost(1, None);
        b.lost(1, None);
        let head = b.received(C, true, UnitStart::MayOpen);
        assert_eq!(head, UnitHead::Unproven);

        let mut b = marked_and_open();
        b.lost(u16::MAX, Some(false));
        b.lost(1, Some(true));
        let head = b.received(C, false, UnitStart::MayOpen);
        assert_eq!(head, UnitHead::Whole, "the last one ended its unit");
        b.lost(1, None);
        let next = b.received(A, false, UnitStart::MayOpen);
        assert_eq!(next, UnitHead::Whole, "counted from the last media packet");
    }

    #[test]
    fn a_judged_start_counts_for_the_first_packet_only() {
        let mut b = UnitBoundaries::resuming(UnitHead::Unproven);
        let first = b.received(A, true, UnitStart::Continues);
        assert_eq!(first, UnitHead::Unproven);
        assert_eq!(b.received(B, true, UnitStart::MayOpen), UnitHead::Whole);
    }

    #[test]
    fn a_late_packet_beheads_only_the_first_unit_and_only_while_it_is_open() {
        let mut b = UnitBoundaries::new();
        assert!(!b.predates_first_unit(A, false));
        let _ = b.received(A, false, UnitStart::MayOpen);
        assert!(b.predates_first_unit(A, false));
        assert!(!b.predates_first_unit(A, true), "it ended another unit");
        assert!(!b.predates_first_unit(B, false), "it is of another unit");
        let mut lossy = b.clone();
        lossy.lost(1, None);
        assert!(!lossy.predates_first_unit(A, false));
        let _ = b.received(B, false, UnitStart::MayOpen);
        assert!(!b.predates_first_unit(B, false));
    }

    #[test]
    fn labels() {
        assert_eq!(UnitStart::Opens.to_string(), "opens the unit");
        assert_eq!(UnitStart::MayOpen.to_string(), "may open the unit");
        assert_eq!(UnitStart::Continues.to_string(), "continues the unit");
        assert_eq!(UnitHead::Whole.to_string(), "whole");
        assert_eq!(UnitHead::First.to_string(), "first of its source");
        assert_eq!(UnitHead::Delimited.to_string(), "delimited");
        assert_eq!(UnitHead::Unproven.to_string(), "unproven");
        assert_eq!(UnitHead::Lost.to_string(), "lost");
    }
}
