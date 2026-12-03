//! R10-4 / R10-15 (issue #4710): a `SegmentTimeline` pattern is a run-length
//! entry, never one table row per segment, so one MPD element cannot cost
//! memory proportional to the segment count it declares.
//!
//! The counter is process-wide, so this binary carries exactly one `#[test]`.

use broadcast_dash::model::{Pattern, PatternRun, SegmentTimeline, TimelineEntry};
use dash_runtime::address::timeline::TimelineIndex;

#[global_allocator]
static A: test_alloc::ProcessCounting = test_alloc::ProcessCounting::new();

const REPEATS: i64 = 4_000_000;
const HUGE_REPEATS: i64 = 1 << 40;
const BOUND: u64 = 1 << 50;
const LARGEST_ALLOCATION_BYTES: usize = 4096;

fn step(d: u64) -> PatternRun {
    let mut p = PatternRun::default();
    p.d = Some(d);
    p.r = 0;
    p
}

fn timeline(repeats: i64, entry: Option<u64>, t: u64) -> SegmentTimeline {
    let mut pattern = Pattern::default();
    pattern.id = 0;
    pattern.runs = vec![step(1), step(2)];
    let mut e = TimelineEntry::new(1);
    e.d = None;
    e.t = Some(t);
    e.p = Some(0);
    e.p_e = entry;
    e.r = repeats;
    let mut tl = SegmentTimeline::default();
    tl.patterns = vec![pattern];
    tl.entries = vec![e];
    tl
}

fn expected(k: u64, entry: u64, t: u64, start: u64) -> (u64, u64, u64) {
    let pos = entry + k;
    let at = |p: u64| (p / 2) * 3 + if p % 2 == 1 { 1 } else { 0 };
    let duration = if pos.is_multiple_of(2) { 1 } else { 2 };
    (start + k, t + at(pos) - at(entry), duration)
}

#[test]
fn a_pattern_costs_one_run_whatever_it_repeats() {
    A.reset_largest();
    let (allocs, built) = A.allocs_during(|| {
        TimelineIndex::build(&timeline(REPEATS, None, 0), 1, None, BOUND).expect("build")
    });
    assert!(
        A.largest() <= LARGEST_ALLOCATION_BYTES,
        "the largest single allocation was {} bytes over {allocs} allocations",
        A.largest()
    );
    assert_eq!(built.len(), REPEATS as u64 + 1);

    for (repeats, entry) in [(REPEATS, 0u64), (HUGE_REPEATS, 1), ((1 << 31), 0)] {
        let ix = TimelineIndex::build(&timeline(repeats, Some(entry), 100), 1, None, BOUND)
            .expect("build");
        assert_eq!(ix.len(), repeats as u64 + 1);
        for k in [
            0u64,
            1,
            2,
            3,
            1_000_001,
            (repeats as u64) / 2,
            repeats as u64,
        ] {
            let s = ix.segment(k).expect("segment");
            let (number, time, duration) = expected(k, entry, 100, 1);
            assert_eq!(
                (s.number, s.time, s.duration),
                (number, time, duration),
                "k={k}"
            );
            assert_eq!(ix.index_at_or_before(s.time), Some(k), "time {}", s.time);
        }
        assert!(ix.segment(repeats as u64 + 1).is_none());
    }
}
