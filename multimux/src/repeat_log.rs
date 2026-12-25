//! The counting behind every log of repeated events: the first event of each
//! kind is for the caller to log at once, the later ones are counted until the
//! caller takes them for a summary.

use std::collections::BTreeMap;

pub(crate) struct RepeatCounts<K>(BTreeMap<K, u64>);

impl<K> Default for RepeatCounts<K> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord + Copy> RepeatCounts<K> {
    /// Count one event; `true` for the first of its kind, which is not part of
    /// a later summary.
    pub(crate) fn is_first(&mut self, kind: K) -> bool {
        if let Some(count) = self.0.get_mut(&kind) {
            *count = count.saturating_add(1);
            return false;
        }
        self.0.insert(kind, 0);
        true
    }

    /// The kinds repeated since the last call, with how often.
    pub(crate) fn take(&mut self) -> Vec<(K, u64)> {
        self.0
            .iter_mut()
            .filter(|(_, count)| **count > 0)
            .map(|(kind, count)| (*kind, std::mem::take(count)))
            .collect()
    }
}
