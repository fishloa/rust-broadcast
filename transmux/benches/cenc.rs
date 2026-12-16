//! Criterion benchmarks for the CENC CBC pattern cipher and HLS Sample-AES.
//!
//! Runs the public encrypt/decrypt stages over one large AVC sample built from
//! a real captured access unit, plus the sample-AES NAL transform over the
//! real H.264 Sample-AES oracle fixture.

use std::hint::black_box;

use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use transmux::mux_stage::MuxInput;
use transmux::{
    CencDecryptStage, CencEncryptStage, CodecConfig, EncryptConfig, IvGen, KeyMap, Sample,
    SubsamplePolicy, TrackSpec, h264_decrypt_nal, h264_encrypt_nal,
};

const KID: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
const KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
const IV: [u8; 16] = [0x42; 16];
const SAMPLE_BYTES: usize = 1 << 20;

fn track_spec() -> TrackSpec {
    let ts = test_fixtures::read("ts/h264/main.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("fixture demux");
    media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("AVC video track")
        .spec
        .clone()
}

fn big_sample() -> Sample {
    let mut data = Vec::with_capacity(SAMPLE_BYTES);
    // Four length-prefixed NALs, so the video subsample policy yields four
    // protected ranges per sample, each carrying a quarter of the payload.
    let nal_len = (SAMPLE_BYTES - 20) / 4;
    for n in [5u8, 1, 1, 1] {
        data.extend_from_slice(&(nal_len as u32).to_be_bytes());
        data.push(n);
        data.extend(core::iter::repeat_n(0xa5, nal_len - 1));
    }
    Sample::new(Bytes::from(data), Some(0), Some(0), Some(9000), true).expect("sample timing")
}

fn drive_encrypt(stage: &mut CencEncryptStage, spec: &TrackSpec, sample: Sample) -> Vec<MuxInput> {
    stage
        .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
        .expect("track");
    let track = spec.track_id;
    stage
        .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
        .expect("encrypt");
    let mut out = Vec::new();
    while let Some(event) = stage.poll() {
        out.push(event);
    }
    out
}

fn drive_decrypt(stage: &mut CencDecryptStage, spec: &TrackSpec, inputs: Vec<MuxInput>) -> usize {
    let MuxInput::Sample { sample, .. } = &inputs[1] else {
        panic!("encryptor emits track + sample");
    };
    stage
        .feed(inputs[0].clone(), Instant::ZERO)
        .expect("decrypt track");
    stage
        .feed(
            MuxInput::Sample {
                track: spec.track_id,
                sample: sample.clone(),
            },
            Instant::ZERO,
        )
        .expect("decrypt sample");
    let mut count = 0;
    while let Some(out) = stage.poll() {
        black_box(&out);
        count += 1;
    }
    count
}

fn bench_cenc(c: &mut Criterion) {
    let spec = track_spec();
    let mut group = c.benchmark_group("cenc_cbc_pattern");
    group.throughput(Throughput::Bytes(SAMPLE_BYTES as u64));
    for (name, scheme, pattern) in [
        ("cbcs_1_9", "cbcs", (1, 9)),
        ("cbcs_5_5", "cbcs", (5, 5)),
        ("cenc_ctr", "cenc", (1, 9)),
    ] {
        let scheme = match scheme {
            "cbcs" => broadcast_core::cenc::CencScheme::Cbcs,
            _ => broadcast_core::cenc::CencScheme::Cenc,
        };
        let cfg = EncryptConfig::new(
            scheme,
            KID,
            SubsamplePolicy::Video,
            IvGen::Counter { base: 0 },
        )
        .with_pattern(pattern);
        let sample = big_sample();
        let mut encryptor = CencEncryptStage::new(KEY, cfg.clone()).expect("encrypt config");
        let encrypted = drive_encrypt(&mut encryptor, &spec, sample.clone());
        assert_eq!(encrypted.len(), 2, "track + sample emitted");
        group.bench_function(format!("{name}/encrypt"), |b| {
            b.iter(|| {
                let mut stage = CencEncryptStage::new(KEY, cfg.clone()).expect("encrypt config");
                black_box(drive_encrypt(&mut stage, black_box(&spec), sample.clone()))
            });
        });
        group.bench_function(format!("{name}/decrypt"), |b| {
            b.iter(|| {
                let mut stage =
                    CencDecryptStage::new(KeyMap::new().with_key(KID, KEY), SAMPLE_BYTES as u64);
                black_box(drive_decrypt(&mut stage, &spec, encrypted.clone()))
            });
        });
    }
    group.finish();
}

fn bench_sample_aes(c: &mut Criterion) {
    let nals = test_fixtures::read("crypto/sample-aes-h264/clear.h264");
    let nals: Vec<Vec<u8>> = broadcast_bitstream::annexb::iter_annexb_nals(&nals)
        .map(<[u8]>::to_vec)
        .collect();
    let encrypted: Vec<Vec<u8>> = nals
        .iter()
        .map(|nal| h264_encrypt_nal(&KEY, &IV, nal))
        .collect();
    let bytes: u64 = nals.iter().map(|nal| nal.len() as u64).sum();
    let mut group = c.benchmark_group("sample_aes_h264");
    group.throughput(Throughput::Bytes(bytes));
    group.bench_function("encrypt", |b| {
        b.iter(|| {
            let mut out = 0usize;
            for nal in black_box(&nals) {
                out += h264_encrypt_nal(&KEY, &IV, black_box(nal)).len();
            }
            black_box(out)
        });
    });
    group.bench_function("decrypt", |b| {
        b.iter(|| {
            let mut out = 0usize;
            for nal in black_box(&encrypted) {
                out += h264_decrypt_nal(&KEY, &IV, black_box(nal)).len();
            }
            black_box(out)
        });
    });
    group.finish();
}

criterion_group!(benches, bench_cenc, bench_sample_aes);
criterion_main!(benches);
