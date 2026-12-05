//! The output PID and programme-number maps: injective, stable for the life of the entry, and
//! never inside the reserved SI space or on the null PID.

use alloc::collections::{BTreeMap, BTreeSet};

use mpeg_ts::pid::Pid;

use crate::InputId;
use crate::config::PidAllocator;

/// First PID outside the PIDs reserved for SI and PSI (EN 300 468 table 1: 0x0000-0x001F).
pub(crate) const FIRST_USER_PID: u16 = 0x0020;

/// The null PID, never allocated.
pub(crate) const LAST_USER_PID: u16 = 0x1FFF;

/// What an output PID stands for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Key {
    Es(InputId, Pid),
    Pmt(InputId, u16),
}

pub(crate) fn is_allocatable(pid: Pid) -> bool {
    (FIRST_USER_PID..LAST_USER_PID).contains(&pid.value())
}

pub(crate) struct PidTable {
    range: PidAllocator,
    owner: BTreeMap<Pid, Key>,
    by_key: BTreeMap<Key, Pid>,
    reserved: BTreeSet<Pid>,
}

impl PidTable {
    pub(crate) fn new(range: PidAllocator) -> Self {
        Self {
            range,
            owner: BTreeMap::new(),
            by_key: BTreeMap::new(),
            reserved: BTreeSet::new(),
        }
    }

    pub(crate) fn reserve(&mut self, pid: Pid) -> bool {
        is_allocatable(pid) && self.reserved.insert(pid)
    }

    pub(crate) fn unreserve(&mut self, pid: Pid) {
        self.reserved.remove(&pid);
    }

    pub(crate) fn get(&self, key: Key) -> Option<Pid> {
        self.by_key.get(&key).copied()
    }

    fn free(&self, pid: Pid) -> bool {
        is_allocatable(pid) && !self.owner.contains_key(&pid) && !self.reserved.contains(&pid)
    }

    pub(crate) fn allocate(
        &mut self,
        key: Key,
        preferred: Pid,
        override_target: Option<Pid>,
    ) -> Option<Pid> {
        if let Some(existing) = self.by_key.get(&key) {
            return Some(*existing);
        }
        let chosen = match override_target {
            Some(target) if !self.owner.contains_key(&target) => Some(target),
            Some(_) => None,
            None => {
                if self.free(preferred) {
                    Some(preferred)
                } else {
                    (self.range.first().value()..=self.range.last().value())
                        .map(Pid::from_wire_masked)
                        .find(|candidate| self.free(*candidate))
                }
            }
        }?;
        self.owner.insert(chosen, key);
        self.by_key.insert(key, chosen);
        Some(chosen)
    }

    pub(crate) fn release(&mut self, key: Key) -> Option<Pid> {
        let pid = self.by_key.remove(&key)?;
        self.owner.remove(&pid);
        Some(pid)
    }

    pub(crate) fn keys_of(&self, input: InputId) -> impl Iterator<Item = Key> + '_ {
        self.by_key.keys().copied().filter(move |k| match k {
            Key::Es(i, _) | Key::Pmt(i, _) => *i == input,
        })
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.owner.len()
    }

    #[cfg(test)]
    pub(crate) fn is_injective(&self) -> bool {
        self.owner.len() == self.by_key.len()
            && self
                .by_key
                .iter()
                .all(|(k, p)| self.owner.get(p) == Some(k))
    }
}

pub(crate) const FIRST_PROGRAMME_NUMBER: u16 = 1;
pub(crate) const LAST_PROGRAMME_NUMBER: u16 = 0xFFFE;

pub(crate) struct ProgrammeTable {
    by_key: BTreeMap<(InputId, u16), u16>,
    used: BTreeSet<u16>,
    reserved: BTreeSet<u16>,
}

impl ProgrammeTable {
    pub(crate) fn new() -> Self {
        Self {
            by_key: BTreeMap::new(),
            used: BTreeSet::new(),
            reserved: BTreeSet::new(),
        }
    }

    pub(crate) fn reserve(&mut self, number: u16) -> bool {
        (FIRST_PROGRAMME_NUMBER..=LAST_PROGRAMME_NUMBER).contains(&number)
            && self.reserved.insert(number)
    }

    pub(crate) fn unreserve(&mut self, number: u16) {
        self.reserved.remove(&number);
    }

    pub(crate) fn get(&self, input: InputId, programme: u16) -> Option<u16> {
        self.by_key.get(&(input, programme)).copied()
    }

    pub(crate) fn len(&self) -> usize {
        self.by_key.len()
    }

    pub(crate) fn allocate(
        &mut self,
        input: InputId,
        programme: u16,
        override_target: Option<u16>,
    ) -> Option<u16> {
        if let Some(existing) = self.get(input, programme) {
            return Some(existing);
        }
        let free = |n: u16, s: &Self| {
            (FIRST_PROGRAMME_NUMBER..=LAST_PROGRAMME_NUMBER).contains(&n)
                && !s.used.contains(&n)
                && !s.reserved.contains(&n)
        };
        let chosen = match override_target {
            Some(target) if !self.used.contains(&target) => Some(target),
            Some(_) => None,
            None if free(programme, self) => Some(programme),
            None => (FIRST_PROGRAMME_NUMBER..=LAST_PROGRAMME_NUMBER).find(|n| free(*n, self)),
        }?;
        self.used.insert(chosen);
        self.by_key.insert((input, programme), chosen);
        Some(chosen)
    }

