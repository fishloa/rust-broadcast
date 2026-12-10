//! `SegmentTimeline` as a lazy run table (ISO/IEC 23009-1 5.3.9.6).
//!
//! A timeline is never expanded into one entry per segment: each `S` becomes
//! one run `(first time, first number, duration, count)` and a segment is
//! found by binary search. A `@r` of four billion therefore costs one run, and
//! so does an `S` that repeats a `Pattern` (5.3.9.6.5): the pattern's steps are
//! kept once, as a cycle, and a position in the cycle is found by arithmetic.
//! Memory is proportional to the `S` elements and pattern steps the MPD
//! carries; the total segment count is bounded by the caller's `max_segments`
//! so index arithmetic cannot overflow.
//!
//! Rules (5.3.9.6.1, restated in `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`):
//! `@t` is absolute and never smaller than the previous run's end; absent, a
//! run starts where the previous ended (the first at 0); `@n` restarts the
//! numbering; `@r >= 0` gives `r + 1` segments; a negative `@r` repeats up to
//! the next `S@t`, or for the last `S` to the Period end, as
//! `ceil((end - time) / d)` (the spec prints no rounding rule; this is the
//! reading the workspace's former second reader used, pinned by
//! `vectors::timeline_numbers_gaps_negative_r_and_n`).

use broadcast_dash::SegmentTimeline;

use broadcast_dash::{Pattern, TimelineEntry};

use super::AddressError;

/// One segment of a timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimelineSegment {
    /// `$Number$`: the Segment Sequence number when `$SubNumber$` is used,
    /// otherwise the number of the Partial Segment (5.3.9.7.2, note 3).
    pub number: u64,
    /// Start on the media timeline in `@timescale` ticks (`$Time$`). Every
    /// Partial Segment of one Sequence carries the Sequence's start time.
    pub time: u64,
    /// Duration in ticks: a Partial Segment's share of the Sequence.
    pub duration: u64,
    /// Earliest presentation time of the Segment Sequence, which is the
    /// `$Time$` value for every Partial Segment (5.3.9.7.2).
    pub sequence_time: u64,
    /// `$SubNumber$`, zero for the first Partial Segment of a Sequence.
    pub sub_number: u64,
    /// `$Number$` to use when the media template has no `$SubNumber$`.
    pub partial_number: u64,
    /// Number of Partial Segments in this Segment Sequence (one for a regular
    /// Segment).
    pub partials_per_sequence: u64,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    first_index: u64,
    time: u64,
    number: u64,
    d: u64,
    count: u64,
    tail: u64,
    cycle: Option<u32>,
    seq_cycle: Option<u32>,
    entry: u64,
    phase: u64,
    /// Partial Segments in each Segment Sequence; 1 for a regular Segment.
    k: u64,
    /// Partial count before this run, for `$Number$` without `$SubNumber$`.
    partial_base: u64,
}

/// Number of Partial Segments in a Segment Sequence: `@k` (default one).
/// VERIFICATION.md section 4 records the contradiction between Table 19's
/// "`@k` shall not be present with SegmentTemplate" and 5.3.9.7.1, which
/// defines sequences by `@k` on `SegmentTemplate@duration`; follow 5.3.9.7.1.
fn sequence_k(k: Option<u64>) -> u64 {
    match k {
        None | Some(0) | Some(1) => 1,
        Some(k) => k,
    }
}

fn times(a: u64, b: u64) -> Result<u64, AddressError> {
    a.checked_mul(b).ok_or(AddressError::Overflow)
}

/// One kind of Segment Sequence, with the repeat count of that kind.
#[derive(Debug, Clone, Copy)]
struct SequenceStep {
    /// Partial Segments in each sequence of this kind (`P@k`).
    k: u64,
    /// Sequence duration in `@timescale` ticks.
    duration: u64,
    /// How many sequences of this kind the pattern describes.
    repeats: u64,
}

