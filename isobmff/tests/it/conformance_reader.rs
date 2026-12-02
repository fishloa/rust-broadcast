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
                    damage.location().track()?.value(),
                    damage.location().byte_range()?.offset(),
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
                    damage.location().track()?.value(),
                    damage.location().byte_range()?.offset(),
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
        .filter_map(|damage| damage.location().byte_range().map(|range| range.offset()))
        .collect();
    assert_eq!(
        malformed,
        [1_069, 518_603, 5_566_407, 11_114_560, 15_517_111]
    );
}

const MKEY_KID_A: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7e,
];
const MKEY_KID_B: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7f,
];

/// Every sample of a multi-key suite file with its `seig` group and keyed
/// `senc` entry.
fn mkey_samples(relative: &str) -> Option<Vec<isobmff::sample_table::SampleRef>> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(FEATURES_DIR).join(relative);
    let file = File::open(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let mut reader =
        FileReader::new(file, ReaderConfig::new(test_harness::isobmff_limits())).expect("reader");
    let mut samples = Vec::new();
    loop {
        match reader.step().expect("step") {
            DriverStep::Sample(sample) => samples.push(sample),
            DriverStep::Damage(damage) => panic!("{relative}: damage {damage:?}"),
            DriverStep::Done => return Some(samples),
            _ => {}
        }
    }
}

/// Issue #4318 item 1: `video_cenc_mkey_base.mp4` carries a two-key `seig`
/// entry and a version 1 `senc` whose every sample lists one IV per key and
/// keyed subsamples; the suite's own dump gives the first sample's two IVs
/// (both ending 39ED), ten subsamples and their key indices and sizes.
#[test]
fn multi_key_cenc_samples_carry_keyed_ivs_and_subsamples() {
    let Some(samples) = mkey_samples("under_consideration/cenc/video_cenc_mkey_base.mp4") else {
        return;
    };
    assert_eq!(samples.len(), 50);
    let group = samples[0].encryption_group.as_ref().expect("a seig group");
    assert!(group.is_multi_key());
    let kids: Vec<_> = group.keys().iter().map(|key| *key.kid()).collect();
    assert_eq!(kids, [MKEY_KID_A, MKEY_KID_B]);
    assert!(
        group
            .keys()
            .iter()
            .all(|key| key.per_sample_iv_size() == 16)
    );
    let aux = samples[0].aux.as_ref().expect("aux");
    assert!(aux.initialization_vector.is_empty() && aux.subsamples.is_empty());
    let info = aux.multi_key.as_ref().expect("keyed entry");
    let ivs: Vec<_> = info
        .ivs
        .iter()
        .map(|iv| (iv.key_index, iv.initialization_vector.last().copied()))
        .collect();
    assert_eq!(ivs, [(1, Some(0xED)), (2, Some(0xED))]);
    let subs: Vec<_> = info
        .subsamples
        .iter()
        .map(|sub| {
            (
                sub.key_index,
                sub.bytes_of_clear_data,
                sub.bytes_of_protected_data,
            )
        })
        .collect();
    assert_eq!(
        subs,
        [
            (1, 185, 16),
            (2, 18, 64),
            (1, 16, 48),
            (2, 19, 208),
            (1, 16, 720),
            (2, 25, 64),
            (1, 13, 208),
            (2, 18, 3136),
            (1, 24, 432),
            (0, 22, 0),
        ]
    );
    let second = samples[1]
        .aux
        .as_ref()
        .and_then(|aux| aux.multi_key.as_ref());
    assert_eq!(
        second.map(|info| info.ivs[1].initialization_vector.last().copied()),
        Some(Some(0xC6))
    );
}

/// The constant-IV form: `video_cbcs_mkey_const_iv_subs.mp4`'s entry keys
/// carry their constant IV, and its `senc` entries list no IVs.
#[test]
fn multi_key_cbcs_const_iv_entries_list_no_ivs() {
    let Some(samples) = mkey_samples("under_consideration/cenc/video_cbcs_mkey_const_iv_subs.mp4")
    else {
        return;
    };
    assert_eq!(samples.len(), 50);
    let group = samples[0].encryption_group.as_ref().expect("a seig group");
    assert!(group.is_multi_key());
    assert_eq!((group.crypt_byte_block(), group.skip_byte_block()), (1, 9));
    for key in group.keys() {
        assert_eq!(key.per_sample_iv_size(), 0);
        assert_eq!(key.constant_iv().map(<[u8]>::len), Some(16));
    }
    let info = samples[0]
        .aux
        .as_ref()
        .and_then(|aux| aux.multi_key.as_ref())
        .expect("keyed entry");
    assert!(info.ivs.is_empty());
    assert_eq!(info.subsamples.len(), 7);
    assert_eq!(info.subsamples[0].key_index, 1);
}

