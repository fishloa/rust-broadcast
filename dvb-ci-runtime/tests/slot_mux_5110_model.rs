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

use std::time::Duration;

use slot_mux_script::{
    HOLDERS, Model, Op, Outcome, PROGRAMS, SOURCES, SlotPick, combine, run_ops, run_with,
};

/// A tiny deterministic PRNG (splitmix64) so the sequences are reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Generate one operation. The mix is biased to produce the interesting
/// outcomes: multiple holders per key (Updated / AlreadyHeld / StillHeld),
/// content changes with and without a version bump, reprogrammes onto
/// selected keys, and read-backs on live or quarantined slot PIDs.
fn next_op(rng: &mut Rng) -> Op {
    let r = rng.next();
    let src = ((r & 0xFF) as u8) % SOURCES;
    let prog = 1 + u16::from(((r >> 8) as u8) % (PROGRAMS as u8));
    let holder = 1 + ((r >> 16) as u8) % HOLDERS;
    let variant = ((r >> 24) as u8) % 4;
    let pid = ((r >> 32) as u8) % 3;
    match (r >> 40) % 24 {
        0..=4 => Op::Add {
            src,
            prog,
            holder,
            variant,
        },
        5..=6 => Op::Remove { src, prog, holder },
        7 => Op::Reprogram {
            src,
            prog,
            new_prog: 1 + ((r >> 48) as u16 % PROGRAMS),
            holder,
            variant,
        },
        8..=13 => Op::Write { src, pid },
        14..=17 => Op::ReadBack {
            pick: match (r >> 48) % 6 {
                0 | 1 => SlotPick::Live,
                2 => SlotPick::LiveNext,
                3 => SlotPick::Quarantined,
                4 => SlotPick::Stale,
                _ => SlotPick::Bound,
            },
        },
        18 => Op::Loss { src, pid },
        19 => Op::LateLoss { src, pid },
        20 => Op::SetCat {
            src,
            variant: ((r >> 48) as u8) % 2,
        },
        21 => Op::WriteCat { src },
        22 => Op::WriteEmm { src },
        _ => {
            if r & 0x8000_0000_0000_0000 != 0 {
                Op::Poll {
                    secs: ((r >> 48) as u16) % 13,
                }
            } else {
                Op::Clock {
                    secs: ((r >> 48) as u16) % 13,
                }
            }
        }
    }
}

fn run_seed(seed: u64, steps: usize) -> Outcome {
    let mut rng = Rng(seed);
    let ops: Vec<Op> = (0..steps).map(|_| next_op(&mut rng)).collect();
    let out = run_ops(&ops);
    assert_eq!(out.steps, steps);
    out
}

/// The fuzz decoder path: PRNG bytes decoded through `Cursor::op` into the
/// same alphabet, then run against the model.
fn run_bytes(seed: u64, bytes: usize) -> Outcome {
    let mut rng = Rng(seed);
    let data: Vec<u8> = (0..bytes).map(|_| rng.next() as u8).collect();
    slot_mux_script::drive(&data)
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

/// A state-aware generator: the alphabet steered by the model's own view.
/// Where the plain PRNG spends most operations away from the timeout and
/// stale-credit paths, this one drives them deliberately: when a quarantine
/// with packets in flight exists it advances the clock to the timeout; once
/// stale credit exists it drains it with read-backs; when a quarantined slot
/// has a pending loss run it times the slot out (the state where an
/// over-counted `stale` would swallow the next owner's read-backs). The rest
/// of the time it runs the plain PRNG alphabet.
fn next_guided(rng: &mut Rng, model: &Model, clock: Duration) -> Op {
    // 1. A quarantine is due or nearly due: let it time out, then read stale
    //    read-backs and watch the next owner.
    if let Some(deadline) = model.next_deadline() {
        let due = model.due_quarantines(clock);
        let pending = model.quarantined_with_pending();
        if !pending.is_empty() && !due.is_empty() {
            // The timeout is due: sweep it (half observe_clock, half poll).
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return if rng.next().is_multiple_of(2) {
                Op::Poll { secs }
            } else {
                Op::Clock { secs }
            };
        }
        if !pending.is_empty() && rng.next().is_multiple_of(3) {
            // Advance the clock towards the deadline without sweeping the
            // quarantine through a read-back.
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return Op::Clock { secs };
        }
        if !model.quarantined_with_lost().is_empty() && rng.next().is_multiple_of(4) {
            // A quarantine with a pending (unsettled) loss run: time it out
            // to exercise `finish`'s stale accounting.
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return Op::Clock { secs };
        }
    }
    // 2. Stale credit exists: read back on the slot PID to consume it.
    if !model.quarantined_with_stale().is_empty() {
        return Op::ReadBack {
            pick: SlotPick::Stale,
        };
    }
    // 2b. After a timeout with a pending loss run, drive a fresh selection
    //     on that slot PID: add, write, remove, read back (the state where a
    //     loss run left behind by the timeout would move the drain position
    //     backwards).
    if model.timeouts_with_lost() > 0 && rng.next().is_multiple_of(2) {
        let pick = rng.next() % 6;
        return match pick {
            0 | 1 => Op::Add {
                src: 0,
                prog: 1 + ((rng.next() % PROGRAMS as u64) as u16),
                holder: 1 + ((rng.next() % HOLDERS as u64) as u8),
                variant: 0,
            },
            2 | 3 => Op::Write { src: 0, pid: 0 },
            4 => Op::ReadBack {
                pick: SlotPick::Live,
            },
            _ => Op::Remove {
                src: 0,
                prog: 1 + ((rng.next() % PROGRAMS as u64) as u16),
                holder: 1 + ((rng.next() % HOLDERS as u64) as u8),
            },
        };
    }
    // 3. Otherwise the plain PRNG alphabet.
    next_op(rng)
}

#[test]
fn model_invariant_holds_over_state_guided_operation_sequences() {
    let mut total = Outcome::default();
    for seed in 0..24u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110_6D1D);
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
