//! Manifest, protection and RTP entry points driven without I/O or fixtures.
//!
//! Run with: `cargo run -p transmux --example packaging_protection_rtp`

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use isobmff::{AVCDecoderConfigurationRecord, AvcPps, AvcSps};
use transmux::mux_stage::MuxInput;
use transmux::segment_log::{LogCapacity, SegmentSummaryLog};
use transmux::{
    CencDecryptStage, CodecConfig, KeyMap, LlDashPackager, RtpMediaKind, RtpPacketiserStage,
    RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack, Sample, SampleAesOp, SampleAesStage,
    SmoothPackager, TrackSpec,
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let track = spec();
    let log = SegmentSummaryLog::with_capacity(LogCapacity::Unbounded);

    let mut ll_dash = LlDashPackager::new(
        std::time::Duration::from_secs(2),
        std::time::Duration::from_millis(200),
        std::time::Duration::from_secs(4),
        std::time::Duration::from_secs(2),
        "2026-01-01T00:00:00Z",
    )?;
    ll_dash.base.publish_time = Some("2026-01-01T00:00:00Z".to_string());
    let mpd = ll_dash.render(std::slice::from_ref(&track), &log);
    println!(
        "LL-DASH render: {}",
        mpd.map(|m| format!("{} bytes", m.len()))
            .unwrap_or_else(|e| e.to_string())
    );

    let smooth = SmoothPackager.render(std::slice::from_ref(&track), &log);
    println!(
        "Smooth render: {}",
        smooth
            .map(|m| format!("{} bytes", m.len()))
            .unwrap_or_else(|e| e.to_string())
    );

    let mut decrypt = CencDecryptStage::new(KeyMap::new(), 1 << 20);
    decrypt.feed(MuxInput::Track(Box::new(track.clone())), Instant::ZERO)?;
    println!("CENC decrypt stage ready");

    let mut sample_aes = SampleAesStage::new([0u8; 16], [0u8; 16], SampleAesOp::Decrypt);
    sample_aes.feed(MuxInput::Track(Box::new(track.clone())), Instant::ZERO)?;
    println!("SAMPLE-AES stage ready");

    let mut packetiser = RtpPacketiserStage::new(1200);
    packetiser.feed(MuxInput::Track(Box::new(track.clone())), Instant::ZERO)?;
    packetiser.feed(
        MuxInput::Sample {
            track: TRACK,
            sample: Sample::new(vec![0u8; 4], Some(0), Some(0), Some(1000), true)?,
        },
        Instant::ZERO,
    )?;
    let mut packets = 0;
    while packetiser.poll().is_some() {
        packets += 1;
    }
    println!("RTP packets emitted: {packets}");

    let rtp_track = RtpStreamTrack::new(
        TRACK,
        RtpMediaKind::H264,
        track.config.clone(),
        track.timescale,
    );
    let limits = RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_au_bytes(1 << 20)
        .with_max_reorder_window(64)
        .with_reorder_depth(64)
        .with_max_loss_events(std::num::NonZeroUsize::new(64).expect("non-zero"))
        .with_max_track_wall_skew(std::time::Duration::from_secs(5));
    let mut depacketiser = RtpStreamDepacketiser::new(vec![rtp_track], limits);
    let _ = depacketiser.push(TRACK, &[0u8; 12]);
    println!("RTP depacketiser ready");

    assert!(
        transmux::rtp_sdp::fmtp_param("sprop-parameter-sets=AAAA", "sprop-parameter-sets")
            .is_some()
    );

    let mut rebase =
        transmux::RebaseStage::with_origin(transmux::RebaseOrigin::new().with(TRACK, 0));
    rebase.feed(
        MuxInput::Sample {
            track: TRACK,
            sample: Sample::new(vec![0u8; 4], Some(0), Some(0), Some(1000), true)?,
        },
        Instant::ZERO,
    )?;
    let mut offset = transmux::OffsetStage::new(100);
    let _ = offset.poll();
    let mut gap = transmux::GapStage::new(100, 1);
    let _ = gap.poll();
    let mut trick = transmux::TrickPlayStage::new(TRACK, track);
    let _ = trick.poll();
    println!("IR transform stages ready");

    assert!(matches!(
        transmux::cli::detect_container(&[0u8; 188]),
        Ok(_) | Err(_)
    ));
    Ok(())
}
