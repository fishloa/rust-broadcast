//! What each track costs to carry: `Representation@bandwidth`.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use broadcast_core::units::NANOS_PER_SEC;
use isobmff::track_select::TrackSpan;

use super::lock;

/// A segment shorter than half the longest one counts as lasting that long: a
/// segment cut short by a break holds little but a key frame, and is no
/// measure of the rate (RFC 8216 section 4.3.4.2 measures runs of at least half
/// the target duration for the same reason).
const SHORTEST_MEASURED_DIVISOR: u32 = 2;

/// The highest bit rate any one segment of a program had, for the whole
/// segment and for each track in it.
///
/// It only rises, so `Representation@bandwidth` settles instead of changing at
/// every MPD update (ISO/IEC 23009-1 §5.3.5.2: a client that buffered
/// `@minBufferTime` can play on at this rate).
#[derive(Debug, Default)]
pub struct TrackRates(Mutex<Measured>);

#[derive(Debug, Default, Clone)]
struct Measured {
    longest: Duration,
    whole: Option<u64>,
    tracks: BTreeMap<TrackId, u64>,
}

impl TrackRates {
    /// Takes one closed segment into account, as a whole and by track as `spans` size them.
    pub(super) fn measure(
        &self,
        segment: &[u8],
        duration: Duration,
        spans: &[(TrackId, TrackSpan)],
    ) {
        lock(&self.0).add(segment, duration, spans);
    }

    /// Goes on from the rates of the program this one replaces.
    pub fn inherit(&self, previous: &TrackRates) {
        let previous = lock(&previous.0).clone();
        *lock(&self.0) = previous;
    }

    /// The highest rate of a whole segment, bits per second.
    pub fn whole(&self) -> Option<u64> {
        lock(&self.0).whole
    }

    /// The highest rate of `track`, bits per second.
    pub fn track(&self, track: TrackId) -> Option<u64> {
        lock(&self.0).tracks.get(&track).copied()
    }
}

impl Measured {
    fn lasting(&mut self, duration: Duration) -> Duration {
        self.longest = self.longest.max(duration);
        duration.max(self.longest / SHORTEST_MEASURED_DIVISOR)
    }

    fn add(&mut self, segment: &[u8], duration: Duration, spans: &[(TrackId, TrackSpan)]) {
        if segment.is_empty() || duration.is_zero() {
            return;
        }
        let lasting = self.lasting(duration);
        let whole = u64::try_from(segment.len()).unwrap_or(u64::MAX);
        raise(self.whole.get_or_insert(0), rate(whole, lasting));
        for (track, span) in spans.iter().filter(|(_, span)| span.bytes > 0) {
            raise(
                self.tracks.entry(*track).or_default(),
                rate(span.bytes, lasting),
            );
        }
    }
}

fn raise(held: &mut u64, rate: u64) {
    *held = (*held).max(rate);
}

fn rate(bytes: u64, duration: Duration) -> u64 {
    let bits = u128::from(bytes) * 8 * u128::from(NANOS_PER_SEC);
    u64::try_from(bits.div_ceil(duration.as_nanos().max(1))).unwrap_or(u64::MAX)
}

/// The bytes `bits_per_second` takes over `ticks` of `timescale`, rounded up.
pub(super) fn bytes_over(bits_per_second: u64, ticks: u64, timescale: Timescale) -> u64 {
    let bits = u128::from(bits_per_second) * u128::from(ticks);
    u64::try_from(bits.div_ceil(8 * u128::from(timescale.get()))).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn the_rate_is_the_highest_of_any_segment() {
        let rates = TrackRates::default();
        rates.measure(&[0; 100], SECOND, &[]);
        rates.measure(&[0; 300], SECOND, &[]);
        rates.measure(&[0; 200], SECOND, &[]);
        assert_eq!(rates.whole(), Some(2400));
    }

    #[test]
    fn a_segment_cut_short_does_not_set_the_rate() {
        let rates = TrackRates::default();
        rates.measure(&[0; 1000], 4 * SECOND, &[]);
        rates.measure(&[0; 400], Duration::from_millis(40), &[]);
        assert_eq!(rates.whole(), Some(2000));
    }
}
