//! Per-stream state: the chunk plan, the fetch cursor and the synthesized init.

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use broadcast_core::units::MICROS_PER_SEC;
use broadcast_smooth::{QualityLevel, SmoothManifest, StreamIndex};
use isobmff::smooth::fragment_tfxd;
use transmux::{Sample, TrackSpec};

use super::action::RequestId;
use super::timeline::{Listed, Timeline};
use super::window::Window;
use crate::demux::SegmentDemux;

pub(crate) type Chunk = (u64, u64);

const MIDPOINT_DIVISOR: u64 = 2;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Cursor {
    Idle,
    InFlight { id: RequestId, chunk: Chunk },
    RetryWait { chunk: Chunk },
}

pub(crate) struct HeldFragment {
    pub(crate) start: u64,
    pub(crate) body: Vec<u8>,
    pub(crate) quality: QualityLevel,
}

pub(crate) struct Stream {
    pub(crate) index: StreamIndex,
    pub(crate) timescale: Timescale,
    pub(crate) quality: QualityLevel,
    pub(crate) fetched: QualityLevel,
    pub(crate) applied: QualityLevel,
    pub(crate) spec: Option<TrackSpec>,
    pub(crate) plan: VecDeque<Chunk>,
    pub(crate) known_end: u64,
    pub(crate) cursor: Cursor,
    pub(crate) local_track_id: Option<TrackId>,
    pub(crate) track: Option<TrackId>,
    pub(crate) demux: Option<SegmentDemux>,
    pub(crate) held: Vec<HeldFragment>,
    pub(crate) failures: broadcast_net::failures::Attempts,
    pub(crate) refresh_misses: u32,
    pub(crate) abandoned: bool,
    timeline: Timeline,
    window: Window,
    /// Its fetches, or the manifest's, have failed since its last fragment.
    pub(crate) stalled: bool,
    /// A discontinuity has been put out since its last sample.
    pub(crate) cut: bool,
    /// What the last refreshed list was to this stream.
    pub(crate) listed: Listed,
    /// The restarts of the presentation this stream has followed.
    pub(crate) restarts: u64,
    /// Damage reports the last fragment's demux published, waiting for the
    /// engine to hand them to the caller's policy.
    pub(crate) damage: Vec<broadcast_core::damage::Damage>,
}

impl Stream {
    pub(crate) fn new(index: StreamIndex, timescale: Timescale, quality: QualityLevel) -> Self {
        Self {
            index,
            timescale,
            fetched: quality.clone(),
            applied: quality.clone(),
            spec: None,
            quality,
            plan: VecDeque::new(),
            known_end: 0,
            cursor: Cursor::Idle,
            local_track_id: None,
            track: None,
            demux: None,
            held: Vec::new(),
            failures: broadcast_net::failures::Attempts::default(),
            refresh_misses: 0,
            abandoned: false,
            timeline: Timeline::default(),
            window: Window::default(),
            stalled: false,
            cut: false,
            listed: Listed::Current,
            restarts: 0,
            damage: Vec::new(),
        }
    }

    pub(crate) fn is_drained(&self) -> bool {
        self.abandoned || (matches!(self.cursor, Cursor::Idle) && self.plan.is_empty())
    }

    pub(crate) fn plan_from(&mut self, chunks: Vec<Chunk>) {
        self.known_end = list_end(&chunks).unwrap_or_default();
        self.plan = chunks.into();
    }

    /// Whether nothing is being fetched for want of a newer manifest: all it listed is fetched,
    /// the next chunk is no longer listed, or, once the stream plays, it failed and is to be
    /// tried again.
    pub(crate) fn waits_for_manifest(&self, playing: bool) -> bool {
        match self.cursor {
            Cursor::Idle => self.fetchable().is_none(),
            Cursor::InFlight { .. } => false,
            Cursor::RetryWait { .. } => playing,
        }
    }

    /// The next chunk of the plan, when the newest list still names it.
    pub(crate) fn fetchable(&self) -> Option<Chunk> {
        let next = self.plan.front().copied();
        next.filter(|&(start, _)| self.window.lists(start))
    }

