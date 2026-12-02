//! #4360: the splice index holds a run per stretch of regular samples, not a
//! record per sample. A million video and a million audio samples cost the
//! live bytes of their runs.

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use core::num::NonZeroU32;
use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcPps, AvcSps};
use test_alloc::ThreadCapped;
use transmux::ir::{DataIdentity, SampleTiming};
use transmux::pipeline::DataCarriage;
use transmux::{CodecConfig, SpliceIndexBuilder, TrackSpec};

const BUDGET: usize = 1 << 30;
const SAMPLES: i64 = 1_000_000;
const GOP: i64 = 60;
const FRAME_TICKS: i64 = 1500;
const AAC_TICKS: i64 = 1024;
const AUDIO_STREAM_TYPE: u8 = 0x86;
const MAX_LIVE_BYTES: usize = 8 << 20;

#[global_allocator]
static GLOBAL: ThreadCapped<BUDGET> = ThreadCapped::new();

fn timed(dts: i64, pts: i64, duration: i64) -> Option<SampleTiming> {
    Some(SampleTiming::Timed {
        dts,
        pts,
        duration: NonZeroU32::new(u32::try_from(duration).expect("duration fits")),
    })
}

const TIMESCALE: Timescale = broadcast_core::timescale!(90_000);

fn video_spec(id: u32) -> TrackSpec {
    let record = AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 66,
        profile_compatibility: 0,
        level_indication: 30,
        length_size_minus_one: 3,
        sps: vec![AvcSps::new(vec![0x67, 0x42, 0x00, 0x1e])],
        pps: vec![AvcPps::new(vec![0x68, 0xce, 0x3c, 0x80])],
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: vec![],
    };
    TrackSpec::new(
        TrackId::new(id),
        TIMESCALE,
        CodecConfig::Avc {
            config: AVCConfigurationBox::new(record),
            width: 16,
            height: 16,
        },
    )
}

fn audio_spec(id: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(id),
        TIMESCALE,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: AUDIO_STREAM_TYPE,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    )
}

#[test]
fn a_million_samples_per_track_cost_the_live_bytes_of_their_runs() {
    let before = ThreadCapped::<BUDGET>::live();
    let mut builder = SpliceIndexBuilder::new();
    let video = builder.add_track(video_spec(1), 0);
    let audio = builder.add_track(audio_spec(2), 0);
    for i in 0..SAMPLES {
        let reorder = [0, 3, 1, 2][usize::try_from(i % 4).expect("small")] * FRAME_TICKS;
        builder.push_sample(
            video,
            timed(i * FRAME_TICKS, i * FRAME_TICKS + reorder, FRAME_TICKS),
            i % GOP == 0,
        );
        builder.push_sample(audio, timed(i * AAC_TICKS, i * AAC_TICKS, AAC_TICKS), true);
    }
    let index = builder.build();
    let live = ThreadCapped::<BUDGET>::live() - before;
    eprintln!("live bytes for 2 x {SAMPLES} samples: {live}");
    assert_eq!(index.tracks()[0].sample_count(), 1_000_000);
    assert_eq!(index.tracks()[1].sample_count(), 1_000_000);
    assert!(live <= MAX_LIVE_BYTES, "{live} live bytes");
}
