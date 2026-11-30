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
    let mut reader = FileReader::new(file, ReaderConfig::default()).expect("reader");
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
/// of 0. Each is reported dropped at its `trak` and the read finishes.
#[test]
fn a_zero_media_timescale_track_is_dropped_not_the_movie() {
    for (file, traks) in [
        ("published/isobmff/compact-no-code-fec-1.iso3", &[136][..]),
        ("published/isobmff/compact-no-code-fec-2.iso3", &[136][..]),
        (
            "published/isobmff/mbms-fec.iso3",
            &[136, 28_581, 53_018][..],
        ),
    ] {
        let Some(read) = read(file) else {
            return;
        };
        assert!(read.tracks.is_empty(), "{file}: {:?}", read.tracks);
        let dropped: Vec<_> = read
            .damages
            .iter()
            .filter(|damage| damage.kind() == broadcast_core::damage::DamageKind::TrackDropped)
            .filter_map(|damage| damage.location().byte_range().map(|range| range.start()))
            .collect();
        assert_eq!(dropped, traks, "{file}: {:?}", read.damages);
    }
}
