//! The small id-keyed table the parameter-set caches keep: a handful of
//! entries (a stream seldom uses more than a few ids), so a vector scanned by
//! id costs less memory than a tree node sized for eleven entries.

use alloc::vec::Vec;

#[derive(Debug, Clone)]
pub(crate) struct IdTable<T> {
    entries: Vec<(u8, T)>,
}

impl<T> Default for IdTable<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> IdTable<T> {
    pub(crate) fn get(&self, id: &u8) -> Option<&T> {
        self.entries
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, value)| value)
    }

    pub(crate) fn insert(&mut self, id: u8, value: T) {
        match self.entries.iter_mut().find(|(key, _)| *key == id) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((id, value)),
        }
    }

    pub(crate) fn remove(&mut self, id: &u8) {
        self.entries.retain(|(key, _)| key != id);
    }
}
