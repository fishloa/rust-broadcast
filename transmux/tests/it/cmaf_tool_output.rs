//! CMAF and fragmented MP4 written by GPAC, FFmpeg and Bento4
//! (`fixtures/mp4/cmaf-tools/PROVENANCE.md`) through this crate's reader and
//! validator. A rule the validator keeps as an error or a warning must accept
//! what all three writers produce; the shapes the writers differ on are pinned
//! here as the facts `private/specs-verified/de-facto/isobmff/cmaf.md` records.

use isobmff::box_types::{BoxItem, BoxIter};
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::validate::SegmentOrigin;
use transmux::{
    ConformanceIssue, Severity, validate_cmaf_track, validate_init_segment, validate_media_segment,
};

const DIR: &str = "mp4/cmaf-tools";

fn read(rel: &str) -> Vec<u8> {
    test_fixtures::read(&format!("{DIR}/{rel}"))
}

struct Track {
    name: &'static str,
    init: &'static str,
    segments: &'static [&'static str],
}

const TRACKS: &[Track] = &[
    Track {
        name: "gpac cmfc avc",
        init: "gpac-avc-aac/avc-aac_dash_track1_init.mp4",
        segments: &[
            "gpac-avc-aac/avc-aac_dash_track1_1.m4s",
            "gpac-avc-aac/avc-aac_dash_track1_2.m4s",
        ],
    },
    Track {
        name: "gpac cmfc aac",
        init: "gpac-avc-aac/avc-aac_dash_track2_init.mp4",
        segments: &[
            "gpac-avc-aac/avc-aac_dash_track2_1.m4s",
            "gpac-avc-aac/avc-aac_dash_track2_2.m4s",
        ],
    },
    Track {
        name: "gpac cmfc hevc",
        init: "gpac-hevc-ac3/hevc-ac3_dash_track1_init.mp4",
        segments: &[
            "gpac-hevc-ac3/hevc-ac3_dash_track1_1.m4s",
            "gpac-hevc-ac3/hevc-ac3_dash_track1_2.m4s",
        ],
    },
    Track {
        name: "ffmpeg dash avc",
        init: "ffmpeg-dash-avc-aac/init-stream0.m4s",
        segments: &[
            "ffmpeg-dash-avc-aac/chunk-stream0-00001.m4s",
            "ffmpeg-dash-avc-aac/chunk-stream0-00002.m4s",
        ],
    },
    Track {
        name: "ffmpeg dash aac",
        init: "ffmpeg-dash-avc-aac/init-stream1.m4s",
        segments: &[
            "ffmpeg-dash-avc-aac/chunk-stream1-00001.m4s",
            "ffmpeg-dash-avc-aac/chunk-stream1-00002.m4s",
        ],
    },
    Track {
        name: "ffmpeg dash hevc",
        init: "ffmpeg-dash-hevc-ac3/init-stream0.m4s",
        segments: &[
            "ffmpeg-dash-hevc-ac3/chunk-stream0-00001.m4s",
            "ffmpeg-dash-hevc-ac3/chunk-stream0-00002.m4s",
        ],
    },
    Track {
        name: "ffmpeg dash ac-3",
        init: "ffmpeg-dash-hevc-ac3/init-stream1.m4s",
        segments: &[
            "ffmpeg-dash-hevc-ac3/chunk-stream1-00001.m4s",
            "ffmpeg-dash-hevc-ac3/chunk-stream1-00002.m4s",
        ],
    },
    Track {
        name: "ffmpeg hls avc+aac",
        init: "ffmpeg-hls-avc-aac/init.mp4",
        segments: &["ffmpeg-hls-avc-aac/out0.m4s", "ffmpeg-hls-avc-aac/out1.m4s"],
    },
    Track {
        name: "ffmpeg hls hevc+ac-3",
        init: "ffmpeg-hls-hevc-ac3/init.mp4",
        segments: &[
            "ffmpeg-hls-hevc-ac3/out0.m4s",
            "ffmpeg-hls-hevc-ac3/out1.m4s",
        ],
    },
    Track {
        name: "bento4 dash avc",
        init: "bento4-dash/video/avc1/init.mp4",
        segments: &[
            "bento4-dash/video/avc1/seg-1.m4s",
            "bento4-dash/video/avc1/seg-2.m4s",
        ],
    },
    Track {
        name: "bento4 dash aac",
        init: "bento4-dash/audio/und/mp4a.40.2/init.mp4",
        segments: &[
            "bento4-dash/audio/und/mp4a.40.2/seg-1.m4s",
            "bento4-dash/audio/und/mp4a.40.2/seg-2.m4s",
            "bento4-dash/audio/und/mp4a.40.2/seg-3.m4s",
        ],
    },
];

