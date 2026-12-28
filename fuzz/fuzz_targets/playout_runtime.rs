#![no_main]

use broadcast_common::clock33::Clock33;
use broadcast_core::timescale::Timescale;
use broadcast_core::Serialize;
use playout_runtime::{
    build_splice_insert, next_transition, to_section, BreakEdge, CodecConfigId, EntryKind,
    Playhead, Schedule, ScheduleEntry, TransitionPlan,
};
use libfuzzer_sys::fuzz_target;
use std::time::Duration;

const OPS: usize = 16;

fn entry(id: usize, t: u64, code: u8) -> ScheduleEntry {
    ScheduleEntry {
        id: format!("e{id}"),
        kind: match code % 3 {
            0 => EntryKind::Programme,
            1 => EntryKind::Ad,
            _ => EntryKind::Slate,
        },
        planned_start: t,
        source_start_pts: u64::from(code) * 1000,
        codec_config: CodecConfigId::new(u64::from(code / 3 % 2)),
    }
}

// Random schedules and clock playheads with the invariants checked: an instant has at most
// one active entry and exactly one when the schedule is non-empty and the instant is at or
// after the first start; the next transition is the join to the following entry; a join's
// rebase lands the incoming first sample on its planned start or refuses; a cue's time is the
// conditioned boundary and its out-of-network flag the edge; `next_transition` makes progress
// along the schedule as the playhead moves forward.
fuzz_target!(|data: &[u8]| {
    if data.len() < OPS * 8 {
        return;
    }
    let scale = [24_000u32, 90_000, 1_000_000][usize::from(data[0]) % 3];
    let timescale = Timescale::try_new(scale).expect("positive timescale");
    let mut s = Schedule::with_timescale(timescale);
    let mut t = 0u64;
    let mut pushed = 0usize;
    for i in 0..OPS {
        let op = u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap());
        match op % 4 {
            0 | 1 => {
                let gap = op >> 8;
                t = t.saturating_add(gap % (u64::from(scale) * 200));
                let e = entry(i, t, (op >> 4) as u8);
                if s.push(e).is_ok() {
                    pushed += 1;
                }
            }
            _ => {
                let now = op % t.saturating_add(1).max(1);
                let playhead = Playhead::new(now, timescale);
                let _ = pushed;
                let entries = s.entries();
                assert!(entries.windows(2).all(|w| w[0].planned_start < w[1].planned_start));
                let active = s.active_at(now);
                let model_active = entries.iter().rev().find(|e| e.planned_start <= now);
                assert_eq!(active.map(|e| e.planned_start), model_active.map(|e| e.planned_start));
                let next = next_transition(&s, playhead);
                match (active, next) {
                    (Some(a), Some(n)) => {
                        assert_eq!(n.from.id, a.id);
                        let idx = entries.iter().position(|e| e.id == a.id).unwrap();
                        assert_eq!(n.to.id, entries[idx + 1].id);
                        let plan = TransitionPlan::plan(n.from, n.to);
                        assert_eq!(plan.at_pts, n.to.planned_start);
                        if let Some(rebased) = plan.rebase(n.to.source_start_pts) {
                            assert_eq!(rebased, n.to.planned_start);
                        }
                        let boundary =
                            Clock33::try_new(n.plan.at_pts % (1 << 33)).expect("33-bit");
                        let edge = if matches!(n.to.kind, EntryKind::Ad) {
                            BreakEdge::Enter
                        } else {
                            BreakEdge::Return
                        };
                        if let Ok((point, insert)) = build_splice_insert(
                            edge,
                            1,
                            boundary,
                            &[boundary],
                            Duration::from_millis(10),
                            None,
                        ) {
                            assert_eq!(point.snapped_pts, boundary);
                            assert_eq!(insert.out_of_network_indicator, matches!(edge, BreakEdge::Enter));
                            let section = to_section(insert);
                            assert!(section.serialized_len() > 0);
                        }
                    }
                    (_, None) => {
                        let is_last = active
                            .is_none_or(|a| entries.last().is_some_and(|l| l.id == a.id));
                        assert!(is_last, "no next only at the last entry or before the first");
                    }
                    (None, Some(_)) => panic!("no transition before the first entry starts"),
                }
                // Progress: moving the playhead forward past the next entry's start must move
                // the next transition's `from` forward (to that entry).
                if let Some(n) = next {
                    let at = n.to.planned_start;
                    let moved = next_transition(&s, Playhead::new(at, timescale));
                    match moved {
                        Some(m) => assert_eq!(m.from.id, n.to.id),
                        None => assert!(entries.last().is_some_and(|l| l.id == n.to.id)),
                    }
                }
            }
        }
    }
    let _ = pushed;
});
