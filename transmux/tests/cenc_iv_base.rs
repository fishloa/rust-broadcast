//! Caller-supplied IV source (#4936).
//!
//! Two fresh encryptors under one content key must not emit the same first
//! IV: a reused AES-CTR counter block lets anyone holding both outputs cancel
//! the keystream by XORing them.

use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use transmux::cenc_encrypt::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};
use transmux::ir::{CodecConfig, DataIdentity, Sample, TrackSpec};
use transmux::mux_stage::MuxInput;

const KEY: [u8; 16] = [0x33; 16];
const KID: [u8; 16] = [0x11; 16];
const BASE_A: u64 = 0x8000_0000_0000_0000;
const BASE_B: u64 = 0x9000_0000_0000_0000;
const SAMPLES: usize = 64;
const PARTITION: u64 = 1 << 32;

fn cfg(base: u64) -> EncryptConfig {
    EncryptConfig::new(
        CencScheme::Cenc,
        KID,
        SubsamplePolicy::WholeSample,
        IvGen::Counter { base },
    )
}

fn spec() -> TrackSpec {
    TrackSpec::new(
        TrackId::new(1),
        broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Mp4 {
                handler: *b"vide",
                sample_entry: Bytes::new(),
            },
        },
    )
}

fn ivs_from(stage: &mut CencEncryptStage, count: usize) -> Vec<Bytes> {
    stage
        .feed(MuxInput::Track(Box::new(spec())), Instant::ZERO)
        .expect("track");
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: Sample::timed(
                        Bytes::from(vec![index as u8; 16]),
                        index as i64,
                        index as i64,
                        None,
                    ),
                },
                Instant::ZERO,
            )
            .expect("sample");
        while let Some(item) = stage.poll() {
            if let MuxInput::Sample { sample, .. } = item {
                out.push(sample.protection.expect("protected sample").iv.clone());
            }
        }
    }
    out
}

fn ivs(base: u64, count: usize) -> Vec<Bytes> {
    let mut stage = CencEncryptStage::new(KEY, cfg(base)).expect("encryptor");
    let out = ivs_from(&mut stage, count);
    assert_eq!(stage.next_counter(), base + count as u64);
    out
}

#[test]
fn two_stages_under_one_key_need_distinct_caller_supplied_iv_bases() {
    let iv_a = ivs(BASE_A, 1);
    let iv_b = ivs(BASE_B, 1);
    assert_ne!(iv_a, iv_b, "fresh stages under one key reused an IV");
    assert_eq!(iv_a, ivs(BASE_A, 1), "the same caller base is explicit");
}

#[test]
fn disjoint_caller_partitions_stay_disjoint_over_many_samples() {
    let first = ivs(BASE_A, SAMPLES);
    let second = ivs(BASE_A + PARTITION, SAMPLES);
    assert_eq!(first.len(), SAMPLES);
    assert_eq!(second.len(), SAMPLES);
    assert!(
        first.iter().all(|iv| !second.contains(iv)),
        "two partitions under one key reused an IV"
    );
    assert_ne!(first[0], second[0]);
}

#[test]
fn resume_continues_the_persisted_counter() {
    let mut stage = CencEncryptStage::new(KEY, cfg(BASE_B)).expect("encryptor");
    let first = ivs_from(&mut stage, 8);
    let persisted = stage.next_counter();
    assert_eq!(persisted, BASE_B + 8);
    let mut resumed = CencEncryptStage::resume(KEY, cfg(persisted)).expect("resume");
    let continued = ivs_from(&mut resumed, 8);
    let whole = ivs(BASE_B, 16);
    assert_eq!([first, continued].concat(), whole);
}
