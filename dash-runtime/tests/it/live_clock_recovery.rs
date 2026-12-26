//! A `$Number$` live presentation after its clock was ahead and is right again.

use crate::common;

use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, Synth};
use common::world::{Kind, MICROS, Sim};
use dash_runtime::client::{DashBounds, DashConfig, DashTimings, Output};

const START: i64 = 3_600 * MICROS + 120_000;
const DAY: i64 = 86_400 * MICROS;

fn server_config() -> DashConfig {
    let profile = broadcast_core::Profile::Server;
    DashConfig::new(
        DashTimings::for_profile(profile),
        DashBounds::for_profile(profile),
    )
}

fn samples(sim: &Sim) -> usize {
    sim.count(|o| matches!(o, Output::Samples { .. }))
}

#[test]
fn a_host_clock_ahead_for_a_minute_does_not_end_playback() {
    let mut synth = Synth::new(AST_US, Addressing::Number);
    synth.tsb_us = Some(60 * MICROS);
    let (mut sim, _) = sim_with(synth, START, server_config());
    sim.give_host_clock();
    sim.run_for(120 * MICROS as u64);
    assert!(samples(&sim) > 0);
    sim.world.host_step_us = DAY;
    sim.give_host_clock();
    sim.run_for(60 * MICROS as u64);
    sim.world.host_step_us = 0;
    sim.give_host_clock();
    let before = samples(&sim);
    sim.run_for(600 * MICROS as u64);
    assert!(samples(&sim) > before, "nothing played in ten minutes");
}

#[test]
fn one_wrong_utc_answer_does_not_end_playback() {
    let (mut sim, _, synth) = sim_shared(with_utc(Addressing::Number), START, server_config());
    synth.borrow_mut().utc.skew_us = 365 * DAY;
    sim.run_for(2 * MICROS as u64);
    synth.borrow_mut().utc.skew_us = 0;
    sim.run_for(1_800 * MICROS as u64);
    assert!(samples(&sim) > 0, "nothing played in thirty minutes");
}

const EVERY_ADDRESSING: [(Addressing, bool); 4] = [
    (Addressing::Number, false),
    (Addressing::TimelineNumber, false),
    (Addressing::TimelineTime, false),
    (Addressing::TimelineTime, true),
];

fn windowed(addressing: Addressing, open_run: bool) -> Synth {
    let mut synth = Synth::new(AST_US, addressing);
    synth.tsb_us = Some(60 * MICROS);
    synth.negative_r = open_run;
    synth
}

fn step_host_clock(sim: &mut Sim, step_us: i64, for_us: i64) {
    sim.world.host_step_us = step_us;
    sim.give_host_clock();
    sim.run_for(for_us as u64);
}

fn discontinuities(sim: &Sim) -> usize {
    sim.count(|o| matches!(o, Output::Discontinuity))
}

fn busiest_second(sim: &Sim, kind: Kind) -> usize {
    let mut per_second = std::collections::BTreeMap::new();
    for request in sim.requests(kind) {
        *per_second
            .entry(request.send_mono_us / MICROS as u64)
            .or_insert(0) += 1;
    }
    per_second.into_values().max().unwrap_or(0)
}

#[test]
fn every_wrong_reading_is_recovered_from_within_the_presentation_delay() {
    for (addressing, open_run) in EVERY_ADDRESSING {
        for step in [
            30 * MICROS,
            3_600 * MICROS,
            365 * DAY,
            -30 * MICROS,
            -3_000 * MICROS,
            -365 * DAY,
        ] {
            let label = format!(
                "{addressing:?} open run {open_run} step {} s",
                step / MICROS
            );
            let (mut sim, _) = sim_with(windowed(addressing, open_run), START, server_config());
            sim.give_host_clock();
            sim.run_for(30 * MICROS as u64);
            step_host_clock(&mut sim, step, 20 * MICROS);
            step_host_clock(&mut sim, 0, 12 * MICROS);
            let before = samples(&sim);
            sim.run_for(20 * MICROS as u64);
            assert!(samples(&sim) > before, "{label}: nothing played");
            assert!(sim.fatal().is_none(), "{label}: {:?}", sim.fatal());
            assert!(sim.max_stall_run < 3, "{label}: {}", sim.max_stall_run);
        }
    }
}

