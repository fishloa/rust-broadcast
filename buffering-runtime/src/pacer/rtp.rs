//! Sans-IO RTP send pacer: spread one access unit's RTP packets over its
//! frame interval on top of the shared [`PacerCore`](super::clock::PacerCore).
//!
//! RFC 3550 §5.1 defines the RTP timestamp and nothing about spacing the
//! packets of one frame; this module supplies that schedule as plain data. A
//! frame is queued with its send clock reading and the wall instant it
//! arrived:
//!
//! - The **send clock** is the frame's decode timestamp (DTS) rescaled to the
//!   RTP clock, which is monotone by definition. The RTP timestamp is the
//!   presentation time and steps back on every reordered (B) frame, so it is
//!   never the send clock. A reading behind the previous one by more than the
//!   core's `pcr_step_max` (in ticks of this clock) is a source restart and
//!   goes to the core as a step, which re-anchors once; at or below the limit
//!   it is refused with [`RtpSendError::SendClockWentBack`] and nothing is
//!   queued. [`RtpSendPacer::on_discontinuity`] resets the core and the send
//!   clock.
//! - A frame's **interval** is its send clock delta to the next frame. Until
//!   the next frame arrives the previous delta stands in for it, or the
//!   configured initial interval for the first frame. A step beyond the step
//!   limit never changes it.
//! - A frame **starts** at the latest of its due time, its arrival and the
//!   previous frame's last due time, so frames never reorder and no packet
//!   is released early. It is spread over what remains of its nominal
//!   window `[due, due + spread x interval]` after its start, clamped at
//!   zero: it ends where it would have ended, and a frame with nothing left
//!   is released at once.
//! - A frame's unsent packets are **spread** evenly when its first packet
//!   leaves (on the previous delta) and **re-spread** when its successor
//!   arrives (on the exact delta): from the later of the arrival and their
//!   place on the exact line `[start, due + spread x delta]` to the line's
//!   end. Sent packets never move; the new line starts on or above the
//!   exact one and ends on it, so no packet is released early.
//!   [`RtpSendPacer::on_discontinuity`] locks the newest frame's span, which
//!   no later frame re-spreads.
//! - **`max_hold` is absolute**: no packet of a frame is due after the
//!   frame's start + `max_hold`; a spread that would run past it is
//!   compressed into it, never burst at it.
//! - A frame over `max_burst_packets` is spread like any other frame and
//!   reported as [`RtpPacingEvent::Overflow`].
//!
//! The frame due time is `anchor + (send reading - anchor reading) / clock
//! rate` from the core; its drift correction, offset settle, offset cap and
//! step limit apply to frames as they do to PCR readings.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;

use super::clock::{
    ClockError, MediaClock, PacerConfig, PacerCore, PacerEvent, PacerStats, Reading, Rtp,
};
use crate::error::{ConfigField, Error};

/// Fraction of the learned frame interval that a frame's packets span,
/// before a caller's [`RtpSpreadConfig::with_spread`] replaces it: the whole
/// interval.
pub const SPREAD_FRACTION: (u32, u32) = (1, 1);
/// Latest a packet may be due after its frame's start (100 ms): no packet of
/// a frame is due after the frame's start + `max_hold`.
pub const MAX_HOLD: Duration = Duration::from_millis(100);
/// Largest frame spread as a frame rather than reported as an overflow
/// (1 024 packets, about 1.4 MB of MP2T at seven TS packets per RTP packet).
pub const MAX_BURST_PACKETS: usize = 1_024;
/// Lag past the frame's due time before a frame is reported late (25 ms).
/// The clock drift is corrected only beyond the core's 20 ms deadband
/// ([`DRIFT_REBASE_TOLERANCE`](super::DRIFT_REBASE_TOLERANCE)), so a lag
/// within it is normal; late means late beyond what the correction
/// tolerates.
pub const LATE_THRESHOLD: Duration = Duration::from_millis(25);
/// Frame interval of the first frame, before a second send clock reading
/// gives a delta (40 ms, one 25 fps frame).
pub const INITIAL_INTERVAL: Duration = Duration::from_millis(40);

/// What the host logs or counts about [`RtpSendPacer`]'s decisions: the
/// core's own events and the RTP pacer's three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtpPacingEvent {
    /// The core anchored, re-anchored, drift-rebased or saw a reading late
    /// past the behind threshold.
    Core(PacerEvent),
    /// A frame exceeded `max_burst_packets`; it is still spread like any
    /// other frame.
    Overflow {
        /// The frame's packet count.
        packets: usize,
        /// The configured bound.
        limit: usize,
    },
    /// A frame arrived more than `late_threshold` past its due time; its
    /// packets are released immediately.
    Late {
        /// How late the frame arrived.
        by: Duration,
    },
}

