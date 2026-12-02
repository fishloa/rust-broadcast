//! [`Stage`] — the incremental-drive contract every streaming stage in the
//! workspace adopts (media-plane migration step 1), plus the [`Instant`]
//! clock it is driven on.
//!
//! # Why
//!
//! The streaming families in the workspace grew "keep me fed" APIs, each
//! shaped differently: a `feed` returning `()` with output pulled through a
//! separate accessor, a `feed` returning only a `Result`, a `push` returning
//! the completed segment inline, and segmenters splitting draining into several
//! `take_*` methods. None of them carry a clock, which blocks deadline-driven
//! work (rate-scheduled SI emission, RTCP timeout, segment-boundary timers)
//! from sharing a driver loop with the byte-shovelling stages. `Stage` unifies
//! the shape: push input in with
//! [`Stage::feed`], pull typed output out with [`Stage::poll`] (repeatable,
//! decoupled from `feed`), signal end-of-input with [`Stage::finish`], and let
//! time-driven work happen via [`Stage::next_deadline`] / [`Stage::on_deadline`]
//! — all without requiring a full media IR or any concrete codec type.
//!
//! # `In`: a per-implementor input type, not hardcoded bytes
//!
//! The container-demux family's real input is bytes (`&[u8]`), but a
//! sample-consuming stage's real input is a typed `(track_id, Sample)` — there
//! is no useful byte encoding of a `Sample` that any caller wants, so forcing
//! `feed(&[u8], _)` on a segmenter would mean either inventing a fake wire
//! format nobody consumes or silently discarding real structure. [`Stage::In`]
//! is a generic associated type precisely so each implementor states its own
//! honest input shape — `&'a [u8]` for byte-stream stages, `(u32, Sample)` for
//! the segmenters — while [`Stage::Out`]/[`Stage::Error`] stay per-implementor
//! too. This is what lets one driver loop, generic only over `S: Stage`, span
//! both families (see `transmux/tests/it/stage.rs`'s `drive` helper).
//!
//! This module defines the trait plus its two small supporting types. The
//! media-plane byte stages implement it; see
//! `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` for the
//! migration it shapes.
//!
//! # Clock: why a clock parameter at all
//!
//! A clockless `Stage` would only fit the container-demux family. Several
//! drive loops already take a clock and cannot be expressed without one:
//!
//! - `dvb_conformance::ConformanceMonitor::feed(pkt, t: Duration)` — TR 101 290
//!   timing indicators need packet arrival time.
//! - `dvb_si::mux::SiMux::poll_into(now: Instant, out)` — PSI/SI re-emission
//!   is rate-scheduled, not event-driven.
//! - `media_doctor::WatchState::feed_datagram(payload, clock: Duration)` —
//!   datagram-loss/jitter watch state needs wall-clock deltas.
//!
//! So the clock is on the trait from the start, not bolted on later.
//!
//! # `Instant`, not `std::time::Instant`
//!
//! `broadcast-core` is `#![no_std]`, and `std::time::Instant` cannot exist in
//! a build without the `std` feature. [`Instant`] is a plain `u64` nanosecond
//! count from an epoch the *driver* chooses (not the stage), which is the
//! resolution of [`Duration`], so `Instant` plus or minus a `Duration` is
//! exact. A driver that does have `std` derives one from a pair of
//! `std::time::Instant`s via [`Instant::from_instant`].
//!
//! Arithmetic on a *reading* saturates instead of panicking, since a stage
//! must never crash on a clock that runs backwards or wraps. A *deadline* is
//! [`Instant::checked_add`]: an instant that does not fit the clock can
//! never be reached, so it is a timer that never fires (`None`), never a
//! saturated instant that reads as "due now" forever (the time rule in
//! `docs/API-CONVENTIONS.md`).

use core::time::Duration;

use crate::units::{NANOS_PER_MICRO, NANOS_PER_MILLI, NANOS_PER_SEC};

/// `duration` in whole nanoseconds, saturating past 584 years.
const fn saturating_nanos(duration: Duration) -> u64 {
    duration
        .as_secs()
        .saturating_mul(NANOS_PER_SEC)
        .saturating_add(duration.subsec_nanos() as u64)
}

