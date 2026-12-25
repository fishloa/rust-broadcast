//! A `$Number$` live presentation after its clock was ahead and is right again.

use crate::common;

use common::scenario::*;
use common::synth::{Addressing, Synth};
use common::world::{MICROS, Sim};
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
#[ignore = "audit audpush: the segment cursor stays ahead of the live edge after the clock is corrected"]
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
#[ignore = "audit audpush: the segment cursor stays ahead of the live edge after the clock is corrected"]
fn one_wrong_utc_answer_does_not_end_playback() {
    let (mut sim, _, synth) = sim_shared(with_utc(Addressing::Number), START, server_config());
    synth.borrow_mut().utc.skew_us = 365 * DAY;
    sim.run_for(2 * MICROS as u64);
    synth.borrow_mut().utc.skew_us = 0;
    sim.run_for(1_800 * MICROS as u64);
    assert!(samples(&sim) > 0, "nothing played in thirty minutes");
}
