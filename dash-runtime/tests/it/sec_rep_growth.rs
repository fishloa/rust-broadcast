//! A live MPD that renames the playing Representation on every refresh must
//! not retain one full segment plan per refresh.

use crate::common;

use common::scenario::*;
use common::synth::Addressing;
use common::world::MICROS;

const START: i64 = 100_000 * MICROS + 120_000;

fn run(alternate: bool, secs: i64) -> (usize, usize, usize) {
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
    sim.run_for((secs * MICROS) as u64);
    let mpds = sim
        .log
        .iter()
        .filter(|l| l.kind == common::world::Kind::Mpd)
        .count();
    let size = sim.client.state_size();
    (size.reps, size.inits, mpds)
}

#[test]
fn renamed_representation_each_refresh_keeps_rep_states_bounded() {
    let (control, _, _) = run(false, 480);
    let (attack, inits, mpds) = run(true, 480);
    eprintln!("mpd_fetches={mpds} reps_control={control} reps_attack={attack} inits={inits}");
    assert!(mpds > 200, "only {mpds} refreshes");
    assert!(control <= 4, "control grew to {control} reps");
    assert!(attack <= 4, "attack grew to {attack} reps");
    assert!(inits <= 4, "attack grew to {inits} init segments");
}