#[test]
fn a_jump_ahead_and_back_is_one_discontinuity_each_way_and_plays_nothing_twice() {
    let (mut sim, geo) = sim_with(windowed(Addressing::Number, false), START, server_config());
    sim.give_host_clock();
    sim.run_for(30 * MICROS as u64);
    assert_eq!(discontinuities(&sim), 0);
    step_host_clock(&mut sim, DAY, 3 * MICROS);
    step_host_clock(&mut sim, 0, 60 * MICROS);
    assert!((1..=2).contains(&discontinuities(&sim)));
    let served: Vec<_> = segment_requests(&sim, geo)
        .into_iter()
        .filter(|r| r.status == Some(200))
        .collect();
    assert_no_duplicates(&served);
    assert_contiguous(&served);
}

#[test]
fn a_clock_behind_for_a_moment_is_waited_out_without_a_gap() {
    for (addressing, open_run) in EVERY_ADDRESSING {
        let (mut sim, geo) = sim_with(windowed(addressing, open_run), START, server_config());
        sim.give_host_clock();
        sim.run_for(30 * MICROS as u64);
        step_host_clock(&mut sim, -DAY, 10 * MICROS);
        step_host_clock(&mut sim, 0, 60 * MICROS);
        let label = format!("{addressing:?} open run {open_run}");
        assert_eq!(discontinuities(&sim), 0, "{label}");
        let requests = segment_requests(&sim, geo);
        assert_no_duplicates(&requests);
        assert_contiguous(&requests);
        assert!(sim.max_stall_run < 3, "{label}");
    }
}

#[test]
fn a_clock_that_keeps_jumping_never_makes_a_request_storm() {
    for (addressing, open_run) in EVERY_ADDRESSING {
        let (mut sim, _) = sim_with(windowed(addressing, open_run), START, server_config());
        sim.give_host_clock();
        sim.run_for(30 * MICROS as u64);
        for round in 0..20 {
            let step = [DAY, 0, -DAY, 0, 40 * MICROS, 0, -40 * MICROS, 0][round % 8];
            step_host_clock(&mut sim, step, (3 + round as i64) * MICROS);
        }
        let label = format!("{addressing:?} open run {open_run}");
        let (segments, mpds) = (
            busiest_second(&sim, Kind::Segment),
            busiest_second(&sim, Kind::Mpd),
        );
        println!("{label}: at most {segments} segment and {mpds} MPD requests in a second");
        assert!(segments <= 24, "{label}: {segments} segment requests");
        assert!(mpds <= 2, "{label}: {mpds} MPD requests");
        assert!(sim.max_stall_run < 3, "{label}: {}", sim.max_stall_run);
        let before = samples(&sim);
        step_host_clock(&mut sim, 0, 80 * MICROS);
        assert!(samples(&sim) > before, "{label}: nothing played");
    }
}

#[test]
fn a_clock_ahead_across_a_period_change_goes_back_to_the_period_playing() {
    for (addressing, open_run) in EVERY_ADDRESSING {
        let mut synth = windowed(addressing, open_run);
        synth.period_starts_us = vec![0, 100 * MICROS, 200 * MICROS];
        synth.announce_ahead_us = 150 * MICROS;
        let (mut sim, geo) = sim_with(synth, 70 * MICROS, server_config());
        sim.give_host_clock();
        sim.run_for(20 * MICROS as u64);
        step_host_clock(&mut sim, 50 * MICROS, 6 * MICROS);
        step_host_clock(&mut sim, 0, 130 * MICROS);
        let label = format!("{addressing:?} open run {open_run}");
        assert!(sim.fatal().is_none(), "{label}: {:?}", sim.fatal());
        for period in ["V0", "V1", "V2"] {
            assert!(
                segment_requests(&sim, geo)
                    .iter()
                    .any(|r| r.rep == period && r.status == Some(200)),
                "{label}: nothing of {period}"
            );
        }
        let served = segment_requests(&sim, geo)
            .iter()
            .filter(|r| r.rep.starts_with('V') && r.status == Some(200))
            .count();
        assert!(served >= 60, "{label}: {served} video segments");
    }
}

