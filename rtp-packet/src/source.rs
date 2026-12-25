//! Which RTP source a stream follows: the one place that decides whether a
//! packet of another SSRC is a stray, a second sender or a restart (RFC 3550
//! §8.2, §A.1).
//!
//! One packet of an SSRC the stream is not following looks the same whether it
//! is a stray (another sender, a loop, a collision) or the first packet of a
//! source that restarted. §A.1 puts a new source on probation, each source on
//! its own. This selector does that and leaves the followed source untouched
//! meanwhile.
//!
//! # The rule
//!
//! Every other source heard is a candidate: its packets are held, in sequence
//! order, a repeated one once. A candidate takes over when its packet arrives and
//!
//! - it has sent [`SourceLimits::probation`] different packets since the followed
//!   source's last one, within [`SourceLimits::sequence_window`] sequence numbers
//!   of each other: loss, reordering and duplicates do not start it over; and
//! - the followed source has been silent for the *quota*, counted in packets of
//!   other sources. The quota starts at the probation.
//!
//! **No stall.** When the followed source has been silent for
//! [`SourceLimits::silence`] packets of others and no candidate qualifies, the one
//! that sent most of them takes over, whatever its order. A stream therefore never
//! holds back more than `silence - 1` packets in a row.
//!
//! **Two senders at once.** A source that was left and comes back shows that both
//! are sending. Each such return doubles the quota, up to `silence`; `silence`
//! packets in a row of the followed source alone halve it. So a second full
//! stream on the port changes the source a few times at first (at most
//! `1 + log2(silence / probation)`) and after that only when the followed source
//! pauses for `silence` packets of the other, or when `silence` packets of the
//! followed source alone made the selector forget.
//!
//! **Goodbye.** [`SourceSelector::bye`] of the followed source changes nothing
//! about its own packets: stragglers are still delivered. It lets the next packet
//! of another source in without probation. A packet of the followed source after
//! it takes that back.
//!
//! # What is held, and what is discarded
//!
//! At most [`SourceLimits::candidates`] sources and
//! [`SourceLimits::held_packets`] packets of all of them together. What a source
//! had sent comes out, in sequence order, when it takes over. The rest is
//! discarded, and each discarded packet is counted in a [`Discarded`]: past either
//! bound, when a candidate has been quiet for `silence` packets of the followed
//! source, when its numbering jumps beyond §A.1's `MAX_DROPOUT` or
//! `MAX_MISORDER`, when it says goodbye, and at [`SourceSelector::finish`] or
//! [`SourceSelector::reset`]. A repeated packet is no loss and is not counted.
//!
//! At the end of a stream ([`SourceSelector::finish`]) a source heard only since the
//! followed one's last packet is taken, proven or not: nothing contradicts it any
//! more, and a restart just before the end would otherwise be lost. One that was
//! heard while the followed source was still sending is a second sender, and what
//! is held of it is discarded.
//!
//! The selector reads no clock, and nothing of a packet but the SSRC and sequence
//! number the caller names.

use alloc::vec::Vec;
use core::num::{NonZeroU8, NonZeroU16, NonZeroU32, NonZeroUsize};

use crate::seq::{MAX_DROPOUT, MAX_MISORDER, MIN_SEQUENTIAL, SEQ_SPACE};

/// Every profile: RFC 3550 §A.1's `MIN_SEQUENTIAL`.
const SOURCE_PROBATION: u8 = MIN_SEQUENTIAL;
/// Every profile: the packets of a new source may be this far apart, the
/// reorder depth of the RTP depacketiser's own presets.
const SOURCE_SEQUENCE_WINDOW: u16 = 16;
/// Every profile: a followed source, its successor and strays beside them.
const SOURCE_CANDIDATES: usize = 4;
/// Every profile: as many packets as [`SOURCE_SILENCE`], so a lone successor
/// loses nothing however long it waits.
const SOURCE_HELD_PACKETS: usize = 128;
/// Every profile: 128 packets, longer than an ordinary picture and about a
/// second of a 1.3 Mbit/s Transport Stream.
const SOURCE_SILENCE: u32 = 128;

/// What the quota is multiplied by when a source that was left comes back, and
/// divided by when the followed one has long been alone.
const QUOTA_STEP: u32 = 2;
/// The part of a source's packets that goes when the bound is reached: one in
/// this many.
const TRIMMED_PART: usize = 2;

