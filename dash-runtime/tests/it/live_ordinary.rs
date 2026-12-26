//! Ordinary live presentations the clock recovery (#5193) must leave alone: early and late
//! segments, `availabilityTimeOffset`, ad Periods, a shorter update, the end of the event.

use crate::common;

use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, Synth, fnv};
use common::world::{HttpResp, Kind, MICROS, Outcome, Sim};
use dash_runtime::client::Output;

const ADDRESSINGS: [Addressing; 3] = [
    Addressing::Number,
    Addressing::TimelineNumber,
    Addressing::TimelineTime,
];
const START: i64 = 130 * MICROS + 120_000;

fn discontinuities(sim: &Sim) -> usize {
    sim.count(|o| matches!(o, Output::Discontinuity))
}

/// One line a run on another revision can be compared with.
fn digest(name: &str, addressing: Addressing, sim: &Sim) {
    let mut log = String::new();
    for l in sim.log.iter().filter(|l| l.kind != Kind::Utc) {
        log.push_str(&format!("{} {} {:?}\n", l.send_mono_us, l.url, l.status));
    }
    println!(
        "digest {name} {addressing:?}: {} requests {:016x}, samples {:?}, {} discontinuities",
        sim.log.len(),
        fnv(log.as_bytes()),
        sim.samples_per_track(),
        discontinuities(sim)
    );
}

fn check(name: &str, addressing: Addressing, sim: &Sim, geo: common::synth::Geo) {
    digest(name, addressing, sim);
    no_fatal(sim);
    assert!(sim.max_stall_run < 3, "{name} {addressing:?}");
    let requests = segment_requests(sim, geo);
    assert!(requests.len() > 20, "{name} {addressing:?}");
    assert_no_duplicates(&requests);
}

#[test]
fn an_availability_time_offset_is_not_a_clock_gone_back() {
    for addressing in ADDRESSINGS {
        for used in [false, true] {
            let mut base = with_utc(addressing);
            let mut synth = with_utc(addressing);
            synth.mpd_override = Some(Box::new(move |at| {
                Some(base.mpd_at(at).replace(
                    "<SegmentTemplate ",
                    "<SegmentTemplate availabilityTimeOffset=\"1.5\" ",
                ))
            }));
            let mut dash = test_harness::dash::dash_config();
            dash.use_availability_time_offset = used;
            let (mut sim, geo) = sim_with(synth, START, dash);
            sim.run_for(90 * MICROS as u64);
            check(&format!("ato used {used}"), addressing, &sim, geo);
            assert_eq!(discontinuities(&sim), 0);
        }
    }
}

#[test]
fn segments_published_late_or_early_are_not_a_clock_gone_back() {
    for addressing in ADDRESSINGS {
        for late in [-4, 1, 3] {
            let (mut sim, geo) = sim_with(
                with_utc(addressing),
                START,
                test_harness::dash::dash_config(),
            );
            if late < 0 {
                sim = sim_with(
                    Synth::new(AST_US, addressing),
                    START,
                    test_harness::dash::dash_config(),
                )
                .0;
                sim.world.host_skew_us = late * MICROS;
                sim.give_host_clock();
            }
            sim.post = Some(Box::new(move |request, _, at, answer| {
                let parsed = common::synth::parse_segment_url(&request.url);
                let index = parsed.and_then(|(rep, n)| geo.index_of(&rep, n));
                match index {
                    Some(i) if at < geo.avail_from_us(i) + late * MICROS => {
                        Outcome::Resp(HttpResp::status(404))
                    }
                    _ => answer,
                }
            }));
            sim.run_for(90 * MICROS as u64);
            check(&format!("late {late}"), addressing, &sim, geo);
        }
    }
}

#[test]
fn ad_periods_are_not_a_clock_gone_back() {
    for addressing in ADDRESSINGS {
        for ahead in [0, 6 * MICROS, 60 * MICROS] {
            let mut synth = with_utc(addressing);
            synth.period_starts_us = [0, 140, 150, 156, 180, 190].map(|s| s * MICROS).to_vec();
            synth.announce_ahead_us = ahead;
            let (mut sim, geo) = sim_with(synth, START, test_harness::dash::dash_config());
            sim.run_for(90 * MICROS as u64);
            check(&format!("ads ahead {ahead}"), addressing, &sim, geo);
        }
    }
}

#[test]
fn an_update_that_shortens_the_timeline_is_not_a_clock_gone_back() {
    for addressing in ADDRESSINGS {
        let mut base = with_utc(addressing);
        let mut synth = with_utc(addressing);
        synth.mpd_override = Some(Box::new(move |at| {
            let since = (at - AST_US - START) / MICROS;
            let shorter = (20..24).contains(&since) || (50..60).contains(&since);
            let shown = if shorter { at - 6 * MICROS } else { at };
            let published = base.mpd_at(at);
            let publish = |xml: &str| {
                let i = xml.find("publishTime=\"").expect("a publish time") + 13;
                xml[i..i + 24].to_owned()
            };
            let text = base.mpd_at(shown);
            Some(text.replace(&publish(&text), &publish(&published)))
        }));
        let (mut sim, geo) = sim_with(synth, START, test_harness::dash::dash_config());
        sim.run_for(90 * MICROS as u64);
        check("shorter", addressing, &sim, geo);
        assert_eq!(discontinuities(&sim), 0, "{addressing:?}");
    }
}

#[test]
fn a_presentation_that_turns_static_plays_to_its_end() {
    for addressing in ADDRESSINGS {
        let mut synth = with_utc(addressing);
        synth.static_from_utc_us = Some(AST_US + START + 40 * MICROS);
        let (mut sim, geo) = sim_with(synth, START, test_harness::dash::dash_config());
        sim.run_for(120 * MICROS as u64);
        check("static", addressing, &sim, geo);
        assert_eq!(discontinuities(&sim), 0, "{addressing:?}");
        assert!(sim.client.presentation_ended(), "{addressing:?}");
    }
}