#[test]
fn a_late_server_a_small_drift_and_the_end_are_not_a_clock_gone_back() {
    for (addressing, open_run) in EVERY_ADDRESSING {
        let label = format!("{addressing:?} open run {open_run}");
        let late = 3 * MICROS;
        let (mut sim, geo) = sim_with(windowed(addressing, open_run), START, server_config());
        sim.world.host_skew_us = late;
        sim.give_host_clock();
        sim.run_for(60 * MICROS as u64);
        assert_eq!(discontinuities(&sim), 0, "{label}: late server");
        assert_no_duplicates_served(&sim, geo);

        let mut synth = windowed(addressing, open_run);
        synth.static_from_utc_us = Some(AST_US + START + 60 * MICROS);
        let (mut sim, geo) = sim_with(synth, START, server_config());
        for step in [0, 2, -2, 3, -1, 1] {
            step_host_clock(&mut sim, step * MICROS, 9 * MICROS);
        }
        assert_eq!(discontinuities(&sim), 0, "{label}: drift");
        assert_no_duplicates_served(&sim, geo);
        sim.run_for(60 * MICROS as u64);
        assert!(sim.client.presentation_ended(), "{label}: ends");
        assert_eq!(discontinuities(&sim), 0, "{label}: end");
    }
}

fn assert_no_duplicates_served(sim: &Sim, geo: common::synth::Geo) {
    let served: Vec<_> = segment_requests(sim, geo)
        .into_iter()
        .filter(|r| r.status == Some(200))
        .collect();
    assert!(!served.is_empty());
    assert_no_duplicates(&served);
}

#[test]
fn a_switched_representation_is_kept_across_the_rejoin() {
    let mut synth = windowed(Addressing::Number, false);
    synth.second_video = true;
    let (mut sim, geo) = sim_with(synth, START, server_config());
    sim.give_host_clock();
    sim.run_for(20 * MICROS as u64);
    let first = segment_requests(&sim, geo)
        .iter()
        .rfind(|r| r.rep != "A")
        .map(|r| r.rep.clone())
        .expect("a video request");
    for index in 0..2 {
        sim.client.select_representation(index).expect("a variant");
        sim.run_for(6 * MICROS as u64);
        let playing = segment_requests(&sim, geo)
            .iter()
            .rfind(|r| r.rep != "A")
            .map(|r| r.rep.clone());
        if playing.as_deref() != Some(first.as_str()) {
            break;
        }
    }
    step_host_clock(&mut sim, DAY, 5 * MICROS);
    step_host_clock(&mut sim, 0, 30 * MICROS);
    let last = segment_requests(&sim, geo)
        .iter()
        .rfind(|r| r.rep != "A")
        .map(|r| r.rep.clone())
        .expect("a video request");
    assert_ne!(last, first, "the host's choice was undone");
}

#[test]
fn a_wrong_utc_answer_is_looked_at_again_while_segments_are_missing() {
    let config = server_config();
    let gap = i64::try_from(config.forced_resync_min_gap.as_micros()).expect("a gap");
    for addressing in [Addressing::Number, Addressing::TimelineTime] {
        let mut synth = with_utc(addressing);
        synth.tsb_us = Some(60 * MICROS);
        let (mut sim, _, synth) = sim_shared(synth, START, config);
        synth.borrow_mut().utc.skew_us = DAY;
        sim.run_for(3 * MICROS as u64);
        synth.borrow_mut().utc.skew_us = 0;
        sim.run_for((gap + 12 * MICROS) as u64);
        let first = samples(&sim);
        assert!(first > 0, "{addressing:?}: nothing played after one gap");
        sim.run_for(22 * 60 * MICROS as u64);
        let missing = sim
            .requests(Kind::Segment)
            .iter()
            .filter(|r| r.status == Some(404))
            .count();
        println!(
            "{addressing:?}: {} segments played, {missing} answers of 404, {} UTC requests",
            samples(&sim),
            sim.requests(Kind::Utc).len()
        );
        assert!(samples(&sim) > first + 1_000, "{addressing:?}");
        assert!(missing < 200, "{addressing:?}: {missing} answers of 404");
        assert!(sim.requests(Kind::Utc).len() < 10, "{addressing:?}");
    }
}

