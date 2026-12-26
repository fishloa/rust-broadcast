//! What a refreshed chunk list is to the timeline being played.
//!
//! A list that ends before the chunks already planned is either an older copy of the same
//! timeline (a cache behind the origin) or the list of an encoder that restarted at an earlier
//! time. An older copy names chunk start times this stream has listed before; a restarted
//! timeline does not, unless its times happen to fall on the old ones.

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
