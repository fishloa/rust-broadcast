//! Bonding: one RTP stream carried over several network connections, either
//! split between them to add their capacity or replicated on each for
//! reliability (VSF TR-06-1:2020 §5.4, the capability the `B` and `E` flags
//! of a Main Profile keep-alive announce, TR-06-2:2024 §5.6.3). The receiver
//! re-aggregates the packets of every connection into one buffer by RTP
//! sequence number; replicated copies carry the same sequence number and
//! timestamp, so the second copy is a duplicate.
//!
//! [`Aggregator`] is that buffer, over `rtp_packet::ReorderBuffer`: it
//! releases packets in sequence order, drops duplicates, and holds at most
//! the caller's number of packets ahead of a hole. How long to wait for a
//! hole is the caller's ([`Aggregator::give_up`]); how a sender spreads
//! packets across connections is the sender's, as §5.4 leaves it.

use alloc::collections::VecDeque;

use broadcast_core::Profile;
use rtp_packet::{ReorderBuffer, Skipped};

/// Embedded: 256 packets held ahead of a hole, about 2 s of a 1.5 Mbit/s
/// stream of 1 316-byte payloads.
const MAX_HELD_EMBEDDED: usize = 256;
/// Device: 1 024 packets held ahead of a hole.
const MAX_HELD_DEVICE: usize = 1024;
/// Server: 8 192 packets held ahead of a hole, over 2 s of 40 Mbit/s.
const MAX_HELD_SERVER: usize = 8192;
/// Headend: 32 768 packets held ahead of a hole, half the 16-bit sequence
/// space, the most a signed sequence distance can tell apart.
const MAX_HELD_HEADEND: usize = 32768;

/// How much an [`Aggregator`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BondingBounds {
    /// Packets held ahead of a hole before the hole is given up.
    pub max_held: usize,
}

impl BondingBounds {
    /// The preset of `profile`.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            max_held: profile.select(
                MAX_HELD_EMBEDDED,
                MAX_HELD_DEVICE,
                MAX_HELD_SERVER,
                MAX_HELD_HEADEND,
            ),
        }
    }

    /// These bounds holding at most `max_held` packets.
    #[must_use]
    pub const fn with_max_held(mut self, max_held: usize) -> Self {
        self.max_held = max_held;
        self
    }
}

/// What [`Aggregator::feed`] did with a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fed {
    /// It was next in sequence and is ready, with any packets it released.
    Released,
    /// It is ahead of a hole and is held.
    Held,
    /// A copy of it is already held.
    Duplicate,
    /// It is behind the next expected packet: a copy already released, or
    /// one given up on.
    Stale,
}

impl Fed {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Released => "released",
            Self::Held => "held",
            Self::Duplicate => "duplicate",
            Self::Stale => "stale",
        }
    }
}

broadcast_core::impl_spec_display!(Fed);

/// The receiver's one buffer for the packets of every connection of a
/// bonded stream (TR-06-1 §5.4).
#[derive(Debug, Clone)]
pub struct Aggregator<T> {
    buffer: ReorderBuffer<T>,
    started: bool,
    bounds: BondingBounds,
    ready: VecDeque<T>,
    skipped: VecDeque<Skipped>,
}

impl<T> Aggregator<T> {
    /// An empty aggregator; the first packet fed starts the sequence.
    #[must_use]
    pub fn new(bounds: BondingBounds) -> Self {
        Self {
            buffer: ReorderBuffer::new(),
            started: false,
            bounds,
            ready: VecDeque::new(),
            skipped: VecDeque::new(),
        }
    }

    /// Feed the packet numbered `seq`, from any connection.
    pub fn feed(&mut self, seq: u16, item: T) -> Fed {
        if !self.started {
            self.buffer.restart(seq);
            self.started = true;
        }
        let distance = self.buffer.distance(seq);
        if distance < 0 {
            return Fed::Stale;
        }
        if distance == 0 {
            self.ready.push_back(item);
            self.buffer.advance();
            self.release();
            return Fed::Released;
        }
        if self.buffer.holds(distance) {
            return Fed::Duplicate;
        }
        self.buffer.hold(distance, item);
        if self.buffer.held_len() > self.bounds.max_held {
            self.give_up();
        }
        Fed::Held
    }

