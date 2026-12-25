//! Read-ahead backpressure for the TS-over-HTTP source (issue #4085).
//!
//! A sans-IO session cannot stop a socket; the host can. This tracker measures
//! how far the media delivered so far runs ahead of the player, in media time
//! and in bytes of media still ahead of the playback position, and reports the
//! two transitions a host uses to stop and restart reading one connection.
//!
//! Invariant: a reader with nothing left to play is never paused. Only bytes that wait for a
//! delivered sample ahead of the player count; bytes that arrived without giving one stop
//! counting once the player has caught up with everything delivered or moves while the gate is
//! closed.

use alloc::collections::VecDeque;
use core::time::Duration;

use broadcast_common::clock33::{pcr_signed_distance, pcr_ticks_from_duration};
use broadcast_core::timescale::Timescale;

use crate::buffer::{negative_origin, pts_to_27mhz_from, raw_27mhz};
use crate::events::ReadAhead;

/// Resume once a measure falls under `cap / RESUME_DIVISOR`; half the cap keeps
/// a pause and a resume from flapping around the cap.
const RESUME_DIVISOR: u32 = 2;
/// Smallest useful queue: a cap shorter than two slices still keeps one entry
/// per boundary plus the merge target.
const MIN_READ_AHEAD_SLICES: usize = 2;

/// One presentation-time slice of delivered samples still ahead of the player.
struct Slice {
    end: u64,
    bytes: u64,
}

/// The read-ahead measure and its hysteresis state.
pub(crate) struct ReadAheadTracker {
    /// Time cap in 27 MHz ticks; `None` leaves the time measure uncapped.
    time_bound: Option<u64>,
    /// Byte cap on bytes still ahead of the playback position.
    byte_bound: Option<u64>,
    /// Presentation-time width of one queued entry, in 27 MHz ticks.
    slice_ticks: u64,
    /// Most entries the queue may hold.
    max_slices: usize,
    /// Shift that moves a negative first PTS onto the clock, as the playout gate does.
    origin: Option<i128>,
    /// First delivered presentation time, used until a playback position is known.
    first_media: Option<u64>,
    /// Latest delivered presentation end.
    latest_media: Option<u64>,
    /// Last playback position, in 27 MHz ticks.
    position: Option<u64>,
    /// Accepted bytes not yet attributed to a delivered sample.
    pending: u64,
    /// Delivered sample bytes still ahead of `position`, oldest end first.
    ahead: VecDeque<Slice>,
    /// The bytes in [`Self::ahead`].
    queued: u64,
    paused: bool,
}

