//! `SegmentTimeline` as a lazy run table (ISO/IEC 23009-1 5.3.9.6, 5.3.9.7).
//!
//! A timeline is never expanded into one entry per segment: each `S` becomes
//! one run over a *cycle* of Segment Sequences, and a segment is found by
//! binary search over the runs and the cycle's steps. An `S@d` is a cycle of
//! one Sequence; an `S@p` or `S@ssp` is the referenced Pattern, kept once
//! with prefix sums, a `P@ssp` entry pointing at the inner Pattern's cycle.
//! Every lookup, count and bound is closed-form arithmetic over those prefix
//! sums, so a `@r` or `P@r` of four billion costs one step and is checked
//! against the caller's `max_segments` before any per-segment work.
//!
//! Rules (5.3.9.6.1, restated in `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`):
//! `@t` is absolute and never smaller than the previous run's end; absent, a
//! run starts where the previous ended (the first at 0); `@n` restarts the
//! numbering; `@r >= 0` gives `r + 1` Segments or Segment Sequences; a
//! negative `@r` repeats up to the next `S@t`, or for the last `S` to the
//! Period end, counting every Sequence that starts before that end
//! (`ceil((end - time) / d)` for a single duration; the spec prints no
//! rounding rule; this is the reading the workspace's former second reader
//! used, pinned by `vectors::timeline_numbers_gaps_negative_r_and_n`).
//!
//! Segment Sequences (5.3.9.7, `.../05-3-9-7-segment-sequences.md`), as read
//! here and recorded in `docs/dash-runtime/DESIGN.md` section 13:
//! * a Sequence of duration `D` with `k` Partial Segments places Partial `s`
//!   at `floor(s * D / k)` and ends it at `floor((s + 1) * D / k)`, so the
//!   Partials tile the Sequence; a Sequence the next `S@t` cuts short keeps
//!   those starts and holds only the Partials that start before the cut;
//! * each `P` entry of a Pattern is one Segment or Segment Sequence of
//!   duration `P@d` with `P@k` Partials (Table 25), and `S@r` counts
//!   Sequences, cycling through the Pattern (5.3.9.6.5); `S@ssp` and `S@p`
//!   differ only in that `S@pE` applies to `S@p` (Table 24);
//! * a `P@ssp` (a Segment Sequence of Segment Sequences, 5.3.9.7.1 case 3)
//!   is refused as `Unsupported::NestedSegmentSequencePattern`: case 3
//!   contradicts Table 25 (VERIFICATION.md section 4), so no layout follows;
//! * a Partial shorter than one tick (`D < k`) is refused.

use broadcast_dash::SegmentTimeline;

use broadcast_dash::error::Unsupported;
use broadcast_dash::{Pattern, TimelineEntry};

use super::AddressError;

/// One Partial Segment (or Segment) of a timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimelineSegment {
    /// `$Number$` with `$SubNumber$`: the number of the Segment Sequence
    /// (5.3.9.7.2).
    pub number: u64,
    /// Start of this Partial Segment on the media timeline in `@timescale`
    /// ticks.
    pub time: u64,
    /// Duration of this Partial Segment in ticks.
    pub duration: u64,
    /// Earliest presentation time of the Segment Sequence, the `$Time$`
    /// value for every Partial Segment of it (5.3.9.7.2).
    pub sequence_time: u64,
    /// `$SubNumber$`, zero for the first Partial Segment of a Sequence.
    pub sub_number: u64,
    /// `$Number$` when the media template has no `$SubNumber$`: one per
    /// Partial Segment (5.3.9.7.1 NOTE 3).
    pub partial_number: u64,
    /// Partial Segments this Sequence holds (one for a regular Segment).
    pub partials_per_sequence: u64,
}

