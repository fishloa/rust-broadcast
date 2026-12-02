//! Any-to-any hub gate (issue #466).
//!
//! Exercises both hub paths as implemented by transmux: [`Mp4Demux`] (the
//! streaming MP4 demuxer) and the [`CmafMuxStage`] mux stage, driven
//! by `test_harness::collect::drive`.
//!
//! EXIT CRITERIA (all bite):
//! 1. `Mp4Demux` over `av-frag.mp4` → `Media` with exactly 2 tracks
//!    (AVC video track_id=1, AAC audio track_id=2) with the same per-track
//!    sample counts computed independently from the raw `moof`/`trun` boxes.
//! 2. `CmafMuxStage` over `media` → re-`unpackage` → identical track/sample
//!    structure (counts, durations, sync flags, composition offsets, AU bytes).
//! 3. `CmafMuxStage` bytes == `build_init_segment ++ build_media_segment`
//!    for the equivalent input (the wrapper is byte-transparent).

use broadcast_core::ids::TrackId;
use std::fs;

use isobmff::init_segment::MovieBox;
use isobmff::movie_fragment::MovieFragmentBox;
use test_harness::collect::Collected as Media;
use transmux::pipeline::{
    CodecConfig, FragmentTrackData, TrackSpec, build_init_segment, build_media_segment,
};

use broadcast_core::ParseWith;
use test_harness::values::timescale;
fn fixture() -> Vec<u8> {
    let path = test_fixtures::path("mp4/cmaf-av-subtitle/av-frag.mp4");
    fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()))
}

/// Independently sum trun sample counts per track_id by walking the raw boxes,
/// so the demux is checked against a ground truth computed a different way.
fn expected_counts(file: &[u8]) -> std::collections::BTreeMap<TrackId, usize> {
    let mut counts: std::collections::BTreeMap<TrackId, usize> = std::collections::BTreeMap::new();
    let mut off = 0usize;
    while off + 8 <= file.len() {
        let size =
            u32::from_be_bytes([file[off], file[off + 1], file[off + 2], file[off + 3]]) as usize;
        let ty = &file[off + 4..off + 8];
        if size < 8 {
            break;
        }
        if ty == b"moof" {
            let moof = MovieFragmentBox::parse_body_budgeted(&file[off + 8..off + size], &mut {
                test_harness::isobmff_limits().max_zero_width_trun_samples
            })
            .expect("parse moof body");
            for traf in &moof.traf {
                let n: usize = traf.trun.iter().map(|t| t.samples.len()).sum();
                *counts.entry(traf.tfhd.track_id).or_insert(0) += n;
            }
        }
        off += size;
    }
    counts
}

#[test]
fn fmp4_demux_unpackage_two_tracks_correct_counts() {
    let file = fixture();
    let expected = expected_counts(&file);
    assert_eq!(expected.len(), 2, "fixture must carry exactly 2 tracks");

    let media =
        test_harness::collect::media_from_mp4(&file, test_harness::collect::CollectMode::Seekable)
            .expect("unpackage av-frag.mp4");

    assert_eq!(media.tracks.len(), 2, "Media must have 2 tracks");

    // Track order follows the moov: track 1 = AVC video, track 2 = AAC audio.
    let vid = &media.tracks[0];
    let aud = &media.tracks[1];
    assert_eq!(
        vid.track_id(),
        TrackId::new(1),
        "first track is video track_id=1"
    );
    assert_eq!(
        aud.track_id(),
        TrackId::new(2),
        "second track is audio track_id=2"
    );
    assert!(
        matches!(vid.config(), CodecConfig::Avc { .. }),
        "track 1 must be AVC"
    );
    assert!(
        matches!(aud.config(), CodecConfig::Aac { .. }),
        "track 2 must be AAC"
    );

    for t in &media.tracks {
        let want = expected[&t.track_id()];
        assert!(want > 0, "each track must carry samples");
        assert_eq!(
            t.samples.len(),
            want,
            "track {} sample count must equal the summed trun counts",
            t.track_id()
        );
    }

    // At least one video sample must be a sync sample (random-access point).
    assert!(
        vid.samples.iter().any(|s| s.flags.is_sync),
        "video track must contain a sync sample"
    );
}