    pub(crate) fn lists(&self, chunk: Chunk) -> bool {
        self.window.lists(chunk.0)
    }

    /// Put a chunk that failed back to the front of the plan.
    pub(crate) fn put_back(&mut self, chunk: Chunk) {
        self.plan.push_front(chunk);
        self.cursor = Cursor::Idle;
    }

    /// See [`Window::observe`].
    pub(crate) fn observe(&mut self, chunks: &[Chunk], patience: u32) -> bool {
        let held = match self.cursor {
            Cursor::Idle => None,
            Cursor::InFlight { chunk, .. } | Cursor::RetryWait { chunk } => Some(chunk),
        };
        let wanted = held.into_iter().chain(self.plan.iter().copied());
        let gap = self.starts_past_known_end(chunks);
        self.window.observe(chunks, wanted, gap, patience)
    }

    /// Whether the next chunk has left the server for good. One being fetched may still arrive.
    pub(crate) fn has_lost(&self, is_live: bool) -> bool {
        let next = match self.cursor {
            Cursor::Idle => self.plan.front().copied(),
            Cursor::InFlight { .. } => None,
            Cursor::RetryWait { chunk } => Some(chunk),
        };
        (self.window.believed() || !is_live) && next.is_some_and(|chunk| !self.lists(chunk))
    }

    /// Give up every chunk the newest list lacks.
    pub(crate) fn drop_unlisted(&mut self) {
        self.cursor = Cursor::Idle;
        self.failures.reset();
        let window = &self.window;
        self.plan.retain(|&(start, _)| window.lists(start));
    }

    /// Go on with the first chunk that is for the greater part after `position`, in
    /// microseconds, and at once: what failed is not waited for any longer, so the streams that
    /// resume together also ask together. A healthy fetch goes on. Returns whether chunks were
    /// given up.
    pub(crate) fn resume_at(&mut self, position: u128) -> bool {
        let interrupted = match self.cursor {
            Cursor::InFlight { chunk, .. } if self.stalled => Some(chunk),
            Cursor::RetryWait { chunk } => Some(chunk),
            Cursor::Idle | Cursor::InFlight { .. } => None,
        };
        let timescale = self.timescale;
        let before = |&(start, duration): &Chunk| {
            position_of(start.saturating_add(duration / MIDPOINT_DIVISOR), timescale) < position
        };
        if let Some(chunk) = interrupted
            && (before(&chunk) || matches!(self.cursor, Cursor::RetryWait { .. }))
        {
            self.failures.reset();
            self.put_back(chunk);
        }
        let planned = self.plan.len();
        self.plan.retain(|chunk| !before(chunk));
        self.plan.len() < planned
    }

    /// Where the plan is `look_ahead` chunks behind its end, in microseconds.
    pub(crate) fn edge_position(&self, look_ahead: usize) -> Option<u128> {
        let index = self.plan.len().checked_sub(1)?.saturating_sub(look_ahead);
        self.plan.get(index).map(|c| self.position(c.0))
    }

    /// Where the first chunk of the plan that is still listed starts, in microseconds.
    pub(crate) fn listed_position(&self) -> Option<u128> {
        let listed = self.plan.iter().find(|c| self.lists(**c));
        listed.map(|c| self.position(c.0))
    }

    /// Where the output of a stream not announced yet will start, in microseconds.
    pub(crate) fn first_position(&self) -> Option<u128> {
        let held = self.held.first().map(|h| h.start);
        let fetching = match self.cursor {
            Cursor::Idle => None,
            Cursor::InFlight { chunk, .. } | Cursor::RetryWait { chunk } => Some(chunk.0),
        };
        held.or(fetching)
            .or_else(|| self.plan.front().map(|c| c.0))
            .or((self.known_end != 0).then_some(self.known_end))
            .map(|start| self.position(start))
    }

    fn position(&self, ticks: u64) -> u128 {
        position_of(ticks, self.timescale)
    }

    pub(crate) fn starts_past_known_end(&self, chunks: &[Chunk]) -> bool {
        chunks.first().is_some_and(|&(t, _)| t > self.known_end) && self.known_end != 0
    }