/// `n` Sequences of `d` ticks and `k` Partials each.
#[derive(Debug, Clone, Copy)]
struct Step {
    d: u64,
    k: u64,
    /// Repetitions (`P@r + 1`).
    n: u64,
    first_seq: u64,
    first_partial: u64,
    at: u64,
}

/// A Pattern (or a single `S@d`) as prefix sums over its steps.
#[derive(Debug, Clone)]
struct Cycle {
    steps: Vec<Step>,
    seqs: u64,
    partials: u64,
    span: u64,
}

/// One Sequence at a position of the infinite repetition of a cycle.
#[derive(Debug, Clone, Copy)]
struct SeqAt {
    start: u64,
    d: u64,
    k: u64,
    partials_before: u64,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    first_index: u64,
    time: u64,
    number: u64,
    partial_number: u64,
    cycle: usize,
    entry: u64,
    phase: u64,
    entry_partials: u64,
    count: u64,
    partials: u64,
    /// Duration of the last Sequence when the next `S@t` cut it short.
    tail: Option<u64>,
}

/// Number of Partial Segments in a Segment Sequence: `@k` (default one).
/// VERIFICATION.md section 4 records the contradiction between Table 19,
/// which excludes `@k` from SegmentTemplate, and 5.3.9.7.1, which defines
/// sequences by `@k` on `SegmentTemplate@duration`; follow 5.3.9.7.1.
pub(crate) fn sequence_k(k: Option<u64>) -> u64 {
    match k {
        None | Some(0) => 1,
        Some(k) => k,
    }
}

fn mul(a: u64, b: u64) -> Result<u64, AddressError> {
    a.checked_mul(b).ok_or(AddressError::Overflow)
}

fn add(a: u64, b: u64) -> Result<u64, AddressError> {
    a.checked_add(b).ok_or(AddressError::Overflow)
}

/// `floor(sub * d / k)`: the start of Partial `sub` within its Sequence
/// (5.3.9.7.1 case 1). Exact in `u128`, and below `d` for `sub < k`.
pub(crate) fn partial_offset(sub: u64, d: u64, k: u64) -> u64 {
    let wide = u128::from(sub) * u128::from(d) / u128::from(k.max(1));
    u64::try_from(wide).unwrap_or(d)
}

/// How many of a Sequence's `k` Partials start before `limit` ticks into it.
pub(crate) fn partials_starting_before(limit: u64, d: u64, k: u64) -> u64 {
    let wide = (u128::from(limit) * u128::from(k)).div_ceil(u128::from(d.max(1)));
    u64::try_from(wide).unwrap_or(k).min(k)
}

/// A gap between two `S` runs of a `SegmentTimeline`: the second run starts
/// later than the first one ends.
///
/// DASH 5.3.9.6.1 lets `@t` start a new run at or after the previous run's
/// end. Later is a declared gap — media the MPD describes but no segment
/// addresses — which the client bridges by carrying on at the new run's start;
/// earlier (beyond one tick of tolerance) is rejected as
/// [`AddressError::TimelineNotIncreasing`], so an *overlap* never reaches a
/// plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimelineBoundary {
    /// The segment index the second run starts at.
    pub index: u64,
    /// `@timescale` ticks of the gap.
    pub ticks: u64,
}

/// The `S@t` at which a timeline went back, in `@timescale` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Restart {
    /// Where the segments before it end.
    pub(crate) end: u64,
    pub(crate) start: u64,
}

/// The cycles of one timeline.
#[derive(Debug, Clone, Default)]
struct Cycles(Vec<Cycle>);

/// The lazily expanded timeline.
#[derive(Debug, Clone, Default)]
pub struct TimelineIndex {
    runs: Vec<Run>,
    cycles: Cycles,
    total: u64,
    restart: Option<Restart>,
    /// Segments listed before `restart`, which are not in this index.
    dropped: u64,
}

