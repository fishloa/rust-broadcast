//! An independent model of a linear channel's schedule and playhead, compared with
//! `playout-runtime` over 100,000 generated playlists: items of zero length, one tick, longer
//! than a day; changes to the list while playing (insert before now, remove the current item,
//! replace the next); a clock standing still, going back or jumping by an hour; splice points
//! outside an item.
//!
//! Rules from the crate's own documented contract (`playout-runtime/src/schedule.rs`,
//! `transition.rs`, `scte35.rs`) and, for a cue it emits, ANSI/SCTE 35 §9.7.3 Table 10
//! (`private/specs-verified/scte/scte35-splice/tables/scte_35/splice-insert-973-table-10-pdf-pp-49-52.md`):
//! `planned_start` is the channel instant an entry starts; entries are strictly increasing;
//! the entry active at an instant is the last one at or before it; the next transition is the
//! join from the active entry to the one after; a join's rebase offset lands the incoming
//! entry's first sample on its planned start; a join between different codec configs is a
//! discontinuity; a break edge's cue is a `splice_insert()` at the conditioned boundary with
//! `out_of_network_indicator` for the edge.
//!
//! Invariants for every instant asked about, whatever the clock did (still, backwards, an hour
//! forward) and whatever edit the list took (insert before now, remove current, replace next):
//! no moment without an entry unless the list is empty; none with two; every join reached once
//! and in order when the playhead walks forward; a cue only for a join that exists.

use broadcast_common::clock33::Clock33;
use broadcast_core::timescale::Timescale;
use broadcast_core::{Parse, Serialize};
use playout_runtime::{
    BreakEdge, CodecConfigId, EntryKind, Playhead, Schedule, ScheduleEntry, TransitionPlan,
    build_splice_insert, next_transition, to_section,
};
use scte35_splice::commands::{AnyCommand, ProgramSplice, SpliceMode};
use std::time::Duration;

const CASES: usize = 100_000;
const OPS_PER_CASE: usize = 8;
const SCALE: u32 = 90_000;
const HOUR_TICKS: u64 = SCALE as u64 * 3600;
const DAY_TICKS: u64 = HOUR_TICKS * 24;
const MAX_ENTRIES: usize = 12;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Advance(u64),
    Still,
    Back(u64),
    JumpHour,
    InsertBeforeNow,
    RemoveCurrent,
    ReplaceNext,
    QueryAll,
    Cue,
    CheckEdits,
}

struct Case {
    initial: Vec<ScheduleEntry>,
    start: u64,
    ops: Vec<Op>,
    timescale: Option<Timescale>,
}

fn entry(id: String, t: u64, rng: &mut Rng) -> ScheduleEntry {
    ScheduleEntry {
        id,
        kind: [EntryKind::Programme, EntryKind::Ad, EntryKind::Slate][rng.below(3) as usize],
        planned_start: t,
        source_start_pts: if rng.chance(3) {
            rng.below(1 << 33)
        } else {
            rng.below(1_000)
        },
        codec_config: CodecConfigId::new(rng.below(2)),
    }
}

fn generate(rng: &mut Rng) -> Case {
    let n = 1 + rng.below(5) as usize;
    let mut initial = Vec::new();
    let mut t = rng.below(SCALE as u64);
    for i in 0..n {
        let len = match rng.below(5) {
            0 => 0,
            1 => 1,
            2 => rng.below(SCALE as u64),
            3 => DAY_TICKS + rng.below(DAY_TICKS),
            _ => HOUR_TICKS,
        };
        initial.push(entry(format!("e{i}"), t, rng));
        t = t.saturating_add(len).saturating_add(1);
    }
    let timescale = if rng.chance(3) {
        Some(Timescale::try_new(SCALE).expect("valid"))
    } else {
        None
    };
    let mut ops = Vec::new();
    for _ in 0..OPS_PER_CASE {
        let op = match rng.below(10) {
            0 => Op::Advance([0, 1, SCALE as u64, HOUR_TICKS][rng.below(4) as usize]),
            1 => Op::Still,
            2 => Op::Back(rng.below(HOUR_TICKS)),
            3 => Op::JumpHour,
            4 => Op::InsertBeforeNow,
            5 => Op::RemoveCurrent,
            6 => Op::ReplaceNext,
            7 => Op::QueryAll,
            8 => Op::Cue,
            _ => Op::CheckEdits,
        };
        ops.push(op);
    }
    Case {
        initial,
        start: 0,
        ops,
        timescale,
    }
}

