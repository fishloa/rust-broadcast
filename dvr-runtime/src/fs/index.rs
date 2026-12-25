//! What an [`FsArchive`](super::FsArchive) remembers of its periods: a fixed
//! size entry for every period it has read, kept for as long as the period
//! exists, and the bounded cache of parsed playlists.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::SystemTime;

use media_plane::ids::SegmentSeq;

use super::CacheLimits;
use crate::PeriodNum;
use crate::read::{PeriodPlaylist, PeriodSummary, PlaylistError, ReadError};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Stamp {
    mtime: Option<SystemTime>,
    pub(super) len: u64,
    inode: u64,
}

impl Stamp {
    pub(super) fn of(metadata: &fs::Metadata) -> Self {
        Self {
            mtime: metadata.modified().ok(),
            len: metadata.len(),
            inode: inode_of(metadata),
        }
    }
}

fn inode_of(metadata: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

/// What a readable playlist holds, without its segments.
#[derive(Debug, Clone, Copy)]
pub(super) struct Contents {
    pub(super) summary: Option<PeriodSummary>,
    pub(super) discontinuities_before: Option<u64>,
}

impl Contents {
    pub(super) fn of(playlist: &PeriodPlaylist) -> Self {
        Self {
            summary: playlist.summary(),
            discontinuities_before: playlist.discontinuities_before,
        }
    }
}

/// How far up the numbers of a damaged period can reach, as rebuilt while its
/// media file was `media`; no bound means it may hold any number.
#[derive(Debug, Clone)]
pub(super) struct Reach {
    pub(super) media: Option<Stamp>,
    pub(super) bound: Option<SegmentSeq>,
    pub(super) cause: ReadError,
}

#[derive(Debug, Clone)]
pub(super) enum Known {
    /// Only the head of the playlist was read: the first number it states.
    From(SegmentSeq),
    Readable(Contents),
    Damaged {
        cause: PlaylistError,
        reach: Option<Reach>,
    },
}

struct Indexed {
    stamp: Stamp,
    known: Known,
    used_at_load: Option<u64>,
}

/// Why a playlist is read: for one segment or period a request names, or as
/// one of many in a walk over the archive, which never displaces a playlist
/// another request wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Demand {
    Named,
    Walk,
}

pub(super) struct CacheEntry {
    pub(super) stamp: Stamp,
    pub(super) playlist: Arc<PeriodPlaylist>,
    pub(super) last_used: u64,
    pub(super) reused: bool,
    pub(super) loaded_at: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) entries: BTreeMap<PeriodNum, CacheEntry>,
    index: BTreeMap<PeriodNum, Indexed>,
    pub(super) rebuilt_bases: BTreeMap<PeriodNum, u64>,
    unlisted: usize,
    tick: u64,
    loads: u64,
}

impl Cache {
    pub(super) fn known(&self, period: PeriodNum, stamp: Stamp) -> Option<&Known> {
        self.index
            .get(&period)
            .filter(|indexed| indexed.stamp == stamp)
            .map(|indexed| &indexed.known)
    }

    /// The newest readable period whose numbers include `seq`.
    pub(super) fn holder(&self, seq: SegmentSeq) -> Option<PeriodNum> {
        self.index
            .iter()
            .rev()
            .find(|(_, indexed)| {
                matches!(
                    &indexed.known,
                    Known::Readable(Contents { summary: Some(summary), .. })
                        if summary.contains(seq)
                )
            })
            .map(|(period, _)| *period)
    }

    /// Remember `known` for `period`. Returns whether the periods learned
    /// since the last listing outnumber the listed ones, so that a listing
    /// is due to drop the periods that are gone.
    #[must_use]
    pub(super) fn learn(&mut self, period: PeriodNum, stamp: Stamp, known: Known) -> bool {
        if let Some(indexed) = self.index.get_mut(&period) {
            indexed.stamp = stamp;
            indexed.known = known;
            return false;
        }
        self.index.insert(
            period,
            Indexed {
                stamp,
                known,
                used_at_load: None,
            },
        );
        self.unlisted = self.unlisted.saturating_add(1);
        self.unlisted > self.index.len().saturating_sub(self.unlisted)
    }