fn damage_regression(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("../fuzz/corpus/isobmff_damage/{name}"))
}

fn read_best_effort(bytes: &[u8]) -> (Vec<isobmff::sample_table::SampleRef>, Vec<Damage>) {
    use isobmff::reader::{Reader, Step};
    let config =
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(bytes.len() as u64));
    let mut reader = Reader::new(config);
    let (mut samples, mut damages) = (Vec::new(), Vec::new());
    loop {
        match reader.step().expect("best effort never refuses") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Sample(sample) => samples.push(sample),
            Step::Damage(damage) => damages.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    (samples, damages)
}

/// #4554: a `dref` entry too short to hold its flags was read as another
/// file, which lifted the file's length from the whole track, so samples of
/// this file were yielded beyond the input. No sample of this file may lie
/// outside it, and the entry is reported.
#[test]
fn a_short_dref_entry_never_yields_a_sample_beyond_the_input() {
    let bytes = damage_regression("regress-4554-short-dref-entry-external-samples");
    let (samples, damages) = read_best_effort(&bytes);
    for sample in &samples {
        assert_eq!(
            sample.location,
            isobmff::sample_table::SampleLocation::ThisFile,
            "an entry that states no other file is this file"
        );
        assert!(
            sample.offset + u64::from(sample.size) <= bytes.len() as u64,
            "{sample:?} lies outside the {}-byte input",
            bytes.len()
        );
    }
    assert!(
        damages
            .iter()
            .any(|damage| damage.what() == "unknown-data-reference"),
        "{damages:?}"
    );
}

/// #4554: a `senc` the crate cannot read (the override flag) in a fragment of
/// a protected track drops that fragment with a report; it does not end the
/// read.
#[test]
fn an_unreadable_senc_in_a_fragment_is_damage_not_a_refusal() {
    let bytes = damage_regression("regress-4554-senc-override-in-fragment");
    let (samples, damages) = read_best_effort(&bytes);
    assert!(!samples.is_empty());
    assert!(!damages.is_empty());
}

fn read_patched(bytes: Vec<u8>, mode: isobmff::Mode) -> Result<Read, Box<dyn std::error::Error>> {
    let config = ReaderConfig::new(test_harness::isobmff_limits()).with_mode(mode);
    let mut reader = FileReader::new(std::io::Cursor::new(bytes), config)?;
    let mut out = Read::default();
    loop {
        match reader.step()? {
            DriverStep::Sample(sample) => {
                out.samples.entry(sample.track.value()).or_default().0 += 1;
            }
            DriverStep::Damage(damage) => out.damages.push(damage),
            DriverStep::Done => return Ok(out),
            _ => {}
        }
    }
}

fn type_at(bytes: &[u8], fourcc: &[u8; 4], from: usize) -> usize {
    from + bytes[from..]
        .windows(4)
        .position(|w| w == fourcc)
        .expect("box")
        - 4
}

fn grow(bytes: &mut [u8], at: usize) {
    let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("size")) + 1;
    bytes[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

/// A progressive multi-key `senc` one byte longer than either key index width
/// explains: best effort reads it at 16 bits, delivers every sample and reports
/// `key-index-width-unsettled`; strict mode refuses the file.
#[test]
fn a_progressive_multi_key_senc_that_fits_no_key_index_width_is_reported_or_refused() {
    let Some(root) = test_fixtures::conformance(WHO) else {
        return;
    };
    let path = root
        .join(FEATURES_DIR)
        .join("under_consideration/cenc/video_cenc_mkey_base.mp4");
    let mut bytes = std::fs::read(&path).expect("read");
    let moov = type_at(&bytes, b"moov", 0);
    let trak = type_at(&bytes, b"trak", moov);
    let senc = type_at(&bytes, b"senc", trak);
    let end = senc + u32::from_be_bytes(bytes[senc..senc + 4].try_into().expect("size")) as usize;
    bytes.insert(end, 0);
    for at in [moov, trak, senc] {
        grow(&mut bytes, at);
    }

    let read = read_patched(bytes.clone(), isobmff::Mode::Permissive).expect("best effort");
    assert_eq!(read.samples.get(&1).map(|s| s.0), Some(50));
    let unsettled: Vec<_> = read
        .damages
        .iter()
        .filter(|damage| format!("{damage}").contains("key-index-width-unsettled"))
        .collect();
    assert_eq!(unsettled.len(), 1, "{:?}", read.damages);
    assert!(read_patched(bytes, isobmff::Mode::Strict).is_err());
}