impl RtpPacingEvent {
    /// Stable label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Core(event) => event.name(),
            Self::Overflow { .. } => "overflow",
            Self::Late { .. } => "late",
        }
    }
}
broadcast_core::impl_spec_display!(RtpPacingEvent);

/// A refused frame in [`RtpSendPacer::push_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtpSendError {
    /// A frame with no packets cannot be spread or released.
    #[error("an empty frame has no packets to pace")]
    EmptyFrame,
    /// The send clock stepped back by no more than the step limit: the caller
    /// passed a reordered timestamp (the RTP presentation time of a B frame)
    /// instead of the decode timestamp.
    #[error("send clock went back from {previous} to {send_ts} ticks; pass the decode timestamp")]
    #[non_exhaustive]
    SendClockWentBack {
        /// The previous frame's send clock reading.
        previous: u32,
        /// The refused reading.
        send_ts: u32,
    },
    /// The send clock did not advance: two frames share one decode
    /// timestamp; nothing is queued.
    #[error("send clock reading {send_ts} repeats the previous frame's")]
    #[non_exhaustive]
    DuplicateSendTs {
        /// The repeated reading.
        send_ts: u32,
    },
    /// The pacing core refused the frame's clock reading; nothing is queued.
    #[error(transparent)]
    Clock(#[from] ClockError),
}

impl RtpSendError {
    /// [`Self::SendClockWentBack`] from the previous reading and the refused
    /// one.
    #[must_use]
    pub const fn send_clock_went_back(previous: u32, send_ts: u32) -> Self {
        Self::SendClockWentBack { previous, send_ts }
    }

    /// [`Self::DuplicateSendTs`] for the repeated reading.
    #[must_use]
    pub const fn duplicate_send_ts(send_ts: u32) -> Self {
        Self::DuplicateSendTs { send_ts }
    }
}

/// Caller-owned boundaries of [`RtpSendPacer`] on top of [`PacerConfig`]:
/// spreading, hold, burst and lateness. No `Default`: start from a profile
/// preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct RtpSpreadConfig {
    /// Fraction of the learned frame interval over which a frame's packets
    /// are spread: numerator over denominator, at most one.
    pub spread: (u32, u32),
    /// Latest a packet may be due after its frame's start: no packet of a
    /// frame is due after the frame's start + `max_hold`, a re-spread
    /// included.
    pub max_hold: Duration,
    /// Largest frame spread as a frame; a bigger one is spread the same way
    /// and reported as [`RtpPacingEvent::Overflow`].
    pub max_burst_packets: usize,
    /// Lag past the frame's due time before a frame counts as late.
    pub late_threshold: Duration,
    /// Interval of the first frame, before a second send clock reading
    /// gives a delta.
    pub initial_interval: Duration,
}