/// Table 25 permits one level of `P@ssp` reference.
const SEQUENCE_PATTERN_DEPTH: u32 = 1;

/// Flatten a Segment Sequence pattern (`S@ssp`, 5.3.9.7.1 cases 2 and 3).
/// VERIFICATION.md section 4 records that case 3 names `Pattern.P@p`, absent
/// from the schema; use `P@ssp` as the schema's reference to another Pattern.
fn sequence_steps(
    pattern: &Pattern,
    patterns: &[Pattern],
    depth: u32,
    _max_depth: u32,
) -> Result<Vec<SequenceStep>, AddressError> {
    // Table 25: `P@ssp` "shall not be present if the Pattern element is
    // referenced from another Pattern element". The legal depth is exactly
    // one; a deeper reference is a cycle/mis-nesting, never unbounded search.
    if depth > SEQUENCE_PATTERN_DEPTH {
        return Err(AddressError::PatternCycle { id: pattern.id });
    }
    let mut out = Vec::new();
    for run in &pattern.runs {
        let repeats = run.r.saturating_add(1);
        if let Some(id) = run.ssp {
            let child = patterns
                .iter()
                .find(|p| p.id == id)
                .ok_or(AddressError::UnknownPattern { id })?;
            if child.runs.iter().any(|r| r.ssp.is_some()) {
                return Err(AddressError::PatternCycle { id: child.id });
            }
            for step in sequence_steps(child, patterns, depth + 1, _max_depth)? {
                out.push(SequenceStep {
                    k: step.k,
                    duration: step.duration,
                    repeats: times(repeats, step.repeats)?,
                });
            }
        } else {
            let duration = run.d.ok_or(AddressError::ZeroSegmentDuration)?;
            if duration == 0 {
                return Err(AddressError::ZeroSegmentDuration);
            }
            out.push(SequenceStep {
                k: sequence_k(run.k),
                duration,
                repeats,
            });
        }
    }
    if out
        .iter()
        .any(|s| s.k == 0 || times(s.k, s.duration).is_err())
    {
        return Err(AddressError::Overflow);
    }
    Ok(out)
}
#[derive(Debug, Clone, Copy)]
struct Step {
    d: u64,
    n: u64,
    first: u64,
    at: u64,
}

/// A pattern's steps repeated indefinitely: position `p` is the `p`th segment
/// of the infinite repetition.
#[derive(Debug, Clone)]
struct Cycle {
    steps: Vec<Step>,
    len: u64,
    span: u64,
}

impl Cycle {
    fn new(steps: &[(u64, u64)]) -> Result<Self, AddressError> {
        let mut out = Vec::with_capacity(steps.len());
        let (mut first, mut at) = (0u64, 0u64);
        for &(d, n) in steps {
            out.push(Step { d, n, first, at });
            first = first.checked_add(n).ok_or(AddressError::Overflow)?;
            let span = d.checked_mul(n).ok_or(AddressError::Overflow)?;
            at = at.checked_add(span).ok_or(AddressError::Overflow)?;
        }
        Ok(Self {
            steps: out,
            len: first,
            span: at,
        })
    }

    fn step_of(&self, within: u64) -> Option<&Step> {
        let at = self.steps.partition_point(|s| s.first <= within);
        self.steps.get(at.checked_sub(1)?)
    }

    fn time_at(&self, pos: u64) -> Option<u64> {
        let (q, r) = (pos / self.len, pos % self.len);
        let step = self.step_of(r)?;
        q.checked_mul(self.span)?
            .checked_add(step.at)?
            .checked_add((r - step.first).checked_mul(step.d)?)
    }

    fn duration_at(&self, pos: u64) -> Option<u64> {
        self.step_of(pos % self.len).map(|s| s.d)
    }