/// `duration` in whole nanoseconds, or `None` past 584 years.
const fn duration_nanos(duration: Duration) -> Option<u64> {
    match duration.as_secs().checked_mul(NANOS_PER_SEC) {
        Some(secs) => secs.checked_add(duration.subsec_nanos() as u64),
        None => None,
    }
}

/// Monotonic nanoseconds from an epoch the driver chooses.
///
/// This is a host's monotonic "now" and the deadlines computed from it, never
/// a wall clock and never a media clock (those are `broadcast_common::clock33`'s
/// 90 kHz / 27 MHz values and [`Timescale`](crate::timescale::Timescale) ticks).
/// The epoch (what `0` means) is entirely up to whatever is driving the
/// [`Stage`]: stages treat `Instant` as an opaque, monotonically non-decreasing
/// counter and never assume it relates to wall-clock time. A `u64` of
/// nanoseconds runs for 584 years from that epoch.
///
/// The count is private and every constructor and accessor names its unit.
/// Rounding rule: a conversion *to* a coarser unit ([`as_micros`](Self::as_micros),
/// [`as_millis`](Self::as_millis)) floors; a conversion *from* a coarser unit
/// ([`from_micros`](Self::from_micros), [`from_millis`](Self::from_millis),
/// [`after_epoch`](Self::after_epoch)) is exact up to saturation at the end of
/// the clock.
///
/// There are no `Add`/`Sub` operators: they would have to panic or wrap. A
/// deadline is [`checked_add`](Self::checked_add) (`None`: never fires); the
/// `saturating_*` methods clamp a reading to the clock's range.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub struct Instant(u64);

impl Instant {
    /// The driver's epoch.
    pub const ZERO: Instant = Instant(0);

    /// `nanos` nanoseconds after the epoch, exactly.
    pub const fn from_nanos(nanos: u64) -> Self {
        Instant(nanos)
    }

    /// `micros` microseconds after the epoch, saturating at the end of the
    /// clock.
    pub const fn from_micros(micros: u64) -> Self {
        Instant(micros.saturating_mul(NANOS_PER_MICRO))
    }

    /// `millis` milliseconds after the epoch, saturating at the end of the
    /// clock.
    pub const fn from_millis(millis: u64) -> Self {
        Instant(millis.saturating_mul(NANOS_PER_MILLI))
    }

    /// `elapsed` after the epoch, exact to the nanosecond, saturating at the
    /// end of the clock.
    pub const fn after_epoch(elapsed: Duration) -> Self {
        Instant(saturating_nanos(elapsed))
    }

    /// Nanoseconds since the epoch, exactly.
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// Whole microseconds since the epoch (floor).
    pub const fn as_micros(self) -> u64 {
        self.0 / NANOS_PER_MICRO
    }

    /// Whole milliseconds since the epoch (floor).
    pub const fn as_millis(self) -> u64 {
        self.0 / NANOS_PER_MILLI
    }

    /// The time since the epoch, exactly.
    pub const fn since_epoch(self) -> Duration {
        Duration::from_nanos(self.0)
    }

    /// `self + span`, or `None` when that instant does not fit the clock.
    ///
    /// This is how a deadline is computed: an instant that does not fit can
    /// never be reached, which is a timer that never fires, not one that fires
    /// at the largest value the type can hold (see the time rule in
    /// `docs/API-CONVENTIONS.md`).
    pub const fn checked_add(self, span: Duration) -> Option<Self> {
        match duration_nanos(span) {
            Some(nanos) => match self.0.checked_add(nanos) {
                Some(sum) => Some(Instant(sum)),
                None => None,
            },
            None => None,
        }
    }

    /// `self - span`, or `None` when that instant precedes the epoch (a
    /// look-back window that reaches before the clock started).
    pub const fn checked_sub(self, span: Duration) -> Option<Self> {
        match duration_nanos(span) {
            Some(nanos) => match self.0.checked_sub(nanos) {
                Some(difference) => Some(Instant(difference)),
                None => None,
            },
            None => None,
        }
    }