    pub(crate) fn release(&mut self, input: InputId, programme: u16) -> Option<u16> {
        let out = self.by_key.remove(&(input, programme))?;
        self.used.remove(&out);
        Some(out)
    }

    pub(crate) fn programmes_of(&self, input: InputId) -> impl Iterator<Item = u16> + '_ {
        self.by_key
            .keys()
            .filter(move |(i, _)| *i == input)
            .map(|(_, p)| *p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    fn table() -> PidTable {
        PidTable::new(
            PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x01FF)).expect("range"),
        )
    }

    #[test]
    fn a_free_pid_is_kept_and_a_taken_one_is_reallocated() {
        let mut t = table();
        let a = t.allocate(
            Key::Es(InputId::new(0), Pid::from_const(0x0300)),
            Pid::from_const(0x0300),
            None,
        );
        let b = t.allocate(
            Key::Es(InputId::new(1), Pid::from_const(0x0300)),
            Pid::from_const(0x0300),
            None,
        );
        assert_eq!(a, Some(Pid::from_const(0x0300)));
        assert_eq!(b, Some(Pid::from_const(0x0100)));
        assert!(t.is_injective());
    }

    #[test]
    fn reserved_pids_are_never_handed_out_and_exhaustion_is_reported() {
        let mut t = table();
        let key = |n: u16| Key::Es(InputId::new(0), Pid::from_const(0x0200 + n));
        assert_eq!(
            t.allocate(key(0), Pid::from_const(0x0011), None),
            Some(Pid::from_const(0x0100))
        );
        assert_eq!(
            t.allocate(key(1), Pid::from_const(0x1FFF), None),
            Some(Pid::from_const(0x0101))
        );
        for n in 2..256 {
            assert!(t.allocate(key(n), Pid::from_const(0x0011), None).is_some());
        }
        assert_eq!(t.allocate(key(256), Pid::from_const(0x0011), None), None);
        assert_eq!(t.len(), 256);
        assert!(t.is_injective());
    }

    #[test]
    fn an_override_target_is_reserved_against_other_keeps() {
        let mut t = table();
        assert!(t.reserve(Pid::from_const(0x0500)));
        let kept = t.allocate(
            Key::Es(InputId::new(0), Pid::from_const(0x0500)),
            Pid::from_const(0x0500),
            None,
        );
        assert_eq!(kept, Some(Pid::from_const(0x0100)));
        let over = t.allocate(
            Key::Es(InputId::new(1), Pid::from_const(0x0900)),
            Pid::from_const(0x0900),
            Some(Pid::from_const(0x0500)),
        );
        assert_eq!(over, Some(Pid::from_const(0x0500)));
    }

    #[test]
    fn programme_numbers_are_kept_when_unique_and_remapped_when_not() {
        let mut t = ProgrammeTable::new();
        assert_eq!(t.allocate(InputId::new(0), 0x0401, None), Some(0x0401));
        assert_eq!(t.allocate(InputId::new(1), 0x0401, None), Some(1));
        assert_eq!(t.allocate(InputId::new(1), 0x0401, None), Some(1));
        assert_eq!(t.release(InputId::new(1), 0x0401), Some(1));
        assert_eq!(t.allocate(InputId::new(2), 0x0401, None), Some(1));
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }
    }

    #[test]
    fn random_allocation_is_injective_stable_and_keeps_free_pids() {
        for seed in 1..200_u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut t = table();
            let mut live: BTreeMap<Key, Pid> = BTreeMap::new();
            for _ in 0..400 {
                let input = InputId::new(rng.next(4) as u16);
                let wanted = Pid::from_wire_masked(rng.next(0x2000) as u16);
                let key = Key::Es(input, wanted);
                if rng.next(5) == 0 {
                    if let Some(old) = live
                        .keys()
                        .nth(rng.next(live.len().max(1) as u64) as usize)
                        .copied()
                    {
                        t.release(old);
                        live.remove(&old);
                    }
                    continue;
                }
                let was_free = t.free(wanted);
                let Some(out) = t.allocate(key, wanted, None) else {
                    continue;
                };
                assert!(is_allocatable(out), "seed {seed}: {out:?} is reserved");
                if was_free && !live.contains_key(&key) {
                    assert_eq!(out, wanted, "seed {seed}: a free PID is kept");
                }
                if let Some(before) = live.insert(key, out) {
                    assert_eq!(before, out, "seed {seed}: a mapping never moves");
                }
                assert!(t.is_injective());
                let outs: BTreeSet<Pid> = live.values().copied().collect();
                assert_eq!(
                    outs.len(),
                    live.len(),
                    "seed {seed}: two keys share an output PID"
                );
                for (k, v) in &live {
                    assert_eq!(t.get(*k), Some(*v));
                }
            }
        }
    }
}
