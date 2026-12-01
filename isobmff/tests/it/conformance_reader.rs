//! Reader regressions on files of MPEG's file-format conformance suite
//! (issue #4315), read in place through `test_fixtures::conformance` and
//! skipped loudly when the suite is not checked out.

use std::collections::BTreeMap;
use std::fs::File;

use broadcast_core::damage::Damage;
use isobmff::ReaderConfig;
use isobmff::driver::{DriverStep, FileReader};

const WHO: &str = "isobmff conformance_reader";
const FEATURES_DIR: &str = "data/file_features";

/// What one best-effort read of a suite file delivered.
#[derive(Debug, Default)]
struct Read {
    tracks: Vec<u32>,
    /// Per track: sample count and total sample bytes.
    samples: BTreeMap<u32, (u32, u64)>,
    damages: Vec<Damage>,
}

/// Read one suite file best-effort; `None` when the suite is absent.
fn read(relative: &str) -> Option<Read> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(FEATURES_DIR).join(relative);
    let file = File::open(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let mut reader =
        FileReader::new(file, ReaderConfig::new(test_harness::isobmff_limits())).expect("reader");
    let mut out = Read::default();
    loop {
        match reader.step() {
            Ok(DriverStep::Tracks(tracks)) => {
                out.tracks = tracks.iter().map(|track| track.track_id.value()).collect();
            }
            Ok(DriverStep::Sample(sample)) => {
                let slot = out.samples.entry(sample.track.value()).or_default();
                slot.0 += 1;
                slot.1 += u64::from(sample.size);
            }
            Ok(DriverStep::Damage(damage)) => out.damages.push(damage),
            Ok(DriverStep::Done) => break,
            Ok(_) => {}
            Err(err) => panic!("{relative}: the read failed: {err}"),
        }
    }
    Some(out)
}

/// Issue #4303: each `moof` of `10_fragments.mp4` addresses the `mdat` before
/// it through an absolute `base_data_offset`, the last one ending the file.
#[test]
fn ten_fragments_reads_without_damage() {
    let Some(read) = read("published/isobmff/10_fragments.mp4") else {
        return;
    };
    assert!(read.damages.is_empty(), "no damage: {:?}", read.damages);
    assert_eq!(read.samples.get(&201), Some(&(250, 146_631)), "video");
    assert_eq!(read.samples.get(&101), Some(&(218, 46_915)), "audio");
}

/// Issue #4302: every hint track of the FEC files states an `mdhd` timescale
/// of 0. The box layer carries it; the reader drops each such track, reported
/// at its `stbl` with its track id, and the read finishes.
#[test]
fn a_zero_media_timescale_track_is_dropped_not_the_movie() {
    for (file, dropped) in [
        (
            "published/isobmff/compact-no-code-fec-1.iso3",
            &[(1, 381)][..],
        ),
        (
            "published/isobmff/compact-no-code-fec-2.iso3",
            &[(1, 381)][..],
        ),
        (
            "published/isobmff/mbms-fec.iso3",
            &[(1, 381), (2, 28_826), (3, 53_263)][..],
        ),
    ] {
        let Some(read) = read(file) else {
            return;
        };
        assert!(read.tracks.is_empty(), "{file}: {:?}", read.tracks);
        let found: Vec<_> = read
            .damages
            .iter()
            .filter(|damage| damage.kind() == broadcast_core::damage::DamageKind::TrackDropped)
            .filter_map(|damage| {
                Some((
                    damage.location().track()?,
                    damage.location().byte_range()?.start(),
                ))
            })
            .collect();
        assert_eq!(found, dropped, "{file}: {:?}", read.damages);
    }
}

/// Issue #4301: these tracks name their data in other files through `url `
/// entries without the self-contained flag. Each is reported once at its
/// `dref` and its samples are yielded, none read from this file.
#[test]
fn external_data_references_are_reported_not_resolved_here() {
    for (file, expected) in [
        (
            "published/isobmff/02_dref_edts_img.mp4",
            &[(201, 1_286), (101, 1_841)][..],
        ),
        ("published/isobmff/04_bifs_video.mp4", &[(3, 1_302)][..]),
        ("published/isobmff/a6_tone_multifile.mp4", &[(1, 382)][..]),
    ] {
        let Some(read) = read(file) else {
            return;
        };
        let external: Vec<_> = read
            .damages
            .iter()
            .filter(|damage| damage.what() == "external-data-reference")
            .filter_map(|damage| {
                Some((
                    damage.location().track()?,
                    damage.location().byte_range()?.start(),
                ))
            })
            .collect();
        assert_eq!(external, expected, "{file}: {:?}", read.damages);
        assert_eq!(
            read.damages.len(),
            expected.len(),
            "{file}: nothing else: {:?}",
            read.damages
        );
        for (track, _) in expected {
            assert!(read.samples.contains_key(track), "{file}: track {track}");
        }
    }
}

/// Issue #4300: protected tracks with `seig` key rotation (`sbgp`/`sgpd` in
/// `stbl` or `traf`) are read, every sample delivered, none dropped.
#[test]
fn key_rotation_tracks_are_read_not_dropped() {
    for (file, samples) in [
        ("published/isobmff/18_pssh_v2.mp4", 750),
        ("under_consideration/cenc/video_cenc_roll.mp4", 50),
        ("under_consideration/cenc/video_cenc_roll_frag1s.mp4", 50),
        ("under_consideration/cenc/video_cbcs_const_iv_roll.mp4", 50),
        (
            "under_consideration/cenc/video_cbcs_const_iv_roll_frag1s.mp4",
            50,
        ),
    ] {
        let Some(read) = read(file) else {
            return;
        };
        assert!(read.damages.is_empty(), "{file}: {:?}", read.damages);
        assert_eq!(read.tracks, [1], "{file}");
        assert_eq!(
            read.samples.get(&1).map(|(count, _)| *count),
            Some(samples),
            "{file}"
        );
    }
}

/// Issue #4300 on `FX-VY-9436R.3_qhd.mp4`: its fragments' `seig` groups no
/// longer end the read. Five of its fragments state runs that end 20 bytes
/// past their `mdat` (`base_data_offset` 5671 + `data_offset` 20 + 512932
/// bytes of samples = 518623, past the payload's end at 518603) and are
/// reported, not read; that is the file's own fault, not key rotation.
#[test]
fn fragment_key_rotation_no_longer_ends_the_read() {
    let Some(read) = read("published/isobmff/FX-VY-9436R.3_qhd.mp4") else {
        return;
    };
    assert!(read.samples.get(&1).is_some_and(|(count, _)| *count > 0));
    let malformed: Vec<_> = read
        .damages
        .iter()
        .filter(|damage| damage.what() == "malformed-fragment")
        .filter_map(|damage| damage.location().byte_range().map(|range| range.start()))
        .collect();
    assert_eq!(
        malformed,
        [1_069, 518_603, 5_566_407, 11_114_560, 15_517_111]
    );
}