impl RtpSpreadConfig {
    /// The [`broadcast_core::Profile`] preset. All profiles share the same
    /// numbers: this is a sender's pacing policy, not a memory budget.
    #[must_use]
    pub fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self {
            spread: SPREAD_FRACTION,
            max_hold: MAX_HOLD,
            max_burst_packets: MAX_BURST_PACKETS,
            late_threshold: LATE_THRESHOLD,
            initial_interval: INITIAL_INTERVAL,
        }
    }

    /// Replace [`Self::spread`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpSpread`] when the
    /// denominator is zero or the numerator exceeds it.
    pub fn with_spread(mut self, numerator: u32, denominator: u32) -> Result<Self, Error> {
        self.spread = (numerator, denominator);
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::max_hold`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpSpread`] when zero.
    pub fn with_max_hold(mut self, value: Duration) -> Result<Self, Error> {
        self.max_hold = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::max_burst_packets`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpBounds`] when zero.
    pub fn with_max_burst_packets(mut self, value: usize) -> Result<Self, Error> {
        self.max_burst_packets = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::late_threshold`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpBounds`] when zero.
    pub fn with_late_threshold(mut self, value: Duration) -> Result<Self, Error> {
        self.late_threshold = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::initial_interval`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpBounds`] when zero.
    pub fn with_initial_interval(mut self, value: Duration) -> Result<Self, Error> {
        self.initial_interval = value;
        self.validate()?;
        Ok(self)
    }

    /// Check every field.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming the failing field.
    pub fn validate(&self) -> Result<(), Error> {
        let (numerator, denominator) = self.spread;
        if denominator == 0 || numerator > denominator || self.max_hold.is_zero() {
            return Err(Error::InvalidConfig(ConfigField::RtpSpread));
        }
        if self.late_threshold.is_zero()
            || self.initial_interval.is_zero()
            || self.max_burst_packets == 0
        {
            return Err(Error::InvalidConfig(ConfigField::RtpBounds));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Scheduled<P> {
    packets: VecDeque<P>,
    count: usize,
    due: Instant,
    start: Instant,
    from: Instant,
    base: usize,
    step: Option<Duration>,
    released: usize,
    locked: bool,
}

impl<P> Scheduled<P> {
    fn packet_due(&self, ordinal: usize) -> Option<Instant> {
        let offset = self
            .step
            .unwrap_or_default()
            .as_nanos()
            .checked_mul(u128::try_from(ordinal.checked_sub(self.base)?).ok()?)?;
        let nanos = u128::from(self.from.as_nanos()).checked_add(offset)?;
        u64::try_from(nanos).ok().map(Instant::from_nanos)
    }

    /// Spread the unreleased packets evenly from the later of `floor` and
    /// their place on the line `[start, end]` to `end`, and return the last
    /// one's due time. Starting on or above that line and ending on it, no
    /// packet leaves before its place. `start + max_hold` caps the whole
    /// spread, so no packet of the frame is due after it.
    fn spread_to(&mut self, end: Instant, floor: Instant, max_hold: Duration) -> Option<Instant> {
        let remaining = self.count.checked_sub(self.released)?;
        let whole = end.saturating_duration_since(self.start);
        let place = self.start.checked_add(
            step_for(whole, self.count).checked_mul(u32::try_from(self.released).ok()?)?,
        )?;
        let hold = self.start.checked_add(max_hold).unwrap_or(end);
        let from = self.start.max(place).max(floor).min(hold);
        let span = end.min(hold).saturating_duration_since(from);
        self.from = from;
        self.base = self.released;
        self.step = Some(step_for(span, remaining));
        self.packet_due(self.count.checked_sub(1)?)
    }
}

fn step_for(span: Duration, packets: usize) -> Duration {
    if packets <= 1 {
        return Duration::ZERO;
    }
    Duration::from_nanos(nanos_of(span.as_nanos() / (packets - 1) as u128))
}

/// The RTP send pacer: frames in, packets out at their due instants, no clock
/// read and no I/O.
#[derive(Debug)]
pub struct RtpSendPacer<P, const HZ: u32 = { super::clock::RTP_DEFAULT_CLOCK_RATE }> {
    core: PacerCore<Rtp<HZ>>,
    spread: RtpSpreadConfig,
    last_send: Option<u32>,
    interval: Duration,
    pending: VecDeque<Scheduled<P>>,
    last_due: Option<Instant>,
    events: VecDeque<RtpPacingEvent>,
    releases: u64,
    overflows: u64,
}

impl<P, const HZ: u32> RtpSendPacer<P, HZ> {
    /// Build a pacer for an RTP clock of `HZ` Hz, checking both policies.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpClockRate`] when the
    /// rate is zero or too large, [`ConfigField::RtpLateThreshold`] when the
    /// late threshold is not above the core's drift deadband (a lag the
    /// drift correction tolerates is not late), or the failing field of
    /// either policy.
    pub fn new(core: PacerConfig, spread: RtpSpreadConfig) -> Result<Self, Error> {
        spread.validate()?;
        if spread.late_threshold <= core.drift_rebase_tolerance {
            return Err(Error::InvalidConfig(ConfigField::RtpLateThreshold));
        }
        let core = PacerCore::<Rtp<HZ>>::new(core)?;
        Ok(Self {
            core,
            spread,
            last_send: None,
            interval: spread.initial_interval,
            pending: VecDeque::new(),
            last_due: None,
            events: VecDeque::new(),
            releases: 0,
            overflows: 0,
        })
    }

    /// The clock rate the timestamps are on.
    #[must_use]
    pub fn clock_rate(&self) -> u32 {
        HZ
    }

    /// The current frame interval: the send clock delta between the last two
    /// frames within the step limit, or the configured initial interval.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Packets not yet released.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.pending
            .iter()
            .map(|frame| frame.packets.len())
            .sum::<usize>()
    }

    /// Packets released by [`poll`](Self::poll).
    #[must_use]
    pub fn released(&self) -> u64 {
        self.releases
    }

    /// Frames over the burst bound.
    #[must_use]
    pub fn overflows(&self) -> u64 {
        self.overflows
    }

    /// The core's counters.
    #[must_use]
    pub fn stats(&self) -> PacerStats {
        self.core.stats()
    }

    /// The core itself, for the stats.
    pub fn core_mut(&mut self) -> &mut PacerCore<Rtp<HZ>> {
        &mut self.core
    }

    /// Report a source discontinuity: the next frame anchors a fresh timeline
    /// at its arrival, and the send clock and the interval start over. The
    /// newest queued frame keeps the span of the interval it arrived with: it
    /// is spread on it now if it was not yet, and no later frame re-spreads
    /// it.
    pub fn on_discontinuity(&mut self) {
        if let Some(start) = self
            .pending
            .back()
            .filter(|frame| frame.step.is_none())
            .map(|frame| frame.start)
        {
            self.spread_newest(start);
        }
        if let Some(frame) = self.pending.back_mut() {
            frame.locked = true;
        }
        self.core.on_discontinuity();
        self.last_send = None;
        self.interval = self.spread.initial_interval;
    }

    /// Queue one access unit. `send_ts` is the frame's decode timestamp
    /// (DTS) rescaled to the RTP clock, never its RTP timestamp: the DTS is
    /// monotone in send order, the RTP timestamp of a reordered frame is not.
    /// A step back beyond the step limit is a source restart and re-anchors
    /// once. `now` is the caller's monotonic arrival instant.
    ///
    /// # Errors
    /// [`RtpSendError::EmptyFrame`] when `packets` is empty,
    /// [`RtpSendError::SendClockWentBack`] when `send_ts` is behind the
    /// previous reading by no more than the step limit,
    /// [`RtpSendError::DuplicateSendTs`] when it equals the previous reading,
    /// and
    /// [`RtpSendError::Clock`] when the core refuses the reading; the queue,
    /// the core and the interval are unchanged once this returns an error.
    pub fn push_frame(
        &mut self,
        packets: Vec<P>,
        send_ts: u32,
        now: Instant,
    ) -> Result<(), RtpSendError> {
        self.push_reading(packets, send_ts, Reading::rtp(send_ts, HZ, now))
    }

    fn push_reading(
        &mut self,
        packets: Vec<P>,
        send_ts: u32,
        reading: Reading,
    ) -> Result<(), RtpSendError> {
        let now = reading.instant();
        if packets.is_empty() {
            return Err(RtpSendError::EmptyFrame);
        }
        let interval = self.send_step(send_ts)?;
        let release = self.core.observe(reading)?;
        if let Some(interval) = interval {
            self.interval = interval;
        }
        self.last_send = Some(send_ts);

        if packets.len() > self.spread.max_burst_packets {
            self.overflows += 1;
            self.events.push_back(RtpPacingEvent::Overflow {
                packets: packets.len(),
                limit: self.spread.max_burst_packets,
            });
        }

        if let Some(event) = release.event() {
            self.events.push_back(RtpPacingEvent::Core(event));
        }
        let behind = self.core.last_behind();
        if behind > self.spread.late_threshold {
            self.events.push_back(RtpPacingEvent::Late { by: behind });
        }
        let due = release
            .at()
            .unwrap_or(now)
            .checked_sub(behind)
            .unwrap_or(Instant::ZERO);
        self.spread_newest(now);
        let start = self
            .last_due
            .map_or(due.max(now), |last| due.max(now).max(last));
        self.pending.push_back(Scheduled {
            count: packets.len(),
            packets: packets.into(),
            due,
            start,
            from: start,
            base: 0,
            step: None,
            released: 0,
            locked: false,
        });
        Ok(())
    }

    /// Release the packet due at `now`, one per call, in queue order: the
    /// packets of one frame leave in the order given and before any packet of
    /// a later frame. A packet is never released before its due time.
    pub fn poll(&mut self, now: Instant) -> Option<P> {
        self.peek(now)?;
        self.take_released()
    }

    /// Borrow the packet [`poll`](Self::poll) would release at `now` without
    /// removing it, so a host that can be cancelled (a dropped write) only
    /// commits the release with [`take_released`](Self::take_released) after
    /// the write succeeded.
    #[must_use]
    pub fn peek(&self, now: Instant) -> Option<&P> {
        now.checked_duration_since(self.next_deadline()?)?;
        self.pending.front()?.packets.front()
    }

    /// Commit the release of the packet [`peek`](Self::peek) borrowed: the
    /// packet leaves the queue and [`released`](Self::released) advances.
    pub fn take_released(&mut self) -> Option<P> {
        if self.pending.len() == 1
            && let Some(start) = self
                .pending
                .front()
                .filter(|frame| frame.step.is_none())
                .map(|frame| frame.start)
        {
            self.spread_newest(start);
        }
        let front = self.pending.front_mut()?;
        let packet = front.packets.pop_front()?;
        front.released += 1;
        if front.packets.is_empty() {
            self.pending.pop_front();
        }
        self.releases += 1;
        Some(packet)
    }

    /// The instant by which every packet of the frame at the head of the
    /// queue is due: its start + `max_hold`, or `None` when nothing is
    /// queued.
    #[must_use]
    pub fn hold_until(&self) -> Option<Instant> {
        let frame = self.pending.front()?;
        frame.start.checked_add(self.spread.max_hold)
    }

    /// The earliest instant at which [`poll`](Self::poll) can release a
    /// packet, or `None` when nothing is queued.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let frame = self.pending.front()?;
        frame.packet_due(frame.released)
    }

    /// Spread the newest frame's unreleased packets to the end of its window
    /// on the current interval, no earlier than `floor`: when its successor
    /// arrives (the interval is then its exact delta) or, failing that, when
    /// its first packet leaves (the previous delta).
    fn spread_newest(&mut self, floor: Instant) {
        let nominal = self.window_span(self.interval);
        let max_hold = self.spread.max_hold;
        let Some(frame) = self.pending.back_mut().filter(|frame| !frame.locked) else {
            return;
        };
        let Some(end) = frame.due.checked_add(nominal) else {
            return;
        };
        if let Some(last) = frame.spread_to(end, floor, max_hold) {
            self.last_due = Some(last);
        }
    }

    /// Drain the events the host logs or counts.
    pub fn take_events(&mut self) -> Vec<RtpPacingEvent> {
        self.events.drain(..).collect()
    }

    fn send_step(&self, send_ts: u32) -> Result<Option<Duration>, RtpSendError> {
        let Some(previous) = self.last_send else {
            return Ok(None);
        };
        let step = Rtp::<HZ>::signed_distance(
            Rtp::<HZ>::from_ticks_wrapping(u64::from(previous)),
            Rtp::<HZ>::from_ticks_wrapping(u64::from(send_ts)),
        );
        let limit = Rtp::<HZ>::ticks_in(self.core.config().pcr_step_max);
        if step.unsigned_abs() > limit {
            return Ok(None);
        }
        if step < 0 {
            return Err(RtpSendError::send_clock_went_back(previous, send_ts));
        }
        if step == 0 {
            return Err(RtpSendError::duplicate_send_ts(send_ts));
        }
        Ok(ticks_to_duration_unsigned(step.unsigned_abs(), HZ).filter(|span| !span.is_zero()))
    }

    fn window_span(&self, interval: Duration) -> Duration {
        let (numerator, denominator) = self.spread.spread;
        Duration::from_nanos(nanos_of(
            interval
                .as_nanos()
                .saturating_mul(u128::from(numerator))
                .checked_div(u128::from(denominator))
                .unwrap_or_default(),
        ))
    }
}