/// Tolerance, in `@timescale` ticks, applied to a declared `@t` that falls
/// slightly below the computed end of the previous run: DASH 5.3.9.6.1
/// requires `@t` to be at least that end, but nominal durations on the last
/// Segment of a run can overshoot the real boundary by one tick, so a
/// one-tick shortfall is trusted rather than rejected.
const TIMELINE_T_TOLERANCE_TICKS: u64 = 1;

/// Adjacent runs are compared in pairs: a break is between exactly two runs.
const ADJACENT_RUNS: usize = 2;

struct Builder<'a> {
    patterns: &'a [Pattern],
    cycles: Cycles,
    by_pattern: Vec<(u64, usize)>,
}

impl Builder<'_> {
    fn push(&mut self, steps: Vec<Step>) -> Result<usize, AddressError> {
        let (mut seqs, mut partials, mut span) = (0u64, 0u64, 0u64);
        let mut out = Vec::with_capacity(steps.len());
        for mut step in steps {
            step.first_seq = seqs;
            step.first_partial = partials;
            step.at = span;
            seqs = add(seqs, step.n)?;
            partials = add(partials, mul(step.n, step.k)?)?;
            span = add(span, mul(step.n, step.d)?)?;
            out.push(step);
        }
        if seqs == 0 || span == 0 {
            return Err(AddressError::ZeroSegmentDuration);
        }
        self.cycles.0.push(Cycle {
            steps: out,
            seqs,
            partials,
            span,
        });
        Ok(self.cycles.0.len() - 1)
    }

    fn leaf(d: u64, k: u64, n: u64) -> Result<Step, AddressError> {
        if d == 0 || d < k {
            return Err(AddressError::ZeroSegmentDuration);
        }
        Ok(Step {
            d,
            k,
            n,
            first_seq: 0,
            first_partial: 0,
            at: 0,
        })
    }

    fn single(&mut self, d: u64, k: u64) -> Result<usize, AddressError> {
        let step = Self::leaf(d, k, 1)?;
        self.push(vec![step])
    }

    fn pattern(&mut self, id: u64) -> Result<usize, AddressError> {
        if let Some(&(_, at)) = self.by_pattern.iter().find(|(p, _)| *p == id) {
            return Ok(at);
        }
        let pattern = self
            .patterns
            .iter()
            .find(|p| p.id == id)
            .ok_or(AddressError::UnknownPattern { id })?;
        let mut steps = Vec::with_capacity(pattern.runs.len());
        for run in &pattern.runs {
            if run.ssp.is_some() {
                return Err(AddressError::Unsupported(
                    Unsupported::NestedSegmentSequencePattern,
                ));
            }
            let n = run.r.checked_add(1).ok_or(AddressError::Overflow)?;
            let d = run.d.ok_or(AddressError::ZeroSegmentDuration)?;
            steps.push(Self::leaf(d, sequence_k(run.k), n)?);
        }
        let at = self.push(steps)?;
        self.by_pattern.push((id, at));
        Ok(at)
    }
}

impl Cycles {
    fn seq_at(&self, cycle: usize, pos: u64) -> Option<SeqAt> {
        let c = self.0.get(cycle)?;
        let (q, r) = (pos / c.seqs, pos % c.seqs);
        let at = c
            .steps
            .partition_point(|s| s.first_seq <= r)
            .checked_sub(1)?;
        let step = c.steps.get(at)?;
        let rep = r - step.first_seq;
        Some(SeqAt {
            start: q
                .checked_mul(c.span)?
                .checked_add(step.at)?
                .checked_add(rep.checked_mul(step.d)?)?,
            d: step.d,
            k: step.k,
            partials_before: q
                .checked_mul(c.partials)?
                .checked_add(step.first_partial)?
                .checked_add(rep.checked_mul(step.k)?)?,
        })
    }

