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

fn first_iv(cfg: EncryptConfig) -> Bytes {
    let mut stage = CencEncryptStage::new(KEY, cfg).expect("encryptor");
    let spec = TrackSpec::new(
        TrackId::new(1),
        broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Mp4 {
                handler: *b"vide",
                sample_entry: Bytes::new(),
            },
        },
    );
    stage
        .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
        .expect("track");
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: Sample::timed(Bytes::from_static(b"clear sample"), 0, 0, None),
            },
            Instant::ZERO,
        )
        .expect("sample");
    let mut iv = None;
    while let Some(item) = stage.poll() {
        if let MuxInput::Sample { sample, .. } = item {
            iv = Some(sample.protection.expect("protected sample").iv.clone());
        }
    }
    iv.expect("emitted sample")
}

#[test]
fn two_stages_under_one_key_need_distinct_caller_supplied_iv_bases() {
    let cfg_a = EncryptConfig::new(
        CencScheme::Cenc,
        KID,
        SubsamplePolicy::WholeSample,
        IvGen::Counter { base: BASE_A },
    );
    let cfg_b = EncryptConfig::new(
        CencScheme::Cenc,
        KID,
        SubsamplePolicy::WholeSample,
        IvGen::Counter { base: BASE_B },
    );
    let iv_a = first_iv(cfg_a);
    let iv_b = first_iv(cfg_b);
    assert_ne!(iv_a, iv_b, "fresh stages under one key reused an IV");
    let cfg_same = EncryptConfig::new(
        CencScheme::Cenc,
        KID,
        SubsamplePolicy::WholeSample,
        IvGen::Counter { base: BASE_A },
    );
    assert_eq!(iv_a, first_iv(cfg_same), "the same caller base is explicit");
}
