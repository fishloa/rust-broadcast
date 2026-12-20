//! #5110 model-based test (second round): a deterministic PRNG over the
//! `CiSlotMux` operation alphabet (add / remove / reprogram / write /
//! read-back / loss / set_cat / CAT+EMM writes / clock / poll) against the
//! exact reference model in `fuzz/support/slot_mux_script.rs`.
//!
//! The alphabet is biased: read-backs pick slot PIDs that are live or
//! quarantined, adds use multiple holders per key, PMT variants change
//! content with and without a version bump, and reprogrammes land on
//! selected keys. The reference model holds the exact in-flight set per slot
//! PID and asserts, after every step, the safety and exact-drain invariants
//! (see the script's module docs).
//!
//! The mutation proof for this round is what makes this test load-bearing:
//! alone, without the named integration tests, it must catch:
//! - `deliver_one -> delivered = issued`,
//! - `deliver_one` without the lost-run skip,
//! - `is_drained_to -> delivered >= watermark` only,
//! - `finish` forgetting/over-counting/under-counting `stale`,
//! - `finish` not clearing `lost`,
//! - `lose_run` clamping start to `delivered` instead of `delivered + 1`,
//! - `ChangeKind::of` forced to `Unchanged` or `Update`,
//! - `is_write_only` forced to false.

#[path = "../../fuzz/support/slot_mux_script.rs"]
mod slot_mux_script;

use slot_mux_script::{Op, Outcome, Rng, SlotPick, next_guided, next_op, run_ops, run_with};

fn combine(total: &mut Outcome, o: Outcome) {
    total.steps += o.steps;
    total.writes += o.writes;
    total.write_only_writes += o.write_only_writes;
    total.read_backs += o.read_backs;
    total.read_backs_live += o.read_backs_live;
    total.read_backs_quarantined += o.read_backs_quarantined;
    total.losses += o.losses;
    total.late_losses += o.late_losses;
    total.add_selected += o.add_selected;
    total.add_updated += o.add_updated;
    total.add_already_held += o.add_already_held;
    total.remove_released += o.remove_released;
    total.remove_still_held += o.remove_still_held;
    total.reprogram += o.reprogram;
    total.timeouts += o.timeouts;
    total.timeouts_with_lost += o.timeouts_with_lost;
    total.drains += o.drains;
}

fn run_seed(seed: u64, steps: usize) -> Outcome {
    let mut rng = Rng::new(seed);
    let ops: Vec<Op> = (0..steps).map(|_| next_op(&mut rng)).collect();
    let out = run_ops(&ops);
    assert_eq!(out.steps, steps);
    out
}

/// The fuzz entry path: PRNG bytes through `drive_data` (a mode byte then
/// either the byte-cursor alphabet or the state-guided generator), run
/// against the model.
fn run_bytes(seed: u64, bytes: usize) -> Outcome {
    let mut rng = Rng::new(seed);
    let mut data: Vec<u8> = (0..bytes).map(|_| rng.next() as u8).collect();
    data[0] = (seed & 1) as u8;
    slot_mux_script::drive_data(&data)
}

/// The alphabet must actually reach the interesting outcomes: the first
/// model (round 1) spent 99% of its read-backs on no-ops and never saw
/// Updated / AlreadyHeld / StillHeld. Assert the coverage over the seeds so
/// a generator regression fails here rather than silently weakening the
/// model.
fn assert_coverage(total: &Outcome) {
    assert!(total.writes > 0, "no writes generated");
    assert!(
        total.read_backs_live * 10 >= total.read_backs,
        "read-backs mostly no-ops: {} of {}",
        total.read_backs_live,
        total.read_backs
    );
    assert!(
        total.read_backs_quarantined > 0,
        "no read-back on a quarantined slot PID"
    );
    assert!(total.add_selected > 0, "no Selected");
    assert!(total.add_updated > 0, "no Updated: {total:?}");
    assert!(total.add_already_held > 0, "no AlreadyHeld: {total:?}");
    assert!(total.remove_released > 0, "no Released");
    assert!(total.remove_still_held > 0, "no StillHeld: {total:?}");
    assert!(total.reprogram > 0, "no reprogramme");
    assert!(total.losses > 0, "no losses");
    assert!(total.timeouts > 0, "no timeout releases: {total:?}");
    assert!(total.drains > 0, "no drained releases: {total:?}");
    assert!(
        total.write_only_writes > 0,
        "no write-only CAT/EMM writes: {total:?}"
    );
}

/// Several thousand operations per seed across a spread of seeds: the
/// biased alphabet hits every interaction of add/remove/reprogram/write/
/// read-back/loss/clock against the exact model.
#[test]
fn model_invariant_holds_over_random_operation_sequences() {
    let mut total = Outcome::default();
    for seed in 0..24u64 {
        combine(
            &mut total,
            run_seed(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110, 2000),
        );
    }
    assert_coverage(&total);
}

#[test]
fn model_invariant_holds_over_state_guided_operation_sequences() {
    let mut total = Outcome::default();
    for seed in 0..24u64 {
        let mut rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110_6D1D);
        let out = run_with(2000, &mut |_step, model, clock| {
            next_guided(&mut rng, model, clock)
        });
        combine(&mut total, out);
    }
    assert!(
        total.timeouts > 50,
        "guided generator must reach timeouts: {total:?}"
    );
    assert!(
        total.timeouts_with_lost > 0,
        "no timeout with a pending lost run: {total:?}"
    );
    assert!(
        total.timeouts_with_lost > 10,
        "few timeout-with-lost: {total:?}"
    );
    assert!(
        total.add_updated > 0 && total.add_already_held > 0,
        "{total:?}"
    );
}