    /// The Sequence position holding Partial `p` of the infinite repetition,
    /// and the Partial's sub-number in it.
    fn seq_of_partial(&self, cycle: usize, p: u64) -> Option<(u64, u64)> {
        let c = self.0.get(cycle)?;
        let (q, r) = (p / c.partials, p % c.partials);
        let at = c
            .steps
            .partition_point(|s| s.first_partial <= r)
            .checked_sub(1)?;
        let step = c.steps.get(at)?;
        let within = r - step.first_partial;
        let pos = q
            .checked_mul(c.seqs)?
            .checked_add(step.first_seq)?
            .checked_add(within / step.k)?;
        Some((pos, within % step.k))
    }

    /// How many Sequences of the infinite repetition start before `t` ticks.
    fn seqs_starting_before(&self, cycle: usize, t: u64) -> Option<u64> {
        let c = self.0.get(cycle)?;
        let (q, r) = (t / c.span, t % c.span);
        let base = q.checked_mul(c.seqs)?;
        if r == 0 {
            return Some(base);
        }
        let at = c.steps.partition_point(|s| s.at < r).checked_sub(1)?;
        let step = c.steps.get(at)?;
        let within = r - step.at;
        base.checked_add(step.first_seq)?
            .checked_add(within.div_ceil(step.d))
    }

    fn seq_in_run(&self, run: &Run, ordinal: u64) -> Option<SeqAt> {
        let s = self.seq_at(run.cycle, run.entry.checked_add(ordinal)?)?;
        Some(SeqAt {
            start: s.start.checked_sub(run.phase)?,
            d: s.d,
            k: s.k,
            partials_before: s.partials_before.checked_sub(run.entry_partials)?,
        })
    }

    /// Lay one `S` out from `time`: its count of Sequences and Partials,
    /// checked against `max_segments` from closed-form sums alone.
    fn place(
        &self,
        s: &TimelineEntry,
        cycle: usize,
        entry: u64,
        time: u64,
        next_t: Option<u64>,
        period_end_ticks: Option<u64>,
    ) -> Result<Option<Run>, AddressError> {
        let first = self.seq_at(cycle, entry).ok_or(AddressError::Overflow)?;
        let (phase, entry_partials) = (first.start, first.partials_before);
        let count = if s.r >= 0 {
            add(s.r.unsigned_abs(), 1)?
        } else {
            match next_t.or(period_end_ticks) {
                None => 1,
                Some(end) if end <= time => 0,
                Some(end) => self
                    .seqs_starting_before(cycle, add(phase, end - time)?)
                    .ok_or(AddressError::Overflow)?
                    .saturating_sub(entry),
            }
        };
        if count == 0 {
            return Ok(None);
        }
        let mut run = Run {
            first_index: 0,
            time,
            number: 0,
            partial_number: 0,
            cycle,
            entry,
            phase,
            entry_partials,
            count,
            partials: 0,
            tail: None,
        };
        let last = self
            .seq_in_run(&run, count - 1)
            .ok_or(AddressError::Overflow)?;
        let last_start = add(time, last.start)?;
        let natural_end = last_start.saturating_add(last.d);
        let mut last_partials = last.k;
        if let Some(nt) = next_t.filter(|nt| s.r < 0 && natural_end > *nt) {
            let tail = nt.saturating_sub(last_start).max(1);
            run.tail = Some(tail);
            last_partials = partials_starting_before(tail, last.d, last.k);
        }
        run.partials = add(last.partials_before, last_partials)?;
        Ok(Some(run))
    }

    fn last_start(&self, run: &Run) -> Option<u64> {
        let last = self.seq_in_run(run, run.count.checked_sub(1)?)?;
        run.time.checked_add(last.start)
    }

    fn run_end(&self, run: &Run) -> Result<u64, AddressError> {
        let last = self
            .seq_in_run(run, run.count - 1)
            .ok_or(AddressError::Overflow)?;
        add(add(run.time, last.start)?, run.tail.unwrap_or(last.d))
    }
}

