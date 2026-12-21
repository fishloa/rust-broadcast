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
//! - `lose_run` skipping `settle` (the model folds lost runs and asserts
//!   their boundaries against `is_drained_to`'s answers, round 3),
//! - `ChangeKind::of` forced to `Unchanged` or `Update`,
//! - `is_write_only` forced to false,
//! - the `AlreadyHeld` branch storing the old `pmt_raw` (round 3: the model
//!   holds each key's latest PMT bytes and compares the `ca_pmt` bytes the
//!   mux emits against a reference built from them),
//! - the timeout release skipping `reset_if_exhausted` (round 3: the model
//!   seeds a stream to its 48-bit counter maximum through the `test-seams`
//!   hook, quarantines it, times it out, and asserts the mux's stream
//!   resets to a fresh one).
//!
//! #5117 adds a non-conforming module to the alphabet (`Duplicate`, `Drop`,
//! `Reorder`: a module that returns more, fewer, or reordered packets for a
//! slot PID than it was given, TS 103 205 §5.2). The model expects a
//! read-back beyond what the slot PID issued to be `ReadBack::Overcount`
//! (`ReadBackExpect::Overcount`), delivered to no service and advancing
//! nothing, and asserts the safety invariant unchanged throughout (a slot PID
//! neither bound nor quarantined has nothing in flight). Alone, the model
//! test catches:
//! - the drain clamp removed (`read_back` delivering past the issued
//!   position),
//! - the anomaly consumed as a delivery (`Overcount` returned as `Delivered`,
//!   with or without a delivery),
//! - the anomaly releasing a quarantine (the drain test still run for an
//!   overcount read-back).
//!
//! #5124 narrows the identity to the fields a conforming module keeps (the
//! PCR and the other fields it may restamp are excluded) and treats an aged
//! out sequence as unknown. The alphabet now also writes PCR-bearing packets
//! (echoed restamped on read-back) and a multi-packet CAT set (variant 3).
//! Alone, the model test catches:
//! - the PCR exclusion removed (the restamped echo is then reported),
//! - the aged-out fallback restored (the count falls back to 1),
//! - the fingerprint narrowed to the continuity counter alone,
//! - a mismatch consumed as a delivery,
//! - a mismatch releasing a quarantine,
//! - and the per-packet identity recording reverted to last-only.
//!
//! #5119 removes the premises the model shared with the implementation:
//! the `ca_pmt` bytes are rebuilt by an independent builder in the test (not
//! the production `build_ca_pmt` mapping), there is no "adopt a reset
//! stream" escape (the model tracks the release direction and asserts the
//! mux's stream `issued` against it), `assert_safety` no longer treats the
//! synthesised CAT slot PID as bound (it asserts the CAT is never bound or
//! quarantined), `Seed` reaches every state the mux allows (in flight,
//! quarantined, already seeded, `issued > drained`), and `Duplicate`,
//! `Drop`, the `Overcount`/`Undelivered` split and `SlotPick::Bound` derive
//! from the model's own state. Alone, the model test now also catches:
//! - a `ca_pmt` `CA_PID` left unmapped (the independent builder expects the
//!   slot PID),
//! - a stream reset without a release the model observes (a control call
//!   resetting an exhausted stream),
//! - the inverse map claiming the synthesised CAT slot PID,
//! - a seed that leaves pending loss runs.
//!
//! #5119 changed no shipped behaviour: it is test-quality only.

#[path = "../../fuzz/support/slot_mux_script.rs"]
mod slot_mux_script;

use slot_mux_script::{Op, Outcome, Rng, SlotPick, next_guided, next_op, run_ops, run_with};

