//! The segments that left the live window lately, by which an older copy of an
//! undated playlist is told from an origin that restarted.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_hls::{MediaPlaylist, MediaSegment, MediaSequence};

use super::{duration_ms, fnv, index_u64, without_query};

/// What a segment is listed as: its URI without the query, duration and byte range as one
/// hash, so that an entry costs the same however long the URI is.
fn identity(segment: &MediaSegment) -> u64 {
    let range = segment.byte_range.iter().flat_map(|range| {
        let offset = range.offset.map(u64::to_be_bytes);
        range
            .length
            .to_be_bytes()
            .into_iter()
            .chain(offset.into_iter().flatten())
    });
    let duration = segment.duration.get().to_bits().to_be_bytes();
    fnv(duration
        .into_iter()
        .chain(without_query(&segment.uri).bytes())
        .chain(range))
}

#[derive(Debug, Clone, Copy)]
struct Departed {
    identity: u64,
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
            let identity = identity(segment);
            if self
                .departed
                .get(&msn)
                .is_some_and(|known| known.identity == identity)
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

    /// Whether `older`, which ends before `held` starts, looks like an old list of the same
    /// timeline and not like that of an origin that restarted and uses the same names again:
    ///
    /// - it has no dates (`HlsClient::is_copy` judges those);
    /// - every segment of it is remembered under its number: one never listed is new media;
    /// - it does not start where the memory starts, as a restarted timeline does;
    /// - it is as long as the list held, to within a segment: a restarted one starts short;
    /// - it is at most `max_lag` of media behind: an origin with numbers of its own is further.
    pub(super) fn lists(
        &self,
        older: &MediaPlaylist,
        held: &MediaPlaylist,
        max_lag: Duration,
    ) -> bool {
        let dated = older.segments.iter().any(|s| s.program_date_time.is_some());
        let starts_later = self
            .departed
            .first_key_value()
            .is_some_and(|(lowest, _)| older.msn > *lowest);
        let longest_ms = held.segments.iter().map(|s| duration_ms(s.duration)).max();
        let longest_ms = longest_ms.unwrap_or_default();
        let near = held.msn.checked_distance_from(older.msn).is_some_and(|by| {
            let behind = by.saturating_sub(index_u64(older.segments.len()));
            Duration::from_millis(behind.saturating_mul(longest_ms)) <= max_lag
        });
        !dated
            && starts_later
            && near
            && media_ms(older).saturating_add(longest_ms) >= media_ms(held)
            && numbered(older).all(|(msn, segment)| self.knows(msn, segment))
    }

    /// Whether `segment` was listed under this number and left the window.
    fn knows(&self, msn: MediaSequence, segment: &MediaSegment) -> bool {
        let known = self.departed.get(&msn);
        known.is_some_and(|known| known.identity == identity(segment))
    }

    /// Whether `playlist` ends in a segment remembered: it brings no new media.
    pub(super) fn knows_the_end_of(&self, playlist: &MediaPlaylist) -> bool {
        let last = numbered(playlist).next_back();
        last.is_some_and(|(msn, segment)| self.knows(msn, segment))
    }
}

#[cfg(test)]
impl History {
    pub(super) fn len(&self) -> usize {
        self.order.len().max(self.departed.len())
    }
}
