//! Multi-key `senc` subsample amplification (#4934).
//!
//! A 4096-pair keyed subsample map declaring `0xFFFFFFFF` protected bytes
//! under key 2 makes a decrypt stage push one 65535-byte clear run per pair,
//! ~2 MiB of `SubSampleEntry` values, before the map is found to overrun an
//! 8-byte sample. The test measures allocation count, not elapsed time.

use std::sync::Arc;

use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use isobmff::cenc::{
    KeyIndexWidth, KeyIv, KeyedSubSample, MultiKeySampleInfo, SampleEncryptionGroupEntry, SeigKey,
    TrackEncryptionBox,
};
use test_alloc::ThreadCounting;
use transmux::Error;
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::ir::{
    CodecConfig, ConstantIvSenc, DataIdentity, Sample, SampleProtection, TrackProtection, TrackSpec,
};
use transmux::mux_stage::MuxInput;

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting;

const PAIRS: usize = 4096;
const MAX_ALLOC_BYTES: usize = 4 << 10;
const KID_A: [u8; 16] = [0x11; 16];
const KID_B: [u8; 16] = [0x22; 16];

fn tenc() -> TrackEncryptionBox {
    TrackEncryptionBox {
        wire: Default::default(),
        version: 0,
        default_crypt_byte_block: 0,
        default_skip_byte_block: 0,
        default_is_protected: 1,
        default_per_sample_iv_size: 8,
        default_kid: KID_A,
        default_constant_iv: None,
    }
}

fn hostile_sample() -> Sample {
    let group = SampleEncryptionGroupEntry::new_multi_key(
        0,
        0,
        1,
        vec![SeigKey::new(8, KID_A, None), SeigKey::new(8, KID_B, None)],
    );
    let mut subsamples = Vec::with_capacity(PAIRS * 2);
    for _ in 0..PAIRS {
        subsamples.push(KeyedSubSample {
            key_index: 2,
            bytes_of_clear_data: 0,
            bytes_of_protected_data: u32::MAX,
        });
        subsamples.push(KeyedSubSample {
            key_index: 1,
            bytes_of_clear_data: 0,
            bytes_of_protected_data: 1,
        });
    }
    let keyed = MultiKeySampleInfo {
        ivs: vec![
            KeyIv {
                key_index: 1,
                initialization_vector: vec![0; 8],
            },
            KeyIv {
                key_index: 2,
                initialization_vector: vec![1; 8],
            },
        ],
        subsamples,
        index_width: KeyIndexWidth::Wide,
        width_guessed: false,
    };
    let mut sample = Sample::timed(Bytes::from(vec![0; 8]), 0, 0, None);
    sample.protection = Some(Arc::new(SampleProtection {
        iv: Bytes::new(),
        subsamples: Vec::new(),
        key_group: Some(Arc::new(group)),
        keyed_entry: Some(Arc::new(keyed)),
    }));
    sample
}

#[test]
fn multikey_senc_map_overrun_is_rejected_before_subsample_shares_are_built() {
    let mut spec = TrackSpec::new(
        TrackId::new(1),
        broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Mp4 {
                handler: *b"vide",
                sample_entry: Bytes::new(),
            },
        },
    );
    spec.protection = Some(TrackProtection::new(
        CencScheme::Cenc,
        tenc(),
        ConstantIvSenc::default(),
    ));
    let keys = KeyMap::new()
        .with_key(KID_A, [0x33; 16])
        .with_key(KID_B, [0x44; 16]);
    let mut stage = CencDecryptStage::new(keys, 1 << 20);
    stage
        .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
        .expect("track");
    let sample = hostile_sample();
    let (result, snapshot) = ThreadCounting::measure(|| {
        stage.feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample,
            },
            Instant::ZERO,
        )
    });
    let err = result.expect_err("the keyed map overruns an 8-byte sample");
    assert!(
        matches!(&err, Error::BufferTooShort(cause) if cause.what == "CENC keyed subsample range exceeds sample"),
        "got {err:?}"
    );
    std::println!(
        "pairs={PAIRS} allocs={} bytes={}",
        snapshot.allocs,
        snapshot.bytes
    );
    assert!(
        snapshot.bytes < MAX_ALLOC_BYTES,
        "allocated {} bytes, expected rejection before building {} filler runs",
        snapshot.bytes,
        PAIRS
    );
}