#[test]
fn cmaf_package_reunpackage_preserves_structure() {
    let file = fixture();
    let media =
        test_harness::collect::media_from_mp4(&file, test_harness::collect::CollectMode::Seekable)
            .expect("unpackage");

    let repacked = crate::cmaf::package(&media).expect("package");

    let media2 = test_harness::collect::media_from_mp4(
        &repacked,
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("re-unpackage");

    assert_eq!(
        media.tracks.len(),
        media2.tracks.len(),
        "track count preserved through package → unpackage"
    );
    for (a, b) in media.tracks.iter().zip(&media2.tracks) {
        assert_eq!(a.track_id(), b.track_id(), "track_id preserved");
        assert_eq!(a.timescale(), b.timescale(), "timescale preserved");
        assert_eq!(
            a.samples.len(),
            b.samples.len(),
            "track {} sample count preserved",
            a.track_id()
        );
        for (i, (sa, sb)) in a.samples.iter().zip(&b.samples).enumerate() {
            assert_eq!(
                sa.data,
                sb.data,
                "track {} sample {i} AU bytes preserved",
                a.track_id()
            );
            assert_eq!(
                sa.timing.and_then(|t| t.duration()),
                sb.timing.and_then(|t| t.duration()),
                "track {} sample {i} duration preserved",
                a.track_id()
            );
            assert_eq!(
                sa.flags.is_sync,
                sb.flags.is_sync,
                "track {} sample {i} sync flag preserved",
                a.track_id()
            );
            assert_eq!(
                sa.composition_offset().expect("offset").expect("offset"),
                sb.composition_offset().expect("offset").expect("offset"),
                "track {} sample {i} composition offset preserved",
                a.track_id()
            );
        }
    }
}

#[test]
fn cmaf_package_is_byte_transparent_over_build_helpers() {
    let file = fixture();
    let media =
        test_harness::collect::media_from_mp4(&file, test_harness::collect::CollectMode::Seekable)
            .expect("unpackage");

    // Mux via the hub.
    let via_hub = crate::cmaf::package_seq(&media, 7).expect("package");

    // Build the equivalent output directly with the existing helpers.
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut expected = build_init_segment(&specs, media.movie_timescale).expect("init");
    let fragments: Vec<FragmentTrackData<'_>> = media
        .tracks
        .iter()
        .map(|t| {
            FragmentTrackData::new(
                t.spec.track_id,
                // CmafMuxStage anchors each fragment at the track's start_decode_time
                // (the demuxed tfdt), so the byte-transparent equivalent must too.
                t.start_decode_time,
                &t.samples,
            )
        })
        .collect();
    let media_seg = build_media_segment(7, &fragments).expect("media segment");
    expected.extend_from_slice(&media_seg);

    assert_eq!(
        via_hub, expected,
        "CmafMuxStage must be byte-identical to build_init_segment ++ build_media_segment"
    );

    // The output must itself re-parse as a valid movie + fragment.
    let find = |data: &[u8], fourcc: &[u8; 4]| -> Vec<u8> {
        let mut o = 0usize;
        while o + 8 <= data.len() {
            let sz = u32::from_be_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]) as usize;
            if sz < 8 {
                break;
            }
            if &data[o + 4..o + 8] == fourcc {
                return data[o..o + sz].to_vec();
            }
            o += sz;
        }
        panic!("box {:?} not found", core::str::from_utf8(fourcc).unwrap());
    };
    let moov = find(&via_hub, b"moov");
    MovieBox::parse_with(&moov, &test_harness::isobmff_limits()).expect("packaged moov re-parses");
    let moof = find(&via_hub, b"moof");
    MovieFragmentBox::parse_body_budgeted(&moof[8..], &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("packaged moof re-parses");
}

/// A `Media` with no tracks is rejected by the packagers.
#[test]
fn empty_media_rejected() {
    let media = Media::new(vec![], timescale(1000));
    assert!(
        matches!(
            crate::cmaf::package(&media),
            Err(transmux::error::Error::InvalidInput(..))
        ),
        "empty Media must not package"
    );
}