/// Where a step back in the entries of a `SegmentTimeline` is accepted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RestartMode {
    Never,
    /// Only the entry listed last may start the timeline again.
    LastOnly,
    Anywhere,
}

impl TimelineIndex {
    /// Build the run table.
    ///
    /// `period_end_ticks` is on the media timeline (`PTO + (PEwc - PSwc)`),
    /// used by a trailing negative `@r`; `None` makes such a run a single
    /// Segment or Segment Sequence.
    ///
    /// # Errors
    /// [`AddressError`] for a non-increasing `@t`/`@n`, an oversized or
    /// overflowing timeline, a Pattern it cannot resolve, or a Partial
    /// Segment shorter than one tick.
    pub fn build(
        timeline: &SegmentTimeline,
        start_number: u64,
        period_end_ticks: Option<u64>,
        max_segments: u64,
    ) -> Result<Self, AddressError> {
        Self::build_from(
            timeline,
            start_number,
            period_end_ticks,
            max_segments,
            false,
            None,
        )
    }

    /// [`Self::build`] of a live timeline. A packager that goes on listing
    /// segments after its media time went back states an `@t` no later than
    /// the start of the segment listed last: the timeline is what follows
    /// that `@t`. A smaller overlap is refused as in [`Self::build`].
    /// [`Self::build`] for a list that must end after `floor`, the media
    /// end of the list accepted last; a list that ends more than `tolerance`
    /// ticks before it steps back within itself instead.
    pub(crate) fn build_live_above(
        timeline: &SegmentTimeline,
        start_number: u64,
        period_end_ticks: Option<u64>,
        max_segments: u64,
        floor: Option<(u64, broadcast_core::timescale::Timescale, u64)>,
    ) -> Result<Self, AddressError> {
        Self::build_from(
            timeline,
            start_number,
            period_end_ticks,
            max_segments,
            true,
            floor,
        )
    }

    fn build_from(
        timeline: &SegmentTimeline,
        start_number: u64,
        period_end_ticks: Option<u64>,
        max_segments: u64,
        may_restart: bool,
        floor: Option<(u64, broadcast_core::timescale::Timescale, u64)>,
    ) -> Result<Self, AddressError> {
        let entries = &timeline.entries;
        let mut builder = Builder {
            patterns: &timeline.patterns,
            cycles: Cycles::default(),
            by_pattern: Vec::new(),
        };
        let mode = if may_restart {
            RestartMode::Anywhere
        } else {
            RestartMode::Never
        };
        let mut built = Self::walk(
            &mut builder,
            entries,
            start_number,
            period_end_ticks,
            max_segments,
            mode,
        )?;
        if let Some((end, timescale, tolerance)) = floor
            && built.restart.is_none()
            && built.total > 0
        {
            let tail = built
                .segment(built.total - 1)
                .map(|seg| seg.time.saturating_add(seg.duration))
                .unwrap_or(0);
            let gap = i128::from(end).saturating_sub(i128::from(tail));
            if gap.saturating_mul(i128::from(timescale.get())) > i128::from(tolerance) {
                let strict = Self::walk(
                    &mut builder,
                    entries,
                    start_number,
                    period_end_ticks,
                    max_segments,
                    RestartMode::LastOnly,
                );
                if let Ok(strict) = strict {
                    built = strict;
                }
            }
        }
        Ok(built)
    }