    /// `self + span`, saturating at the end of the clock.
    ///
    /// Not for deadlines: a saturated deadline reads as "due now" forever. Use
    /// [`checked_add`](Self::checked_add) for those. This clamps a reading to
    /// the end of the value range.
    pub const fn saturating_add(self, span: Duration) -> Self {
        Instant(self.0.saturating_add(saturating_nanos(span)))
    }

    /// `self - span`, saturating at the epoch.
    pub const fn saturating_sub(self, span: Duration) -> Self {
        Instant(self.0.saturating_sub(saturating_nanos(span)))
    }

    /// The time from `earlier` to `self`, or `None` when `earlier` is later.
    pub const fn checked_duration_since(self, earlier: Instant) -> Option<Duration> {
        match self.0.checked_sub(earlier.0) {
            Some(nanos) => Some(Duration::from_nanos(nanos)),
            None => None,
        }
    }

    /// The time from `earlier` to `self`, zero when `earlier` is later.
    pub const fn saturating_duration_since(self, earlier: Instant) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

#[cfg(feature = "std")]
impl Instant {
    /// `now - base` as an [`Instant`] on the epoch `base`, exact to the
    /// nanosecond, saturating at zero when `now` precedes `base` and at the
    /// end of the clock.
    ///
    /// `base` is whatever fixed instant the driver picked as its epoch (e.g.
    /// "when this stage was constructed"). This is a `std`-only convenience;
    /// `no_std` drivers construct an `Instant` directly.
    pub fn from_instant(base: std::time::Instant, now: std::time::Instant) -> Self {
        Self::after_epoch(now.saturating_duration_since(base))
    }
}

/// What a stage wants fed next.
///
/// [`At`](Demand::At) is binding: the stage reads its input by absolute
/// offset and feeding it other bytes is an error it reports. Every other
/// variant is advisory: a driver may feed more, or feed while
/// [`Saturated`](Demand::Saturated), and the stage still handles it without
/// panicking.
#[non_exhaustive]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Demand {
    /// Feed what is available; about `hint` bytes is a useful amount (`0`:
    /// no preference, not a demand for zero bytes). Advisory.
    Next {
        /// A useful amount of input, in bytes.
        hint: usize,
    },
    /// The next input must be the `len` bytes starting at absolute input
    /// offset `offset`. Binding.
    At {
        /// Absolute input offset of the first byte wanted.
        offset: u64,
        /// How many bytes are wanted from `offset`.
        len: usize,
    },
    /// The stage holds as much as its caller-supplied bound allows: drain
    /// [`Stage::poll`] before feeding again. Advisory.
    Saturated,
}

impl Default for Demand {
    fn default() -> Self {
        Demand::Next { hint: 0 }
    }
}

impl Demand {
    /// [`Demand::Saturated`] when `full`, otherwise the "no preference"
    /// [`Demand::default`].
    pub const fn saturated_if(full: bool) -> Self {
        if full {
            Demand::Saturated
        } else {
            Demand::Next { hint: 0 }
        }
    }
}

