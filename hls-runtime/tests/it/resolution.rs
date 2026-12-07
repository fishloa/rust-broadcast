#![cfg(feature = "std")]
//! HLS RESOLUTION derivation from track display geometry (Q8).

use test_harness::values::timescale;

use broadcast_bitstream::facts::AspectRatioIdc;
use broadcast_hls::MasterPlaylist;
use hls_runtime::server::{HlsOrigin, HlsOriginConfig};
use media_plane::trunk::Trunk;
use transmux::Container;
use transmux::{CodecConfig, TrackSpec};

use test_harness::values::nz;
fn origin() -> HlsOrigin {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_declared_bandwidth_bps(5_000_000),
    )
    .expect("build")
}

fn render(origin: &HlsOrigin) -> String {
    match origin.master_playlist("media.m3u8") {
        Ok(s) => s,
        Err(e) => panic!("master_playlist: {e}"),
    }
}

fn specs_from_fixture(fixture: &str) -> Option<Vec<TrackSpec>> {
    let data = test_fixtures::require_bytes(fixture, "resolution")?;
    let media = test_harness::collect::media_from_ts(&data).ok()?;
    Some(media.tracks.into_iter().map(|t| t.spec).collect())
}

fn coded_size(specs: &[TrackSpec]) -> (u32, u32) {
    specs
        .iter()
        .find_map(|s| match &s.config {
            CodecConfig::Avc { width, height, .. } => Some((*width as u32, *height as u32)),
            CodecConfig::Hevc { width, height, .. } => Some((*width as u32, *height as u32)),
            _ => None,
        })
        .expect("video track")
}

#[test]
fn fixture_resolution_comes_from_display_geometry_or_coded_size() {
    let cases: [(&str, Option<(u32, u32)>); 3] = [
        (
            "ts/melodie-anamorphic-sar-64-45-zenith-tv.ts",
            Some((1024, 576)),
        ),
        (
            "ts/krone-anamorphic-sar-16-11-zenith-tv.ts",
            Some((1047, 576)),
        ),
        ("ts/h264-aac.ts", None),
    ];
    for (fixture, want) in cases {
        let Some(specs) = specs_from_fixture(fixture) else {
            continue;
        };
        let want = want.unwrap_or_else(|| coded_size(&specs));
        let origin = origin();
        origin.set_track_specs(&specs).unwrap();
        let parsed = MasterPlaylist::parse(&render(&origin), &test_harness::limits::hls())
            .expect("parse master");
        assert_eq!(parsed.variants[0].resolution, Some(want), "{fixture}");
    }
}

#[test]
fn audio_only_origin_has_no_resolution() {
    let origin = origin();
    origin.set_track_specs(&[]).unwrap();
    let body = render(&origin);
    let parsed = MasterPlaylist::parse(&body, &test_harness::limits::hls()).expect("parse master");
    assert_eq!(parsed.variants[0].resolution, None);
}

#[test]
fn first_video_track_by_track_id_wins_resolution() {
    // Two video tracks: resolution from track 1.
    let s1 = TrackSpec::new(
        broadcast_core::ids::TrackId::new(1),
        timescale(90_000),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 66,
                profile_compatibility: 0,
                level_indication: 30,
                length_size_minus_one: 3,
                sps: vec![isobmff::AvcSps::new(vec![0x67, 66, 0, 30, 0x00])],
                pps: vec![isobmff::AvcPps::new(vec![0x68, 0xCE, 0x3C, 0x80])],
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: vec![],
            }),
            width: 640,
            height: 360,
        },
    );
    let g = transmux::ir::DisplayGeometry::new(640, 360, Some(AspectRatioIdc::Square));
    // force coded size only; resolution should be 640x360
    let s1 = s1.with_display(Some(g));
    let s2 = TrackSpec::new(
        broadcast_core::ids::TrackId::new(2),
        timescale(90_000),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 66,
                profile_compatibility: 0,
                level_indication: 30,
                length_size_minus_one: 3,
                sps: vec![isobmff::AvcSps::new(vec![0x67, 66, 0, 30, 0x00])],
                pps: vec![isobmff::AvcPps::new(vec![0x68, 0xCE, 0x3C, 0x80])],
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: vec![],
            }),
            width: 1280,
            height: 720,
        },
    );
    let origin = origin();
    // unsorted input
    origin.set_track_specs(&[s2, s1]).unwrap();
    let body = render(&origin);
    let parsed = MasterPlaylist::parse(&body, &test_harness::limits::hls()).expect("parse master");
    assert_eq!(parsed.variants[0].resolution, Some((640, 360)));
}

#[test]
fn set_init_reset_clears_resolution() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_container(Container::Fmp4)
        .with_declared_bandwidth_bps(5_000_000),
    )
    .expect("build");
    let specs =
        specs_from_fixture("ts/melodie-anamorphic-sar-64-45-zenith-tv.ts").unwrap_or_default();
    if specs.is_empty() {
        return;
    }
    origin.set_track_specs(&specs).unwrap();
    assert_eq!(
        MasterPlaylist::parse(&render(&origin), &test_harness::limits::hls())
            .unwrap()
            .variants[0]
            .resolution,
        Some((1024, 576))
    );
    origin.set_init(vec![0xAAu8; 8]);
    assert_eq!(
        MasterPlaylist::parse(&render(&origin), &test_harness::limits::hls())
            .unwrap()
            .variants[0]
            .resolution,
        None
    );
}