    /// Walk the entries from the start of the timeline; with `last_step`
    /// only the last entry may go back and start the timeline again.
    fn walk(
        builder: &mut Builder<'_>,
        entries: &[TimelineEntry],
        start_number: u64,
        period_end_ticks: Option<u64>,
        max_segments: u64,
        mode: RestartMode,
    ) -> Result<Self, AddressError> {
        builder.cycles = Cycles::default();
        builder.by_pattern.clear();
        let mut runs: Vec<Run> = Vec::with_capacity(entries.len());
        let mut time: u64 = 0;
        let mut number = start_number;
        let mut partial_number = start_number;
        let mut total: u64 = 0;
        let mut restart = None;
        let mut dropped: u64 = 0;
        for (i, s) in entries.iter().enumerate() {
            let next_t = entries.get(i + 1).and_then(|n| n.t);
            let (cycle, entry) = TimelineIndex::cycle_of(builder, s)?;
            if let Some(t) = s.t {
                if time.saturating_sub(t) > TIMELINE_T_TOLERANCE_TICKS {
                    let went_back = runs
                        .last()
                        .and_then(|run| builder.cycles.last_start(run))
                        .is_some_and(|last| t <= last);
                    let may = match mode {
                        RestartMode::Never => false,
                        RestartMode::LastOnly => i + 1 == entries.len(),
                        RestartMode::Anywhere => true,
                    };
                    if !(may && went_back) {
                        return Err(AddressError::TimelineNotIncreasing { t, floor: time });
                    }
                    restart = Some(Restart {
                        end: time,
                        start: t,
                    });
                    dropped = add(dropped, total)?;
                    total = 0;
                    runs.clear();
                }
                time = t;
            }
            if let Some(n) = s.n {
                if n < number {
                    return Err(AddressError::NumberNotIncreasing {
                        n,
                        expected: number,
                    });
                }
                number = n;
                partial_number = n;
            }
            let Some(mut run) =
                builder
                    .cycles
                    .place(s, cycle, entry, time, next_t, period_end_ticks)?
            else {
                continue;
            };
            run.first_index = total;
            run.number = number;
            run.partial_number = partial_number;
            let reached = add(total, run.partials)?;
            if reached > max_segments {
                return Err(AddressError::TimelineTooLong {
                    count_hint: reached,
                });
            }
            number = add(number, run.count)?;
            partial_number = add(partial_number, run.partials)?;
            total = reached;
            if i + 1 < entries.len() {
                time = builder.cycles.run_end(&run)?;
            }
            runs.push(run);
        }
        Ok(Self {
            runs,
            cycles: builder.cycles.clone(),
            total,
            restart,
            dropped,
        })
    }

    fn cycle_of(
        builder: &mut Builder<'_>,
        s: &TimelineEntry,
    ) -> Result<(usize, u64), AddressError> {
        if let Some(d) = s.d {
            return Ok((builder.single(d, sequence_k(s.k))?, 0));
        }
        if let Some(id) = s.ssp {
            return Ok((builder.pattern(id)?, 0));
        }
        let id = s.p.ok_or(AddressError::ZeroSegmentDuration)?;
        let cycle = builder.pattern(id)?;
        let entry = s.p_e.unwrap_or(0);
        let len = builder.cycles.0[cycle].seqs;
        if entry >= len {
            return Err(AddressError::PatternEntryOutOfRange { entry, len });
        }
        Ok((cycle, entry))
    }