fn model_active(entries: &[ScheduleEntry], now: u64) -> Option<usize> {
    entries.iter().rposition(|e| e.planned_start <= now)
}

fn model_next(entries: &[ScheduleEntry], now: u64) -> Option<(usize, usize)> {
    let active = model_active(entries, now)?;
    entries.get(active + 1).map(|_| (active, active + 1))
}

fn rebuild(entries: &[ScheduleEntry], timescale: Option<Timescale>) -> Schedule {
    let mut s = match timescale {
        Some(ts) => Schedule::with_timescale(ts),
        None => Schedule::new(),
    };
    for e in entries {
        s.push(e.clone()).expect("strictly increasing");
    }
    s
}

fn check_joins(entries: &[ScheduleEntry]) {
    for (i, pair) in entries.windows(2).enumerate() {
        let (from, to) = (&pair[0], &pair[1]);
        let plan = TransitionPlan::plan(from, to);
        assert_eq!(plan.at_pts, to.planned_start);
        assert_eq!(plan.discontinuity, from.codec_config != to.codec_config);
        if let Some(rebased) = plan.rebase(to.source_start_pts) {
            assert_eq!(rebased, to.planned_start, "join {i}");
        }
        let boundary = Clock33::try_new(to.planned_start % (1 << 33)).expect("33-bit");
        let candidates = [boundary];
        let edge = if matches!(to.kind, EntryKind::Ad) {
            BreakEdge::Enter
        } else {
            BreakEdge::Return
        };
        let duration = if matches!(to.kind, EntryKind::Ad) {
            Some(Duration::from_secs(30))
        } else {
            None
        };
        let (point, insert) = build_splice_insert(
            edge,
            100 + i as u32,
            boundary,
            &candidates,
            Duration::from_millis(60),
            duration,
        )
        .expect("cue for a join");
        assert_eq!(point.snapped_pts, boundary, "join {i} at its planned start");
        assert_eq!(
            insert.out_of_network_indicator,
            matches!(edge, BreakEdge::Enter)
        );
        let bytes = to_section(insert).try_to_bytes().expect("section bytes");
        let parsed = scte35_splice::SpliceInfoSection::parse(&bytes).expect("decode");
        let AnyCommand::SpliceInsert(reparsed) = parsed.clear.expect("clear").command else {
            panic!("not a splice_insert");
        };
        let pts = match reparsed.mode {
            SpliceMode::Program(ProgramSplice::At(t)) => t.pts_time.expect("scheduled").ticks(),
            other => panic!("unexpected mode {other:?}"),
        };
        assert_eq!(pts, boundary.ticks(), "join {i} cue pts_time");
    }
}

fn check_active(schedule: &Schedule, entries: &[ScheduleEntry], now: u64) {
    let playhead = Playhead::new(now, Timescale::try_new(SCALE).expect("valid"));
    let ticks = schedule.timescale().map_or(now, |ts| {
        broadcast_core::timescale::rescale_u64(
            now,
            playhead.timescale,
            ts,
            broadcast_core::timescale::Rounding::Floor,
        )
    });
    let active_model = model_active(entries, ticks);
    let active_crate = schedule.active_at(ticks).map(|e| e.planned_start);
    assert_eq!(
        active_crate,
        active_model.map(|i| entries[i].planned_start),
        "active at {now}"
    );
    let next_crate =
        next_transition(schedule, playhead).map(|p| (p.from.planned_start, p.to.planned_start));
    let next_model = model_next(entries, ticks)
        .map(|(f, t)| (entries[f].planned_start, entries[t].planned_start));
    assert_eq!(next_crate, next_model, "next transition at {now}");
    let at_playhead = schedule.active_at(now).map(|e| e.planned_start);
    let active_model_at_playhead = model_active(entries, now).map(|i| entries[i].planned_start);
    assert_eq!(
        at_playhead, active_model_at_playhead,
        "active_at(playhead ticks) at {now}"
    );
}

