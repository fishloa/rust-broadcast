//! Which RTP source a stream follows: the one place that decides whether a
//! packet of another SSRC is a stray or a restart (RFC 3550 §8.2, §A.1).
//!
//! A packet of an SSRC the stream is not following looks the same whether it is
//! a stray (another sender, a loop, a collision) or the first packet of a source
//! that restarted. §A.1 puts a new source on probation: it is not valid until
//! `MIN_SEQUENTIAL` packets arrived in sequence. This selector does that and
//! keeps the followed source untouched meanwhile, so a stray packet changes
//! nothing about it.
//!
//! - A packet of the followed source clears any source on probation: the old one
//!   is still sending, so what is on probation did not take its place.
//! - A packet of any other source is held. It is the candidate's next packet when
//!   it is the same SSRC and the next sequence number; otherwise the candidate
//!   starts again from this packet. A different SSRC replaces the candidate.
//! - After the caller's number of consecutive packets the candidate takes over,
//!   and everything held for it is handed back in order: a restart costs no
//!   packet, only the wait for the last of them.
//!
//! The selector holds at most that many items, whatever the number of sources.
//! It reads no clock and reads no packet but the SSRC and sequence number the
//! caller names.

use alloc::vec::Vec;
use core::num::NonZeroU8;

#[derive(Debug, Clone)]
struct Candidate<T> {
    ssrc: u32,
    last_seq: u16,
    held: Vec<T>,
}

/// The decision about one packet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admit<T> {
    /// The first packet of the stream, or the first after the followed source
    /// said goodbye ([`SourceSelector::bye`]): follow its source.
    First,
    /// A packet of the source being followed.
    Current,
    /// A packet of another source, held while it is on probation.
    Held,
    /// A source proved itself and takes over. Its held packets, this one last,
    /// in sequence order.
    Switch(Vec<T>),
}

/// Follows one SSRC and puts any other on probation before it takes over.
#[derive(Debug, Clone)]
pub struct SourceSelector<T> {
    probation: NonZeroU8,
    current: Option<u32>,
    candidate: Option<Candidate<T>>,
}

impl<T> SourceSelector<T> {
    /// A selector that adopts another source after `probation` consecutive
    /// packets of it (RFC 3550 §A.1 names `MIN_SEQUENTIAL`, 2, for the number;
    /// the caller states its own). One adopts a new source at its first packet.
    #[must_use]
    pub const fn new(probation: NonZeroU8) -> Self {
        Self {
            probation,
            current: None,
            candidate: None,
        }
    }

    /// The SSRC being followed.
    #[must_use]
    pub const fn current(&self) -> Option<u32> {
        self.current
    }

    /// How many packets the source on probation has sent in sequence.
    #[must_use]
    pub fn on_probation(&self) -> usize {
        self.candidate.as_ref().map_or(0, |c| c.held.len())
    }

    /// Forget every source: the next packet is the stream's first.
    pub fn reset(&mut self) {
        self.current = None;
        self.candidate = None;
    }

    /// An RTCP BYE for `ssrc` was received (RFC 3550 §6.3.7): the followed source
    /// has left, and the next packet of any source takes its place; a source on
    /// probation that left is forgotten.
    pub fn bye(&mut self, ssrc: u32) {
        if self.current == Some(ssrc) {
            self.current = None;
            self.candidate = None;
        } else if self.candidate.as_ref().is_some_and(|c| c.ssrc == ssrc) {
            self.candidate = None;
        }
    }

    /// Decide about the packet of `ssrc` with sequence number `seq`. `item` makes
    /// what is kept of the packet and runs only when the packet is held.
    pub fn admit(&mut self, ssrc: u32, seq: u16, item: impl FnOnce() -> T) -> Admit<T> {
        let Some(current) = self.current else {
            self.current = Some(ssrc);
            self.candidate = None;
            return Admit::First;
        };
        if current == ssrc {
            self.candidate = None;
            return Admit::Current;
        }
        let next = match self.candidate.take() {
            Some(mut candidate)
                if candidate.ssrc == ssrc && candidate.last_seq.wrapping_add(1) == seq =>
            {
                candidate.last_seq = seq;
                candidate.held.push(item());
                candidate
            }
            _ => Candidate {
                ssrc,
                last_seq: seq,
                held: alloc::vec![item()],
            },
        };
        if next.held.len() < usize::from(self.probation.get()) {
            self.candidate = Some(next);
            return Admit::Held;
        }
        self.current = Some(ssrc);
        Admit::Switch(next.held)
    }
}
