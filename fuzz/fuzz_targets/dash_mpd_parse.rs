#![no_main]

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_net::abr::Policy;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::{RepRef, select};
use dash_runtime::timing::live_edge::{join_index, newest_complete, window};
use dash_runtime::timing::period::period_timings;
use libfuzzer_sys::fuzz_target;
use test_fixtures::fuzz::MAX_INPUT;

const SEGMENTS_WALKED: usize = 64;

// Fuzz the MPD parser and everything built on a parsed MPD: selection, Period
// timing and the segment plan of every Representation. Must not panic and must
// do bounded work whatever the bytes claim (billion-laughs entities, huge
// `@r`, deep nesting, huge attribute values).
fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(mpd) = Mpd::parse_with(data, &test_harness::limits::dash()) else {
        return;
    };
    let _ = period_timings(&mpd);
    for (pi, period) in mpd.periods.iter().enumerate() {
        let _ = select(&mpd, pi, &Policy::default(), None);
        for (si, set) in period.adaptation_sets.iter().enumerate() {
            for ri in 0..set.representations.len() {
                let Ok(planned) = plan_representation(
                    &mpd,
                    RepRef::at(pi, si, ri),
                    &PlanOptions::new(
                        dash_runtime::limits::AddressBounds::for_profile(
                            broadcast_core::Profile::Headend,
                        )
                        .with_max_timeline_segments(1_000_000)
                        .with_max_base_candidates(64),
                    ),
                ) else {
                    continue;
                };
                let plan = &planned.plan;
                let _ = plan.init();
                let _ = plan.index();
                for seg in plan.iter().take(SEGMENTS_WALKED) {
                    let _ = planned
                        .candidates
                        .first()
                        .map(|c| c.resolve(None, &seg.reference));
                }
                if plan.is_dynamic() {
                    let clock = jiff::Timestamp::from_microsecond(1_800_000_000_000_000)
                        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
                    let _ = newest_complete(plan, clock);
                    let _ = window(plan, clock);
                    let _ = join_index(plan, clock, std::time::Duration::from_millis(4_000));
                }
            }
        }
    }
});