    /// The most a copy may lag, in this stream's ticks.
    fn ticks(&self, span: Duration) -> u64 {
        let ticks =
            span.as_micros() * u128::from(u64::from(self.timescale)) / u128::from(MICROS_PER_SEC);
        u64::try_from(ticks).unwrap_or(u64::MAX)
    }

    /// Remember the chunks a list of the timeline being played names.
    pub(crate) fn record(&mut self, chunks: &[Chunk], max_copy_lag: Duration, max_len: usize) {
        let reach = self.ticks(max_copy_lag);
        self.timeline.record(chunks, reach, max_len);
    }

    /// Judge a refreshed list; the answer stays in [`Self::listed`].
    pub(crate) fn judge(&mut self, chunks: &[Chunk], max_copy_lag: Duration) -> Listed {
        let reach = self.ticks(max_copy_lag);
        self.listed = self.timeline.judge(chunks, self.known_end, reach);
        self.listed
    }

    /// Play the restarted timeline from `chunks`; the chunk being fetched is
    /// given up.
    pub(crate) fn rejoin(&mut self, chunks: Vec<Chunk>) {
        self.timeline.restart(self.known_end);
        self.window = Window::default();
        self.listed = Listed::Current;
        self.cursor = Cursor::Idle;
        self.failures.reset();
        self.plan_from(chunks);
    }

    /// Merge a refreshed manifest's chunks into the plan. Returns true when the
    /// timeline has a gap at the join, or when `max_plan_len` forced the oldest
    /// chunks out of the plan: either way playback skips. Past the gap, chunks
    /// of the timeline left at the last restart that were planned then are not
    /// planned again.
    pub(crate) fn merge_refresh(&mut self, chunks: Vec<Chunk>, max_plan_len: usize) -> bool {
        let gap = self.starts_past_known_end(&chunks);
        let from = if gap {
            self.timeline.take_left_end().unwrap_or_default()
        } else {
            self.known_end
        };
        for (t, d) in chunks {
            if t >= from {
                self.known_end = t.saturating_add(d).max(self.known_end);
                self.plan.push_back((t, d));
            }
        }
        if self.plan.len() <= max_plan_len {
            return gap;
        }
        while self.plan.len() > max_plan_len {
            self.plan.pop_front();
        }
        true
    }

    /// The reports the last [`Self::fragment_samples`] call's demux
    /// published, in order.
    pub(crate) fn take_damage(&mut self) -> Vec<broadcast_core::damage::Damage> {
        core::mem::take(&mut self.damage)
    }

    /// Feed one fragment body to this stream's demux stage and return its
    /// samples rebased so the fragment starts at its `tfxd` time, or at `start`
    /// when it carries none.
    pub(crate) fn fragment_samples(
        &mut self,
        body: &[u8],
        start: u64,
    ) -> Result<Vec<Sample>, FragmentFault> {
        let local = self.local_track_id.ok_or(FragmentFault::Demux)?;
        let segment = self
            .demux
            .as_mut()
            .ok_or(FragmentFault::Demux)?
            .segment(body)
            .map_err(|_| FragmentFault::Demux)?;
        self.damage.extend(segment.damage);
        if segment.damaged {
            return Err(FragmentFault::Demux);
        }
        let desired = fragment_tfxd(body).map_or(start, |t| t.fragment_absolute_time());
        let desired = i64::try_from(desired).map_err(|_| FragmentFault::TimeOutOfRange)?;
        let mut out = Vec::new();
        for track in segment
            .tracks
            .into_iter()
            .filter(|t| t.spec.track_id == local)
        {
            let Some(first_dts) = track
                .samples
                .first()
                .and_then(|s| s.timing.and_then(|t| t.dts()))
            else {
                continue;
            };
            let offset = desired
                .checked_sub(first_dts)
                .ok_or(FragmentFault::TimeOutOfRange)?;
            for mut sample in track.samples {
                if let Some(t) = sample.timing.as_mut() {
                    let dts = t.dts();
                    let current = dts.unwrap_or(0);
                    let shifted = shift(dts, offset)?.unwrap_or(current);
                    t.shift(shifted - current);
                }
                out.push(sample);
            }
        }
        Ok(out)
    }
}