    fn starts_before(&self, time: u64) -> Option<u64> {
        let q = time / self.span;
        let rem = time % self.span;
        let mut within = 0u64;
        for step in &self.steps {
            if rem > step.at {
                within += step.n.min((rem - step.at).div_ceil(step.d));
            }
        }
        q.checked_mul(self.len)?.checked_add(within)
    }
}

#[derive(Debug, Clone)]
struct SequenceCycle {
    /// Sequence duration and Partial count of each pattern step.
    steps: Vec<(u64, u64)>,
    /// Number of steps in one pattern cycle.
    len: u64,
    /// Total duration of one cycle in `@timescale` ticks.
    span: u64,
}

impl SequenceCycle {
    fn new(steps: Vec<(u64, u64)>) -> Result<Self, AddressError> {
        let len = u64::try_from(steps.len()).map_err(|_| AddressError::Overflow)?;
        let mut span = 0u64;
        for (duration, _) in &steps {
            span = span.checked_add(*duration).ok_or(AddressError::Overflow)?;
        }
        if len == 0 || span == 0 {
            return Err(AddressError::ZeroSegmentDuration);
        }
        Ok(Self { steps, len, span })
    }

    fn at(&self, position: u64) -> (u64, u64, u64) {
        let cycle = position / self.len;
        let step = (position % self.len) as usize;
        let (d, k) = self.steps[step];
        let start = self.steps[..step]
            .iter()
            .fold(0u64, |sum, (duration, _)| sum.saturating_add(*duration));
        (cycle.saturating_mul(self.span).saturating_add(start), d, k)
    }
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

/// The lazily expanded timeline.
#[derive(Debug, Clone, Default)]
pub struct TimelineIndex {
    runs: Vec<Run>,
    cycles: Vec<Cycle>,
    sequence_cycles: Vec<SequenceCycle>,
    total: u64,
}

/// Tolerance, in `@timescale` ticks, applied to a declared `@t` that falls
/// slightly below the computed end of the previous run: DASH 5.3.9.6.1
/// requires `@t` to be at least that end, but nominal durations on the last
/// Segment of a run can overshoot the real boundary by one tick, so a
/// one-tick shortfall is trusted rather than rejected.
const TIMELINE_T_TOLERANCE_TICKS: u64 = 1;

/// Adjacent runs are compared in pairs: a break is between exactly two runs.
const ADJACENT_RUNS: usize = 2;

struct Expansion {
    time: u64,
    number: u64,
    total: u64,
    max_segments: u64,
    max_depth: u32,
    sequence_cycles: Vec<SequenceCycle>,
    partial_base: u64,
}

impl Expansion {
    fn sequence(
        &mut self,
        runs: &mut Vec<Run>,
        s: &TimelineEntry,
        pattern: &Pattern,
        patterns: &[Pattern],
        next_t: Option<u64>,
        period_end_ticks: Option<u64>,
    ) -> Result<(), AddressError> {
        let steps = sequence_steps(pattern, patterns, 0, self.max_depth)?;
        let mut expanded = Vec::new();
        for step in &steps {
            for _ in 0..step.repeats {
                expanded.push((step.duration, step.k));
            }
        }
        let cycle = SequenceCycle::new(expanded)?;
        let full_cycles = s.r.unsigned_abs().saturating_add(1);
        let count = if s.r >= 0 {
            cycle
                .len
                .checked_mul(full_cycles)
                .ok_or(AddressError::Overflow)?
        } else {
            match next_t.or(period_end_ticks) {
                Some(end) if end > self.time => {
                    let mut span = 0u64;
                    let mut n = 0u64;
                    while span < end - self.time {
                        let (_, duration, _) = cycle.at(n);
                        span = span.saturating_add(duration);
                        n += 1;
                    }
                    n
                }
                _ => cycle.len,
            }
        };
        let mut total_partials = 0u64;
        let mut span_total = 0u64;
        for ordinal in 0..count {
            let (_, duration, k) = cycle.at(ordinal);
            total_partials = total_partials
                .checked_add(k)
                .ok_or(AddressError::Overflow)?;
            span_total = span_total
                .checked_add(duration)
                .ok_or(AddressError::Overflow)?;
        }
        if self.total.saturating_add(total_partials) > self.max_segments {
            return Err(AddressError::TimelineTooLong {
                count_hint: self.total.saturating_add(total_partials),
            });
        }
        if count == 0 {
            return Ok(());
        }
        let (last_start, _, _) = cycle.at(count - 1);
        let sequence_end = self.time.saturating_add(span_total);
        let tail_duration = match next_t {
            Some(nt) if s.r < 0 && sequence_end > nt => nt
                .saturating_sub(self.time.saturating_add(last_start))
                .max(1),
            _ => cycle.at(count - 1).1,
        };
        let cycle_id =
            u32::try_from(self.sequence_cycles.len()).map_err(|_| AddressError::Overflow)?;
        self.sequence_cycles.push(cycle);
        runs.push(Run {
            first_index: self.total,
            time: self.time,
            number: self.number,
            d: 0,
            count,
            tail: tail_duration,
            cycle: None,
            seq_cycle: Some(cycle_id),
            entry: 0,
            phase: 0,
            k: 1,
            partial_base: self.partial_base,
        });
        self.number = self
            .number
            .checked_add(count)
            .ok_or(AddressError::Overflow)?;
        self.total += total_partials;
        self.partial_base = self.partial_base.saturating_add(total_partials);
        self.time = self.time.saturating_add(sequence_end);
        Ok(())
    }

