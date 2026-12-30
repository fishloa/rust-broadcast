//! Read-ahead backpressure for the TS-over-HTTP source (issue #4085).
//!
//! A sans-IO session cannot stop a socket; the host can. This tracker measures
//! how far the media delivered so far runs ahead of the player, in media time
//! and in bytes of media still ahead of the playback position, and reports the
//! two transitions a host uses to stop and restart reading one connection.
//!
//! Every byte has an owner where it arrives:
//!
//! - a **segment pull** (HLS, DASH, Smooth) knows which request a byte belongs to. The bodies of
//!   media requests count while they arrive and until their samples are delivered, then each
//!   sample counts its own bytes until the player passes its end. Playlists, manifests and keys
//!   belong to nothing.
//! - **RTSP** counts the interleaved media frames. Answers, keep-alives and RTCP belong to nothing.
//! - **TS over HTTP** mixes media with tables and null packets, and only the demuxer can tell them
//!   apart. What arrived since the last sample counts, and the next sample takes it.
//!
//! Two rules follow, whatever the last reported position is: unplayed media stays under the byte
//! bound plus the unit in flight, and the byte bound never holds a reader whose player has nothing
//! left: it was given nothing yet, has passed everything, or stands still at the end for one slice.
//! Only more bytes can move that player on.

use alloc::collections::VecDeque;
use core::time::Duration;

use broadcast_common::clock33::{pcr_signed_distance, pcr_ticks_from_duration};
use broadcast_core::stage::Instant;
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

/// How the bytes of a source reach the gate.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pull {
    /// One connection carries media and everything else.
    Connection,
    /// Every media segment is a request of its own.
    Segments,
}

/// The read-ahead measure and its hysteresis state.
pub(crate) struct ReadAheadTracker {
    /// Time cap in 27 MHz ticks; `None` leaves the time measure uncapped.
    time_bound: Option<u64>,
    /// Byte cap on bytes still ahead of the playback position.
    byte_bound: Option<u64>,
    /// Presentation-time width of one queued entry, in 27 MHz ticks.
    slice_ticks: u64,
    /// The same width as a span of the host's clock.
    slice: Duration,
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
    /// When the position last changed on the timeline the queue describes; `None` when it was
    /// reported before a discontinuity or a new connection.
    moved_at: Option<Instant>,
    /// Latest delivered presentation start.
    latest_start: Option<u64>,
    pull: Pull,
    /// A connection's accepted bytes no delivered sample has taken yet.
    pending: u64,
    /// The connection's source holds samples back until its tracks are known: what is pending
    /// is media.
    samples_held: bool,
    /// Bytes of the media requests in flight, and of bodies that wait for one of them.
    in_flight: u64,
    /// Bytes that left `in_flight` and whose samples have not been delivered.
    released: u64,
    /// The samples delivered since the last [`Self::settle`]: their bytes and latest end.
    burst: Option<(u64, u64)>,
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
    pub(crate) fn new(
        read_ahead: ReadAhead,
        slice: Duration,
        max_slices_ceiling: usize,
        pull: Pull,
    ) -> Self {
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
            slice,
            max_slices,
            origin: None,
            first_media: None,
            latest_media: None,
            position: None,
            moved_at: None,
            latest_start: None,
            pull,
            pending: 0,
            samples_held: false,
            in_flight: 0,
            released: 0,
            burst: None,
            ahead: VecDeque::new(),
            queued: 0,
            paused: false,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.time_bound.is_some() || self.byte_bound.is_some()
    }

