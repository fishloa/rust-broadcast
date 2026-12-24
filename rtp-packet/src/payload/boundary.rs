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
//! is **damaged**: it lost its rest, or at least cannot be shown whole. The
//! unit of the next packet is
//!
//! - **damaged** when that packet continues the open unit (same timestamp) or
//!   says itself that it is not a unit's first ([`UnitStart::Continues`]);
//! - **whole** when the packet opens a unit by definition
//!   ([`UnitStart::Opens`]); when the last lost packet is known to have ended
//!   its unit; or when exactly one packet was lost while a unit was open, in a
//!   stream seen to mark its unit ends: the lost packet is then the open unit's
//!   last one, so nothing of the next unit is missing;
//! - **unknown** otherwise. Two or more packets lost across a boundary may all
//!   belong to the earlier unit or may include the next unit's first packet,
//!   and a packet lost between two units may be a whole unit or the next one's
//!   first packet; a picture without its parameter sets looks complete.
//!
//! A unit is delivered only when it is known whole; the other two are reported.
//!
//! The marker counts as evidence only once the stream has set it, and no longer
//! once a unit was seen to end without it or to go on after it (RFC 6184 §5.1
//! forbids relying on it).
//!
//! The first packet of a source has no predecessor, so nothing shows a loss
//! before it. Its unit is taken as whole unless the packet itself says it is
//! not a first one; a unit whose lost first packet held only parameter sets
//! cannot be told from one sent without them.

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
}

impl UnitBoundaries {
    /// The state before a source's first packet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Note that `packets` packets are missing before the next one.
    ///
    /// `last_ended_unit` is the marker bit of the last missing packet where it
    /// is known, for a packet that arrived but could not be used.
    pub fn lost(&mut self, packets: u16, last_ended_unit: Option<bool>) {
        self.first_unit_ended = true;
        self.loss = Some(Loss {
            packets,
            last_ended_unit,
        });
    }

    /// Note the next packet that carries media. `true` when the start of its
    /// access unit is lost or may be: that unit must not be delivered as whole.
    #[must_use]
    pub fn received(&mut self, timestamp: u32, marker: bool, start: UnitStart) -> bool {
        let loss = self.loss.take();
        let whole = match loss {
            Some(loss) => self.whole_after(loss, timestamp, start),
            None => self.started || start != UnitStart::Continues,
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
        !whole
    }

    /// Whether the open unit is known to lack its end when the stream stops
    /// here: the stream marks its unit ends and this one has not been marked.
    #[must_use]
    pub fn end_is_missing(&self) -> bool {
        self.open.is_some() && self.marks_ends()
    }

    /// Whether a late packet from before the first one received shows that the
    /// open unit lacks its start: it is of the same unit, and that unit is
    /// still the source's first.
    #[must_use]
    pub fn predates_first_unit(&self, timestamp: u32, marker: bool) -> bool {
        !self.first_unit_ended && !marker && self.open == Some(timestamp)
    }

    fn marks_ends(&self) -> bool {
        self.marker_seen && !self.marker_contradicted
    }

    fn whole_after(&self, loss: Loss, timestamp: u32, start: UnitStart) -> bool {
        if self.open == Some(timestamp) {
            return false;
        }
        match (start, loss.last_ended_unit) {
            (UnitStart::Continues, _) => false,
            (UnitStart::Opens, _) => true,
            (UnitStart::MayOpen, Some(ended)) => ended,
            (UnitStart::MayOpen, None) => {
                self.open.is_some() && loss.packets == 1 && self.marks_ends()
            }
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
        assert!(!b.received(A, true, UnitStart::MayOpen));
        assert!(!b.received(B, false, UnitStart::MayOpen));
        b
    }

    #[test]
    fn one_packet_lost_from_an_open_unit_spares_the_next() {
        let mut b = marked_and_open();
        b.lost(1, None);
        assert!(!b.received(C, true, UnitStart::MayOpen));
    }

    #[test]
    fn a_loss_that_may_reach_the_next_unit_condemns_it() {
        let mut two = marked_and_open();
        two.lost(2, None);
        assert!(two.received(C, true, UnitStart::MayOpen));

        let mut between_units = UnitBoundaries::new();
        assert!(!between_units.received(A, true, UnitStart::MayOpen));
        between_units.lost(1, None);
        assert!(between_units.received(B, true, UnitStart::MayOpen));

        let mut inside = marked_and_open();
        inside.lost(1, None);
        assert!(inside.received(B, true, UnitStart::Opens), "the same unit");
    }

    #[test]
    fn the_payload_and_a_readable_lost_marker_decide_before_the_count() {
        for (packets, ended, start, headless) in [
            (2, None, UnitStart::Opens, false),
            (2, Some(false), UnitStart::Opens, false),
            (2, Some(true), UnitStart::MayOpen, false),
            (1, Some(false), UnitStart::MayOpen, true),
            (1, None, UnitStart::Continues, true),
            (1, Some(true), UnitStart::Continues, true),
        ] {
            let mut b = marked_and_open();
            b.lost(packets, ended);
            assert_eq!(
                b.received(C, true, start),
                headless,
                "{packets} {ended:?} {start}"
            );
        }
    }

    #[test]
    fn the_marker_is_no_evidence_before_it_is_seen_or_after_it_is_contradicted() {
        let one_lost_spares_the_next = |mut b: UnitBoundaries| {
            assert!(!b.received(B, false, UnitStart::MayOpen));
            let trusted = b.end_is_missing();
            b.lost(1, None);
            assert_eq!(!b.received(C, false, UnitStart::MayOpen), trusted);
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
        for (start, headless) in [
            (UnitStart::Opens, false),
            (UnitStart::MayOpen, false),
            (UnitStart::Continues, true),
        ] {
            assert_eq!(UnitBoundaries::new().received(A, false, start), headless);
        }
        let mut b = UnitBoundaries::new();
        let _ = b.received(A, false, UnitStart::MayOpen);
        assert!(!b.received(A, true, UnitStart::Continues), "the second one");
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
    fn unit_start_labels() {
        assert_eq!(UnitStart::Opens.to_string(), "opens the unit");
        assert_eq!(UnitStart::MayOpen.to_string(), "may open the unit");
        assert_eq!(UnitStart::Continues.to_string(), "continues the unit");
    }
}
