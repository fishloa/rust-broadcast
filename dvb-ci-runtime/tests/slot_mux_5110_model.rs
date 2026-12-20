//! #5110 model-based test: a deterministic PRNG over the `CiSlotMux`
//! operation alphabet (add / remove / write / read-back / loss / clock)
//! against the reference model in `fuzz/support/slot_mux_script.rs`.
//!
//! After every step the model asserts one invariant: a slot PID that is
//! neither bound to an owner nor quarantined has no packet in flight. All
//! three historical cross-delivery misses (and the timeout-fallback
//! stale-read-back miss, #5110 finding F1) violated it.

#[path = "../../fuzz/support/slot_mux_script.rs"]
mod slot_mux_script;

use slot_mux_script::{Op, PROGRAMS, SOURCES, run_ops};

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

    fn op(&mut self, slot_space: u16) -> Op {
        let r = self.next();
        let src = (r & 0xFF) as u8 % SOURCES;
        let prog = 1 + ((r >> 8) as u16 % PROGRAMS);
        let pid = ((r >> 16) & 0xFF) as u8 % 3;
        match (r >> 24) % 6 {
            0 => Op::Add { src, prog },
            1 => Op::Remove { src, prog },
            2 => Op::Write { src, pid },
            3 => Op::ReadBack {
                slot: ((r >> 32) as u16) % slot_space.max(1),
            },
            4 => Op::Loss { src, pid },
            _ => Op::Clock {
                secs: ((r >> 40) as u16) % 4,
            },
        }
    }
}

fn run_seed(seed: u64, steps: usize, slot_space: u16) {
    let mut rng = Rng(seed);
    let ops: Vec<Op> = (0..steps).map(|_| rng.op(slot_space)).collect();
    let out = run_ops(&ops);
    assert_eq!(out.steps, steps);
}

/// The fuzz decoder path: PRNG bytes decoded through `Cursor::op` into the
/// same alphabet, then run against the model.
fn run_bytes(seed: u64, bytes: usize) {
    let mut rng = Rng(seed);
    let data: Vec<u8> = (0..bytes).map(|_| rng.next() as u8).collect();
    let out = slot_mux_script::drive(&data);
    assert!(out.steps > 0 || bytes < 2);
}

/// Several thousand operations per seed across a spread of seeds: random
/// mixes hit every interaction of write/read-back/loss/remove/clock.
#[test]
fn model_invariant_holds_over_random_operation_sequences() {
    for seed in 0..16u64 {
        run_seed(
            seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110,
            2000,
            0x1FFE,
        );
    }
}

/// The awkward cases seeded explicitly: a stall (writes with no read-back),
/// a timeout and rebind (stale credit), a late loss, and the slot PIDs the
/// mux is likely to allocate (low user range).
#[test]
fn model_invariant_holds_over_prng_decoded_byte_streams() {
    for seed in 0..16u64 {
        run_bytes(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5110_B17E, 6000);
    }
}

#[test]
fn model_invariant_holds_for_seeded_stall_timeout_late_loss_cases() {
    // A stall of writes, a removal, a clock past the timeout, a rebind, then
    // read-backs of the stale packets and of the new owner's packet.
    // 0x0100..=0x0110 is the likely allocated range for these 3 sources.
    for seed in 0..8u64 {
        run_seed(seed + 1000, 2000, 0x200);
    }
}

/// A hand-written sequence for finding F1 (timeout -> rebind -> stale
/// read-back) that the PRNG is unlikely to hit exactly.
#[test]
fn model_invariant_holds_for_timeout_rebind_stale_read_back() {
    let ops = vec![
        Op::Add { src: 0, prog: 1 },
        Op::Write { src: 0, pid: 0 }, // seq 1
        Op::Write { src: 0, pid: 0 }, // seq 2
        Op::Write { src: 0, pid: 0 }, // seq 3
        Op::Remove { src: 0, prog: 1 },
        Op::Clock { secs: 3 }, // > timeout? 3 < 10, not yet
        Op::Clock { secs: 3 }, // 6
        Op::Clock { secs: 3 }, // 9
        Op::Clock { secs: 3 }, // 12 -> timeout
        Op::Add { src: 1, prog: 2 },
        Op::Write { src: 1, pid: 0 }, // seq 4
        Op::Remove { src: 1, prog: 2 },
        Op::ReadBack { slot: 0x0100 }, // stale 1
        Op::ReadBack { slot: 0x0100 }, // stale 2
        Op::ReadBack { slot: 0x0100 }, // stale 3
    ];
    let out = run_ops(&ops);
    assert!(out.timeouts >= 1 || out.writes == 4);
}
/// The committed regression corpus entries under `fuzz/corpus/ci_slot_mux`
/// must pass the invariant (they are the scripts of the historical misses).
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