/// The fuzz decoder path over PRNG bytes (the same alphabet, decoded).
#[test]
fn model_invariant_holds_over_prng_decoded_byte_streams() {
    let mut total = Outcome::default();
    for seed in 0..24u64 {
        combine(
            &mut total,
            run_bytes(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110_B17E, 6000),
        );
    }
    assert!(total.read_backs_live > 0, "{total:?}");
}

/// The awkward cases seeded explicitly: a stall (writes with no read-back),
/// a timeout and rebind (stale credit), a late loss, and read-backs on the
/// low (likely allocated) slot PIDs.
#[test]
fn model_invariant_holds_for_seeded_stall_timeout_late_loss_cases() {
    let mut total = Outcome::default();
    for seed in 0..16u64 {
        combine(&mut total, run_seed(seed + 1000, 3000));
    }
    assert!(total.timeouts > 0, "{total:?}");
}

/// A hand-written sequence for finding F1 (timeout -> rebind -> stale
/// read-back): three writes, a removal, the timeout, a rebind to another
/// source that writes and is removed, then the old owner's stale packets and
/// the new owner's own packet.
#[test]
fn model_invariant_holds_for_timeout_rebind_stale_read_back() {
    let ops = vec![
        Op::Add {
            src: 0,
            prog: 1,
            holder: 1,
            variant: 0,
        },
        Op::Write { src: 0, pid: 0 }, // counter 1
        Op::Write { src: 0, pid: 0 }, // counter 2
        Op::Write { src: 0, pid: 0 }, // counter 3
        Op::Remove {
            src: 0,
            prog: 1,
            holder: 1,
        },
        Op::Poll { secs: 3 },
        Op::Poll { secs: 3 },
        Op::Poll { secs: 3 },
        Op::Poll { secs: 3 }, // timeouts
        Op::Add {
            src: 1,
            prog: 2,
            holder: 1,
            variant: 0,
        },
        Op::Write { src: 1, pid: 0 },
        Op::Remove {
            src: 1,
            prog: 2,
            holder: 1,
        },
        Op::ReadBack {
            pick: SlotPick::Live,
        },
        Op::ReadBack {
            pick: SlotPick::Live,
        },
        Op::ReadBack {
            pick: SlotPick::Live,
        },
        Op::ReadBack {
            pick: SlotPick::Live,
        },
        Op::Poll { secs: 1 },
    ];
    let out = run_ops(&ops);
    assert!(out.timeouts >= 1, "{out:?}");
}

/// A hand-written scenario for the timeout with a pending loss run: writes
/// 1..6, reads back 1 and 2, reports the middle counter lost (not adjacent
/// to the drain position), removes and times the slot PID out, then a fresh
/// selection reuses the slot PID, writes, removes and reads back. A timeout
/// that left its loss run behind would move the drain position backwards
/// and hold the quarantine; the model expects it drained.
#[test]
fn model_invariant_holds_across_a_timeout_with_a_pending_loss_run() {
    let mut ops = vec![Op::Add {
        src: 0,
        prog: 1,
        holder: 1,
        variant: 0,
    }];
    for _ in 0..6 {
        ops.push(Op::Write { src: 0, pid: 0 });
    }
    ops.push(Op::ReadBack {
        pick: SlotPick::Live,
    });
    ops.push(Op::ReadBack {
        pick: SlotPick::Live,
    });
    // The loss pick cycles by `(step + src) % 3`: arrange the middle pick.
    while ops.len() % 3 != 2 {
        ops.push(Op::Write { src: 0, pid: 2 });
    }
    ops.push(Op::Loss { src: 0, pid: 0 });
    ops.push(Op::Remove {
        src: 0,
        prog: 1,
        holder: 1,
    });
    ops.push(Op::Clock { secs: 12 });
    ops.push(Op::Clock { secs: 12 });
    ops.push(Op::Add {
        src: 1,
        prog: 2,
        holder: 1,
        variant: 0,
    });
    ops.push(Op::Write { src: 1, pid: 0 });
    ops.push(Op::Remove {
        src: 1,
        prog: 2,
        holder: 1,
    });
    for _ in 0..12 {
        ops.push(Op::ReadBack {
            pick: SlotPick::Live,
        });
    }
    ops.push(Op::Poll { secs: 1 });
    let out = run_ops(&ops);
    assert!(out.timeouts >= 1, "{out:?}");
}

/// The committed regression corpus entries under `fuzz/corpus/ci_slot_mux`
/// must pass the model invariants (they are the scripts of the historical
/// misses).
#[test]
fn committed_regression_corpus_passes_the_model_invariant() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fuzz/corpus/ci_slot_mux");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("regress-"))
        {
            let data = std::fs::read(&path).unwrap();
            let out = slot_mux_script::drive(&data);
            assert!(out.steps > 0, "{} decoded no ops", path.display());
            seen += 1;
        }
    }
    assert!(
        seen >= 4,
        "expected the committed regression entries, saw {seen}"
    );
}
