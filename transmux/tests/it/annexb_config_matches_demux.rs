//! `broadcast_bitstream::codec_config_ext::config_from_annexb_au` on the first
//! sync access unit of a real H.264 and a real HEVC transport stream builds the
//! configuration box `StreamingTsDemux` announces for the same stream.

use broadcast_bitstream::annexb::length_prefixed_to_annexb;
use broadcast_bitstream::codec_config_ext::{AnnexBConfig, config_from_annexb_au};
use broadcast_bitstream::nal::NalCodec;
use transmux::ir::SampleTiming;
use transmux::pipeline::CodecConfig;
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const TS_PACKET_LEN: usize = 188;

fn demux(bytes: &[u8]) -> Vec<DemuxEvent> {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut events = Vec::new();
    for chunk in bytes.chunks(TS_PACKET_LEN) {
        demux.feed(chunk).expect("a valid TS feed");
        while let Some(event) = demux.poll_event() {
            events.push(event);
        }
    }
    demux.finish().expect("a valid TS finish");
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    events
}

fn announced_and_first_sync_au(
    events: &[DemuxEvent],
    wanted: impl Fn(&CodecConfig) -> bool,
) -> (CodecConfig, Vec<u8>) {
    let spec = events
        .iter()
        .find_map(|event| match event {
            DemuxEvent::TrackAdded(spec) if wanted(&spec.config) => Some(spec),
            _ => None,
        })
        .expect("the capture announces the video track");
    let au = events
        .iter()
        .find_map(|event| match event {
            DemuxEvent::Sample {
                track_id, sample, ..
            } if *track_id == spec.track_id
                && sample.flags.is_sync
                && matches!(sample.timing, Some(SampleTiming::Timed { .. })) =>
            {
                Some(sample.data.to_vec())
            }
            _ => None,
        })
        .expect("the track has a sync sample");
    (
        spec.config.clone(),
        length_prefixed_to_annexb(&au).expect("the demuxer's length-prefixed sample"),
    )
}

#[test]
fn the_h264_config_equals_the_one_the_demuxer_announces() {
    let events = demux(&test_fixtures::read("ts/h264-aac.ts"));
    let (announced, au) =
        announced_and_first_sync_au(&events, |c| matches!(c, CodecConfig::Avc { .. }));
    let CodecConfig::Avc { config, .. } = announced else {
        unreachable!("selected as Avc");
    };
    assert_eq!(
        config_from_annexb_au(NalCodec::Avc, &au),
        Some(AnnexBConfig::Avc(config))
    );
}

#[test]
fn the_hevc_config_equals_the_one_the_demuxer_announces() {
    let events = demux(&test_fixtures::read("ts/hevc/main.ts"));
    let (announced, au) =
        announced_and_first_sync_au(&events, |c| matches!(c, CodecConfig::Hevc { .. }));
    let CodecConfig::Hevc { config, .. } = announced else {
        unreachable!("selected as Hevc");
    };
    assert_eq!(
        config_from_annexb_au(NalCodec::Hevc, &au),
        Some(AnnexBConfig::Hevc(config))
    );
}
