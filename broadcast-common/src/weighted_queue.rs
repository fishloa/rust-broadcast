//! A FIFO queue that keeps the total weight of what it holds, so a producer
//! can stop producing while a consumer has not drained it.
//!
//! The bound is the caller's: [`WeightedQueue::is_full`] takes it as an
//! argument and there is no default. The queue itself never refuses an item;
//! the producer asks `is_full` before it starts more work, so an item already
//! in flight can still land.

use alloc::collections::VecDeque;
use core::fmt;
use core::num::NonZeroUsize;

/// A FIFO of `T` that tracks the summed weight of its items.
pub struct WeightedQueue<T> {
    items: VecDeque<(T, usize)>,
    weight: usize,
    weigh: fn(&T) -> usize,
}

impl<T> WeightedQueue<T> {
    /// An empty queue whose items weigh `weigh(item)`, measured once when pushed.
    pub fn new(weigh: fn(&T) -> usize) -> Self {
        Self {
            items: VecDeque::new(),
            weight: 0,
            weigh,
        }
    }

    /// Appends `item`.
    pub fn push_back(&mut self, item: T) {
        let weight = (self.weigh)(&item);
        self.weight = self.weight.saturating_add(weight);
        self.items.push_back((item, weight));
    }

    /// Removes and returns the oldest item.
    pub fn pop_front(&mut self) -> Option<T> {
        let (item, weight) = self.items.pop_front()?;
        self.weight = self.weight.saturating_sub(weight);
        Some(item)
    }

    /// Appends every item of `items`.
    pub fn extend(&mut self, items: impl IntoIterator<Item = T>) {
        for item in items {
            self.push_back(item);
        }
    }

    /// The oldest-to-newest queued items.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter().map(|(item, _)| item)
    }

    /// The newest queued item.
    pub fn back(&self) -> Option<&T> {
        self.items.back().map(|(item, _)| item)
    }

    /// Number of queued items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Summed weight of the queued items.
    pub fn weight(&self) -> usize {
        self.weight
    }

    /// Whether the queued weight has reached `bound`; `None` is never full.
    pub fn is_full(&self, bound: Option<NonZeroUsize>) -> bool {
        bound.is_some_and(|bound| self.weight >= bound.get())
    }
}

impl<T: fmt::Debug> fmt::Debug for WeightedQueue<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WeightedQueue")
            .field("len", &self.items.len())
            .field("weight", &self.weight)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_follows_push_and_pop_and_fullness_is_the_callers_bound() {
        let mut q = WeightedQueue::new(|n: &usize| *n);
        let bound = NonZeroUsize::new(10);
        assert!(!q.is_full(bound));
        q.push_back(6);
        q.push_back(4);
        assert_eq!((q.len(), q.weight()), (2, 10));
        assert!(q.is_full(bound));
        assert!(!q.is_full(None));
        assert_eq!(q.pop_front(), Some(6));
        assert!(!q.is_full(bound));
        assert_eq!(q.pop_front(), Some(4));
        assert_eq!((q.weight(), q.pop_front()), (0, None));
        q.extend([1, 2, 3]);
        assert_eq!(q.back(), Some(&3));
        assert_eq!(q.iter().copied().collect::<alloc::vec::Vec<_>>(), [1, 2, 3]);
    }
}