/// A media time in microseconds.
pub(crate) fn position_of(ticks: u64, timescale: Timescale) -> u128 {
    u128::from(ticks) * u128::from(MICROS_PER_SEC) / u128::from(u64::from(timescale))
}

pub(crate) fn list_end(chunks: &[Chunk]) -> Option<u64> {
    chunks.last().map(|&(t, d)| t.saturating_add(d))
}

pub(crate) fn live_join(
    chunks: Vec<Chunk>,
    manifest: &SmoothManifest,
    look_ahead: usize,
) -> Vec<Chunk> {
    let Some(&(edge_start, _)) = chunks.last() else {
        return chunks;
    };
    let mut join = chunks.len().saturating_sub(1).saturating_sub(look_ahead);
    if let Some(dvr) = manifest.dvr_window_length.filter(|&d| d > 0) {
        let window_start = edge_start.saturating_sub(dvr);
        if let Some(first_in_window) = chunks.iter().position(|c| c.0 >= window_start) {
            join = join.max(first_in_window);
        }
    }
    let join_start = chunks[join].0;
    let first = chunks
        .iter()
        .position(|c| c.0 >= join_start)
        .unwrap_or_default();
    chunks[first..].to_vec()
}

#[derive(Debug)]
pub(crate) enum FragmentFault {
    Demux,
    TimeOutOfRange,
}

fn shift(time: Option<i64>, offset: i64) -> Result<Option<i64>, FragmentFault> {
    time.map(|t| t.checked_add(offset)).map_or(Ok(None), |t| {
        t.map(Some).ok_or(FragmentFault::TimeOutOfRange)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> SmoothManifest {
        SmoothManifest::parse(
            &String::from_utf8_lossy(&test_fixtures::read("smooth/av/Manifest")),
            test_harness::limits::smooth_limits(),
        )
        .expect("the committed manifest parses")
    }

    fn stream() -> Stream {
        let manifest = manifest();
        let index = manifest.streams[0].clone();
        let quality = index.qualities[0].clone();
        Stream::new(index, manifest.timescale, quality)
    }

    #[test]
    fn a_refresh_continuing_at_the_known_end_is_not_a_gap() {
        let mut stream = stream();
        stream.plan_from(vec![(0, 100), (100, 100)]);
        assert!(!stream.merge_refresh(vec![(200, 100)], 10));
        assert_eq!(stream.plan.len(), 3);
        assert_eq!(stream.known_end, 300);
    }

    #[test]
    fn a_refresh_starting_past_the_known_end_is_a_gap() {
        let mut stream = stream();
        stream.plan_from(vec![(0, 100), (100, 100)]);
        assert!(stream.merge_refresh(vec![(250, 100)], 10));
        assert_eq!(stream.plan.len(), 3);
    }

    #[test]
    fn the_first_refresh_is_never_a_gap() {
        let mut stream = stream();
        assert_eq!(stream.known_end, 0);
        assert!(!stream.merge_refresh(vec![(5, 100)], 10));
        assert_eq!(stream.plan.len(), 1);
    }

    #[test]
    fn an_overlapping_refresh_adds_no_duplicates() {
        let mut stream = stream();
        stream.plan_from(vec![(0, 100), (100, 100)]);
        assert!(!stream.merge_refresh(vec![(150, 100)], 10));
        assert_eq!(stream.plan.len(), 2);
    }

    #[test]
    fn a_plan_cap_forced_skip_is_a_gap() {
        let mut stream = stream();
        stream.plan_from(vec![(0, 100)]);
        assert!(stream.merge_refresh(vec![(100, 100), (200, 100)], 2));
        assert_eq!(stream.plan.len(), 2);
    }

    #[test]
    fn a_zero_dvr_window_keeps_the_whole_timeline() {
        let mut manifest = manifest();
        manifest.dvr_window_length = Some(0);
        let chunks = vec![(0, 100), (100, 100), (200, 100)];
        assert_eq!(live_join(chunks.clone(), &manifest, 10), chunks);
    }
}
