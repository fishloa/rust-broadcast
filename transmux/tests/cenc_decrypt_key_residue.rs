//! Content-key hygiene in the CENC decrypt stage (#4937).
//!
//! `KeyMap` already wipes its keys on drop. This test scans every freed block
//! and checks that a decrypt stage leaves no second copy of the key behind
//! when it is dropped.

use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use isobmff::cenc::TrackEncryptionBox;
use test_alloc::KeyScan;
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::ir::{CodecConfig, ConstantIvSenc, DataIdentity, TrackProtection, TrackSpec};
use transmux::mux_stage::MuxInput;

const KEY: [u8; 16] = *b"SEC4-CONTENT-KEY";
const KID: [u8; 16] = [0x11; 16];

#[global_allocator]
static GLOBAL: KeyScan = KeyScan::new();

fn protected_spec() -> TrackSpec {
    let mut spec = TrackSpec::new(
        TrackId::new(1),
        Timescale::try_new(90_000).expect("timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Mp4 {
                handler: *b"vide",
                sample_entry: bytes::Bytes::new(),
            },
        },
    );
    let tenc = TrackEncryptionBox {
        wire: Default::default(),
        version: 0,
        default_crypt_byte_block: 0,
        default_skip_byte_block: 0,
        default_is_protected: 1,
        default_per_sample_iv_size: 8,
        default_kid: KID,
        default_constant_iv: None,
    };
    spec.protection = Some(TrackProtection::new(
        CencScheme::Cenc,
        tenc,
        ConstantIvSenc::default(),
    ));
    spec
}

#[test]
fn decrypt_stage_does_not_leave_content_key_in_freed_heap() {
    let control_keys = KeyMap::new().with_key(KID, KEY);
    GLOBAL.watch(&KEY);
    drop(control_keys);
    let control = GLOBAL.stop();

    let keys = KeyMap::new().with_key(KID, KEY);
    GLOBAL.watch(&KEY);
    let mut stage = CencDecryptStage::new(keys, 1 << 20);
    stage
        .feed(MuxInput::Track(Box::new(protected_spec())), Instant::ZERO)
        .expect("track");
    while stage.poll().is_some() {}
    drop(stage);
    let after_stage = GLOBAL.stop();

    assert_eq!(control, 0, "KeyMap must wipe its own key copies");
    assert_eq!(
        after_stage, 0,
        "the decrypt stage left a key copy in freed heap"
    );
}