/// The caller's bounds for a [`SourceSelector`], and what each one costs.
///
/// A bound is counted in packets, so the wait it means in seconds is the packets
/// divided by the packet rate of the source that is *sending* while the followed
/// one is silent. Pick `silence` from the longest wait a stream may stand:
/// `silence = seconds * packets per second`.
///
/// | packets per second | `silence` 128 | `silence` 32 |
/// |---|---|---|
/// | 1 (KLV, telemetry) | 128 s | 32 s |
/// | 10 | 12.8 s | 3.2 s |
/// | 25 (video, one packet a picture) | 5.1 s | 1.3 s |
/// | 47 (AAC, 48 kHz) | 2.7 s | 0.7 s |
/// | 1000 (a Transport Stream of 1.3 Mbit/s) | 0.13 s | 0.03 s |
///
/// **A plain restart** (a new SSRC where the old one stopped, no packet of the
/// old one heard after) is followed after its first [`probation`](Self::probation)
/// packets: one packet interval less than `probation` packets, whatever
/// `silence` is. **The longer wait applies** only when a source that was left
/// *comes back*, because both are then sending: the wait doubles at each such
/// return, from the probation up to `silence` packets, and halves for every
/// `silence` packets of the followed source in a row. A redundant sender that
/// takes over every few minutes therefore costs the probation at each change
/// when its runs are at least `silence` packets long. Sources that alternate
/// faster than that, within `silence` packets, wait `silence` packets at every
/// change. The memory of which sources were left holds the last
/// [`candidates`](Self::candidates) of them; an older one is a new source again.
///
/// **A flood of different SSRCs** cannot grow the memory past
/// [`candidates`](Self::candidates) sources and [`held_packets`](Self::held_packets)
/// packets (at most 64 KiB each), and every packet it costs is counted in a
/// [`Discarded`]. It can keep a real restart out for `silence` packets, no
/// longer: when more than `candidates` sources send between two packets of the
/// restart, the one with fewest packets is given up first, and that is the
/// restart. After `silence` packets the one that sent most is followed, which may
/// be one of the flood. Whoever can inject packets that way can do the same to
/// any receiver that follows the SSRC of the first packet it hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SourceLimits {
    /// Different packets another source must send before it takes over (RFC 3550
    /// §A.1 names `MIN_SEQUENTIAL`, 2). `1` takes over at the first packet.
    pub probation: NonZeroU8,
    /// Sequence numbers those packets may be apart. It is what tells a source
    /// that sends a stream, with loss and reordering, from packets at random.
    pub sequence_window: NonZeroU16,
    /// Sources held on probation at once.
    pub candidates: NonZeroUsize,
    /// Packets held of all of them together. A packet is at most a datagram, so
    /// this bounds the memory at 64 KiB times this many.
    pub held_packets: NonZeroUsize,
    /// Packets of other sources after which a silent followed source is given up,
    /// whoever sent them; no less than the probation is used. It is also the most
    /// the wait grows to where two sources send at once.
    pub silence: NonZeroU32,
}

impl SourceLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented
    /// constant of this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self {
            probation: NonZeroU8::MIN.saturating_add(SOURCE_PROBATION - 1),
            sequence_window: NonZeroU16::MIN.saturating_add(SOURCE_SEQUENCE_WINDOW - 1),
            candidates: NonZeroUsize::MIN.saturating_add(SOURCE_CANDIDATES - 1),
            held_packets: NonZeroUsize::MIN.saturating_add(SOURCE_HELD_PACKETS - 1),
            silence: NonZeroU32::MIN.saturating_add(SOURCE_SILENCE - 1),
        }
    }

    /// Replace [`Self::probation`].
    #[must_use]
    pub const fn with_probation(mut self, probation: NonZeroU8) -> Self {
        self.probation = probation;
        self
    }

    /// Replace [`Self::sequence_window`].
    #[must_use]
    pub const fn with_sequence_window(mut self, sequence_window: NonZeroU16) -> Self {
        self.sequence_window = sequence_window;
        self
    }

    /// Replace [`Self::candidates`].
    #[must_use]
    pub const fn with_candidates(mut self, candidates: NonZeroUsize) -> Self {
        self.candidates = candidates;
        self
    }

    /// Replace [`Self::held_packets`].
    #[must_use]
    pub const fn with_held_packets(mut self, held_packets: NonZeroUsize) -> Self {
        self.held_packets = held_packets;
        self
    }

    /// Replace [`Self::silence`].
    #[must_use]
    pub const fn with_silence(mut self, silence: NonZeroU32) -> Self {
        self.silence = silence;
        self
    }
}

