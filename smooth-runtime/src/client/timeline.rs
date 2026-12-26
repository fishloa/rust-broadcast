//! What a refreshed chunk list is to the timeline being played.
//!
//! A list that ends before the chunks already planned is either an older copy of the same
//! timeline (a cache behind the origin) or the list of an encoder that restarted at an earlier
//! time. An older copy names chunk start times this stream has listed before; a restarted
//! timeline does not, unless its times happen to fall on the old ones. Such a restart is waited out
//! like a copy, and then told from it by the growth of its list: a copy is as long as the lists
//! before it and moves on as a whole, a restarted list begins with one chunk and grows from there.

use std::collections::VecDeque;

use super::stream::{Chunk, list_end};

/// How a refreshed list relates to the timeline being played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Listed {
    /// It reaches the end of what is planned, or goes past it.
    Current,
    /// An older copy, or too close to the known chunks to tell: it catches up by itself.
    Copy,
    /// It shares no chunk with this timeline and has gained `gained` chunks so far.
    Foreign { gained: u32 },
}

/// The live timeline of one stream: the chunk start times it listed lately.
#[derive(Debug, Default)]
pub(crate) struct Timeline {
    seen: VecDeque<u64>,
    foreign: Option<Foreign>,
    /// Where the timeline left at the last restart ended.
    left_end: Option<u64>,
    /// The first chunk ever listed, where the copies of a list that has only grown begin too.
    first: Option<u64>,
    /// How many chunks the last list of this timeline named.
    count: usize,
    regrowth: Option<Regrowth>,
}

/// A list on times already listed that is shorter than the ones before it.
#[derive(Debug, Clone, Copy)]
struct Regrowth {
    start: u64,
    end: u64,
    /// The refreshes in which it grew from the same start.
    grown: u32,
    /// The restart it stands for is put out already.
    told: bool,
}

/// One refresh that finds a list grown may be a truncated one made whole again.
const GROWN_BY_A_RESTART: u32 = 2;

impl Regrowth {
    /// The list `start..end` as the next state of this one, unless it is another list.
    fn followed_by(self, start: u64, end: u64) -> Option<Self> {
        let same = start == self.start;
        let moved_on = self.grown >= GROWN_BY_A_RESTART && (self.start..=self.end).contains(&start);
        (end >= self.end && (same || moved_on)).then(|| Self {
            start,
            end,
            grown: self.grown.saturating_add(u32::from(same && end > self.end)),
            told: self.told,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Foreign {
    end: u64,
    gained: u32,
}

impl Timeline {
    /// Remember the starts of `chunks`, no further back than `reach` ticks and no more than
    /// `max_len` of them.
    pub(crate) fn record(&mut self, chunks: &[Chunk], reach: u64, max_len: usize) {
        let Some(&(newest, _)) = chunks.last() else {
            return;
        };
        self.first = self.first.or(chunks.first().map(|&(start, _)| start));
        self.count = chunks.len();
        let newest = self.seen.back().map_or(newest, |&last| last.max(newest));
        let oldest = newest.saturating_sub(reach);
        while self.seen.front().is_some_and(|&start| start < oldest) {
            self.seen.pop_front();
        }
        let from = self
            .seen
            .back()
            .map_or(oldest, |&last| oldest.max(last.saturating_add(1)));
        let mut new = chunks
            .iter()
            .map(|&(start, _)| start)
            .filter(|&start| start >= from);
        let count = new.clone().count();
        new.by_ref()
            .take(count.saturating_sub(max_len))
            .for_each(drop);
        for start in new {
            if self.seen.len() == max_len {
                self.seen.pop_front();
            }
            if self.seen.back() != Some(&start) {
                self.seen.push_back(start);
            }
        }
    }

    /// Judge a refreshed list against the end of what is planned. `reach` is the most a copy may
    /// be behind, in ticks.
    pub(crate) fn judge(&mut self, chunks: &[Chunk], known_end: u64, reach: u64) -> Listed {
        let (Some(&(start, _)), Some(end)) = (chunks.first(), list_end(chunks)) else {
            return Listed::Current;
        };
        let left = start > known_end && self.left_end.is_some_and(|left| end <= left);
        if !left {
            if end >= known_end {
                if end > known_end {
                    self.foreign = None;
                }
                return Listed::Current;
            }
            let before_all = self.seen.front().is_none_or(|&oldest| end <= oldest);
            let near = known_end.saturating_sub(end) <= reach;
            if (before_all && near) || self.names_seen(chunks) {
                self.follow_regrowth(chunks.len(), start, end);
                return Listed::Copy;
            }
        }
        let foreign = match self.foreign {
            Some(f) if start <= f.end && end >= f.end => {
                let new = chunks.iter().filter(|(t, _)| *t >= f.end).count();
                let new = u32::try_from(new).unwrap_or(u32::MAX);
                Foreign {
                    end,
                    gained: f.gained.saturating_add(new),
                }
            }
            _ => Foreign { end, gained: 0 },
        };
        self.foreign = Some(foreign);
        Listed::Foreign {
            gained: foreign.gained,
        }
    }

    fn follow_regrowth(&mut self, count: usize, start: u64, end: u64) {
        let new = Regrowth {
            start,
            end,
            grown: 0,
            told: false,
        };
        let followed = self.regrowth.and_then(|r| r.followed_by(start, end));
        let short = count < self.count && self.first != Some(start);
        self.regrowth = followed.or(short.then_some(new));
    }

    /// Whether the list `chunks`, which plays on past `known_end`, is that of a restart waited out
    /// so far and not told yet.
    pub(crate) fn passes_restart(&mut self, chunks: &[Chunk], known_end: u64) -> bool {
        let list = chunks
            .first()
            .map(|&(start, _)| start)
            .zip(list_end(chunks));
        let Some((start, end)) = list else {
            return false;
        };
        self.regrowth = self.regrowth.and_then(|r| r.followed_by(start, end));
        if end <= known_end {
            return false;
        }
        let passed = self.regrowth.take();
        passed.is_some_and(|r| r.grown >= GROWN_BY_A_RESTART && !r.told)
    }

    /// Another stream has told the restart this one waits out.
    pub(crate) fn restart_is_told(&mut self) {
        if let Some(regrowth) = &mut self.regrowth {
            regrowth.told = true;
        }
    }

    fn names_seen(&self, chunks: &[Chunk]) -> bool {
        chunks
            .iter()
            .any(|(start, _)| self.seen.binary_search(start).is_ok())
    }

    /// Leave this timeline, planned to `known_end`, for the one a restart began.
    pub(crate) fn restart(&mut self, known_end: u64) {
        *self = Self {
            left_end: Some(known_end),
            ..Self::default()
        };
    }

    /// The end of the timeline left at the last restart, once playback returns to it.
    pub(crate) fn take_left_end(&mut self) -> Option<u64> {
        self.left_end.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_starts_kept_are_ever_held() {
        let chunks: Vec<Chunk> = (0..100_000).map(|k| (k * 10, 10)).collect();
        let mut timeline = Timeline::default();
        timeline.record(&chunks, 600, 10_000);
        assert_eq!(timeline.seen.len(), 61);
        assert!(
            timeline.seen.capacity() <= 128,
            "{}",
            timeline.seen.capacity()
        );
        timeline.record(&chunks, u64::MAX, 50);
        assert!(timeline.seen.len() <= 61);
        timeline.record(&[(2_000_000, 10)], 600, 10_000);
        assert_eq!(timeline.seen, [2_000_000]);
    }
}