    /// One connection carries the media, and its end is the end of what was measured.
    pub(crate) fn is_on_connection(&self) -> bool {
        self.pull == Pull::Connection
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Bytes a connection accepted. They count until the next delivered sample takes them, but
    /// alone they never close the gate ([`Self::holds_media`]): a stream that never gives a sample
    /// is never paused, what a demuxer keeps of it is bounded by its own limits, and the rest is
    /// gone. A segment pull states its bytes with [`Self::set_in_flight`] instead.
    pub(crate) fn on_bytes(&mut self, len: usize) {
        if self.enabled() && self.pull == Pull::Connection {
            self.pending = self.pending.saturating_add(len as u64);
        }
    }

    /// Whether the connection's source holds samples back until its tracks are known.
    pub(crate) fn set_samples_held(&mut self, held: bool) {
        self.samples_held = held;
    }

    /// The bytes a segment pull holds in media requests now.
    pub(crate) fn set_in_flight(&mut self, bytes: u64) {
        self.released = self
            .released
            .saturating_add(self.in_flight.saturating_sub(bytes));
        self.in_flight = bytes;
    }

    /// The end of one round of deliveries of a segment pull. Container overhead of the bodies just
    /// delivered counts with their last sample. With no request in flight nothing is waited for:
    /// what gave no sample (a failed or undecodable body) is forgotten.
    pub(crate) fn settle(&mut self) {
        if let Some((bytes, end)) = self.burst.take() {
            let overhead = self.released.saturating_sub(bytes);
            self.released = 0;
            self.queue(end, overhead);
        }
        if self.in_flight == 0 {
            self.released = 0;
        }
    }

    fn queue(&mut self, end: u64, bytes: u64) {
        if bytes > 0 {
            self.queued = self.queued.saturating_add(bytes);
            self.push_slice(end, bytes);
        }
    }

    /// The player's latest position. Moving it drops every queued entry whose
    /// presentation end is at or behind it; an unchanged position drops
    /// nothing. Before the first position is reported nothing is dropped.
    pub(crate) fn on_position(&mut self, position: Option<u64>, now: Instant) {
        if !self.enabled() {
            return;
        }
        let Some(position) = position else {
            return;
        };
        if self.position == Some(position) {
            self.moved_at.get_or_insert(now);
            return;
        }
        self.moved_at = Some(now);
        self.position = Some(position);
        while let Some(front) = self.ahead.front() {
            if pcr_signed_distance(position, front.end) > 0 {
                break;
            }
            let bytes = front.bytes;
            self.ahead.pop_front();
            self.queued = self.queued.saturating_sub(bytes);
        }
        if self.ahead.is_empty() {
            self.pending = 0;
        }
    }

    /// A delivered sample of `len` bytes: `pts` and `end` are presentation start and end in the
    /// track's timescale. On a connection every byte accepted since the previous sample is
    /// attributed to this one, container overhead included: the demuxer has no finer mapping, and
    /// it keeps `pending` at most one feed's tail rather than letting overhead accumulate.
    pub(crate) fn on_sample(&mut self, pts: i64, end: i64, timescale: Timescale, len: usize) {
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
        self.latest_start = Some(match self.latest_start {
            Some(latest) if pcr_signed_distance(latest, start) <= 0 => latest,
            _ => start,
        });
        self.latest_media = Some(match self.latest_media {
            Some(latest) if pcr_signed_distance(latest, end) > 0 => end,
            Some(latest) => latest,
            None => end,
        });

        match self.pull {
            Pull::Connection => {
                let take = core::mem::take(&mut self.pending);
                self.queue(end, take);
            }
            Pull::Segments => {
                let len = len as u64;
                let (bytes, latest) = self.burst.unwrap_or((0, end));
                let latest = if pcr_signed_distance(latest, end) > 0 {
                    end
                } else {
                    latest
                };
                self.burst = Some((bytes.saturating_add(len), latest));
                self.queue(end, len);
            }
        }
    }

    /// Count `bytes` in the slice `end` falls in. The tracks of one segment are delivered one after
    /// the other, so a segment pull puts each into its place in presentation order. On a connection
    /// the tracks are interleaved and `bytes` is not one sample's alone: what ends before the
    /// newest slice counts with it, until the player has passed both.
    fn push_slice(&mut self, end: u64, bytes: u64) {
        let slice_of = |ticks: u64| ticks / self.slice_ticks;
        let mut at = self.ahead.len();
        while let Some(slice) = at.checked_sub(1).and_then(|i| self.ahead.get_mut(i)) {
            let same = slice_of(end) == slice_of(slice.end);
            let earlier = pcr_signed_distance(slice.end, end) <= 0;
            if same || (earlier && self.pull == Pull::Connection) {
                slice.bytes = slice.bytes.saturating_add(bytes);
                if !earlier {
                    slice.end = end;
                }
                return;
            }
            if !earlier {
                break;
            }
            at = at.saturating_sub(1);
        }
        self.ahead.insert(at, Slice { end, bytes });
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

    /// The player has come to the end of what it was given: it shows the last frame, or is within
    /// one slice of the end, and has not moved for one slice of the host's clock. The last position
    /// a host reports is the start of the frame on screen, short of that frame's end, and none
    /// follows until there is more to play. A player still on its way there is not at the end.
    fn player_at_end(&self, now: Instant) -> bool {
        self.end_due().is_some_and(|due| now >= due)
    }

    /// When a player that does not move until then counts as [`Self::player_at_end`].
    fn end_due(&self) -> Option<Instant> {
        let (position, moved) = (self.position?, self.moved_at?);
        let near = self.time_lead()? < self.slice_ticks
            || pcr_signed_distance(self.latest_start?, position) >= 0;
        near.then(|| moved.checked_add(self.slice)).flatten()
    }

    /// The instant at which a paused reader may have to be released though nothing else happens.
    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.end_due()
            .filter(|due| self.paused && self.byte_bound.is_some() && now < *due)
    }

    /// Delivered bytes the player has still to reach.
    fn unplayed(&self, now: Instant) -> u64 {
        if self.player_at_end(now) {
            0
        } else {
            self.queued
        }
    }

    pub(crate) fn pause_due(&self, now: Instant) -> bool {
        if self.paused || !self.enabled() {
            return false;
        }
        let time = self
            .time_bound
            .is_some_and(|cap| self.time_lead().is_some_and(|lead| lead >= cap));
        let bytes = self
            .byte_bound
            .is_some_and(|cap| self.holds_media(now) && self.held(now) >= cap);
        time || bytes
    }

    /// Bytes the gate counts now.
    fn held(&self, now: Instant) -> u64 {
        self.unplayed(now)
            .saturating_add(self.pending)
            .saturating_add(self.in_flight)
            .saturating_add(self.released)
    }

    /// Something here is still to be played without the source being read further. Without it
    /// the byte gate is open whatever has arrived: nothing but more bytes can move the player on.
    fn holds_media(&self, now: Instant) -> bool {
        self.samples_held || self.in_flight > 0 || self.unplayed(now) > 0
    }

    pub(crate) fn resume_due(&self, now: Instant) -> bool {
        if !self.paused {
            return false;
        }
        let time = self.time_bound.is_none_or(|cap| {
            self.time_lead()
                .is_none_or(|lead| lead < cap / u64::from(RESUME_DIVISOR))
        });
        let bytes = !self.holds_media(now)
            || self
                .byte_bound
                .is_none_or(|cap| self.held(now) < cap / u64::from(RESUME_DIVISOR));
        time && bytes
    }

    /// Start over for a new connection: drop the media baseline and every byte
    /// measure, but keep the last playback position (the player still holds
    /// it). The pause itself is cleared by the caller without a `ResumeRead`.
    pub(crate) fn reset(&mut self) {
        self.origin = None;
        self.first_media = None;
        self.latest_media = None;
        self.forget_bytes();
        self.in_flight = 0;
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
        self.forget_bytes();
    }

    fn forget_bytes(&mut self) {
        self.moved_at = None;
        self.latest_start = None;
        self.pending = 0;
        self.released = 0;
        self.burst = None;
        self.ahead.clear();
        self.queued = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: u64 = 1_000;
    const SLICE: Duration = Duration::from_millis(100);
    const TICKS_PER_MS: u64 = 27_000;
    const FRAME_MS: i64 = 40;

    fn ms(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    fn tracker(pull: Pull) -> ReadAheadTracker {
        ReadAheadTracker::new(ReadAhead::bytes(CAP), SLICE, 64, pull)
    }

    impl ReadAheadTracker {
        fn frame(&mut self, start_ms: i64, len: usize) {
            let timescale = Timescale::new(1_000).expect("a timescale");
            self.on_sample(start_ms, start_ms + FRAME_MS, timescale, len);
        }

        fn player_at(&mut self, position_ms: u64, now: Instant) {
            self.on_position(Some(position_ms * TICKS_PER_MS), now);
        }

        fn pause(&mut self, now: Instant) {
            assert!(self.pause_due(now));
            self.set_paused(true);
        }
    }

    #[test]
    fn bytes_no_sample_took_never_close_the_gate_alone_but_count_with_queued_media() {
        let mut gate = tracker(Pull::Connection);
        gate.on_bytes(100 * CAP as usize);
        assert!(!gate.pause_due(ms(0)), "nothing was given to the player");
        gate.reset();
        gate.on_bytes(10);
        gate.frame(0, 10);
        gate.on_bytes(CAP as usize - 11);
        assert!(!gate.pause_due(ms(0)));
        gate.on_bytes(1);
        assert!(gate.pause_due(ms(0)));
    }

    #[test]
    fn samples_held_back_by_the_source_are_media_too() {
        let mut gate = tracker(Pull::Connection);
        gate.set_samples_held(true);
        gate.on_bytes(CAP as usize);
        gate.pause(ms(0));
        assert!(!gate.resume_due(ms(3_600_000)));
        gate.set_samples_held(false);
        assert!(gate.resume_due(ms(0)));
    }

    #[test]
    fn a_partial_unit_holds_a_paused_reader_while_the_player_has_media() {
        let mut gate = tracker(Pull::Connection);
        for n in 0..10 {
            gate.on_bytes(40);
            gate.frame(n * FRAME_MS, 40);
        }
        gate.on_bytes(600);
        gate.player_at(0, ms(0));
        gate.pause(ms(0));
        gate.player_at(200, ms(200));
        assert!(
            !gate.resume_due(ms(200)),
            "600 bytes of a unit still to come are over half the bound"
        );
    }

    #[test]
    fn a_player_that_stands_still_at_the_end_releases_the_gate_after_one_slice() {
        let mut gate = tracker(Pull::Connection);
        gate.on_bytes(CAP as usize);
        gate.frame(0, 900);
        gate.on_bytes(CAP as usize);
        gate.player_at(1, ms(1_000));
        gate.pause(ms(1_000));
        assert_eq!(gate.next_deadline(ms(1_000)), Some(ms(1_100)));
        assert!(!gate.resume_due(ms(1_099)));
        assert!(gate.resume_due(ms(1_100)));
        assert_eq!(gate.next_deadline(ms(1_100)), None);
        gate.player_at(2, ms(1_099));
        assert!(!gate.resume_due(ms(1_100)), "the player still moves");
    }

    #[test]
    fn the_start_of_a_long_last_frame_is_the_end() {
        let mut gate = tracker(Pull::Connection);
        let timescale = Timescale::new(1_000).expect("a timescale");
        gate.on_bytes(CAP as usize);
        gate.on_sample(0, 500, timescale, 900);
        gate.player_at(0, ms(0));
        gate.pause(ms(0));
        assert!(gate.resume_due(ms(100)));
    }

    #[test]
    fn a_player_that_stands_still_before_the_end_keeps_the_gate_closed() {
        let mut gate = tracker(Pull::Connection);
        for n in 0..10 {
            gate.on_bytes(100);
            gate.frame(n * FRAME_MS, 100);
        }
        gate.pause(ms(0));
        gate.player_at(100, ms(0));
        assert_eq!(gate.next_deadline(ms(0)), None);
        assert!(!gate.resume_due(ms(3_600_000)));
    }

    #[test]
    fn a_position_from_before_a_discontinuity_is_not_the_end_of_the_new_timeline() {
        let mut gate = tracker(Pull::Connection);
        gate.player_at(5_000, ms(0));
        gate.reset_timeline();
        for n in 0..10 {
            gate.on_bytes(100);
            gate.frame(n * FRAME_MS, 100);
        }
        assert!(gate.pause_due(ms(3_600_000)));
    }

    #[test]
    fn a_discontinuity_forgets_the_bytes_of_the_old_timeline() {
        for pull in [Pull::Connection, Pull::Segments] {
            let mut gate = tracker(pull);
            gate.on_bytes(CAP as usize);
            gate.frame(0, CAP as usize);
            gate.pause(ms(0));
            gate.reset_timeline();
            assert!(gate.resume_due(ms(0)));
            gate.set_paused(false);
            gate.on_bytes(20);
            gate.frame(9_000, 20);
            assert!(!gate.pause_due(ms(0)), "the old bytes came back");
        }
    }

    #[test]
    fn a_segment_counts_while_it_arrives_and_then_as_its_samples() {
        let mut gate = tracker(Pull::Segments);
        gate.on_bytes(100 * CAP as usize);
        assert!(!gate.pause_due(ms(0)), "a playlist belongs to nothing");
        gate.set_in_flight(CAP - 1);
        gate.settle();
        assert!(!gate.pause_due(ms(0)));
        gate.set_in_flight(CAP);
        gate.settle();
        gate.pause(ms(0));

        gate.set_in_flight(0);
        gate.frame(0, 350);
        gate.frame(400, 250);
        // The second track of the segment comes after the first.
        gate.frame(0, 200);
        gate.settle();
        assert!(!gate.resume_due(ms(0)), "1000 bytes are still to be played");
        gate.player_at(39, ms(0));
        assert!(!gate.resume_due(ms(0)));
        gate.player_at(40, ms(0));
        assert!(
            gate.resume_due(ms(0)),
            "250 of the late frame and 200 of overhead are left"
        );
        gate.set_in_flight(CAP / 10);
        assert!(!gate.resume_due(ms(0)), "and the next segment");
        gate.set_in_flight(0);
        gate.player_at(440, ms(0));
        assert!(gate.resume_due(ms(0)));
    }

    #[test]
    fn a_segment_that_gives_no_sample_is_forgotten_once_nothing_is_in_flight() {
        let mut gate = tracker(Pull::Segments);
        gate.set_in_flight(CAP);
        gate.settle();
        gate.pause(ms(0));
        gate.set_in_flight(CAP / 10);
        gate.settle();
        assert!(!gate.resume_due(ms(0)), "another request may wait for it");
        gate.set_in_flight(0);
        gate.settle();
        assert!(gate.resume_due(ms(0)));
    }

    #[test]
    fn what_a_forgotten_segment_held_does_not_count_against_the_next_request() {
        let mut gate = tracker(Pull::Segments);
        gate.set_in_flight(CAP);
        gate.set_in_flight(0);
        gate.settle();
        gate.set_in_flight(CAP / 2);
        assert!(
            !gate.pause_due(ms(0)),
            "the bytes of the forgotten segment came back"
        );
    }

    #[test]
    fn a_player_standing_still_at_the_end_of_a_new_timeline_is_the_end_when_it_repeats_its_position()
     {
        let mut gate = tracker(Pull::Connection);
        gate.player_at(1, ms(0));
        gate.reset_timeline();
        gate.on_bytes(CAP as usize);
        gate.frame(0, 900);
        gate.on_bytes(CAP as usize);
        gate.player_at(1, ms(1_000));
        gate.pause(ms(1_000));
        assert!(!gate.resume_due(ms(1_099)));
        assert!(gate.resume_due(ms(1_100)));
    }
}
