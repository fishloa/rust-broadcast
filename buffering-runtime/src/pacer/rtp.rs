//! Sans-IO RTP send pacer: spread one access unit's RTP packets over its
//! frame interval on top of the shared [`PacerCore`](super::clock::PacerCore).
//!
//! RFC 3550 §5.1 defines the RTP timestamp and nothing about spacing the
//! packets of one frame; this module supplies that schedule as plain data. A
//! frame is queued with its send clock reading (the caller's decode timestamp
//! rescaled to the RTP clock, or the frame's RTP timestamp when it has no
//! separate one) and the wall instant it arrived:
//!
//! - The **send clock** is monotone in send order. A send reading behind the
//!   newest one sent by at most the core's `pcr_step_max` (in ticks of this
//!   clock) takes the newest reading — a reordered frame (B-frame) — so it
//!   neither re-anchors nor moves the learned interval. A larger backward
//!   step is a source restart and goes to the core as a step, which re-anchors
//!   once. [`RtpSendPacer::on_discontinuity`] resets the monotone state and
//!   the interval learner as well as the core.
//! - The **frame interval** is the monotone send clock's advance over the
//!   last `interval_window` frames divided by the window: a backward step
//!   never disturbs it, and the configured initial interval is used until a
//!   full window of frames has been seen.
//! - Each packet's **due time** is fixed when its frame is scheduled:
//!   `frame due + step x ordinal`, `step = spread x window span`, where the
//!   frame spans its nominal window `spread x interval` at its due time. A
//!   frame whose due time is already past is spread only over the remainder
//!   of that window (`due + spread x interval - now`), clamped at zero: it
//!   ends where it would have ended, and a frame with nothing left is
//!   released at once. Scheduling a later frame never changes a due time.
//! - A frame arriving while the previous frame still has packets queued
//!   releases the previous frame's remaining packets immediately, then
//!   spreads the new one.
//! - No packet is held past its frame's due time + `max_hold`.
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

use super::clock::{MediaClock, PacerConfig, PacerCore, PacerEvent, PacerStats, Reading, Rtp};
use crate::error::{ConfigField, Error};