#[test]
fn a_utc_server_that_stays_wrong_is_asked_once_per_gap() {
    let config = server_config();
    let gap = i64::try_from(config.forced_resync_min_gap.as_micros()).expect("a gap");
    let (mut sim, _, synth) = sim_shared(with_utc(Addressing::Number), START, config);
    synth.borrow_mut().utc.skew_us = DAY;
    let gaps = 10;
    sim.run_for((gaps * gap) as u64);
    let asked = i64::try_from(sim.requests(Kind::Utc).len()).expect("a count");
    assert!((2..=gaps + 2).contains(&asked), "{asked} UTC requests");
}

fn seconds_until(sim: &mut Sim, limit: i64, done: impl Fn(&Sim) -> bool) -> i64 {
    for second in 0..limit {
        if done(sim) {
            return second;
        }
        sim.run_for(MICROS as u64);
    }
    panic!("not within {limit} s");
}

/// The origin served the segments the clock now denies, for ever: with no time-shift buffer
/// stated, a huge one, or a huge presentation delay, the clock is followed within the bound.
#[test]
fn a_clock_that_stays_behind_is_followed_within_the_bound() {
    let bound = i64::try_from(server_config().max_doubt.as_secs()).expect("small");
    for (name, tsb, delay) in [
        ("no window", None, 6),
        ("a window of a year", Some(365 * DAY), 6),
        ("a delay of a year", Some(400 * DAY), 365 * 86_400),
    ] {
        let mut synth = windowed(Addressing::Number, false);
        synth.tsb_us = tsb;
        synth.spd_us = Some(delay * MICROS);
        let (mut sim, _) = sim_with(synth, START, server_config());
        sim.give_host_clock();
        sim.run_for(30 * MICROS as u64);
        step_host_clock(&mut sim, -3_000 * MICROS, 0);
        let took = seconds_until(&mut sim, bound + 10, |sim| discontinuities(sim) > 0);
        println!("{name}: followed after {took} s, bound {bound} s");
    }
}

/// An origin whose clock went back publishes every later MPD with an older `publishTime`, and a
/// new availability start: it is taken within the bound.
#[test]
fn an_mpd_that_stays_older_is_taken_within_the_bound() {
    let bound = i64::try_from(server_config().max_doubt.as_secs()).expect("small");
    let mut base = with_utc(Addressing::Number);
    let mut restarted = Synth::new(AST_US - DAY, Addressing::Number);
    let mut synth = with_utc(Addressing::Number);
    synth.mpd_override = Some(Box::new(move |at| {
        Some(if at < AST_US + START + 30 * MICROS {
            base.mpd_at(at)
        } else {
            restarted.mpd_at(at - DAY)
        })
    }));
    let (mut sim, _) = sim_with(synth, START, server_config());
    sim.run_for(30 * MICROS as u64);
    let changes = |sim: &Sim| sim.count(|o| matches!(o, Output::PeriodChanged { .. }));
    let before = changes(&sim);
    let took = seconds_until(&mut sim, bound + 10, |sim| changes(sim) > before);
    println!("older MPD taken after {took} s, bound {bound} s");
}

/// An origin that calls every segment too early (425), whatever the clock says.
#[test]
fn a_segment_that_stays_too_early_is_given_up_within_the_bound() {
    let bound = i64::try_from(server_config().max_doubt.as_secs()).expect("small");
    let mut synth = with_utc(Addressing::Number);
    synth.tsb_us = None;
    let (mut sim, _) = sim_with(synth, START, server_config());
    sim.run_for(20 * MICROS as u64);
    sim.post = Some(Box::new(|_, kind, _, answer| {
        if *kind == Kind::Segment {
            common::world::Outcome::Resp(common::world::HttpResp::status(425))
        } else {
            answer
        }
    }));
    let took = seconds_until(&mut sim, bound + 60, |sim| {
        sim.count(|o| matches!(o, Output::SegmentLost { .. })) > 0
    });
    println!("a 425 given up after {took} s, bound {bound} s and the retries");
}