    pub(super) fn learn_reach(&mut self, period: PeriodNum, stamp: Stamp, reach: Reach) {
        if let Some(indexed) = self.index.get_mut(&period)
            && indexed.stamp == stamp
            && let Known::Damaged { reach: known, .. } = &mut indexed.known
        {
            *known = Some(reach);
        }
    }

    pub(super) fn forget(&mut self, period: PeriodNum) {
        self.entries.remove(&period);
        self.index.remove(&period);
        self.rebuilt_bases.remove(&period);
    }

    /// Keep only the periods of an ascending listing.
    pub(super) fn retain_listed(&mut self, listed: &[PeriodNum]) {
        let exists = |period: &PeriodNum| listed.binary_search(period).is_ok();
        self.entries.retain(|period, _| exists(period));
        self.index.retain(|period, _| exists(period));
        self.rebuilt_bases.retain(|period, _| exists(period));
        self.unlisted = 0;
    }

    pub(super) fn indexed_periods(&self) -> usize {
        self.index.len()
    }

    pub(super) fn playlist(
        &mut self,
        period: PeriodNum,
        stamp: Stamp,
        demand: Demand,
    ) -> Option<Arc<PeriodPlaylist>> {
        let entry = self
            .entries
            .get_mut(&period)
            .filter(|entry| entry.stamp == stamp)?;
        if demand == Demand::Named {
            self.tick = self.tick.wrapping_add(1);
            entry.last_used = self.tick;
            entry.reused |= entry.loaded_at != self.loads;
            if let Some(indexed) = self.index.get_mut(&period) {
                indexed.used_at_load = Some(self.loads);
            }
        }
        Some(Arc::clone(&entry.playlist))
    }

    /// Cache a playlist that was just parsed. One read by a walk is kept only
    /// where there is room. One a request named displaces the least recently
    /// used of those that were not used again after another load, and only
    /// then of the others, so a client that goes through the archive once
    /// displaces its own playlists and not those in repeated use.
    pub(super) fn store(
        &mut self,
        limits: CacheLimits,
        period: PeriodNum,
        stamp: Stamp,
        playlist: Arc<PeriodPlaylist>,
        demand: Demand,
    ) {
        let replaced = self.entries.remove(&period);
        if demand == Demand::Walk && replaced.is_none() {
            let held = self.held_segments().saturating_add(playlist.segments.len());
            if self.entries.len() >= limits.entries || held > limits.segments {
                return;
            }
        }
        let mut entry = match replaced {
            Some(old) => CacheEntry {
                stamp,
                playlist,
                ..old
            },
            None => CacheEntry {
                stamp,
                playlist,
                last_used: 0,
                reused: false,
                loaded_at: self.loads,
            },
        };
        if demand == Demand::Named {
            if entry.last_used == 0 {
                self.loads = self.loads.saturating_add(1);
                entry.loaded_at = self.loads;
                entry.reused = self.used_recently(period);
            }
            self.tick = self.tick.wrapping_add(1);
            entry.last_used = self.tick;
            if let Some(indexed) = self.index.get_mut(&period) {
                indexed.used_at_load = Some(self.loads);
            }
        }
        self.entries.insert(period, entry);
        self.enforce_bounds(limits, period);
    }

    fn used_recently(&self, period: PeriodNum) -> bool {
        let window = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
        self.index
            .get(&period)
            .and_then(|indexed| indexed.used_at_load)
            .is_some_and(|at| self.loads.saturating_sub(at) <= window)
    }

    fn held_segments(&self) -> usize {
        self.entries
            .values()
            .map(|entry| entry.playlist.segments.len())
            .sum()
    }

    pub(super) fn enforce_bounds(&mut self, limits: CacheLimits, newest: PeriodNum) {
        let mut segments = self.held_segments();
        while self.entries.len() > limits.entries || segments > limits.segments {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(period, entry)| (**period == newest, entry.reused, entry.last_used))
                .map(|(period, _)| *period)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                segments = segments.saturating_sub(removed.playlist.segments.len());
            }
        }
    }
}
