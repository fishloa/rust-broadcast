//! An MPD whose list of Periods goes back below the Period played, or has a
//! Period gone while its run is not finished (#5296): an old copy across a
//! Period change is not followed unless a second MPD agrees and lists more.

use crate::common;

use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, Synth};
use common::world::{MICROS, Sim, xs_datetime_ms};
use dash_runtime::client::Output;

const PERIOD_STARTS: [i64; 3] = [0, 40 * MICROS, 80 * MICROS];

fn periods(a: Addressing) -> Synth {
    let mut s = with_utc(a);
    s.period_starts_us = PERIOD_STARTS.to_vec();
    s.announce_ahead_us = 0;
    s.tsb_us = Some(20 * MICROS);
    s.mup_us = Some(2 * MICROS);
    s
}

fn period_changes(sim: &Sim) -> Vec<String> {
    sim.outputs
        .iter()
        .filter_map(|o| match o {
            Output::PeriodChanged { id, .. } => Some(id.clone().unwrap_or_default()),
            _ => None,
        })
        .collect()
}

/// One MPD of an old copy across the Period change: the list holds the
/// Periods before the one played. It is not followed: the Period played goes
/// on, nothing is asked again and no discontinuity is reported.
#[test]
fn an_old_copy_across_a_period_change_is_not_followed() {
    for addressing in [
        Addressing::Number,
        Addressing::TimelineNumber,
        Addressing::TimelineTime,
    ] {
        let label = format!("{addressing:?}");
        let mut base = periods(addressing);
        let mut probe = periods(addressing);
        let mut served_old = false;
        let served_at = AST_US + 96 * MICROS;
        base.mpd_override = Some(Box::new(move |at_utc| {
            if at_utc >= served_at && at_utc < served_at + 2 * MICROS + 500_000 && !served_old {
                served_old = true;
                let old = probe.mpd_at(AST_US + 60 * MICROS);
                let (head, rest) = old.split_once("publishTime=\"").expect("a publish time");
                let (_, tail) = rest.split_once('"').expect("the value");
                return Some(format!(
                    "{head}publishTime=\"{}\"{tail}",
                    xs_datetime_ms(at_utc)
                ));
            }
            None
        }));
        let (mut sim, geo) = sim_with(base, 70 * MICROS, test_harness::dash::dash_config());
        let changes_before = {
            sim.run_for(18 * MICROS as u64);
            no_fatal(&sim);
            period_changes(&sim)
        };
        assert_eq!(
            changes_before,
            vec!["P1".to_owned(), "P2".to_owned()],
            "{label}: P1 then P2 before the copy"
        );
        let discontinuities = sim.count(|o| matches!(o, Output::Discontinuity));
        sim.run_for(40 * MICROS as u64);
        no_fatal(&sim);
        let reqs: Vec<_> = segment_requests(&sim, geo)
            .into_iter()
            .filter(|r| r.status == Some(200))
            .collect();
        assert_no_duplicates(&reqs);
        assert_contiguous(&reqs);
        assert_eq!(
            sim.count(|o| matches!(o, Output::Discontinuity)),
            discontinuities,
            "{label}: an old copy was followed"
        );
        let changes = period_changes(&sim);
        assert!(
            changes.iter().all(|p| p == "P1" || p == "P2"),
            "{label}: went back to an old Period: {changes:?}"
        );
        assert!(
            changes.iter().any(|p| p == "P2"),
            "{label}: never reached P2"
        );
    }
}
