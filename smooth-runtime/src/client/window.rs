//! Which of the chunks still to be fetched the live manifest lists.
//!
//! A chunk that is no longer listed is not asked for. It is given up once the list can be
//! believed: a list of as many chunks as the ones before it has moved on past the chunk; a
//! shorter one may be a passing fault of the server, and has to repeat itself first.

use std::collections::VecDeque;

use super::stream::Chunk;

/// What the newest list says about one stream's chunks to fetch.
#[derive(Debug, Default)]
pub(crate) struct Window {
    /// How many chunks the last believed list named.
    count: usize,
    /// Starts of the chunks to fetch that the newest list lacks, in order.
    unlisted: VecDeque<u64>,
    /// Shorter lists in a row that lacked a chunk to fetch.
    doubted: u32,
    believed: bool,
}

impl Window {
    /// Take in a list; `wanted` are the chunks to fetch, in order. A list shorter than the ones
    /// before that lacks one of them is believed after `patience` of them in a row, an empty
    /// one never.
    pub(crate) fn observe(
        &mut self,
        chunks: &[Chunk],
        wanted: impl Iterator<Item = Chunk>,
        patience: u32,
    ) {
        self.unlisted.clear();
        let mut rest = chunks.iter().map(|&(start, _)| start).peekable();
        for (start, _) in wanted {
            while rest.next_if(|&listed| listed < start).is_some() {}
            if rest.peek() != Some(&start) {
                self.unlisted.push_back(start);
            }
        }
        let whole = chunks.len() >= self.count;
        self.doubted = if whole || self.unlisted.is_empty() {
            0
        } else {
            self.doubted.saturating_add(1)
        };
        self.believed = !chunks.is_empty() && (whole || self.doubted >= patience);
        if self.believed {
            self.count = chunks.len();
        }
    }

    /// Whether the newest list names the chunk to fetch that starts at `start`.
    pub(crate) fn lists(&self, start: u64) -> bool {
        self.unlisted.binary_search(&start).is_err()
    }

    /// Whether the chunk to fetch that starts at `start` has left the server for good.
    pub(crate) fn has_lost(&self, start: u64) -> bool {
        self.believed && !self.lists(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATIENCE: u32 = 3;

    fn list(starts: std::ops::Range<u64>) -> Vec<Chunk> {
        starts.map(|start| (start, 1)).collect()
    }

    fn observe(window: &mut Window, starts: std::ops::Range<u64>) -> bool {
        window.observe(&list(starts), [(4, 1), (5, 1)].into_iter(), PATIENCE);
        window.has_lost(4)
    }

    #[test]
    fn a_whole_list_is_believed_at_once_and_a_shorter_one_after_repeating() {
        let mut window = Window::default();
        assert!(!observe(&mut window, 0..8));
        assert!(observe(&mut window, 5..13));
        assert!(window.lists(5) && !window.lists(4));
        assert!(!observe(&mut window, 9..13));
        assert!(!observe(&mut window, 9..13));
        assert!(observe(&mut window, 9..13));
        assert!(!observe(&mut window, 4..8));
        assert!(
            observe(&mut window, 10..14),
            "four chunks are now the usual"
        );
    }

    #[test]
    fn a_list_that_has_the_chunk_again_ends_the_doubt() {
        let mut window = Window::default();
        assert!(!observe(&mut window, 0..8));
        for _ in 0..4 {
            assert!(!observe(&mut window, 7..10));
            assert!(!observe(&mut window, 7..10));
            assert!(!observe(&mut window, 4..10));
        }
    }

    #[test]
    fn an_empty_list_names_nothing_and_is_never_believed() {
        let mut window = Window::default();
        for _ in 0..2 * PATIENCE {
            assert!(!observe(&mut window, 0..0));
            assert!(!window.lists(4));
        }
    }
}
