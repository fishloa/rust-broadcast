use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;

#[test]
fn the_continuity_structure_of_the_input_is_kept_including_a_legal_duplicate() {
    let bytes = fx::read("ts/m6-duplicate.ts");
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    assert_es_identity(&bytes, &run, InputId::new(0));
    let before = cc_by_pid(&bytes);
    let after = cc_by_pid(&run.bytes);
    let map = mapped(&run, InputId::new(0));
    assert!(!map.is_empty());
    let mut duplicates = 0;
    for (from, to) in &map {
        let Some(input_cc) = before.get(from) else {
            continue;
        };
        assert_eq!(Some(input_cc), after.get(to), "CC sequence of {from:#x}");
        duplicates += input_cc.windows(2).filter(|w| w[0] == w[1]).count();
    }
    assert!(
        duplicates > 0,
        "the capture has a legal duplicate and it is carried"
    );
}

#[test]
fn a_continuity_gap_in_the_input_stays_visible_in_the_output() {
    let bytes = fx::read("ts/m6-discontinuity.ts");
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    let before = cc_by_pid(&bytes);
    let after = cc_by_pid(&run.bytes);
    for (from, to) in mapped(&run, InputId::new(0)) {
        if let Some(input_cc) = before.get(&from) {
            assert_eq!(
                Some(input_cc),
                after.get(&to),
                "CC of {from:#x} is renumbered by the remux"
            );
        }
    }
    let counts = conformance(&run.bytes, CBR);
    assert!(
        counts.get("Continuity_count_error").copied().unwrap_or(0) > 0,
        "the loss is still reported downstream: {counts:?}"
    );
}
