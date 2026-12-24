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