/// The incremental-drive shape every streaming stage in the workspace adopts.
///
/// A `Stage` consumes input via [`feed`](Stage::feed) (the shape of that input
/// is [`In`](Stage::In), chosen per implementor — see the [module docs](self)),
/// produces typed output via repeated [`poll`](Stage::poll) calls (decoupled
/// from `feed` — a single `feed` may unlock zero, one, or many outputs), is
/// told there is no more input via [`finish`](Stage::finish), and may need to
/// act purely on the passage of time via [`next_deadline`](Stage::next_deadline)
/// / [`on_deadline`](Stage::on_deadline) (e.g. rate-scheduled re-emission with
/// no new input at all). [`demand`](Stage::demand) lets a driver ask before
/// feeding more.
///
/// See the [module docs](self) for the four divergent APIs this contract
/// unifies and the reasoning behind the `Instant` clock parameter.
///
/// # Contract
///
/// Implementors and drivers rely on these rules:
///
/// 1. [`poll`](Stage::poll) yields outputs in the order the stage produced
///    them and never blocks; a driver drains it after every `feed`,
///    `on_deadline` and `finish`.
/// 2. `now` never decreases across calls on one stage; a stage must not panic
///    if it does (it may treat it as equal).
/// 3. [`finish`](Stage::finish) is idempotent; after it, `feed` returns the
///    stage's error or ignores the input, never panics, and `poll` keeps
///    draining what is held.
/// 4. An `Err` from `feed`, `finish` or `on_deadline` leaves the stage usable
///    for `poll`; whether it accepts more input is the implementor's
///    documented choice.
/// 5. A stage never calls back into its driver: no callbacks, no re-entrancy.
/// 6. A discontinuity or a reset is input, never a method.
/// 7. [`Demand::At`] is binding; every other [`Demand`] is advisory.
/// 8. A hold bound is the caller's number; [`Demand::Saturated`] reports
///    reaching it.
///
/// `Stage` has a generic associated input type, so it is not dyn-compatible:
/// a plug-in point that needs dynamic dispatch defines its own object-safe
/// trait over a fixed input. `Stage` carries no `Send` bound; a stage should be
/// `Send` when its fields are.
///
/// # Drive loop
///
/// A typical driver loop:
///
/// ```
/// use broadcast_core::stage::{Demand, Instant, Stage};
/// use std::collections::VecDeque;
///
/// /// A stage that reverses each fed chunk and hands it back on poll.
/// struct Reverser {
///     queue: VecDeque<Vec<u8>>,
/// }
///
/// impl Stage for Reverser {
///     type In<'a> = &'a [u8];
///     type Out = Vec<u8>;
///     type Error = core::convert::Infallible;
///
///     fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), Self::Error> {
///         let mut chunk = input.to_vec();
///         chunk.reverse();
///         self.queue.push_back(chunk);
///         Ok(())
///     }
///
///     fn poll(&mut self) -> Option<Self::Out> {
///         self.queue.pop_front()
///     }
///
///     fn finish(&mut self) -> Result<(), Self::Error> {
///         Ok(())
///     }
///
///     fn next_deadline(&self) -> Option<Instant> {
///         None
///     }
///
///     fn on_deadline(&mut self, _now: Instant) -> Result<(), Self::Error> {
///         Ok(())
///     }
///
///     fn demand(&self) -> Demand {
///         Demand::Next { hint: 4096 }
///     }
/// }
///
/// let mut stage = Reverser { queue: Default::default() };
/// let mut outputs = Vec::new();
///
/// // feed → drain everything poll() currently has ready → repeat.
/// stage.feed(b"abc", Instant::from_nanos(0)).unwrap();
/// stage.feed(b"de", Instant::from_nanos(1_000)).unwrap();
/// while let Some(out) = stage.poll() {
///     outputs.push(out);
/// }
///
/// // No more input: flush anything the stage was holding back.
/// stage.finish().unwrap();
/// while let Some(out) = stage.poll() {
///     outputs.push(out);
/// }
///
/// assert_eq!(outputs, vec![vec![b'c', b'b', b'a'], vec![b'e', b'd']]);
/// ```
pub trait Stage {
    /// The shape of input this stage consumes via [`feed`](Stage::feed).
    ///
    /// A generic associated type, not a hardcoded `&[u8]`, so each
    /// implementor states its own honest input: byte-stream stages use
    /// `&'a [u8]`; sample-consuming stages (e.g. a segmenter) use an owned
    /// typed input such as `(u32, Sample)` that does not need to borrow
    /// anything, and can simply not use the `'a` parameter. See the
    /// [module docs](self) for why this is a GAT rather than a second
    /// `feed`-like method or an invented byte encoding.
    type In<'a>;
    /// The type of output this stage produces, pulled via [`poll`](Stage::poll).
    type Out;
    /// The error type this stage returns from [`feed`](Stage::feed),
    /// [`finish`](Stage::finish) and [`on_deadline`](Stage::on_deadline).
    type Error;

