//! The RTP reorder buffer: packets held while a hole in the sequence numbers
//! waits to fill, released in order, with a gap skipped when the caller gives
//! up on it (RFC 3550 §5.1: the sequence number increments by one per packet).
//!
//! The buffer owns only the sequence arithmetic: the next sequence number
//! expected, an extended (non-wrapping) count of packets accounted for, and
//! the packets held ahead of the hole, keyed by that count. Every policy stays
//! with the caller: when to wait and for how long, how many packets or bytes
//! to hold, which source to follow and when a new one is trusted (RFC 3550
//! §A.1's [`SeqValidity`](crate::SeqValidity)), and what a skipped run is
//! reported as.

use alloc::collections::BTreeMap;

use crate::seq::SEQ_SPACE;

/// What [`ReorderBuffer::skip_to`] gave up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skipped {
    /// The extended count of the first packet that was skipped.
    pub from_ext: u64,
    /// The extended count of the packet the buffer now expects.
    pub to_ext: u64,
    /// The sequence number of the first skipped packet.
    pub from_seq: u16,
    /// The sequence number the buffer now expects.
    pub to_seq: u16,
}

impl Skipped {
    /// How many packets the skip gave up on.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.to_ext - self.from_ext
    }
}

/// A reorder buffer holding items of type `T`, each stored against the
/// sequence number of the packet it came from.
#[derive(Debug, Clone)]
pub struct ReorderBuffer<T> {
    next_seq: u16,
    next_ext: u64,
    held: BTreeMap<u64, T>,
}

impl<T> Default for ReorderBuffer<T> {
    fn default() -> Self {
        Self {
            next_seq: 0,
            next_ext: 0,
            held: BTreeMap::new(),
        }
    }
}

impl<T> ReorderBuffer<T> {
    /// An empty buffer expecting sequence number 0.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget everything held and expect `seq` next, counting from zero.
    #[inline]
    pub fn restart(&mut self, seq: u16) {
        self.held.clear();
        self.next_seq = seq;
        self.next_ext = 0;
    }

    /// Forget everything held, keeping the expected sequence number.
    #[inline]
    pub fn clear_held(&mut self) {
        self.held.clear();
    }

    /// Expect `seq` next, leaving what is held and the extended count alone.
    #[inline]
    pub fn set_expected(&mut self, seq: u16) {
        self.next_seq = seq;
    }

    /// The sequence number expected next.
    #[must_use]
    #[inline]
    pub fn expected(&self) -> u16 {
        self.next_seq
    }

    /// The extended count of the packet expected next.
    #[must_use]
    #[inline]
    pub fn expected_ext(&self) -> u64 {
        self.next_ext
    }

    /// How far `seq` lies ahead of the expected one, negative when behind
    /// (RFC 3550 §A.1's signed 16-bit wrapping distance; exactly half the
    /// space away counts as ahead, as everywhere in `broadcast_common::modular`).
    #[must_use]
    #[inline]
    pub fn distance(&self, seq: u16) -> i64 {
        SEQ_SPACE.signed(u64::from(self.next_seq), u64::from(seq))
    }

    /// Account for the expected packet having been delivered.
    #[inline]
    pub fn advance(&mut self) {
        self.next_ext = self.next_ext.saturating_add(1);
        self.next_seq = SEQ_SPACE.add(u64::from(self.next_seq), 1) as u16;
    }

    /// Whether the packet `distance` ahead of the expected one is already held.
    #[must_use]
    #[inline]
    pub fn holds(&self, distance: i64) -> bool {
        self.held.contains_key(&self.ext_ahead(distance))
    }

    /// Hold `item` for the packet `distance` ahead of the expected one
    /// ([`distance`](Self::distance), positive), replacing a duplicate. A
    /// packet at or behind the expected one is late or a duplicate of one
    /// already delivered and is not held.
    #[inline]
    pub fn hold(&mut self, distance: i64, item: T) {
        if distance <= 0 {
            return;
        }
        let ext = self.ext_ahead(distance);
        self.held.insert(ext, item);
    }

    /// Release, through `release`, the held items that are now consecutive
    /// with the expected packet, advancing past each.
    #[inline]
    pub fn drain(&mut self, mut release: impl FnMut(T)) {
        while let Some(entry) = self.held.first_entry() {
            if *entry.key() != self.next_ext {
                break;
            }
            release(entry.remove());
            self.advance();
        }
    }

    /// Give up on the packets before the extended count `ext`, expecting that
    /// one next. A held packet before `ext` is given up with the rest, so
    /// [`drain`](Self::drain) never stops on it.
    #[inline]
    pub fn skip_to(&mut self, ext: u64) -> Skipped {
        let from_ext = self.next_ext;
        let from_seq = self.next_seq;
        let gap = ext.saturating_sub(self.next_ext);
        self.next_ext = ext.max(self.next_ext);
        self.held = self.held.split_off(&self.next_ext);
        self.next_seq = SEQ_SPACE.add(u64::from(self.next_seq), gap) as u16;
        Skipped {
            from_ext,
            to_ext: self.next_ext,
            from_seq,
            to_seq: self.next_seq,
        }
    }

    /// The extended count and item of the held packet nearest the expected
    /// one.
    #[must_use]
    #[inline]
    pub fn first_held(&self) -> Option<(u64, &T)> {
        self.held.first_key_value().map(|(&ext, item)| (ext, item))
    }

    /// The item held for the packet with extended count `ext`, if any.
    #[must_use]
    #[inline]
    pub fn get(&self, ext: u64) -> Option<&T> {
        self.held.get(&ext)
    }

    /// The held items, nearest the expected packet first.
    #[inline]
    pub fn held(&self) -> impl Iterator<Item = &T> {
        self.held.values()
    }

    /// How many packets are held.
    #[must_use]
    #[inline]
    pub fn held_len(&self) -> usize {
        self.held.len()
    }

    /// The extended count of the packet `distance` ahead of the expected one.
    #[must_use]
    #[inline]
    pub fn ext_ahead(&self, distance: i64) -> u64 {
        self.next_ext
            .saturating_add(u64::try_from(distance).unwrap_or(0))
    }
}