/// Packets of a source that was not followed, discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Discarded {
    /// The source that sent them.
    pub ssrc: u32,
    /// How many.
    pub packets: u32,
}

/// A source that takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Takeover<T> {
    /// The source.
    pub ssrc: u32,
    /// What was held of it, in sequence order; never empty.
    pub held: Vec<T>,
    /// Packets of this source from before those are known to be missing: some
    /// were discarded, or it was followed earlier.
    pub resumes: bool,
}

/// What to do with one packet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict<T> {
    /// The stream's first packet: follow its source.
    First,
    /// A packet of the source being followed.
    Current,
    /// A packet of another source, held.
    Held,
    /// Another source takes over; its packets, this one among them unless
    /// another source was chosen.
    Switch(Takeover<T>),
}

/// The decision about one packet, and what it made the selector discard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Admission<T> {
    /// What to do with the packet.
    pub verdict: Verdict<T>,
    /// What was discarded, by source.
    pub discarded: Vec<Discarded>,
}

/// What is left at the end of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finish<T> {
    /// The source heard only after the followed one's last packet, if there is one.
    pub takeover: Option<Takeover<T>>,
    /// What was discarded, by source.
    pub discarded: Vec<Discarded>,
}

#[derive(Debug, Clone)]
struct Held<T> {
    seq: u16,
    at: u64,
    item: T,
}

#[derive(Debug, Clone)]
struct Candidate<T> {
    ssrc: u32,
    held: Vec<Held<T>>,
    resumes: bool,
    heard: u64,
    idle: u32,
}

impl<T> Candidate<T> {
    fn since(&self, at: u64) -> usize {
        self.held.iter().filter(|held| held.at > at).count()
    }

    fn holds(&self, seq: u16) -> bool {
        self.held.iter().any(|held| held.seq == seq)
    }

    fn renumbers(&self, seq: u16) -> bool {
        self.held.last().is_some_and(|last| {
            let step = distance(last.seq, seq);
            step >= i64::from(MAX_DROPOUT) || step < -i64::from(MAX_MISORDER)
        })
    }

    fn insert(&mut self, held: Held<T>) {
        let at = self
            .held
            .partition_point(|other| distance(other.seq, held.seq) > 0);
        self.held.insert(at, held);
    }
}

fn distance(from: u16, to: u16) -> i64 {
    SEQ_SPACE.signed(u64::from(from), u64::from(to))
}

fn count(discarded: &mut Vec<Discarded>, ssrc: u32, packets: usize) {
    if packets == 0 {
        return;
    }
    let packets = u32::try_from(packets).unwrap_or(u32::MAX);
    match discarded.iter_mut().find(|entry| entry.ssrc == ssrc) {
        Some(entry) => entry.packets = entry.packets.saturating_add(packets),
        None => discarded.push(Discarded { ssrc, packets }),
    }
}

#[derive(Debug, Clone, Copy)]
struct Known {
    ssrc: u32,
    left: bool,
}

/// Follows one SSRC and puts every other on probation before it takes over. See
/// the [module documentation](self) for the rule.
#[derive(Debug, Clone)]
pub struct SourceSelector<T> {
    limits: SourceLimits,
    current: Option<u32>,
    leaving: bool,
    quota: u32,
    calm: u32,
    others: u64,
    followed_at: u64,
    candidates: Vec<Candidate<T>>,
    known: Vec<Known>,
}

impl<T> SourceSelector<T> {
    /// A selector that has heard nothing.
    #[must_use]
    pub fn new(limits: SourceLimits) -> Self {
        Self {
            limits,
            current: None,
            leaving: false,
            quota: u32::from(limits.probation.get()),
            calm: 0,
            others: 0,
            followed_at: 0,
            candidates: Vec::new(),
            known: Vec::new(),
        }
    }

    /// The SSRC being followed.
    #[must_use]
    pub const fn current(&self) -> Option<u32> {
        self.current
    }