    /// Feed more input into the stage at time `now`.
    ///
    /// May unlock output retrievable via subsequent [`poll`](Stage::poll)
    /// calls; a single `feed` call does not itself return output.
    fn feed(&mut self, input: Self::In<'_>, now: Instant) -> Result<(), Self::Error>;

    /// Pull one unit of ready output, if any is available.
    ///
    /// Callers should drain this in a `while let Some(_) = poll()` loop after
    /// every [`feed`](Stage::feed)/[`finish`](Stage::finish)/
    /// [`on_deadline`](Stage::on_deadline) call, since any of them may unlock
    /// more than one output.
    fn poll(&mut self) -> Option<Self::Out>;

    /// Signal that no more input will ever be fed.
    ///
    /// Lets the stage flush any output it was withholding (e.g. waiting for a
    /// boundary that will now never arrive). Idempotent: calling it more than
    /// once must not error or reprocess.
    fn finish(&mut self) -> Result<(), Self::Error>;

    /// The next point in time (on the same clock as [`feed`](Stage::feed)'s
    /// `now`) at which this stage has time-driven work to do, if any.
    ///
    /// A driver should call [`on_deadline`](Stage::on_deadline) once `now` has
    /// reached this value, even if no new input has arrived. `None` means the
    /// stage has nothing scheduled and only reacts to `feed`/`finish`, which
    /// is the default.
    fn next_deadline(&self) -> Option<Instant> {
        None
    }

    /// Let the stage act purely on the passage of time (no new bytes), e.g. a
    /// rate-scheduled re-emission or a timeout.
    ///
    /// May unlock output retrievable via subsequent [`poll`](Stage::poll)
    /// calls, exactly like [`feed`](Stage::feed), and fails like it (a
    /// timeout that ends a session is an `Err` here, not a surprise on the
    /// next `feed`). The default does nothing, for a stage whose
    /// [`next_deadline`](Stage::next_deadline) is always `None`.
    fn on_deadline(&mut self, _now: Instant) -> Result<(), Self::Error> {
        Ok(())
    }

    /// A hint about how much more input this stage would like right now.
    ///
    /// See [`Demand`] for which variants bind the driver. The default is [`Demand::default`], no preference.
    fn demand(&self) -> Demand {
        Demand::default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_clock_holds_nanoseconds_exactly() {
        assert_ne!(Instant::from_nanos(1), Instant::from_nanos(2));
        assert_eq!(Instant::from_nanos(1_999).as_nanos(), 1_999);
        assert_eq!(Instant::from_nanos(u64::MAX).as_nanos(), u64::MAX);
        assert_eq!(Instant::from_nanos(1_999).as_micros(), 1);
        assert_eq!(Instant::from_nanos(1_999_999).as_millis(), 1);
        assert_eq!(
            Instant::from_nanos(1_500).since_epoch(),
            Duration::from_nanos(1_500)
        );
        assert_eq!(
            Instant::after_epoch(Duration::from_nanos(1_500)),
            Instant::from_nanos(1_500)
        );
        assert_eq!(
            Instant::after_epoch(Duration::from_secs(u64::MAX)),
            Instant::from_nanos(u64::MAX)
        );
    }

    #[test]
    fn coarser_units_convert_exactly_and_saturate() {
        assert_eq!(Instant::from_micros(1_500).as_micros(), 1_500);
        assert_eq!(Instant::from_micros(1_500).as_nanos(), 1_500_000);
        assert_eq!(Instant::from_millis(1_500).as_millis(), 1_500);
        assert_eq!(Instant::from_millis(1_500).as_nanos(), 1_500_000_000);
        assert_eq!(Instant::from_millis(u64::MAX).as_nanos(), u64::MAX);
        assert_eq!(Instant::from_micros(u64::MAX).as_nanos(), u64::MAX);
    }

    /// One tick of the 90 kHz and 27 MHz media clocks is a whole number of
    /// nanoseconds only over its period (9 ticks = 100 us, 27 ticks = 1 us),
    /// so the test walks each clock tick by tick: every tick is a distinct
    /// instant (none collapses onto a coarser unit), each lands on exactly
    /// the floored nanosecond of its tick, and the period lands exactly.
    #[test]
    fn media_clock_ticks_are_exact_instants() {
        use crate::timescale::{Rounding, Timescale, to_duration};
        const PTS_TICKS_PER_PERIOD: u64 = 9;
        const PCR_TICKS_PER_PERIOD: u64 = 27;
        for (rate, ticks_per_period, period_nanos) in [
            (90_000, PTS_TICKS_PER_PERIOD, 100_000),
            (27_000_000, PCR_TICKS_PER_PERIOD, 1_000),
        ] {
            let timescale = Timescale::try_new(rate).expect("a non-zero rate");
            let mut previous = None;
            for tick in 0..=ticks_per_period {
                let at = Instant::after_epoch(to_duration(tick, timescale, Rounding::Floor));
                assert_eq!(
                    u128::from(at.as_nanos()),
                    u128::from(tick) * u128::from(NANOS_PER_SEC) / u128::from(rate)
                );
                assert!(previous < Some(at), "tick {tick} at {rate} Hz collapsed");
                previous = Some(at);
            }
            let period =
                Instant::after_epoch(to_duration(ticks_per_period, timescale, Rounding::Floor));
            assert_eq!(period.as_nanos(), period_nanos);
            let start = Instant::from_millis(7);
            let later = start
                .checked_add(period.since_epoch())
                .expect("fits the clock");
            assert_eq!(
                later.checked_duration_since(start),
                Some(Duration::from_nanos(period_nanos))
            );
        }
    }

    #[test]
    fn deadlines_are_checked_and_readings_saturate() {
        assert_eq!(
            Instant::from_micros(10).checked_add(Duration::from_nanos(1)),
            Some(Instant::from_nanos(10_001))
        );
        assert_eq!(
            Instant::from_nanos(u64::MAX).checked_add(Duration::from_nanos(1)),
            None
        );
        assert_eq!(
            Instant::ZERO.checked_add(Duration::from_secs(u64::MAX)),
            None
        );
        assert_eq!(
            Instant::from_micros(10).checked_sub(Duration::from_micros(4)),
            Some(Instant::from_micros(6))
        );
        assert_eq!(
            Instant::from_micros(10).checked_sub(Duration::from_micros(11)),
            None
        );
        assert_eq!(
            Instant::from_micros(10).saturating_sub(Duration::from_micros(11)),
            Instant::ZERO
        );
        assert_eq!(
            Instant::from_nanos(u64::MAX).saturating_add(Duration::from_secs(1)),
            Instant::from_nanos(u64::MAX)
        );
        assert_eq!(
            Instant::from_micros(10).saturating_duration_since(Instant::from_micros(4)),
            Duration::from_micros(6)
        );
        assert_eq!(
            Instant::from_micros(4).saturating_duration_since(Instant::from_micros(10)),
            Duration::ZERO
        );
        assert_eq!(
            Instant::from_micros(4).checked_duration_since(Instant::from_micros(10)),
            None
        );
    }

    #[test]
    fn saturated_if_selects_saturated_or_default() {
        assert_eq!(super::Demand::saturated_if(true), super::Demand::Saturated);
        assert_eq!(super::Demand::saturated_if(false), super::Demand::default());
    }

    #[test]
    fn the_default_demand_states_no_preference() {
        assert_eq!(super::Demand::default(), super::Demand::Next { hint: 0 });
    }

    use super::*;
    use alloc::collections::VecDeque;
    use alloc::vec::Vec;
    use core::convert::Infallible;

    // A minimal `Stage` implementor using only `core`/`alloc` (no `std`),
    // proving the trait is genuinely usable from a `no_std` crate. It counts
    // fed bytes and, once a configured threshold is crossed OR a deadline
    // fires, emits the running total.
    struct ByteCounter {
        total: u64,
        threshold: u64,
        emitted_up_to: u64,
        pending: VecDeque<u64>,
        deadline: Option<Instant>,
        finished: bool,
    }

    impl ByteCounter {
        fn new(threshold: u64, deadline: Option<Instant>) -> Self {
            ByteCounter {
                total: 0,
                threshold,
                emitted_up_to: 0,
                pending: VecDeque::new(),
                deadline,
                finished: false,
            }
        }

        fn maybe_emit(&mut self) {
            if self.total.saturating_sub(self.emitted_up_to) >= self.threshold {
                self.pending.push_back(self.total);
                self.emitted_up_to = self.total;
            }
        }
    }

    impl Stage for ByteCounter {
        type In<'a> = &'a [u8];
        type Out = u64;
        type Error = Infallible;

        fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), Self::Error> {
            self.total += input.len() as u64;
            self.maybe_emit();
            Ok(())
        }

        fn poll(&mut self) -> Option<Self::Out> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> Result<(), Self::Error> {
            if !self.finished && self.total > self.emitted_up_to {
                self.pending.push_back(self.total);
                self.emitted_up_to = self.total;
            }
            self.finished = true;
            Ok(())
        }

        fn next_deadline(&self) -> Option<Instant> {
            self.deadline
        }

        fn on_deadline(&mut self, now: Instant) -> Result<(), Self::Error> {
            if Some(now) >= self.deadline && self.total > self.emitted_up_to {
                self.pending.push_back(self.total);
                self.emitted_up_to = self.total;
                self.deadline = None;
            }
            Ok(())
        }

        fn demand(&self) -> Demand {
            if self.total.saturating_sub(self.emitted_up_to) >= self.threshold {
                Demand::Saturated
            } else {
                Demand::Next {
                    hint: self.threshold as usize,
                }
            }
        }
    }

    #[test]
    fn no_std_implementor_drives_via_feed_poll() {
        let mut stage = ByteCounter::new(4, None);
        let mut outs: Vec<u64> = Vec::new();

        stage.feed(&[1, 2], Instant::from_nanos(0)).unwrap();
        assert_eq!(stage.poll(), None); // below threshold, nothing yet

        stage.feed(&[3, 4, 5], Instant::from_nanos(1_000)).unwrap();
        while let Some(out) = stage.poll() {
            outs.push(out);
        }
        assert_eq!(outs, alloc::vec![5]); // crossed threshold at total=5

        stage.finish().unwrap();
        // Nothing left unflushed since the last emission caught everything.
        assert_eq!(stage.poll(), None);
    }

    #[test]
    fn no_std_implementor_finish_flushes_remainder() {
        let mut stage = ByteCounter::new(100, None);
        stage.feed(&[1, 2, 3], Instant::from_nanos(0)).unwrap();
        assert_eq!(stage.poll(), None); // well below threshold

        stage.finish().unwrap();
        assert_eq!(stage.poll(), Some(3));
        assert_eq!(stage.poll(), None);
    }

    #[test]
    fn no_std_implementor_on_deadline_fires_without_new_input() {
        let deadline = Instant::from_nanos(5_000);
        let mut stage = ByteCounter::new(100, Some(deadline));
        stage.feed(&[1, 2, 3], Instant::from_nanos(0)).unwrap();
        assert_eq!(stage.next_deadline(), Some(deadline));
        assert_eq!(stage.poll(), None);

        stage.on_deadline(deadline).unwrap();
        assert_eq!(stage.poll(), Some(3));
        assert_eq!(stage.next_deadline(), None);
    }

    #[test]
    fn timestamp_ordering_and_default() {
        assert!(Instant::from_micros(1) < Instant::from_micros(2));
        assert_eq!(Instant::default(), Instant::ZERO);
    }

    #[cfg(feature = "std")]
    #[test]
    fn from_instant_std_convenience() {
        let base = std::time::Instant::now();
        let later = base + Duration::from_millis(5);
        let ts = Instant::from_instant(base, later);
        assert_eq!(ts, Instant::from_millis(5));
        let close = base + Duration::from_nanos(1);
        assert_eq!(Instant::from_instant(base, close), Instant::from_nanos(1));

        // A `now` before `base` saturates to zero rather than panicking.
        let earlier = base.checked_sub(Duration::from_millis(1)).unwrap_or(base);
        let ts2 = Instant::from_instant(base, earlier);
        assert_eq!(ts2, Instant::ZERO);
    }
}
