//! What each track costs to carry: `Representation@bandwidth`.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use broadcast_core::units::NANOS_PER_SEC;
use broadcast_dash::Mpd;
use isobmff::Limits;
use isobmff::track_select::segment_track_sizes;

use super::lock;

const BITS_PER_BYTE: u128 = 8;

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
pub struct TrackRates(Mutex<Rates>);

#[derive(Debug, Default, Clone)]
struct Rates {
    closed: Measured,
    estimate: Measured,
}

#[derive(Debug, Default, Clone)]
struct Measured {
    longest: Duration,
    whole: Option<u64>,
    tracks: BTreeMap<TrackId, u64>,
}

impl TrackRates {
    /// Takes one closed segment into account, as a whole.
    pub(super) fn measure(&self, segment: &[u8], duration: Duration) {
        lock(&self.0).closed.add(segment, duration);
    }

    /// Takes the tracks of one closed segment into account, reading its
    /// fragments under `limits`. The host calls it for every segment it hands
    /// to [`DashState::drain`](super::DashState::drain) of a program whose
    /// tracks it serves one by one.
    pub fn measure_tracks(&self, segment: &[u8], duration: Duration, limits: &Limits) {
        lock(&self.0).closed.add_tracks(segment, duration, limits);
    }

    /// Takes the finished parts of the first segment into account: an estimate
    /// that stands until a segment closes.
    pub fn estimate(&self, parts: &[u8], duration: Duration, limits: &Limits) {
        let mut estimate = Measured::default();
        estimate.add(parts, duration);
        estimate.add_tracks(parts, duration, limits);
        lock(&self.0).estimate = estimate;
    }

    /// Whether a closed segment was measured.
    pub fn is_measured(&self) -> bool {
        lock(&self.0).closed.whole.is_some()
    }

    /// Goes on from the rates of the program this one replaces.
    pub fn inherit(&self, previous: &TrackRates) {
        let previous = lock(&previous.0).clone();
        *lock(&self.0) = previous;
    }

    /// The highest rate of a whole segment, bits per second.
    pub fn whole(&self) -> Option<u64> {
        let rates = lock(&self.0);
        rates.closed.whole.or(rates.estimate.whole)
    }

    /// The highest rate of `track`, bits per second.
    pub fn track(&self, track: TrackId) -> Option<u64> {
        let rates = lock(&self.0);
        let of = |measured: &Measured| measured.tracks.get(&track).copied();
        of(&rates.closed).or_else(|| of(&rates.estimate))
    }
}

impl Measured {
    fn lasting(&mut self, duration: Duration) -> Duration {
        self.longest = self.longest.max(duration);
        duration.max(self.longest / SHORTEST_MEASURED_DIVISOR)
    }

    fn add(&mut self, segment: &[u8], duration: Duration) {
        if segment.is_empty() || duration.is_zero() {
            return;
        }
        let lasting = self.lasting(duration);
        let whole = u64::try_from(segment.len()).unwrap_or(u64::MAX);
        raise(self.whole.get_or_insert(0), rate(whole, lasting));
    }

    fn add_tracks(&mut self, segment: &[u8], duration: Duration, limits: &Limits) {
        if segment.is_empty() || duration.is_zero() {
            return;
        }
        let lasting = self.lasting(duration);
        for (track, bytes) in segment_track_sizes(segment, limits).unwrap_or_default() {
            raise(self.tracks.entry(track).or_default(), rate(bytes, lasting));
        }
    }
}

fn raise(held: &mut u64, rate: u64) {
    *held = (*held).max(rate);
}

fn rate(bytes: u64, duration: Duration) -> u64 {
    let bits = u128::from(bytes) * BITS_PER_BYTE * u128::from(NANOS_PER_SEC);
    u64::try_from(bits.div_ceil(duration.as_nanos().max(1))).unwrap_or(u64::MAX)
}

/// The bytes `bits_per_second` takes over `ticks` of `timescale`, rounded up.
pub(super) fn bytes_over(bits_per_second: u64, ticks: u64, timescale: Timescale) -> u64 {
    let bits = u128::from(bits_per_second) * u128::from(ticks);
    u64::try_from(bits.div_ceil(BITS_PER_BYTE * u128::from(timescale.get()))).unwrap_or(u64::MAX)
}

/// `xml` with `bits_per_second` as the `@bandwidth` of its `Representation`s.
pub(super) fn state_bandwidth(
    xml: &str,
    bits_per_second: u64,
    limits: &broadcast_dash::limits::Limits,
) -> Option<String> {
    use broadcast_core::ParseWith;
    let mut mpd = Mpd::parse_with(xml.as_bytes(), limits).ok()?;
    for representation in mpd
        .periods
        .iter_mut()
        .flat_map(|period| &mut period.adaptation_sets)
        .flat_map(|set| &mut set.representations)
    {
        representation.bandwidth = bits_per_second.max(1);
    }
    mpd.to_xml().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn the_rate_is_the_highest_of_any_segment() {
        let rates = TrackRates::default();
        rates.measure(&[0; 100], SECOND);
        rates.measure(&[0; 300], SECOND);
        rates.measure(&[0; 200], SECOND);
        assert_eq!(rates.whole(), Some(2400));
    }

    #[test]
    fn a_segment_cut_short_does_not_set_the_rate() {
        let rates = TrackRates::default();
        rates.measure(&[0; 1000], 4 * SECOND);
        rates.measure(&[0; 400], Duration::from_millis(40));
        assert_eq!(rates.whole(), Some(2000));
    }

    #[test]
    fn a_closed_segment_replaces_the_estimate() {
        let limits = Limits::for_profile(broadcast_core::Profile::Server);
        let rates = TrackRates::default();
        rates.estimate(&[0; 900], SECOND, &limits);
        assert_eq!((rates.whole(), rates.is_measured()), (Some(7200), false));
        rates.measure(&[0; 100], SECOND);
        assert_eq!((rates.whole(), rates.is_measured()), (Some(800), true));
        rates.estimate(&[0; 900], SECOND, &limits);
        assert_eq!(rates.whole(), Some(800));
    }
}