    /// How many packets are held of all sources on probation.
    #[must_use]
    pub fn held_packets(&self) -> usize {
        self.candidates.iter().map(|c| c.held.len()).sum()
    }

    /// Forget every source: the next packet is the stream's first. Returns what
    /// was held.
    pub fn reset(&mut self) -> Vec<Discarded> {
        let mut discarded = Vec::new();
        for candidate in &self.candidates {
            count(&mut discarded, candidate.ssrc, candidate.held.len());
        }
        *self = Self::new(self.limits);
        discarded
    }

    /// An RTCP BYE for `ssrc` was received (RFC 3550 §6.6). For the followed
    /// source, the next packet of another one takes over without probation,
    /// unless the followed source is heard before that (§6.2.1: stragglers may
    /// arrive after a BYE). A source on probation is forgotten; what was held of
    /// it is returned.
    pub fn bye(&mut self, ssrc: u32) -> Option<Discarded> {
        if self.current == Some(ssrc) {
            self.leaving = true;
            return None;
        }
        let index = self.position(ssrc)?;
        let mut discarded = Vec::new();
        self.discard(index, &mut discarded);
        discarded.pop()
    }

    /// Decide about the packet of `ssrc` with sequence number `seq`. `item` makes
    /// what is kept of the packet and runs only when the packet is held.
    pub fn admit(&mut self, ssrc: u32, seq: u16, item: impl FnOnce() -> T) -> Admission<T> {
        let mut discarded = Vec::new();
        let verdict = match self.current {
            None => {
                self.current = Some(ssrc);
                Verdict::First
            }
            Some(current) if current == ssrc => {
                self.followed(&mut discarded);
                Verdict::Current
            }
            Some(_) => self.other(ssrc, seq, item, &mut discarded),
        };
        Admission { verdict, discarded }
    }

    /// The stream ended: hand out the source heard only since the followed one's
    /// last packet, the one with most packets if there are several, and discard
    /// the rest.
    pub fn finish(&mut self) -> Finish<T> {
        let takeover = (0..self.candidates.len())
            .filter(|&index| {
                let candidate = &self.candidates[index];
                !candidate.resumes && candidate.since(self.followed_at) == candidate.held.len()
            })
            .max_by_key(|&index| {
                let candidate = &self.candidates[index];
                (candidate.held.len(), candidate.heard)
            })
            .map(|index| self.take_over(index));
        let mut discarded = Vec::new();
        while !self.candidates.is_empty() {
            self.discard(0, &mut discarded);
        }
        Finish {
            takeover,
            discarded,
        }
    }

    fn silence(&self) -> u32 {
        self.limits
            .silence
            .get()
            .max(u32::from(self.limits.probation.get()))
    }

    fn silent_for(&self) -> u64 {
        self.others.saturating_sub(self.followed_at)
    }

    fn position(&self, ssrc: u32) -> Option<usize> {
        self.candidates.iter().position(|c| c.ssrc == ssrc)
    }

    fn busiest(&self) -> Option<usize> {
        (0..self.candidates.len()).max_by_key(|&index| {
            let candidate = &self.candidates[index];
            (candidate.since(self.followed_at), candidate.heard)
        })
    }

    fn followed(&mut self, discarded: &mut Vec<Discarded>) {
        self.leaving = false;
        self.followed_at = self.others;
        let silence = self.silence();
        self.calm = self.calm.saturating_add(1);
        if self.calm >= silence {
            self.calm = 0;
            let probation = u32::from(self.limits.probation.get());
            if self.quota > probation {
                self.quota = (self.quota / QUOTA_STEP).max(probation);
            } else {
                for known in &mut self.known {
                    known.left = false;
                }
            }
        }
        for candidate in &mut self.candidates {
            candidate.idle = candidate.idle.saturating_add(1);
        }
        while let Some(index) = self.candidates.iter().position(|c| c.idle >= silence) {
            self.discard(index, discarded);
        }
    }

