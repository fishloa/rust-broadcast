//! Which of the chunks still to be fetched the live manifest lists.
//!
//! A chunk that is no longer listed is not asked for. It is given up once the list can be
//! believed: a list as long as the ones before it has moved on past the chunk; a shorter one may
//! be a passing fault of the server, and has to repeat itself first.

use std::collections::VecDeque;

use super::stream::{Chunk, list_end};

/// How many chunks a list names, and the time from its first to its end.
#[derive(Debug, Default, Clone, Copy)]
struct Size {
    count: usize,
    span: u64,
}

/// What the newest list says about one stream's chunks to fetch.
#[derive(Debug, Default)]
pub(crate) struct Window {
    size: Size,
    /// Starts of the chunks to fetch that the newest list lacks, in order.
    unlisted: VecDeque<u64>,
    /// Lists in a row that lacked the next chunk and could not be believed.
    doubted: u32,
    believed: bool,
}

impl Window {
    /// Take in a list; `wanted` are the chunks to fetch, in order, and `gap` says that the list
    /// starts after the end of what was planned. Returns whether the list is believed; one in
    /// doubt is after `patience` of them in a row.
    pub(crate) fn observe(
        &mut self,
        chunks: &[Chunk],
        wanted: impl Iterator<Item = Chunk>,
        gap: bool,
        patience: u32,
    ) -> bool {
        self.unlisted.clear();
        let mut next = None;
        let mut rest = chunks.iter().map(|&(start, _)| start).peekable();
        for (start, _) in wanted {
            next.get_or_insert(start);
            while rest.next_if(|&listed| listed < start).is_some() {}
            if rest.peek() != Some(&start) {
                self.unlisted.push_back(start);
            }
        }
        let (Some(&(first, _)), Some(end)) = (chunks.first(), list_end(chunks)) else {
            self.believed = false;
            return false;
        };
        let size = Size {
            count: chunks.len(),
            span: end.saturating_sub(first),
        };
        let whole = size.count >= self.size.count || size.span >= self.size.span;
        let missing = next.filter(|&start| !self.lists(start));
        self.believed = whole && missing.is_none_or(|start| start < first);
        if self.believed || (missing.is_none() && !gap) {
            self.doubted = 0;
        } else {
            self.doubted = self.doubted.saturating_add(1);
            self.believed = self.doubted >= patience;
        }
        if self.believed {
            self.size = size;
        }
        self.believed
    }

    /// Whether the newest list names the chunk to fetch that starts at `start`.
    pub(crate) fn lists(&self, start: u64) -> bool {
        self.unlisted.binary_search(&start).is_err()
    }

    pub(crate) fn believed(&self) -> bool {
        self.believed
    }
}