    pub(crate) fn restart(&self) -> Option<Restart> {
        self.restart
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Every gap between two runs, in plan order: media DASH declares but no
    /// segment addresses, which the client bridges when it builds a plan.
    #[must_use]
    pub fn boundaries(&self) -> Vec<TimelineBoundary> {
        let mut out = Vec::new();
        for pair in self.runs.windows(ADJACENT_RUNS) {
            let (left, right) = (pair[0], pair[1]);
            let Ok(end) = self.cycles.run_end(&left) else {
                continue;
            };
            if right.time > end {
                out.push(TimelineBoundary {
                    index: right.first_index,
                    ticks: right.time - end,
                });
            }
        }
        out
    }

    /// Number of Partial Segments (Segments outside a Segment Sequence).
    #[must_use]
    pub fn len(&self) -> u64 {
        self.total
    }

    /// Whether the timeline has no segment.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Segment at zero-based `index`.
    #[must_use]
    pub fn segment(&self, index: u64) -> Option<TimelineSegment> {
        if index >= self.total {
            return None;
        }
        let run = *self.runs.get(
            self.runs
                .partition_point(|r| r.first_index <= index)
                .checked_sub(1)?,
        )?;
        let offset = index - run.first_index;
        let (pos, sub) = self
            .cycles
            .seq_of_partial(run.cycle, run.entry_partials.checked_add(offset)?)?;
        let ordinal = pos.checked_sub(run.entry)?;
        let seq = self.cycles.seq_in_run(&run, ordinal)?;
        let last = ordinal + 1 == run.count;
        let span = if last {
            run.tail.unwrap_or(seq.d)
        } else {
            seq.d
        };
        let held = if last {
            run.partials - seq.partials_before
        } else {
            seq.k
        };
        let start = partial_offset(sub, seq.d, seq.k);
        let end = partial_offset(sub + 1, seq.d, seq.k).min(span);
        let sequence_time = run.time.checked_add(seq.start)?;
        Some(TimelineSegment {
            number: run.number.checked_add(ordinal)?,
            time: sequence_time.checked_add(start)?,
            duration: end.checked_sub(start)?,
            sequence_time,
            sub_number: sub,
            partial_number: run.partial_number.checked_add(offset)?,
            partials_per_sequence: held,
        })
    }

    /// Index of the last segment whose start is at or before `time` (media
    /// timeline ticks); `None` when `time` precedes the first segment.
    #[must_use]
    pub fn index_at_or_before(&self, time: u64) -> Option<u64> {
        let at = self.runs.partition_point(|r| r.time <= time);
        let run = *self.runs.get(at.checked_sub(1)?)?;
        let target = run.phase.saturating_add(time - run.time);
        let last = run.count - 1;
        let ordinal = self
            .cycles
            .seqs_starting_before(run.cycle, target.saturating_add(1))
            .map_or(last, |started| {
                started
                    .saturating_sub(run.entry)
                    .saturating_sub(1)
                    .min(last)
            });
        let seq = self.cycles.seq_in_run(&run, ordinal)?;
        let within = (time - run.time).saturating_sub(seq.start);
        let held = if ordinal + 1 == run.count {
            run.partials - seq.partials_before
        } else {
            seq.k
        };
        let sub = partials_starting_before(within.saturating_add(1), seq.d, seq.k)
            .min(held)
            .max(1)
            - 1;
        Some(run.first_index + seq.partials_before + sub)
    }

    /// How many segments have a Sequence number at or below `max_number`
    /// (`@endNumber` with `$SubNumber$`: a Sequence numbered above it is
    /// invalid, 5.3.9.5.3).
    #[must_use]
    pub fn count_up_to_number(&self, max_number: u64) -> u64 {
        let mut count = 0u64;
        for run in &self.runs {
            if run.number > max_number {
                break;
            }
            let fit = (max_number - run.number).saturating_add(1);
            if fit >= run.count {
                count = count.saturating_add(run.partials);
                continue;
            }
            let before = self
                .cycles
                .seq_in_run(run, fit)
                .map_or(run.partials, |s| s.partials_before);
            return count.saturating_add(before);
        }
        count
    }

    /// How many segments have a Partial number at or below `max_number`
    /// (`@endNumber` without `$SubNumber$`, where `$Number$` counts
    /// Partials, 5.3.9.7.1 NOTE 3).
    #[must_use]
    pub fn count_up_to_partial_number(&self, max_number: u64) -> u64 {
        let mut count = 0u64;
        for run in &self.runs {
            if run.partial_number > max_number {
                break;
            }
            let fit = (max_number - run.partial_number).saturating_add(1);
            count = count.saturating_add(fit.min(run.partials));
            if fit < run.partials {
                break;
            }
        }
        count
    }

    /// The segments in order (lazy).
    pub fn iter(&self) -> impl Iterator<Item = TimelineSegment> + '_ {
        (0..self.total).filter_map(|i| self.segment(i))
    }
}