/// Fraction of the learned frame interval that a frame's packets span,
/// before a caller's [`RtpSpreadConfig::with_spread`] replaces it: the whole
/// interval.
pub const SPREAD_FRACTION: (u32, u32) = (1, 1);
/// Longest a packet may be held past its frame's due time (100 ms).
pub const MAX_HOLD: Duration = Duration::from_millis(100);
/// Largest frame spread as a frame rather than reported as an overflow
/// (1 024 packets, about 1.4 MB of MP2T at seven TS packets per RTP packet).
pub const MAX_BURST_PACKETS: usize = 1_024;
/// Lag past the frame's due time before a frame is reported late (5 ms).
pub const LATE_THRESHOLD: Duration = Duration::from_millis(5);
/// Frame interval used until a full window establishes the learned one
/// (40 ms, one 25 fps frame).
pub const INITIAL_INTERVAL: Duration = Duration::from_millis(40);
/// Frames in the window the learned frame interval averages over (8).
pub const INTERVAL_WINDOW: u32 = 8;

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
    /// Longest a packet may be held past its frame's due time.
    pub max_hold: Duration,
    /// Largest frame spread as a frame; a bigger one is spread the same way
    /// and reported as [`RtpPacingEvent::Overflow`].
    pub max_burst_packets: usize,
    /// Lag past the frame's due time before a frame counts as late.
    pub late_threshold: Duration,
    /// Frame interval assumed until a full window establishes the learned
    /// one.
    pub initial_interval: Duration,
    /// Frames the learned frame interval averages the monotone send clock's
    /// advance over: `advance over the last interval_window frames /
    /// interval_window` (8).
    pub interval_window: u32,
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
            interval_window: INTERVAL_WINDOW,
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

    /// Replace [`Self::interval_window`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpBounds`] when zero.
    pub fn with_interval_window(mut self, value: u32) -> Result<Self, Error> {
        self.interval_window = value;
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
            || self.interval_window == 0
        {
            return Err(Error::InvalidConfig(ConfigField::RtpBounds));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Immediate<P> {
    packet: P,
    at: Instant,
}

#[derive(Debug, PartialEq, Eq)]
struct Scheduled<P> {
    packets: VecDeque<P>,
    due: Instant,
    step: Duration,
    released: usize,
}

impl<P> Scheduled<P> {
    fn packet_due(&self) -> Option<Instant> {
        let offset = self
            .step
            .as_nanos()
            .checked_mul(u128::try_from(self.released).ok()?)?;
        let nanos = u128::from(self.due.as_nanos()).checked_add(offset)?;
        u64::try_from(nanos).ok().map(Instant::from_nanos)
    }
}

/// The RTP send pacer: frames in, packets out at their due instants, no clock
/// read and no I/O.
#[derive(Debug)]
pub struct RtpSendPacer<P, const HZ: u32 = { super::clock::RTP_DEFAULT_CLOCK_RATE }> {
    core: PacerCore<Rtp<HZ>>,
    spread: RtpSpreadConfig,
    last_send: Option<u32>,
    window: VecDeque<u32>,
    interval: Duration,
    pending: VecDeque<Scheduled<P>>,
    immediate: VecDeque<Immediate<P>>,
    events: VecDeque<RtpPacingEvent>,
    releases: u64,
    overflows: u64,
}

impl<P, const HZ: u32> RtpSendPacer<P, HZ> {
    /// Build a pacer for an RTP clock of `HZ` Hz, checking both policies.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpClockRate`] when the
    /// rate is zero or too large, or the failing field of either policy.
    pub fn new(core: PacerConfig, spread: RtpSpreadConfig) -> Result<Self, Error> {
        spread.validate()?;
        let core = PacerCore::<Rtp<HZ>>::new(core)?;
        Ok(Self {
            core,
            spread,
            last_send: None,
            window: VecDeque::new(),
            interval: spread.initial_interval,
            pending: VecDeque::new(),
            immediate: VecDeque::new(),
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

    /// The learned frame interval: the configured initial one until a full
    /// `interval_window` of frames has been seen.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Packets not yet released.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.immediate.len()
            + self
                .pending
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
    /// at its arrival, and the monotone send clock and the interval learner
    /// start over.
    pub fn on_discontinuity(&mut self) {
        self.core.on_discontinuity();
        self.last_send = None;
        self.window.clear();
        self.interval = self.spread.initial_interval;
    }

    /// Queue one access unit. `send_ts` is the pacing clock in RTP ticks: the
    /// frame's decode timestamp rescaled to the RTP clock when the caller has
    /// one, otherwise its RTP timestamp. The clock is monotone in send order:
    /// a value behind the newest one sent by at most the step limit takes the
    /// newest one (a reordered frame), a larger backward step is a source
    /// restart and re-anchors once. `now` is the caller's monotonic arrival
    /// instant.
    ///
    /// # Errors
    /// [`RtpSendError::EmptyFrame`] when `packets` is empty; the queue and
    /// the learned interval are unchanged once this returns.
    pub fn push_frame(
        &mut self,
        packets: Vec<P>,
        send_ts: u32,
        now: Instant,
    ) -> Result<(), RtpSendError> {
        if packets.is_empty() {
            return Err(RtpSendError::EmptyFrame);
        }
        let send = self.resolve_send(send_ts)?;
        self.learn_interval(send);
        self.last_send = Some(send);

        if packets.len() > self.spread.max_burst_packets {
            self.overflows += 1;
            self.events.push_back(RtpPacingEvent::Overflow {
                packets: packets.len(),
                limit: self.spread.max_burst_packets,
            });
        }

        self.flush_pending(now);

        let Ok(release) = self.core.observe(Reading::rtp(send, HZ, now)) else {
            return Ok(());
        };
        if let Some(event) = release.event() {
            self.events.push_back(RtpPacingEvent::Core(event));
        }
        let behind = self.core.last_behind();
        if behind > self.spread.late_threshold {
            self.events.push_back(RtpPacingEvent::Late { by: behind });
        }
        let due = release.at().unwrap_or(now);
        let scheduled_due = due.checked_sub(behind).unwrap_or(Instant::ZERO);
        let (frame_due, step) = self.schedule(scheduled_due, now, packets.len());
        self.pending.push_back(Scheduled {
            packets: packets.into(),
            due: frame_due,
            step,
            released: 0,
        });
        Ok(())
    }

    /// Release the packet due at `now`, one per call, in queue order: the
    /// packets of one frame leave in the order given, and the remaining
    /// packets of a frame overtaken by the next one leave before any packet
    /// of the new frame. A packet is not released before its due time.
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
        if let Some(front) = self.immediate.front() {
            return now.checked_duration_since(front.at).map(|_| &front.packet);
        }
        let frame = self.pending.front()?;
        let ready = frame.packet_due()?.min(self.hold_limit(frame.due));
        now.checked_duration_since(ready)?;
        frame.packets.front()
    }

    /// Commit the release of the packet [`peek`](Self::peek) borrowed: the
    /// packet leaves the queue and [`released`](Self::released) advances.
    pub fn take_released(&mut self) -> Option<P> {
        if !self.immediate.is_empty() {
            let ready = self.immediate.pop_front()?;
            self.releases += 1;
            return Some(ready.packet);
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

    /// The earliest instant at which [`poll`](Self::poll) can release a
    /// packet, or `None` when nothing is queued.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if let Some(front) = self.immediate.front() {
            return Some(front.at);
        }
        let frame = self.pending.front()?;
        Some(frame.packet_due()?.min(self.hold_limit(frame.due)))
    }

    fn hold_limit(&self, frame_due: Instant) -> Instant {
        frame_due
            .checked_add(self.spread.max_hold)
            .unwrap_or(Instant::from_nanos(u64::MAX))
    }

    /// Drain the events the host logs or counts.
    pub fn take_events(&mut self) -> Vec<RtpPacingEvent> {
        self.events.drain(..).collect()
    }

    fn resolve_send(&self, send_ts: u32) -> Result<u32, RtpSendError> {
        let Some(last) = self.last_send else {
            return Ok(send_ts);
        };
        let step = Rtp::<HZ>::signed_distance(
            Rtp::<HZ>::from_ticks_wrapping(u64::from(last)),
            Rtp::<HZ>::from_ticks_wrapping(u64::from(send_ts)),
        );
        if step >= 0 {
            return Ok(send_ts);
        }
        let back = step.unsigned_abs();
        let limit = i128::from(ticks_of_rtp::<HZ>(self.core.config().pcr_step_max));
        if i128::from(back) <= limit {
            Ok(last)
        } else {
            Ok(send_ts)
        }
    }

    fn learn_interval(&mut self, send: u32) {
        let Some(last) = self.last_send else {
            return;
        };
        let advance = Rtp::<HZ>::signed_distance(
            Rtp::<HZ>::from_ticks_wrapping(u64::from(last)),
            Rtp::<HZ>::from_ticks_wrapping(u64::from(send)),
        );
        if advance < 0 {
            return;
        }
        let window = self.spread.interval_window;
        if self.window.len() == usize::try_from(window).unwrap_or(usize::MAX) {
            self.window.pop_front();
        }
        self.window
            .push_back(u32::try_from(advance).unwrap_or(u32::MAX));
        let total: u64 = self.window.iter().map(|step| u64::from(*step)).sum();
        let samples = u64::try_from(self.window.len()).unwrap_or(1).max(1);
        let ticks_per_frame = total / samples;
        if let Some(interval) = ticks_to_duration_unsigned(ticks_per_frame, HZ)
            && !interval.is_zero()
        {
            self.interval = interval;
        }
    }

    fn schedule(&self, due: Instant, now: Instant, packets: usize) -> (Instant, Duration) {
        let nominal = self.window_span(self.interval);
        let (frame_due, span) = match now.checked_duration_since(due) {
            Some(_) => {
                let end = due.checked_add(nominal);
                let remaining = end
                    .and_then(|end| end.checked_duration_since(now))
                    .unwrap_or(Duration::ZERO);
                (now, remaining)
            }
            None => (due, nominal),
        };
        (frame_due, self.step_for(span, packets))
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

    fn step_for(&self, span: Duration, packets: usize) -> Duration {
        if packets <= 1 {
            return Duration::ZERO;
        }
        Duration::from_nanos(nanos_of(span.as_nanos() / (packets - 1) as u128))
    }

    fn flush_pending(&mut self, now: Instant) {
        while let Some(frame) = self.pending.pop_front() {
            for packet in frame.packets {
                self.immediate.push_back(Immediate { packet, at: now });
            }
        }
    }
}

fn ticks_of_rtp<const HZ: u32>(span: Duration) -> u64 {
    let nanos = u128::from(u64::try_from(span.as_nanos()).unwrap_or(u64::MAX));
    u64::try_from(nanos * u128::from(HZ) / u128::from(NANOS_PER_SEC)).unwrap_or(u64::MAX)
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