fn combine(total: &mut Outcome, o: Outcome) {
    total.steps += o.steps;
    total.writes += o.writes;
    total.cam_input_writes += o.cam_input_writes;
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
    total.seeds += o.seeds;
    total.seeds_in_flight += o.seeds_in_flight;
    total.seeds_quarantined += o.seeds_quarantined;
    total.seeds_again += o.seeds_again;
    total.seeds_issued_gt_drained += o.seeds_issued_gt_drained;
    total.exhausted_writes += o.exhausted_writes;
    total.exhaustion_recoveries += o.exhaustion_recoveries;
    total.stale_read_backs += o.stale_read_backs;
    total.cam_input_read_backs += o.cam_input_read_backs;
    total.emm_stale_read_backs += o.emm_stale_read_backs;
    total.cat_read_backs += o.cat_read_backs;
    total.stale_quarantined_read_backs += o.stale_quarantined_read_backs;
    total.duplicates += o.duplicates;
    total.drops += o.drops;
    total.identity_anomalies += o.identity_anomalies;
    total.no_payload_writes += o.no_payload_writes;
    total.discontinuity_writes += o.discontinuity_writes;
    total.pcr_writes += o.pcr_writes;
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
        total.cam_input_writes > 0,
        "no CAT/EMM (CAM-input) writes: {total:?}"
    );
    assert!(
        total.seeds > 0,
        "no stream was seeded to exhaustion: {total:?}"
    );
    assert!(
        total.seeds_in_flight > 0
            && total.seeds_quarantined > 0
            && total.seeds_again > 0
            && total.seeds_issued_gt_drained > 0,
        "the Seed operation must reach the in-flight, quarantined, already-seeded and \
         issued>drained states (item 4): {total:?}"
    );
    assert!(
        total.exhaustion_recoveries > 0,
        "no exhausted stream was recovered: {total:?}"
    );
    assert!(
        total.stale_read_backs > 0,
        "no stale read-back consumed stale credit: {total:?}"
    );
    assert!(
        total.cam_input_read_backs > 0,
        "no read-back of a CAT/EMM slot PID (a loop-through CI returns them): {total:?}"
    );
    assert!(
        total.emm_stale_read_backs > 0,
        "no stale read-back on an EMM slot PID: {total:?}"
    );
    assert!(
        total.cat_read_backs > 0,
        "no read-back on the synthesised CAT slot PID: {total:?}"
    );
    assert!(
        total.stale_quarantined_read_backs > 0,
        "no stale read-back arrived while the current owner held a quarantine: {total:?}"
    );
    assert!(
        total.duplicates > 0,
        "the non-conforming module never duplicated a packet (#5117): {total:?}"
    );
    assert!(
        total.drops > 0,
        "the non-conforming module never dropped a packet (#5117): {total:?}"
    );
    assert!(
        total.identity_anomalies > 0,
        "the continuity-counter identity check never fired (#5122): {total:?}"
    );
    assert!(
        total.no_payload_writes > 0 && total.discontinuity_writes > 0,
        "no conforming no-payload or discontinuity write was exercised (#5122): {total:?}"
    );
    assert!(
        total.pcr_writes > 0,
        "no conforming PCR-bearing write was exercised (#5124): {total:?}"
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
    assert!(
        total.cam_input_read_backs > 0,
        "the guided generator must read back CAT/EMM slot PIDs: {total:?}"
    );
    assert!(
        total.emm_stale_read_backs > 0,
        "the guided generator must reach a stale read-back on an EMM slot PID: {total:?}"
    );
    assert!(
        total.duplicates > 0,
        "the guided generator must reach a duplicate read-back (#5117): {total:?}"
    );
    assert!(
        total.drops > 0,
        "the guided generator must reach a dropped packet (#5117): {total:?}"
    );
    assert!(
        total.identity_anomalies > 0,
        "the guided generator must reach an identity anomaly (#5122): {total:?}"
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

/// A hand-written scenario for an identity anomaly on a quarantined slot
/// PID with a write outstanding (#5122): write two packets, remove the last
/// holder (the quarantine watermark is 2), then a `Duplicate` read-back (a
/// repeated counter) on the quarantined slot PID. The identity anomaly
/// drains nothing, so the quarantine stays held; the mutation "the identity
/// read-back is consumed as a delivery" or "the drained test releases the
/// quarantine" advances the drain and releases it here, which the model's
/// reconcile catches.
#[test]
fn model_invariant_holds_across_an_identity_anomaly_on_a_quarantined_slot() {
    let ops = vec![
        Op::Add {
            src: 0,
            prog: 1,
            holder: 1,
            variant: 0,
        },
        Op::Write { src: 0, pid: 0 },
        Op::Write { src: 0, pid: 0 },
        Op::ReadBack {
            pick: SlotPick::Live,
        },
        Op::Remove {
            src: 0,
            prog: 1,
            holder: 1,
        },
        Op::Duplicate {
            pick: SlotPick::Live,
        },
        Op::Poll { secs: 1 },
    ];
    let out = run_ops(&ops);
    assert!(out.identity_anomalies >= 1, "{out:?}");
    // The quarantine is still held after the anomaly: the reconcile above
    // would have failed had the read-back released it.
    assert!(out.timeouts == 0, "no timeout elapsed yet: {out:?}");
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
        seen >= 10,
        "expected the committed regression entries, saw {seen}"
    );
}

/// The exhaustion recovery path of round 2 (F-3) driven by the model, not a
/// named unit test: a seeded stream (its counter at the 48-bit maximum)
/// refuses its next write (`SequenceExhausted`), its slot PID is removed
/// and quarantined, the timeout releases it and the mux resets the stream to
/// a fresh one (`reset_if_exhausted` on the timeout branch -- the mutation
/// dropping that call leaves the stream at the maximum and the model's
/// `stream_issued` probe fails). The `drained: true` seed leaves the drain
/// position at 0, so the watermark (the maximum) cannot drain: the timeout
/// is the only release. A `Seed` is an op of the alphabet the guided and
/// random generators also draw.
#[test]
fn model_invariant_holds_across_stream_exhaustion_and_timeout_recovery() {
    let ops = vec![
        Op::Add {
            src: 0,
            prog: 1,
            holder: 1,
            variant: 0,
        },
        // The ECM PID (FEED_PIDS[2]) binds in place: its slot PID is the
        // source PID, stable across removals. The stream has nothing
        // outstanding, so it can be seeded.
        Op::Seed {
            src: 0,
            pid: 2,
            drained: true,
        },
        // Refused: the stream is at its counter maximum.
        Op::Write { src: 0, pid: 2 },
        // The last holder leaves: the slot PIDs quarantine at the maximum
        // watermark.
        Op::Remove {
            src: 0,
            prog: 1,
            holder: 1,
        },
        // Cross the quarantine timeout: the release resets the exhausted
        // stream. The removal stamps its deadline from the mux's observed
        // clock (`now`), which only a `Clock` advances; a `Poll` advances
        // the poll clock alone.
        Op::Clock { secs: 5 },
        Op::Clock { secs: 5 },
        Op::Clock { secs: 6 },
        // The slot PID is fresh again: a selection re-takes it in place and
        // writes from counter 1.
        Op::Add {
            src: 0,
            prog: 1,
            holder: 1,
            variant: 0,
        },
        Op::Write { src: 0, pid: 2 },
        Op::Write { src: 0, pid: 2 },
        Op::Poll { secs: 1 },
    ];
    let out = run_ops(&ops);
    assert!(out.seeds >= 1, "{out:?}");
    assert!(out.exhausted_writes >= 1, "{out:?}");
    assert!(out.exhaustion_recoveries >= 1, "{out:?}");
    let mut total = Outcome::default();
    for seed in 0..16u64 {
        combine(&mut total, run_seed(seed + 4000, 3000));
    }
    assert!(total.seeds > 0, "{total:?}");
    assert!(total.exhaustion_recoveries > 0, "{total:?}");
    assert!(total.exhausted_writes > 0, "{total:?}");
}
