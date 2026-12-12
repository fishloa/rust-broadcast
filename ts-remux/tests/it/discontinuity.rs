use broadcast_common::clock33::PCR_WRAP_27MHZ;
use test_fixtures as fx;
use ts_remux::{Event, InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const NEAR_WRAP: u64 = PCR_WRAP_27MHZ - 1_500_000;

#[test]
fn a_flagged_discontinuity_on_a_secondary_pcr_pid_is_flagged_in_the_output_and_stays_continuous() {
    let bytes = fx::read("ts/france-pcr-discontinuity.ts");
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    let flagged: Vec<_> = pcrs(&run.bytes).into_iter().filter(|p| p.3).collect();
    assert_eq!(
        flagged.len(),
        1,
        "one input discontinuity, one flagged output PCR: {flagged:?}"
    );
    assert_eq!(flagged[0].1, 0x208);
    check_pcr(&run.bytes, CBR);
    let counts = conformance(&run.bytes, CBR);
    assert_eq!(
        counts
            .get("PCR_discontinuity_indicator_error")
            .copied()
            .unwrap_or(0),
        0,
        "{counts:?}"
    );
    assert_es_identity(&bytes, &run, InputId::new(0));
}

#[test]
fn a_flagged_discontinuity_on_the_master_pcr_pid_re_anchors_the_input() {
    let bytes = fx::read("ts/france-pcr-discontinuity.ts");
    let run = run_free(
        config(CBR),
        vec![(
            InputId::new(0),
            input(Selection::Programmes(vec![1544])),
            bytes.clone(),
        )],
    );
    let reanchors = run
        .events
        .iter()
        .filter(|e| matches!(e, Event::Anchored { reanchor: true, .. }))
        .count();
    assert_eq!(reanchors, 1, "{:?}", run.events);
    assert!(
        run.damage
            .iter()
            .any(|d| d.what() == "input timeline re-anchored")
    );
    assert_eq!(pcrs(&run.bytes).iter().filter(|p| p.3).count(), 1);
    check_pcr(&run.bytes, CBR);
    assert_clean(&run.bytes, CBR);
    assert_es_identity(&bytes, &run, InputId::new(0));
}

#[test]
fn pcrs_that_cross_the_wrap_are_a_small_forward_step_and_stay_monotonic() {
    let original = fx::read("ts/france-tnt-pcr.ts");
    let bytes = shift_pcrs(&original, NEAR_WRAP);
    let mut last = std::collections::BTreeMap::new();
    let mut crossed = false;
    for (_, pid, pcr, _) in pcrs(&bytes) {
        crossed |= last.insert(pid, pcr).is_some_and(|before| pcr < before);
    }
    assert!(crossed, "the shifted capture really crosses the PCR wrap");
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, Event::Anchored { reanchor: true, .. })),
        "a wrap is not a discontinuity: {:?}",
        run.events
    );
    check_pcr(&run.bytes, CBR);
    assert_clean(&run.bytes, CBR);
    assert_es_identity(&bytes, &run, InputId::new(0));
}

const BACKWARD_STEP_MS: i64 = -50;
const STEPPED_PCR: usize = 2;
const UNFLAGGED_JUMP: &str = "unflagged PCR jump not adopted";

fn unflagged_step(step_ms: i64) -> Run {
    let original = fx::read("ts/france-tnt-pcr.ts");
    let mut by_pid = std::collections::BTreeMap::<u16, usize>::new();
    for (_, pid, _, _) in pcrs(&original) {
        *by_pid.entry(pid).or_default() += 1;
    }
    let pid = by_pid
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .expect("pcr pid")
        .0;
    let bytes = with_pcr_step(&original, pid, STEPPED_PCR, step_ms);
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes)],
    );
    run
}

#[test]
fn an_unflagged_backward_step_inside_100_ms_is_reported_as_a_jump() {
    let run = unflagged_step(BACKWARD_STEP_MS);
    assert!(
        run.damage.iter().any(|d| d.what() == UNFLAGGED_JUMP),
        "{:?}",
        run.damage
    );
}

#[test]
fn an_unflagged_forward_step_inside_100_ms_is_not_a_jump() {
    let run = unflagged_step(-BACKWARD_STEP_MS);
    assert!(
        !run.damage.iter().any(|d| d.what() == UNFLAGGED_JUMP),
        "{:?}",
        run.damage
    );
}
