//! A live MPD that renames the playing Representation on every refresh must
//! not retain one full segment plan per refresh.

use crate::common;

use common::scenario::*;
use common::synth::{Addressing, parse_segment_url};
use common::world::{HttpResp, Kind, MICROS, Outcome};

const START: i64 = 100_000 * MICROS + 120_000;

fn run(alternate: bool, secs: i64, missing: bool) -> (usize, usize, usize, usize) {
    let mut synth = with_utc(Addressing::TimelineNumber);
    synth.second_video = true;
    synth.per_segment_s = true;
    let mut lone = with_utc(Addressing::TimelineNumber);
    lone.per_segment_s = true;
    lone.seg_us = synth.seg_us;
    lone.start_number = synth.start_number;
    let mut refreshes = 0usize;
    synth.mpd_override = Some(Box::new(move |at| {
        if !alternate || at < AST_US + START + 4 * MICROS {
            return None;
        }
        refreshes += 1;
        let mpd = lone.mpd_at(at);
        Some(if refreshes.is_multiple_of(2) {
            mpd
        } else {
            mpd.replace("Representation id=\"V\"", "Representation id=\"W\"")
        })
    }));
    let (mut sim, _) = sim_with(synth, START, test_harness::dash::dash_config());
    if missing {
        sim.fault = Some(Box::new(|req, kind, _| {
            if *kind != Kind::Segment {
                return None;
            }
            let Some((rep, number)) = parse_segment_url(&req.url) else {
                return None;
            };
            (matches!(rep.as_str(), "V" | "W") && number.is_multiple_of(7))
                .then(|| Outcome::Resp(HttpResp::status(404)))
        }));
    }
    sim.run_for((secs * MICROS) as u64);
    let mpds = sim
        .log
        .iter()
        .filter(|l| l.kind == common::world::Kind::Mpd)
        .count();
    let size = sim.client.state_size();
    (size.reps, size.inits, size.live, mpds)
}

#[test]
fn renamed_representation_each_refresh_keeps_rep_states_bounded() {
    let (control, _, _, _) = run(false, 480, false);
    let (attack, inits, live, mpds) = run(true, 480, false);
    eprintln!(
        "mpd_fetches={mpds} reps_control={control} reps_attack={attack} inits={inits} live={live}"
    );
    assert!(mpds > 200, "only {mpds} refreshes");
    assert!(control <= 4, "control grew to {control} reps");
    assert!(attack <= 4, "attack grew to {attack} reps");
    assert!(inits <= 4, "attack grew to {inits} init segments");
    assert!(live <= 4, "attack grew to {live} live bookkeeping entries");
}

#[test]
fn released_representations_do_not_leave_missing_segment_flags() {
    let (_, _, _, _) = run(false, 480, true);
    let (reps, _, live, mpds) = run(true, 480, true);
    eprintln!("mpd_fetches={mpds} reps={reps} live={live}");
    assert!(mpds > 200, "only {mpds} refreshes");
    assert!(reps <= 4, "attack grew to {reps} reps");
    assert!(live <= 4, "missing-segment flags grew to {live}");
}