impl ReadAheadTracker {
    /// A tracker whose queue holds one entry per `slice` of presentation time (consecutive samples
    /// in one slice share an entry, so the queue is the media-time window over this slice, never
    /// the sample or file count) and at most `max_slices_ceiling` entries.
    pub(crate) fn new(read_ahead: ReadAhead, slice: Duration, max_slices_ceiling: usize) -> Self {
        let (time_bound, byte_bound) = read_ahead.bounds();
        let slice_ticks = pcr_ticks_from_duration(slice);
        let max_slices = match time_bound {
            Some(cap) => usize::try_from(pcr_ticks_from_duration(cap) / slice_ticks)
                .unwrap_or(max_slices_ceiling)
                .saturating_add(1)
                .clamp(MIN_READ_AHEAD_SLICES, max_slices_ceiling),
            None => max_slices_ceiling,
        };
        Self {
            time_bound: time_bound.map(pcr_ticks_from_duration),
            byte_bound,
            slice_ticks,
            max_slices,
            origin: None,
            first_media: None,
            latest_media: None,
            position: None,
            pending: 0,
            ahead: VecDeque::new(),
            queued: 0,
            paused: false,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.time_bound.is_some() || self.byte_bound.is_some()
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Bytes the session accepted. They count at once, so a stream that never
    /// produces a timed sample is still held; bytes attributed to a delivered
    /// sample move into the presentation-time queue.
    pub(crate) fn on_bytes(&mut self, len: usize) {
        if self.enabled() {
            let len = len as u64;
            self.pending = self.pending.saturating_add(len);
        }
    }

    /// A paused reader with nothing left to play is never paused. Bytes accepted since the last
    /// sample (answers, RTCP, null packets, tables, a track nobody selected, damaged data, a
    /// playlist) stop counting once the player moves while the gate is closed, or once it has
    /// caught up with every delivered sample: they wait for no sample the gate could release, and
    /// what a demuxer keeps of a partial unit is bounded by its own limits.
    fn release_unplayable(&mut self) {
        if self.paused || self.ahead.is_empty() {
            self.pending = 0;
        }
    }

    /// The player's latest position. Moving it drops every queued entry whose
    /// presentation end is at or behind it; an unchanged position drops
    /// nothing. Before the first position is reported nothing is dropped.
    pub(crate) fn on_position(&mut self, position: Option<u64>) {
        if !self.enabled() {
            return;
        }
        let Some(position) = position else {
            return;
        };
        if self.position == Some(position) {
            return;
        }
        self.position = Some(position);
        while let Some(front) = self.ahead.front() {
            if pcr_signed_distance(position, front.end) > 0 {
                break;
            }
            let bytes = front.bytes;
            self.ahead.pop_front();
            self.queued = self.queued.saturating_sub(bytes);
        }
        self.release_unplayable();
    }

    /// A delivered sample: `pts` and `end` are presentation start and end in
    /// the track's timescale. Every byte accepted since the previous sample is
    /// attributed to this one, container overhead included: the demuxer has no
    /// finer mapping, and it keeps `pending` at most one feed's tail rather
    /// than letting overhead accumulate past the cap.
    pub(crate) fn on_sample(&mut self, pts: i64, end: i64, timescale: Timescale) {
        if !self.enabled() {
            return;
        }
        let raw = raw_27mhz(pts, timescale);
        let origin = match self.origin {
            Some(origin) => origin,
            None => {
                let origin = negative_origin(raw);
                self.origin = Some(origin);
                origin
            }
        };
        let start = pts_to_27mhz_from(pts, timescale, origin);
        let end = pts_to_27mhz_from(end, timescale, origin);
        self.first_media.get_or_insert(start);
        self.latest_media = Some(match self.latest_media {
            Some(latest) if pcr_signed_distance(latest, end) > 0 => end,
            Some(latest) => latest,
            None => end,
        });

        let take = self.pending;
        if take == 0 {
            return;
        }
        self.pending = 0;
        self.queued = self.queued.saturating_add(take);
        self.push_slice(end, take);
    }

    fn push_slice(&mut self, end: u64, bytes: u64) {
        if let Some(last) = self.ahead.back_mut()
            && end / self.slice_ticks <= last.end / self.slice_ticks
        {
            last.bytes = last.bytes.saturating_add(bytes);
            if pcr_signed_distance(last.end, end) > 0 {
                last.end = end;
            }
            return;
        }
        self.ahead.push_back(Slice { end, bytes });
        self.trim_slices();
    }

    /// Keep the queue within its derived bound by merging the two oldest
    /// entries into one ending at the later of their ends: their bytes stay
    /// counted until the position passes both slices.
    fn trim_slices(&mut self) {
        while self.ahead.len() > self.max_slices {
            let Some(first) = self.ahead.pop_front() else {
                return;
            };
            let Some(second) = self.ahead.front_mut() else {
                self.ahead.push_front(first);
                return;
            };
            second.bytes = second.bytes.saturating_add(first.bytes);
            if pcr_signed_distance(second.end, first.end) > 0 {
                second.end = first.end;
            }
        }
    }

    fn time_lead(&self) -> Option<u64> {
        let latest = self.latest_media?;
        let anchor = self.position.or(self.first_media)?;
        let distance = pcr_signed_distance(anchor, latest);
        Some(if distance > 0 { distance as u64 } else { 0 })
    }

    fn bytes_ahead(&self) -> u64 {
        self.queued.saturating_add(self.pending)
    }

    pub(crate) fn pause_due(&self) -> bool {
        if self.paused || !self.enabled() {
            return false;
        }
        let time = self
            .time_bound
            .is_some_and(|cap| self.time_lead().is_some_and(|lead| lead >= cap));
        let bytes =
            !self.ahead.is_empty() && self.byte_bound.is_some_and(|cap| self.bytes_ahead() >= cap);
        time || bytes
    }

    pub(crate) fn resume_due(&self) -> bool {
        if !self.paused {
            return false;
        }
        let time = self.time_bound.is_none_or(|cap| {
            self.time_lead()
                .is_none_or(|lead| lead < cap / u64::from(RESUME_DIVISOR))
        });
        let bytes = self
            .byte_bound
            .is_none_or(|cap| self.bytes_ahead() < cap / u64::from(RESUME_DIVISOR));
        time && bytes
    }

    /// Start over for a new connection: drop the media baseline and every byte
    /// measure, but keep the last playback position (the player still holds
    /// it). The pause itself is cleared by the caller without a `ResumeRead`.
    pub(crate) fn reset(&mut self) {
        self.origin = None;
        self.first_media = None;
        self.latest_media = None;
        self.pending = 0;
        self.ahead.clear();
        self.queued = 0;
        self.paused = false;
    }

    /// Re-baseline after a discontinuity on the same connection. The pause and
    /// playback position survive, so a backward jump can resume and a forward
    /// one keeps its pause; the old timeline's bytes no longer describe what is
    /// ahead.
    pub(crate) fn reset_timeline(&mut self) {
        self.origin = None;
        self.first_media = None;
        self.latest_media = None;
        self.pending = 0;
        self.ahead.clear();
        self.queued = 0;
    }
}