    fn release(&mut self) {
        let ready = &mut self.ready;
        self.buffer.drain(|item| ready.push_back(item));
    }

    /// Give up on the hole in front of the packets held, releasing them up
    /// to the next hole. Returns what was given up, if anything was held.
    pub fn give_up(&mut self) -> Option<Skipped> {
        let (first, _) = self.buffer.first_held()?;
        let skipped = self.buffer.skip_to(first);
        self.release();
        self.skipped.push_back(skipped);
        Some(skipped)
    }

    /// The next packet in sequence order.
    pub fn next_output(&mut self) -> Option<T> {
        self.ready.pop_front()
    }

    /// The holes given up since the last call, oldest first.
    pub fn take_skipped(&mut self) -> impl Iterator<Item = Skipped> + '_ {
        self.skipped.drain(..)
    }

    /// Packets held ahead of a hole.
    #[must_use]
    pub fn held_len(&self) -> usize {
        self.buffer.held_len()
    }

    /// The sequence number expected next.
    #[must_use]
    pub fn expected(&self) -> u16 {
        self.buffer.expected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn bounds(max_held: usize) -> BondingBounds {
        BondingBounds::for_profile(Profile::Embedded).with_max_held(max_held)
    }

    fn drain(a: &mut Aggregator<u16>) -> Vec<u16> {
        core::iter::from_fn(|| a.next_output()).collect()
    }

    #[test]
    fn replicated_copies_are_released_once() {
        let mut a = Aggregator::new(bounds(16));
        for seq in 0..4u16 {
            assert_eq!(a.feed(seq, seq), Fed::Released);
            assert_eq!(a.feed(seq, seq), Fed::Stale);
        }
        assert_eq!(drain(&mut a), [0, 1, 2, 3]);
    }

    #[test]
    fn split_paths_merge_in_order_and_holds_deduplicate() {
        let mut a = Aggregator::new(bounds(16));
        assert_eq!(a.feed(10, 10), Fed::Released);
        assert_eq!(a.feed(12, 12), Fed::Held);
        assert_eq!(a.feed(12, 12), Fed::Duplicate);
        assert_eq!(a.held_len(), 1);
        assert_eq!(a.feed(11, 11), Fed::Released);
        assert_eq!(drain(&mut a), [10, 11, 12]);
        assert_eq!(a.expected(), 13);
    }

    #[test]
    fn a_hole_is_given_up_by_the_caller_or_the_bound() {
        let mut a = Aggregator::new(bounds(2));
        a.feed(0, 0);
        a.feed(2, 2);
        let s = a.give_up().unwrap();
        assert_eq!((s.from_seq, s.to_seq, s.lost()), (1, 2, 1));
        assert!(a.give_up().is_none());
        a.feed(4, 4);
        a.feed(5, 5);
        assert_eq!(a.held_len(), 2);
        a.feed(6, 6);
        assert_eq!(a.held_len(), 0);
        assert_eq!(drain(&mut a), [0, 2, 4, 5, 6]);
        assert_eq!(a.take_skipped().count(), 2);
        assert_eq!(a.feed(3, 3), Fed::Stale);
    }

    #[test]
    fn the_sequence_wraps() {
        let mut a = Aggregator::new(bounds(4));
        a.feed(u16::MAX, 1);
        assert_eq!(a.feed(1, 3), Fed::Held);
        assert_eq!(a.feed(0, 2), Fed::Released);
        assert_eq!(drain(&mut a), [1, 2, 3]);
    }

    #[test]
    fn presets_grow_with_the_profile_and_label() {
        let held: Vec<usize> = Profile::ALL
            .iter()
            .map(|p| BondingBounds::for_profile(*p).max_held)
            .collect();
        assert!(held.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(alloc::format!("{}", Fed::Duplicate), "duplicate");
        assert_eq!(Fed::Released.name(), "released");
        assert_eq!(Fed::Held.name(), "held");
        assert_eq!(Fed::Stale.name(), "stale");
    }
}
