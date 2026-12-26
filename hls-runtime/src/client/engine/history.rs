//! The segments that left the live window lately, by which an older copy of an
//! undated playlist is told from an origin that restarted.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_hls::{MediaPlaylist, MediaSegment, MediaSequence};

use super::{duration_ms, fnv, index_u64, program_date_time_ms, without_query};

/// What a segment is listed as: its URI without the query, duration and byte range as one
/// hash, so that an entry costs the same however long the URI is.
#[derive(Debug, Clone, Copy)]
struct Identity {
    hash: u64,
    date_ms: Option<i64>,
}

impl Identity {
    fn of(segment: &MediaSegment) -> Self {
        let range = segment.byte_range.iter().flat_map(|range| {
            let offset = range.offset.map(u64::to_be_bytes);
            range
                .length
                .to_be_bytes()
                .into_iter()
                .chain(offset.into_iter().flatten())
        });
        let duration = segment.duration.get().to_bits().to_be_bytes();
        Self {
            hash: fnv(duration
                .into_iter()
                .chain(without_query(&segment.uri).bytes())
                .chain(range)),
            date_ms: program_date_time_ms(segment),
        }
    }

    fn is(self, other: Self) -> bool {
        let same_date = match (self.date_ms, other.date_ms) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        self.hash == other.hash && same_date
    }
}

#[derive(Debug, Clone, Copy)]
struct Departed {
    identity: Identity,
    at_ms: u64,
}

/// Segments listed once and no longer, the longest gone forgotten first.
#[derive(Debug, Default)]
pub(super) struct History {
    departed: BTreeMap<MediaSequence, Departed>,
    order: VecDeque<(MediaSequence, u64)>,
    media_ms: u64,
}

/// Every segment of `playlist` with its number.
fn numbered(
    playlist: &MediaPlaylist,
) -> impl DoubleEndedIterator<Item = (MediaSequence, &MediaSegment)> {
    playlist
        .segments
        .iter()
        .enumerate()
        .filter_map(|(i, segment)| Some((playlist.msn.checked_add(index_u64(i))?, segment)))
}

fn media_ms(playlist: &MediaPlaylist) -> u64 {
    playlist
        .segments
        .iter()
        .map(|s| duration_ms(s.duration))
        .fold(0, u64::saturating_add)
}

impl History {
    /// Remember what `held` lists and `next` no longer does, as far as `max_lag` of media
    /// and `max_segments` entries go.
    pub(super) fn depart(
        &mut self,
        held: &MediaPlaylist,
        next: Option<&MediaPlaylist>,
        max_lag: Duration,
        max_segments: usize,
    ) {
        let still_listed = |msn: MediaSequence| {
            next.is_some_and(|next| {
                msn.checked_distance_from(next.msn)
                    .is_some_and(|at| at < index_u64(next.segments.len()))
            })
        };
        let newest: Vec<_> = numbered(held)
            .rev()
            .filter(|(msn, _)| !still_listed(*msn))
            .take(max_segments)
            .collect();
        for (msn, segment) in newest.into_iter().rev() {
            let identity = Identity::of(segment);
            if self
                .departed
                .get(&msn)
                .is_some_and(|known| known.identity.is(identity))
            {
                continue;
            }
            self.media_ms = self.media_ms.saturating_add(duration_ms(segment.duration));
            let at_ms = self.media_ms;
            self.departed.insert(msn, Departed { identity, at_ms });
            self.order.push_back((msn, at_ms));
        }
        while let Some(&(msn, at_ms)) = self.order.front() {
            let age = Duration::from_millis(self.media_ms.saturating_sub(at_ms));
            if self.order.len() <= max_segments && age <= max_lag {
                break;
            }
            self.order.pop_front();
            if self.departed.get(&msn).is_some_and(|d| d.at_ms == at_ms) {
                self.departed.remove(&msn);
            }
        }
    }

    /// Whether `older` is an old list of the timeline `held` belongs to, and not the list of
    /// an origin that restarted and uses the same names again:
    ///
    /// - segments of it are remembered, and no number of it is remembered for another segment
    ///   (one never listed says nothing when the time is `measured`: edges of different age
    ///   leave holes, as does a host that reloads rarely);
    /// - it does not start where the memory starts, as a restarted timeline does;
    /// - it is as long as the list held, to within a segment: a restarted one starts short;
    /// - `unheard`, the time since the last playlist, is too short for a restarted origin to
    ///   have made it. `None` is a time nobody knows.
    pub(super) fn lists(
        &self,
        older: &MediaPlaylist,
        held: &MediaPlaylist,
        unheard: Option<Duration>,
        measured: bool,
    ) -> bool {
        let starts_later = self
            .departed
            .first_key_value()
            .is_some_and(|(lowest, _)| older.msn > *lowest);
        if older.segments.is_empty() || !starts_later {
            return false;
        }
        let listed_ms = media_ms(older);
        let longest_ms = held.segments.iter().map(|s| duration_ms(s.duration)).max();
        listed_ms.saturating_add(longest_ms.unwrap_or_default()) >= media_ms(held)
            && unheard.is_some_and(|unheard| unheard < Duration::from_millis(listed_ms))
            && numbered(older).any(|(msn, _)| self.departed.contains_key(&msn))
            && numbered(older).all(|(msn, segment)| {
                self.departed
                    .get(&msn)
                    .map_or(measured, |known| known.identity.is(Identity::of(segment)))
            })
    }
}

#[cfg(test)]
impl History {
    pub(super) fn len(&self) -> usize {
        self.order.len().max(self.departed.len())
    }
}