const FILES: &[&str] = &[
    "ffmpeg-cmaf-file/avc-aac.mp4",
    "ffmpeg-cmaf-file/hevc-ac3.mp4",
    "bento4-frag-file/avc-aac.mp4",
    "bento4-frag-file/hevc-ac3.mp4",
];

const INFO_CODES: &[&str] = &["media.styp.missing", "media.moof.multi-traf"];

fn assert_only_info(name: &str, issues: &[ConformanceIssue]) {
    for issue in issues {
        assert_eq!(
            issue.severity,
            Severity::Info,
            "{name}: {} {}",
            issue.code,
            issue.message
        );
        assert!(INFO_CODES.contains(&issue.code), "{name}: {}", issue.code);
    }
}

#[test]
fn every_tool_written_track_validates_with_nothing_above_an_observation() {
    for track in TRACKS {
        let init = read(track.init);
        let segments: Vec<Vec<u8>> = track.segments.iter().map(|s| read(s)).collect();
        let refs: Vec<&[u8]> = segments.iter().map(Vec::as_slice).collect();
        let issues = validate_cmaf_track(
            &init,
            &refs,
            SegmentOrigin::External,
            &test_harness::isobmff_limits(),
        );
        assert_only_info(track.name, &issues);
    }
}

#[test]
fn a_gpac_segment_that_leaves_every_duration_to_the_trex_is_not_a_zero_duration() {
    // mp4dump gpac-avc-aac_dash_track1_1.m4s: [tfhd] flags=20000 (the track id
    // only), [trun] flags=a05 (no sample_duration): the duration is the trex
    // default_sample_duration of the init segment, 512.
    let segment = read("gpac-avc-aac/avc-aac_dash_track1_1.m4s");
    let alone = validate_media_segment(
        &segment,
        SegmentOrigin::External,
        &test_harness::isobmff_limits(),
    );
    assert!(
        alone.iter().all(|i| i.code != "media.sample.zero-duration"),
        "{alone:?}"
    );
    let init = read("gpac-avc-aac/avc-aac_dash_track1_init.mp4");
    let second = read("gpac-avc-aac/avc-aac_dash_track1_2.m4s");
    let issues = validate_cmaf_track(
        &init,
        &[&segment, &second],
        SegmentOrigin::External,
        &test_harness::isobmff_limits(),
    );
    assert!(
        issues.iter().all(|i| i.severity == Severity::Info),
        "{issues:?}"
    );
}

#[test]
fn every_tool_written_fragmented_file_validates_without_error_or_warning() {
    for name in FILES {
        let bytes = read(name);
        let mut issues = validate_init_segment(&bytes);
        issues.extend(validate_media_segment(
            &bytes,
            SegmentOrigin::External,
            &test_harness::isobmff_limits(),
        ));
        assert_only_info(name, &issues);
    }
}