    fn other(
        &mut self,
        ssrc: u32,
        seq: u16,
        item: impl FnOnce() -> T,
        discarded: &mut Vec<Discarded>,
    ) -> Verdict<T> {
        self.others = self.others.saturating_add(1);
        self.calm = 0;
        let index = self.position(ssrc).unwrap_or_else(|| {
            self.make_room(discarded);
            self.candidates.push(Candidate {
                ssrc,
                held: Vec::new(),
                resumes: self.known.iter().any(|known| known.ssrc == ssrc),
                heard: self.others,
                idle: 0,
            });
            self.candidates.len() - 1
        });
        self.note_return(ssrc);

        let at = self.others;
        let candidate = &mut self.candidates[index];
        candidate.heard = at;
        candidate.idle = 0;
        if candidate.renumbers(seq) {
            count(discarded, ssrc, candidate.held.len());
            candidate.held.clear();
            candidate.resumes = true;
        }
        if !candidate.holds(seq) {
            candidate.insert(Held {
                seq,
                at,
                item: item(),
            });
        }
        self.trim(discarded);

        let ready = self
            .position(ssrc)
            .filter(|&index| self.qualifies(&self.candidates[index], seq))
            .or_else(|| {
                (self.silent_for() >= u64::from(self.silence()))
                    .then(|| self.busiest())
                    .flatten()
            });
        match ready {
            Some(index) => Verdict::Switch(self.take_over(index)),
            None => Verdict::Held,
        }
    }

    /// Whether `candidate`, whose packet `seq` just arrived, takes over by the
    /// probation rule.
    fn qualifies(&self, candidate: &Candidate<T>, seq: u16) -> bool {
        if self.leaving {
            return true;
        }
        let window = i64::from(self.limits.sequence_window.get());
        self.silent_for() >= u64::from(self.quota)
            && candidate
                .held
                .iter()
                .filter(|held| {
                    held.at > self.followed_at && distance(held.seq, seq).abs() <= window
                })
                .count()
                >= usize::from(self.limits.probation.get())
    }

    /// A source the stream left is still sending: both are.
    fn note_return(&mut self, ssrc: u32) {
        let silence = self.silence();
        if let Some(known) = self
            .known
            .iter_mut()
            .find(|known| known.ssrc == ssrc && known.left)
        {
            known.left = false;
            self.quota = self.quota.saturating_mul(QUOTA_STEP).min(silence);
        }
    }

    fn remember(&mut self, ssrc: u32, left: bool) {
        let left = left || self.known.iter().any(|k| k.ssrc == ssrc && k.left);
        self.known.retain(|known| known.ssrc != ssrc);
        self.known.push(Known { ssrc, left });
        if self.known.len() > self.limits.candidates.get() {
            self.known.remove(0);
        }
    }

    fn take_over(&mut self, index: usize) -> Takeover<T> {
        let candidate = self.candidates.remove(index);
        if let Some(left) = self.current.replace(candidate.ssrc) {
            self.remember(left, true);
        }
        self.leaving = false;
        self.calm = 0;
        self.followed_at = self.others;
        Takeover {
            ssrc: candidate.ssrc,
            held: candidate.held.into_iter().map(|held| held.item).collect(),
            resumes: candidate.resumes,
        }
    }

    fn discard(&mut self, index: usize, discarded: &mut Vec<Discarded>) {
        let candidate = self.candidates.remove(index);
        count(discarded, candidate.ssrc, candidate.held.len());
        self.remember(candidate.ssrc, false);
    }

    /// Room for one more candidate: the one with fewest packets goes, the longest
    /// unheard of those.
    fn make_room(&mut self, discarded: &mut Vec<Discarded>) {
        if self.candidates.len() < self.limits.candidates.get() {
            return;
        }
        let least = (0..self.candidates.len())
            .min_by_key(|&i| (self.candidates[i].held.len(), self.candidates[i].heard));
        if let Some(index) = least {
            self.discard(index, discarded);
        }
    }

    /// Past the packet bound the source that holds most loses the older half, so
    /// that a second full stream is reported in runs and not packet by packet.
    fn trim(&mut self, discarded: &mut Vec<Discarded>) {
        while self.held_packets() > self.limits.held_packets.get() {
            let most = (0..self.candidates.len()).max_by_key(|&i| {
                let candidate = &self.candidates[i];
                (candidate.held.len(), core::cmp::Reverse(candidate.heard))
            });
            let Some(index) = most else {
                return;
            };
            let candidate = &mut self.candidates[index];
            if candidate.held.len() <= 1 {
                self.discard(index, discarded);
                continue;
            }
            let excess = candidate.held.len() / TRIMMED_PART;
            candidate.held.drain(..excess);
            candidate.resumes = true;
            count(discarded, candidate.ssrc, excess);
        }
    }
}
