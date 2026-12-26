#![cfg(feature = "std")]
//! HLS VIDEO-RANGE derivation from track display colour (Phase 4b).

use test_harness::values::timescale;

use broadcast_bitstream::facts::{ColourDescription, VideoFormat, VideoSignalType};
use broadcast_core::ids::TrackId;
use hls_runtime::server::{HlsOrigin, HlsOriginConfig};
use media_plane::trunk::Trunk;
use transmux::Container;
use transmux::ir::DisplayGeometry;
use transmux::{CodecConfig, TrackSpec};

use crate::dummy_avc_config::dummy_avc_config;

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

fn spec_with(track_id: u32, code: Option<u8>, colour: bool, display: bool) -> TrackSpec {
    let mut spec = TrackSpec::new(
        TrackId::new(track_id),
        timescale(90_000),
        CodecConfig::Avc {
            config: dummy_avc_config(),
            width: 320,
            height: 240,
        },
    );
    if !display {
        return spec;
    }
    let mut g = DisplayGeometry::new(320, 240, None);
    if colour {
        if let Some(c) = code {
            g.video_signal = Some(VideoSignalType::new(
                VideoFormat::Component,
                false,
                Some(ColourDescription::from_wire(1, c, 1)),
            ));
        } else {
            g.video_signal = Some(VideoSignalType::new(VideoFormat::Component, false, None));
        }
    }
    spec = spec.with_display(Some(g));
    spec
}

fn video_range_of(specs: &[TrackSpec]) -> String {
    let origin = origin();
    origin.set_track_specs(specs).unwrap();
    render(&origin)
}

fn range_attr(body: &str) -> Option<&str> {
    let start = body.find("VIDEO-RANGE=")? + "VIDEO-RANGE=".len();
    body[start..].split([',', '\n']).next()
}

#[test]
fn transfer_code_and_colour_description_decide_video_range() {
    let cases: [(&str, TrackSpec, Option<&str>); 6] = [
        (
            "PQ transfer code",
            spec_with(1, Some(16), true, true),
            Some("PQ"),
        ),
        (
            "HLG transfer code",
            spec_with(1, Some(18), true, true),
            Some("HLG"),
        ),
        ("SDR transfer code", spec_with(1, Some(1), true, true), None),
        (
            "unspecified transfer code 2",
            spec_with(1, Some(2), true, true),
            None,
        ),
        (
            "no colour description",
            spec_with(1, None, false, true),
            None,
        ),
        (
            "no display geometry",
            spec_with(1, None, false, false),
            None,
        ),
    ];
    let wrong: Vec<_> = cases
        .into_iter()
        .filter_map(|(label, spec, want)| {
            let body = video_range_of(&[spec]);
            (range_attr(&body) != want).then(|| format!("{label}: want {want:?} in {body}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn alternative_transfer_characteristics_sei_decides_video_range_over_the_vui() {
    use broadcast_bitstream::HdrStaticMetadata;
    use broadcast_bitstream::facts::TransferCharacteristics;

    let hlg =
        HdrStaticMetadata::default().with_preferred_transfer(TransferCharacteristics::AribStdB67);
    let mut over_bt2020 = spec_with(1, Some(14), true, true);
    over_bt2020.hdr = Some(hlg);
    assert_eq!(range_attr(&video_range_of(&[over_bt2020])), Some("HLG"));

    let mut no_vui = spec_with(1, None, false, true);
    no_vui.hdr = Some(hlg);
    assert_eq!(range_attr(&video_range_of(&[no_vui])), Some("HLG"));

    let mut bt2020_only = spec_with(1, Some(14), true, true);
    bt2020_only.hdr = Some(HdrStaticMetadata::default());
    assert_eq!(range_attr(&video_range_of(&[bt2020_only])), None);
}

#[test]
fn first_video_track_by_track_id_decides_video_range() {
    let cases: [(&str, [TrackSpec; 2], Option<&str>); 3] = [
        (
            "PQ track 1 wins over HLG track 2, unsorted input",
            [
                spec_with(2, Some(18), true, true),
                spec_with(1, Some(16), true, true),
            ],
            Some("PQ"),
        ),
        (
            "SDR track 1 masks later PQ",
            [
                spec_with(1, Some(1), true, true),
                spec_with(2, Some(16), true, true),
            ],
            None,
        ),
        (
            "unmapped code on track 1 masks later PQ",
            [
                spec_with(1, Some(2), true, true),
                spec_with(2, Some(16), true, true),
            ],
            None,
        ),
    ];
    let wrong: Vec<_> = cases
        .into_iter()
        .filter_map(|(label, specs, want)| {
            let body = video_range_of(&specs);
            (range_attr(&body) != want).then(|| format!("{label}: want {want:?} in {body}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn set_init_reset_clears_video_range() {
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
    let spec = spec_with(1, Some(16), true, true);
    origin.set_track_specs(&[spec]).unwrap();
    assert!(render(&origin).contains("VIDEO-RANGE=PQ"));
    // garbage init -> derived None -> reset
    origin.set_init(vec![0xAAu8; 8]);
    assert!(!render(&origin).contains("VIDEO-RANGE"));
}

#[test]
fn real_sdr_capture_omits_video_range() {
    let Some(data) = test_fixtures::require_bytes(
        "ts/melodie-anamorphic-sar-64-45-zenith-tv.ts",
        "video_range",
    ) else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.into_iter().map(|t| t.spec).collect();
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
        .with_declared_bandwidth_bps(5_000_000),
    )
    .expect("build");
    origin.set_track_specs(&specs).unwrap();
    let body = render(&origin);
    assert!(!body.contains("VIDEO-RANGE"), "body: {body}");
}

#[test]
fn real_sdr_krone_omits_video_range() {
    let Some(data) =
        test_fixtures::require_bytes("ts/krone-anamorphic-sar-16-11-zenith-tv.ts", "video_range")
    else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.into_iter().map(|t| t.spec).collect();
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
        .with_declared_bandwidth_bps(5_000_000),
    )
    .expect("build");
    origin.set_track_specs(&specs).unwrap();
    let body = render(&origin);
    assert!(!body.contains("VIDEO-RANGE"), "body: {body}");
}

/// An AV1 track whose sequence header names BT.2020 primaries and the PQ
/// transfer (`fixtures/video/av1-hdr10/svtav1-hdr10-64x64.mp4`, made by
/// SVT-AV1; `ffprobe -select_streams v -show_entries
/// stream=color_transfer` reports `smpte2084`) renders `VIDEO-RANGE=PQ` the
/// same way an H.265 track with PQ in its VUI does.
#[test]
fn an_av1_track_with_pq_colour_renders_video_range_pq() {
    let Some(data) =
        test_fixtures::require_bytes("video/av1-hdr10/svtav1-hdr10-64x64.mp4", "video_range")
    else {
        return;
    };
    let media =
        test_harness::collect::media_from_mp4(&data, test_harness::collect::CollectMode::Seekable)
            .expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.into_iter().map(|t| t.spec).collect();
    let body = video_range_of(&specs);
    assert_eq!(range_attr(&body), Some("PQ"), "body: {body}");
}