#[test]
fn every_tool_written_track_demuxes_to_the_source_sample_count() {
    let source = |name: &str| {
        let collected = media_from_mp4(
            &test_fixtures::read(&format!("{DIR}/src/{name}")),
            CollectMode::Seekable,
        )
        .expect("source demuxes");
        collected
            .tracks
            .iter()
            .map(|t| t.samples.len())
            .collect::<Vec<_>>()
    };
    let avc = source("avc-aac.mp4");
    let video = avc[0];
    for (track, expected) in [
        ("gpac cmfc avc", video),
        ("ffmpeg dash avc", video),
        ("bento4 dash avc", video),
    ] {
        let spec = TRACKS.iter().find(|t| t.name == track).expect("track");
        let mut bytes = read(spec.init);
        for segment in spec.segments {
            bytes.extend_from_slice(&read(segment));
        }
        let collected = media_from_mp4(&bytes, CollectMode::Seekable).expect("track demuxes");
        assert_eq!(collected.tracks.len(), 1, "{track}");
        assert_eq!(collected.tracks[0].samples.len(), expected, "{track}");
    }
}

fn child<'a>(parent: &'a [u8], kind: &[u8; 4]) -> Option<BoxItem<'a>> {
    BoxIter::new(parent)
        .map_while(Result::ok)
        .find(|b| &b.header.box_type.get() == kind)
}

struct Facts {
    styp: bool,
    sidx: bool,
    traf_count: usize,
    tfhd_default_base_is_moof: bool,
    tfdt_version: u8,
    trun_version: u8,
}

fn first_fragment_facts(bytes: &[u8]) -> Facts {
    let top: Vec<BoxItem<'_>> = BoxIter::new(bytes).map_while(Result::ok).collect();
    let has = |kind: &[u8; 4]| top.iter().any(|b| &b.header.box_type.get() == kind);
    let moof = top
        .iter()
        .find(|b| &b.header.box_type.get() == b"moof")
        .expect("a moof");
    let trafs: Vec<BoxItem<'_>> = BoxIter::new(moof.body)
        .map_while(Result::ok)
        .filter(|b| &b.header.box_type.get() == b"traf")
        .collect();
    let traf = trafs.first().expect("a traf");
    let tfhd = child(traf.body, b"tfhd").expect("tfhd");
    let tfdt = child(traf.body, b"tfdt").expect("tfdt");
    let trun = child(traf.body, b"trun").expect("trun");
    const DEFAULT_BASE_IS_MOOF: u32 = 0x02_0000;
    let tfhd_flags = u32::from_be_bytes([0, tfhd.body[1], tfhd.body[2], tfhd.body[3]]);
    Facts {
        styp: has(b"styp"),
        sidx: has(b"sidx"),
        traf_count: trafs.len(),
        tfhd_default_base_is_moof: tfhd_flags & DEFAULT_BASE_IS_MOOF != 0,
        tfdt_version: tfdt.body[0],
        trun_version: trun.body[0],
    }
}

/// Where the writers differ (`private/specs-verified/de-facto/isobmff/cmaf.md`): a rule
/// only one of them follows is not a rule.
#[test]
fn the_three_writers_agree_on_default_base_is_moof_and_differ_on_the_rest() {
    let gpac = first_fragment_facts(&read("gpac-avc-aac/avc-aac_dash_track1_1.m4s"));
    let ffmpeg = first_fragment_facts(&read("ffmpeg-dash-avc-aac/chunk-stream0-00001.m4s"));
    let ffmpeg_hls = first_fragment_facts(&read("ffmpeg-hls-avc-aac/out0.m4s"));
    let bento4 = first_fragment_facts(&read("bento4-dash/video/avc1/seg-1.m4s"));

    for facts in [&gpac, &ffmpeg, &ffmpeg_hls, &bento4] {
        assert!(facts.tfhd_default_base_is_moof);
    }
    assert!(gpac.styp && ffmpeg.styp && ffmpeg_hls.styp && !bento4.styp);
    assert!(!gpac.sidx && ffmpeg.sidx && !bento4.sidx);
    assert_eq!(
        (gpac.tfdt_version, ffmpeg.tfdt_version, bento4.tfdt_version),
        (0, 1, 1)
    );
    assert_eq!(
        (gpac.trun_version, ffmpeg.trun_version, bento4.trun_version),
        (0, 0, 1)
    );
    assert_eq!(
        (gpac.traf_count, ffmpeg.traf_count, bento4.traf_count),
        (1, 1, 1)
    );
    assert_eq!(ffmpeg_hls.traf_count, 2);
}