fn ticks_to_duration_unsigned(ticks: u64, clock_rate: u32) -> Option<Duration> {
    let nanos = u128::from(ticks)
        .checked_mul(u128::from(NANOS_PER_SEC))?
        .checked_div(u128::from(clock_rate))?;
    u64::try_from(nanos).ok().map(Duration::from_nanos)
}

fn nanos_of(value: u128) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{RtpSendError, RtpSendPacer, RtpSpreadConfig};
    use crate::pacer::clock::{ClockError, PacerConfig, Reading};
    use alloc::vec;
    use broadcast_core::Profile;
    use broadcast_core::stage::Instant;

    #[test]
    fn a_core_refusal_is_returned_and_queues_nothing() {
        let mut pacer = RtpSendPacer::<u32, 90_000>::new(
            PacerConfig::for_rtp_profile(Profile::Server),
            RtpSpreadConfig::for_profile(Profile::Server),
        )
        .unwrap();
        let now = Instant::from_millis(10);
        pacer.push_frame(vec![1, 2], 0, now).unwrap();
        let result = pacer.push_reading(vec![3, 4], 3_600, Reading::rtp(3_600, 48_000, now));
        assert_eq!(result, Err(RtpSendError::Clock(ClockError::ClockMismatch)));
        assert_eq!(pacer.queued(), 2);
        assert_eq!(pacer.stats().paced, 1);
        pacer.push_frame(vec![5], 3_600, now).unwrap();
        assert_eq!(pacer.queued(), 3);
    }
}
