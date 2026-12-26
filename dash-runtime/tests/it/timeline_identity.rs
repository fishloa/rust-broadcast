//! A segment of a rolling `SegmentTimeline` is the same one in every MPD that lists it, whatever
//! number the MPD derives for it (#5252).

use crate::common;

use common::scenario::*;
use common::synth::Addressing;
use common::world::{MICROS, Sim};

const START: i64 = 130 * MICROS + 120_000;

fn without_start_number(xml: &str) -> String {
    let mut out = xml.to_owned();
    while let Some(at) = out.find(" startNumber=\"") {
        let value = at + " startNumber=\"".len();
        let end = value + out[value..].find('"').expect("closed attribute") + 1;
        out.replace_range(at..end, "");
    }
    out
}

fn run(window: u64, refresh_us: i64, strip: bool) -> Sim {
    let make = || {
        let mut s = with_utc(Addressing::TimelineTime);
        s.window = window;
        s.mup_us = Some(refresh_us);
        s
    };
    let mut synth = make();
    if strip {
        let mut base = make();
        synth.mpd_override = Some(Box::new(move |at| {
            Some(without_start_number(&base.mpd_at(at)))
        }));
    }
    let (mut sim, _) = sim_with(synth, START, test_harness::dash::dash_config());
    sim.run_for(120 * MICROS as u64);
    sim
}

#[test]
fn probe() {
    for window in [4, 8, 30] {
        for refresh in [1, 2, 4, 6] {
            let a = run(window, refresh * MICROS, false);
            let b = run(window, refresh * MICROS, true);
            println!(
                "window {window} refresh {refresh}: with {} accepted {} errors; without {} accepted {} errors",
                a.accepted_segments.len(),
                a.errors.len(),
                b.accepted_segments.len(),
                b.errors.len(),
            );
        }
    }
}