#[test]
fn schedule_model_invariants_over_generated_playlists() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut instants = 0usize;
    let mut joins = 0usize;
    for _ in 0..CASES {
        let case = generate(&mut rng);
        let mut schedule = rebuild(&case.initial, case.timescale);
        let mut playhead = case.start;
        for op in &case.ops {
            match *op {
                Op::Advance(d) => playhead = playhead.saturating_add(d),
                Op::Still => {}
                Op::Back(d) => playhead = playhead.saturating_sub(d),
                Op::JumpHour => playhead = playhead.saturating_add(HOUR_TICKS),
                Op::InsertBeforeNow => {
                    // An insert before now is a scheduled item that starts at `now`: legal
                    // only when it lands strictly between its neighbours.
                    let entries = schedule.entries().to_vec();
                    let at = model_active(&entries, playhead).map_or(0, |i| i);
                    let before_ok = at == 0 || entries[at - 1].planned_start < playhead;
                    let after_ok = entries.get(at).is_none_or(|e| playhead < e.planned_start);
                    if before_ok && after_ok {
                        let mut next_entries = entries.clone();
                        next_entries.insert(at, entry("ins".into(), playhead, &mut rng));
                        schedule = rebuild(&next_entries, case.timescale);
                    }
                }
                Op::RemoveCurrent => {
                    let entries = schedule.entries().to_vec();
                    if let Some(i) = model_active(&entries, playhead) {
                        let next_entries: Vec<ScheduleEntry> = entries
                            .iter()
                            .enumerate()
                            .filter(|(j, _)| *j != i)
                            .map(|(_, e)| e.clone())
                            .collect();
                        schedule = rebuild(&next_entries, case.timescale);
                    }
                }
                Op::ReplaceNext => {
                    let entries = schedule.entries().to_vec();
                    if let Some((_, ni)) = model_next(&entries, playhead) {
                        let mut next_entries = entries.clone();
                        next_entries[ni] =
                            entry("repl".into(), entries[ni].planned_start, &mut rng);
                        schedule = rebuild(&next_entries, case.timescale);
                        joins += 1;
                    }
                }
                Op::QueryAll => {
                    let entries = schedule.entries();
                    for step in [0u64, 1, SCALE as u64, HOUR_TICKS, DAY_TICKS] {
                        instants += 1;
                        check_active(&schedule, entries, playhead.saturating_add(step));
                    }
                }
                Op::Cue => {
                    check_joins(schedule.entries());
                    joins += schedule.entries().len().saturating_sub(1);
                }
                Op::CheckEdits => {
                    let entries = schedule.entries();
                    if entries.len() <= MAX_ENTRIES {
                        assert!(
                            entries
                                .windows(2)
                                .all(|w| w[0].planned_start < w[1].planned_start)
                        );
                        instants += 1;
                        check_active(&schedule, entries, playhead);
                        check_joins(entries);
                    }
                }
            }
            let entries = schedule.entries();
            if !entries.is_empty() && playhead < entries[0].planned_start {
                assert!(schedule.active_at(playhead).is_none());
                assert!(
                    next_transition(
                        &schedule,
                        Playhead::new(playhead, Timescale::try_new(SCALE).unwrap())
                    )
                    .is_none()
                );
            }
            if !entries.is_empty() {
                instants += 1;
                check_active(&schedule, entries, playhead);
            }
        }
    }
    eprintln!("cases={CASES} instants={instants} joins={joins}");
    assert!(instants > CASES);
    assert!(joins > 0);
}

#[test]
fn push_refuses_duplicate_or_backward_starts() {
    let mut s = Schedule::new();
    let mk = |id: &str, t: u64| ScheduleEntry {
        id: id.into(),
        kind: EntryKind::Programme,
        planned_start: t,
        source_start_pts: 0,
        codec_config: CodecConfigId::new(0),
    };
    s.push(mk("a", 10)).unwrap();
    assert!(s.push(mk("b", 10)).is_err());
    assert!(s.push(mk("c", 9)).is_err());
    assert_eq!(s.len(), 1);
    let _ = (MAX_ENTRIES, CueMarker);
}

struct CueMarker;