    fn pattern_entry(
        &mut self,
        runs: &mut Vec<Run>,
        cycles: &mut Vec<Cycle>,
        s: &TimelineEntry,
        pattern: &Pattern,
        next_t: Option<u64>,
        period_end_ticks: Option<u64>,
    ) -> Result<(), AddressError> {
        let mut steps: Vec<(u64, u64)> = Vec::with_capacity(pattern.runs.len());
        let mut len: u64 = 0;
        for r in &pattern.runs {
            let d = r.d.ok_or(AddressError::ZeroSegmentDuration)?;
            if d == 0 {
                return Err(AddressError::ZeroSegmentDuration);
            }
            let n = r.r.checked_add(1).ok_or(AddressError::Overflow)?;
            len = len.checked_add(n).ok_or(AddressError::Overflow)?;
            steps.push((d, n));
        }
        let entry = s.p_e.unwrap_or(0);
        if entry >= len {
            return Err(AddressError::PatternEntryOutOfRange { entry, len });
        }
        let cycle = Cycle::new(&steps)?;
        let phase = cycle.time_at(entry).ok_or(AddressError::Overflow)?;
        let end = if s.r < 0 {
            next_t.or(period_end_ticks)
        } else {
            None
        };
        let count = if s.r >= 0 {
            s.r.unsigned_abs().saturating_add(1)
        } else if let Some(end) = end {
            if self.time >= end {
                0
            } else {
                let until = phase
                    .checked_add(end - self.time)
                    .ok_or(AddressError::Overflow)?;
                cycle
                    .starts_before(until)
                    .ok_or(AddressError::Overflow)?
                    .saturating_sub(entry)
            }
        } else {
            1
        };
        if count == 0 {
            return Ok(());
        }
        if self.total.saturating_add(count) > self.max_segments {
            return Err(AddressError::TimelineTooLong {
                count_hint: self.total.saturating_add(count),
            });
        }
        let last_pos = entry.checked_add(count - 1).ok_or(AddressError::Overflow)?;
        let end_pos = last_pos.checked_add(1).ok_or(AddressError::Overflow)?;
        let span = cycle
            .time_at(end_pos)
            .ok_or(AddressError::Overflow)?
            .checked_sub(phase)
            .ok_or(AddressError::Overflow)?;
        let last_start = self
            .time
            .checked_add(cycle.time_at(last_pos).ok_or(AddressError::Overflow)? - phase)
            .ok_or(AddressError::Overflow)?;
        let last_d = cycle.duration_at(last_pos).ok_or(AddressError::Overflow)?;
        let cuts = end.is_some() && next_t.is_some();
        let tail = match next_t {
            Some(nt) if cuts && self.time.saturating_add(span) > nt => {
                nt.saturating_sub(last_start).clamp(1, last_d)
            }
            _ => last_d,
        };
        let next_time = self.time.checked_add(span).ok_or(AddressError::Overflow)?;
        let next_number = self
            .number
            .checked_add(count)
            .ok_or(AddressError::Overflow)?;
        let id = u32::try_from(cycles.len()).map_err(|_| AddressError::Overflow)?;
        cycles.push(cycle);
        runs.push(Run {
            first_index: self.total,
            time: self.time,
            number: self.number,
            d: last_d,
            count,
            tail,
            cycle: Some(id),
            seq_cycle: None,
            entry,
            phase,
            k: 1,
            partial_base: self.partial_base,
        });
        self.time = next_time;
        self.number = next_number;
        self.total += count;
        Ok(())
    }
}

impl TimelineIndex {
    /// Build the run table.
    ///
    /// `period_end_ticks` is on the media timeline (`PTO + (PEwc - PSwc)`),
    /// used by a trailing negative `@r`; `None` makes such a run a single
    /// segment.
    ///
    /// # Errors
    /// [`AddressError`] for a non-increasing `@t`/`@n`, an oversized or
    /// overflowing timeline, or an unsupported feature.
    pub fn build(
        timeline: &SegmentTimeline,
        start_number: u64,
        period_end_ticks: Option<u64>,
        max_segments: u64,
    ) -> Result<Self, AddressError> {
        let entries = &timeline.entries;
        let mut runs = Vec::with_capacity(entries.len());
        let mut cycles: Vec<Cycle> = Vec::new();
        let mut sequence_cycles: Vec<SequenceCycle> = Vec::new();
        let mut time: u64 = 0;
        let mut number = start_number;
        let mut total: u64 = 0;
        for (i, s) in entries.iter().enumerate() {
            let next_t = entries.get(i + 1).and_then(|n| n.t);
            if s.d.is_none() {
                let id = s.p.or(s.ssp).ok_or(AddressError::ZeroSegmentDuration)?;
                let pattern = timeline
                    .patterns
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or(AddressError::UnknownPattern { id })?;
                if let Some(t) = s.t {
                    if time.saturating_sub(t) > TIMELINE_T_TOLERANCE_TICKS {
                        return Err(AddressError::TimelineNotIncreasing { t, floor: time });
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
                }
                let mut state = Expansion {
                    time,
                    number,
                    total,
                    max_segments,
                    max_depth: u32::try_from(max_segments).unwrap_or(u32::MAX),
                    sequence_cycles: Vec::new(),
                    partial_base: start_number.saturating_add(total),
                };
                if s.ssp.is_some() {
                    state.sequence(
                        &mut runs,
                        s,
                        pattern,
                        &timeline.patterns,
                        next_t,
                        period_end_ticks,
                    )?;
                } else {
                    state.pattern_entry(
                        &mut runs,
                        &mut cycles,
                        s,
                        pattern,
                        next_t,
                        period_end_ticks,
                    )?;
                }
                let last = i + 1 == entries.len();
                time = if s.r < 0 && next_t.is_some() && !last {
                    next_t.unwrap_or(state.time)
                } else {
                    state.time
                };
                number = state.number;
                total = state.total;
                sequence_cycles = state.sequence_cycles;
                continue;
            }
            let d = s.d.unwrap_or_default();
            if d == 0 {
                return Err(AddressError::ZeroSegmentDuration);
            }
            if let Some(t) = s.t {
                if time.saturating_sub(t) > TIMELINE_T_TOLERANCE_TICKS {
                    return Err(AddressError::TimelineNotIncreasing { t, floor: time });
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
            }
            let count = if s.r >= 0 {
                s.r.unsigned_abs().saturating_add(1)
            } else {
                let next_t = entries.get(i + 1).and_then(|n| n.t);
                if let Some(next_t) = next_t
                    && time.saturating_sub(next_t) > TIMELINE_T_TOLERANCE_TICKS
                {
                    return Err(AddressError::TimelineNotIncreasing {
                        t: next_t,
                        floor: time,
                    });
                }
                match next_t.or(period_end_ticks) {
                    Some(end) => end.saturating_sub(time).div_ceil(d),
                    None => 1,
                }
            };
            let k = sequence_k(s.k);
            let partials = times(count, k)?;
            if partials > max_segments || total.saturating_add(partials) > max_segments {
                return Err(AddressError::TimelineTooLong {
                    count_hint: total.saturating_add(partials),
                });
            }
            let cut_at_next = s.r < 0 && entries.get(i + 1).is_some_and(|n| n.t.is_some());
            if count > 0 {
                let last_start = time
                    .checked_add((count - 1).checked_mul(d).ok_or(AddressError::Overflow)?)
                    .ok_or(AddressError::Overflow)?;
                let tail = match entries.get(i + 1).and_then(|n| n.t) {
                    Some(next_t) if cut_at_next => next_t.saturating_sub(last_start).clamp(1, d),
                    _ => d,
                };
                runs.push(Run {
                    first_index: total,
                    time,
                    number,
                    d,
                    count,
                    tail,
                    cycle: None,
                    seq_cycle: None,
                    entry: 0,
                    phase: 0,
                    k,
                    partial_base: start_number.saturating_add(total),
                });
            }
            if i + 1 < entries.len() {
                time = if cut_at_next {
                    entries[i + 1].t.unwrap_or(time)
                } else {
                    let span = d.checked_mul(count).ok_or(AddressError::Overflow)?;
                    time.checked_add(span).ok_or(AddressError::Overflow)?
                };
            }
            number = number.checked_add(count).ok_or(AddressError::Overflow)?;
            total += partials;
        }
        Ok(Self {
            runs,
            cycles,
            sequence_cycles,
            total,
        })
    }

    /// Every gap between two runs, in plan order: media DASH declares but no
    /// segment addresses, which the client bridges when it builds a plan.
    #[must_use]
    pub fn boundaries(&self) -> Vec<TimelineBoundary> {
        let mut out = Vec::new();
        for pair in self.runs.windows(ADJACENT_RUNS) {
            let (left, right) = (pair[0], pair[1]);
            let end = self.run_end(&left);
            if right.time > end {
                out.push(TimelineBoundary {
                    index: right.first_index,
                    ticks: right.time - end,
                });
            }
        }
        out
    }

    fn sequence_at(&self, run: &Run, ordinal: u64) -> (u64, u64, u64) {
        if let Some(id) = run.seq_cycle
            && let Some(cycle) = self.sequence_cycles.get(id as usize)
        {
            return cycle.at(ordinal);
        }
        if let Some(id) = run.cycle
            && let Some(cycle) = self.cycles.get(id as usize)
        {
            let position = run.entry.saturating_add(ordinal);
            let at = cycle.time_at(position).unwrap_or(0);
            let duration = cycle.duration_at(position).unwrap_or(run.d);
            return (at.saturating_sub(run.phase), duration, 1);
        }
        (ordinal.saturating_mul(run.d), run.d, run.k)
    }

    fn offset_in(&self, run: &Run, ordinal: u64) -> u64 {
        let (offset, _, _) = self.sequence_at(run, ordinal);
        offset
    }

    fn run_end(&self, run: &Run) -> u64 {
        let (_, duration, _) = self.sequence_at(run, run.count - 1);
        run.time
            .saturating_add(self.offset_in(run, run.count - 1))
            .saturating_add(if duration > 0 { duration } else { run.tail })
    }

    /// Whether this timeline uses Segment Sequences.
    #[must_use]
    pub fn has_sequences(&self) -> bool {
        self.runs.iter().any(|r| r.k > 1 || r.seq_cycle.is_some())
    }

    /// Number of Partial Segments.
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
        let at = self.runs.partition_point(|r| r.first_index <= index) - 1;
        let run = self.runs[at];
        let k_of = |ordinal: u64| self.sequence_at(&run, ordinal);
        let partial_offset = index - run.first_index;
        let (ordinal, within) = if run.seq_cycle.is_none() && run.k <= 1 {
            (partial_offset.min(run.count.saturating_sub(1)), 0u64)
        } else {
            let mut ordinal = 0u64;
            let mut within = partial_offset;
            while ordinal < run.count {
                let (_, _, k) = k_of(ordinal);
                if within < k {
                    break;
                }
                within -= k;
                ordinal += 1;
            }
            (ordinal, within)
        };
        let (start_offset, sequence_duration, k) = k_of(ordinal);
        let sub = within.min(k.saturating_sub(1));
        let sequence_duration = if ordinal + 1 == run.count {
            run.tail
        } else {
            sequence_duration
        };
        let start_sub = times(sub, sequence_duration).ok()?.checked_div(k)?;
        let end_sub = times(sub.saturating_add(1), sequence_duration)
            .ok()?
            .checked_div(k)?;
        let duration = end_sub.saturating_sub(start_sub);
        let sequence_time = run.time.checked_add(start_offset)?;
        Some(TimelineSegment {
            number: run.number.checked_add(ordinal)?,
            time: sequence_time.checked_add(start_sub)?,
            sequence_time,
            duration,
            sub_number: sub,
            partial_number: run.partial_base.checked_add(partial_offset)?,
            partials_per_sequence: k,
        })
    }

    /// Index of the last segment whose start is at or before `time` (media
    /// timeline ticks); `None` when `time` precedes the first segment.
    #[must_use]
    pub fn index_at_or_before(&self, time: u64) -> Option<u64> {
        let at = self.runs.partition_point(|r| r.time <= time);
        if at == 0 {
            return None;
        }
        let run = self.runs[at - 1];
        let ordinal = match run.cycle.and_then(|c| self.cycles.get(c as usize)) {
            Some(cycle) => {
                let target = run.phase.saturating_add(time - run.time).saturating_add(1);
                match cycle.starts_before(target) {
                    Some(positions) => positions.saturating_sub(run.entry).saturating_sub(1),
                    None => run.count - 1,
                }
            }
            None => (time - run.time) / run.d,
        }
        .min(run.count - 1);
        let mut offset = if run.seq_cycle.is_some() || run.k > 1 {
            0
        } else {
            ordinal
        };
        if run.seq_cycle.is_some() || run.k > 1 {
            for previous in 0..ordinal {
                let (_, _, k) = self.sequence_at(&run, previous);
                offset = offset.saturating_add(k);
            }
        }
        let (_, _, k) = self.sequence_at(&run, ordinal);
        Some(run.first_index + offset + k - 1)
    }

    /// How many segments have a sequence number at or below `max_number`
    /// (`@endNumber`: a segment numbered above it is invalid, 5.3.9.5.3).
    #[must_use]
    pub fn count_up_to_number(&self, max_number: u64) -> u64 {
        let mut count = 0u64;
        for run in &self.runs {
            if run.number > max_number {
                break;
            }
            let fit = (max_number - run.number).saturating_add(1);
            let sequences = fit.min(run.count);
            for ordinal in 0..sequences {
                let (_, _, k) = self.sequence_at(run, ordinal);
                count = count.saturating_add(k);
            }
            if fit < run.count {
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
