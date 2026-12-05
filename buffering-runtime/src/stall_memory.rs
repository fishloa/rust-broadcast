//! Stall memory: a max-hold of the PDV with a hold then a linear decay.

use core::time::Duration;

use crate::time::{instant_micros, micros_as_duration};
use broadcast_core::stage::Instant;

/// Plain-data snapshot of the stall memory, for session persistence.
///
/// **Aging semantics.** `peak` is the raw held peak; `age` is how long ago
/// (on the controller's arrival clock) that peak was observed. The
/// decayed value is `peak` while `age <= hold`, then falls linearly to 0 over
/// `decay`. A snapshot restored after `N` seconds of wall time must be aged by
/// `N` first: [`StallMemorySnapshot::aged`]. The restored memory is anchored
/// at the first clock reading the new controller sees, so a restore adds no
/// extra age of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct StallMemorySnapshot {
    /// Raw held peak PDV.
    pub peak: Duration,
    /// Age of that peak.
    pub age: Duration,
}

impl StallMemorySnapshot {
    /// Build a snapshot. The struct is `#[non_exhaustive]`, so a foreign
    /// crate or FFI wrapper cannot use a struct literal: this `const fn` is
    /// the constructor (usable in `const`/`static` context; `Default` is the
    /// empty memory and the fields stay public for reading).
    #[must_use]
    pub const fn new(peak: Duration, age: Duration) -> Self {
        Self { peak, age }
    }

    /// The same memory `elapsed` of wall time later (saturating at the end of
    /// the microsecond range).
    #[must_use]
    pub fn aged(self, elapsed: Duration) -> Self {
        Self {
            peak: self.peak,
            age: crate::time::duration_add(self.age, elapsed),
        }
    }
}

/// Decayed value of a peak of the given age.
pub(crate) fn decayed(peak: u64, age: u64, hold: u64, decay: u64) -> u64 {
    if age <= hold {
        return peak;
    }
    let into = age - hold;
    if into >= decay {
        return 0;
    }
    let v = u128::from(peak) * u128::from(decay - into) / u128::from(decay.max(1));
    u64::try_from(v).unwrap_or(u64::MAX)
}

fn age_at(now: Instant, at: Instant) -> u64 {
    now.as_micros().saturating_sub(at.as_micros())
}

#[derive(Clone, Debug)]
pub(crate) struct MaxHold {
    peak: u64,
    at: Option<Instant>,
    pending_age: Option<u64>,
    pending_at: Option<Instant>,
    hold: u64,
    decay: u64,
}

impl MaxHold {
    pub(crate) fn new(hold: u64, decay: u64) -> Self {
        Self {
            peak: 0,
            at: None,
            pending_age: None,
            pending_at: None,
            hold,
            decay,
        }
    }

    /// Anchor a restored-but-unplaced snapshot at the clock reading `now`.
    pub(crate) fn anchor(&mut self, now: Instant) {
        if self.pending_age.is_some() {
            let age = self.pending_age_at(now);
            if now.as_micros() >= age {
                self.at = Some(now.saturating_sub(crate::time::micros_as_duration(age)));
                self.pending_age = None;
                self.pending_at = None;
            } else {
                self.pending_age = Some(age);
                self.pending_at = Some(now);
            }
        }
    }

    fn pending_age_at(&self, now: Instant) -> u64 {
        let age = self.pending_age.unwrap_or(0);
        age.saturating_add(
            self.pending_at
                .map_or(0, |at| now.as_micros().saturating_sub(at.as_micros())),
        )
    }

    pub(crate) fn value(&self, now: Instant) -> u64 {
        match (self.at, self.pending_age) {
            (Some(at), _) => decayed(self.peak, age_at(now, at), self.hold, self.decay),
            (None, Some(_)) => decayed(self.peak, self.pending_age_at(now), self.hold, self.decay),
            (None, None) => 0,
        }
    }

    /// Sample-driven: a sample at least as large as the current decayed
    /// value replaces the peak (so the memory rises immediately).
    pub(crate) fn observe(&mut self, now: Instant, v: u64) {
        self.anchor(now);
        if (self.at.is_none() && self.pending_age.is_none()) || v >= self.value(now) {
            self.peak = v;
            self.at = Some(now);
            self.pending_age = None;
            self.pending_at = None;
        }
    }

    pub(crate) fn snapshot(&self, now: Instant) -> StallMemorySnapshot {
        match (self.at, self.pending_age) {
            (Some(at), _) => StallMemorySnapshot::new(
                micros_as_duration(self.peak),
                micros_as_duration(age_at(now, at)),
            ),
            (None, Some(_)) => StallMemorySnapshot::new(
                micros_as_duration(self.peak),
                micros_as_duration(self.pending_age_at(now)),
            ),
            (None, None) => StallMemorySnapshot::default(),
        }
    }

    pub(crate) fn restore(&mut self, s: StallMemorySnapshot) {
        self.peak = instant_micros(s.peak);
        self.at = None;
        self.pending_age = Some(instant_micros(s.age));
        self.pending_at = None;
    }

    pub(crate) fn clear(&mut self) {
        self.peak = 0;
        self.at = None;
        self.pending_age = None;
        self.pending_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{MaxHold, StallMemorySnapshot};
    use broadcast_core::stage::Instant;
    use core::time::Duration;

    #[test]
    fn a_restored_peak_keeps_aging_when_the_clock_passes_the_recorded_age() {
        let mut hold = MaxHold::new(60_000_000, 120_000_000);
        hold.restore(StallMemorySnapshot::new(
            Duration::from_millis(1_000),
            Duration::from_secs(60),
        ));
        hold.anchor(Instant::ZERO);
        hold.anchor(Instant::from_millis(61_000));
        assert_eq!(
            hold.snapshot(Instant::from_millis(61_000)).age,
            Duration::from_secs(121)
        );
        assert_eq!(hold.value(Instant::from_millis(61_000)), 491_666);
    }

    #[test]
    fn a_restored_peak_ages_from_the_first_clock_reading() {
        let mut hold = MaxHold::new(60_000_000, 60_000_000);
        hold.restore(StallMemorySnapshot::new(
            Duration::from_millis(1_000),
            Duration::from_secs(60),
        ));
        hold.anchor(Instant::from_millis(1_000));
        assert_eq!(hold.value(Instant::from_millis(1_000)), 1_000_000);
        hold.observe(Instant::from_millis(1_000), 0);
        hold.anchor(Instant::from_millis(31_000));
        assert_eq!(hold.value(Instant::from_millis(31_000)), 500_000);
    }
}
