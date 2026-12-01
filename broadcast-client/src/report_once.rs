//! A report-once memory that holds at most the caller's number of keys.

use alloc::collections::BTreeSet;

/// Remembers which keys were reported. When it holds `cap` keys it is cleared before the next
/// is added, so a key an origin can mint without end costs at most `cap` entries; a key forgotten
/// that way is reported once more if it comes back.
#[derive(Debug, Clone)]
pub(crate) struct ReportOnce<K> {
    seen: BTreeSet<K>,
    cap: usize,
}

impl<K: Ord> ReportOnce<K> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            seen: BTreeSet::new(),
            cap,
        }
    }

    /// `true` when `key` was not remembered, so the caller reports it now.
    pub(crate) fn first(&mut self, key: K) -> bool {
        if self.seen.len() >= self.cap {
            self.seen.clear();
        }
        self.seen.insert(key)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.seen.len()
    }
}

#[cfg(test)]
mod tests {
    use super::ReportOnce;

    #[test]
    fn a_stream_of_distinct_keys_never_holds_more_than_the_cap() {
        const CAP: usize = 16;
        const KEYS: u32 = 100_000;
        let mut once = ReportOnce::new(CAP);
        let mut peak = 0;
        for key in 0..KEYS {
            assert!(once.first((Some(key), format!("fourcc-{key}"))));
            peak = peak.max(once.len());
        }
        assert!(peak <= CAP, "peak {peak}");
    }

    #[test]
    fn a_remembered_key_is_reported_once() {
        let mut once = ReportOnce::new(4);
        assert!(once.first(7u32));
        assert!(!once.first(7));
    }
}
