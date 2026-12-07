//! CMAF segmenting, init/media builders and structural validation in one flow.
//!
//! Every sample is synthetic: no network and no fixture needed.
//!
//! Run with: `cargo run -p transmux --example segment_and_validate`

use std::sync::atomic::{AtomicI64, Ordering};

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use isobmff::{AVCDecoderConfigurationRecord, AvcPps, AvcSps};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::segment_log::{LogCapacity, SegmentSummaryLog};
use transmux::{
    CodecConfig, FragmentTrackData, HlsPackager, Sample, Segmenter, StreamingTsHlsSegmenter,
    TrackSpec, TsHlsTimings, validate_init_segment, validate_media_segment,
};

const TRACK: TrackId = TrackId::new(1);

fn spec() -> TrackSpec {
    let record = AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 66,
        profile_compatibility: 0,
        level_indication: 30,
        length_size_minus_one: 3,
        sps: vec![AvcSps::new(vec![
            0x67, 0x42, 0xc0, 0x1e, 0xd9, 0x00, 0x80, 0x1e, 0x24,
        ])],
        pps: vec![AvcPps::new(vec![0x68, 0xce, 0x3c, 0x80])],
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: vec![],
    };
    TrackSpec::new(
        TRACK,
        Timescale::try_new(90_000).expect("non-zero timescale"),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(record),
            width: 16,
            height: 16,
        },
    )
}

fn au(sync: bool) -> Sample {
    static NEXT_DTS: AtomicI64 = AtomicI64::new(0);
    let dts = NEXT_DTS.fetch_add(1000, Ordering::Relaxed);
    Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(1000), sync).expect("valid timing")
}

fn pending() -> transmux::segmenter::PendingLimits {
    transmux::segmenter::PendingLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_samples(std::num::NonZeroUsize::new(7200).expect("non-zero"))
        .with_max_bytes(std::num::NonZeroUsize::new(1 << 20).expect("non-zero"))
}

fn limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(1 << 20)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 16)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(64)
        .with_max_top_level_boxes(1 << 12)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let track = spec();
    let movie_timescale = Timescale::try_new(1000).expect("non-zero timescale");
    let init = transmux::build_init_segment(std::slice::from_ref(&track), movie_timescale)?;
    println!(
        "batch init: {} bytes, {} issue(s)",
        init.len(),
        validate_init_segment(&init).len()
    );

    let media = transmux::build_media_segment(
        1,
        &[FragmentTrackData::new(TRACK, 0, &[au(true), au(false)])],
    )?;
    println!(
        "batch media: {} bytes, {} issue(s)",
        media.len(),
        validate_media_segment(&media, transmux::validate::SegmentOrigin::FromIr, &limits()).len()
    );

    let mut segmenter = Segmenter::new(
        vec![track.clone()],
        movie_timescale,
        std::time::Duration::from_secs(2),
        pending(),
    )?;
    assert_eq!(&segmenter.init_segment()?[4..8], b"ftyp");
    segmenter.feed(
        MuxInput::Sample {
            track: TRACK,
            sample: au(true),
        },
        Instant::ZERO,
    )?;
    segmenter.feed(MuxInput::Flush, Instant::ZERO)?;
    let mut log = SegmentSummaryLog::with_capacity(LogCapacity::Unbounded);
    while let Some(output) = segmenter.poll() {
        if let MuxOutput::Segment(segment) = output {
            log.push(&segment)?;
        }
    }
    let playlist = HlsPackager::default().render(std::slice::from_ref(&track), &log)?;
    println!("CMAF-HLS playlist: {} bytes", playlist.len());
    let mpd = transmux::DashPackager::new(std::time::Duration::from_secs(2))
        .render(std::slice::from_ref(&track), &log)?;
    println!("DASH MPD: {} bytes", mpd.len());

    let mut ts_hls = StreamingTsHlsSegmenter::new(
        vec![track],
        core::time::Duration::from_secs(2),
        3,
        pending(),
        TsHlsTimings::for_profile(broadcast_core::Profile::Headend)
            .with_max_pcr_fill(std::time::Duration::from_secs(10))
            .with_catch_up_hold(std::time::Duration::from_secs(1)),
    )?;
    ts_hls.feed(
        MuxInput::Sample {
            track: TRACK,
            sample: au(true),
        },
        Instant::ZERO,
    )?;
    ts_hls.finish()?;
    let mut ts_segments = 0;
    while let Some(output) = ts_hls.poll() {
        if let MuxOutput::Segment(segment) = output {
            assert_eq!(segment.bytes[0], 0x47);
            ts_segments += 1;
        }
    }
    println!("TS-HLS segments: {ts_segments}");

    let mut ll_hls = transmux::LlHlsSegmenter::with_part_target(
        vec![spec()],
        movie_timescale,
        std::time::Duration::from_secs(1),
        std::time::Duration::from_millis(334),
        pending(),
    )?;
    assert_eq!(&ll_hls.init_segment()?[4..8], b"ftyp");
    ll_hls.push(TRACK, au(true))?;
    ll_hls.flush()?;
    println!(
        "LL-HLS parts={} segments={}",
        ll_hls.take_ready_parts().len(),
        ll_hls.take_ready_segments().len()
    );
    Ok(())
}
