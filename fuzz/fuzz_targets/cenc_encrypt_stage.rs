#![no_main]

use broadcast_bitstream::av1::Av1Limits;
use broadcast_core::Profile;
use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use libfuzzer_sys::fuzz_target;
use transmux::cenc_encrypt::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};
use transmux::mux_stage::MuxInput;
use transmux::{CodecConfig, Sample, TrackSpec};

// Fuzz the per-sample CENC encrypt stage: arbitrary track configuration,
// sample bytes and IV list must never panic, and a rejected sample must not
// exhaust the IV counter.
fuzz_target!(|data: &[u8]| {
    if data.len() < 14 {
        return;
    }
    let key = [data[0]; 16];
    let kid = [data[1]; 16];
    let scheme = match data[2] & 3 {
        0 => CencScheme::Cenc,
        1 => CencScheme::Cbcs,
        2 => CencScheme::Cens,
        _ => CencScheme::Cbc1,
    };
    let policy = if data[3] & 1 == 0 {
        SubsamplePolicy::Video
    } else {
        SubsamplePolicy::WholeSample
    };
    let iv = match data[4] % 3 {
        0 => IvGen::Counter {
            base: u64::from_le_bytes(data[6..14].try_into().expect("eight bytes")),
        },
        1 => IvGen::Constant([data[5]; 16]),
        _ => {
            let mut ivs = Vec::new();
            for chunk in data[6..].chunks(8) {
                ivs.push(chunk.to_vec());
            }
            IvGen::Explicit(ivs)
        }
    };
    let cfg = EncryptConfig::new(scheme, kid, policy, iv);
    let Ok(mut stage) = CencEncryptStage::new(key, cfg) else {
        return;
    };
    let record = isobmff::AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 0,
        profile_compatibility: 0,
        level_indication: 0,
        length_size_minus_one: 3,
        sps: Vec::new(),
        pps: Vec::new(),
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: Vec::new(),
    };
    let spec = TrackSpec::new(
        TrackId::new(1),
        broadcast_core::timescale::Timescale::try_new(90_000).expect("nonzero"),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(record),
            width: 0,
            height: 0,
        },
    );
    let _ = stage.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO);
    let sample = Sample::new(data.to_vec(), Some(0), Some(0), Some(1), true);
    if let Ok(sample) = sample {
        let _ = stage.feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample,
            },
            Instant::ZERO,
        );
    }
    let _ = stage.finish();
    while stage.poll().is_some() {}

    const CONFIG_OBUS: &[u8] = &[
        0x0a, 0x0b, 0x00, 0x00, 0x00, 0x04, 0x3c, 0xff, 0xbc, 0x02, 0xf8, 0x00, 0x40,
    ];
    let limits = Av1Limits::for_profile(Profile::Embedded)
        .with_max_obus(64)
        .with_max_tiles(16);
    for (index, scheme) in [CencScheme::Cenc, CencScheme::Cbcs].into_iter().enumerate() {
        let cfg = EncryptConfig::new(scheme, kid, SubsamplePolicy::Video, IvGen::Counter { base: 0 }).with_av1_limits(limits);
        let Ok(mut stage) = CencEncryptStage::new(key, cfg) else {
            continue;
        };
        let track_id = TrackId::new(u32::try_from(index).expect("index") + 2);
        let spec = TrackSpec::new(
            track_id,
            broadcast_core::timescale::Timescale::try_new(90_000).expect("nonzero"),
            CodecConfig::Av1 {
                config: isobmff::av1::Av1ConfigurationBox {
                    version: 1,
                    seq_profile: 0,
                    seq_level_idx_0: 10,
                    seq_tier_0: false,
                    high_bitdepth: false,
                    twelve_bit: false,
                    monochrome: false,
                    chroma_subsampling_x: true,
                    chroma_subsampling_y: true,
                    chroma_sample_position: 0,
                    initial_presentation_delay_minus_one: None,
                    reserved: 0,
                    config_obus: CONFIG_OBUS.to_vec(),
                },
                width: 0,
                height: 0,
            },
        );
        let _ = stage.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO);
        if let Ok(sample) = Sample::new(data.to_vec(), Some(0), Some(0), Some(1), true) {
            let _ = stage.feed(MuxInput::Sample { track: track_id, sample }, Instant::ZERO);
        }
        let _ = stage.finish();
        while stage.poll().is_some() {}
    }
});
