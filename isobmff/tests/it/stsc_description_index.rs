//! A track whose `stsc` names a sample description that does not exist is
//! reported, and kept when it has one description to mean (ISO/IEC 14496-12:2026
//! §8.7.4); strict mode refuses it.

use isobmff::{BoxIter, Mode, Reader, ReaderConfig, Step};

const FIXTURE: &str = "mp4/progressive/av-prog.mp4";
const ENTRY_LEN: usize = 12;
const INDEX_OFFSET: usize = 8;
const COUNT_OFFSET: usize = 4;
const STSC_HEADER: usize = 8;

fn stsc_boxes(bytes: &[u8]) -> Vec<usize> {
    fn walk(bytes: &[u8], base: usize, out: &mut Vec<usize>) {
        for item in BoxIter::new(bytes).filter_map(Result::ok) {
            match item.four_cc() {
                kind if kind == *b"stsc" => out.push(base + item.start),
                kind if [*b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl"].contains(&kind) => {
                    walk(item.body, base + item.start + 8, out);
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(bytes, 0, &mut out);
    out
}

fn with_stsc_index(bytes: &[u8], track: usize, index: u32) -> Vec<u8> {
    let mut patched = bytes.to_vec();
    let at = stsc_boxes(bytes)[track];
    let count = u32::from_be_bytes(
        patched[at + 8 + COUNT_OFFSET..at + 8 + COUNT_OFFSET + 4]
            .try_into()
            .expect("count"),
    );
    for entry in 0..count as usize {
        let start = at + STSC_HEADER + 8 + entry * ENTRY_LEN + INDEX_OFFSET;
        patched[start..start + 4].copy_from_slice(&index.to_be_bytes());
    }
    patched
}

struct Read {
    samples: Vec<u32>,
    damage: Vec<broadcast_core::damage::Damage>,
}

fn read(bytes: &[u8], mode: Mode) -> Result<Read, isobmff::Error> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_mode(mode);
    let mut reader = Reader::new(config);
    let mut out = Read {
        samples: Vec::new(),
        damage: Vec::new(),
    };
    loop {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))?;
            }
            Step::Sample(sample) => out.samples.push(sample.track.value()),
            Step::Damage(damage) => out.damage.push(damage),
            Step::Done => return Ok(out),
            _ => {}
        }
    }
}

fn count(read: &Read, track: u32) -> usize {
    read.samples.iter().filter(|id| **id == track).count()
}

#[test]
fn a_description_index_that_names_nothing_is_reported_and_the_track_kept() {
    let original = test_fixtures::read(FIXTURE);
    let clean = read(&original, Mode::Permissive).expect("clean");
    for broken in [0u32, 9] {
        let bytes = with_stsc_index(&original, 0, broken);
        let got = read(&bytes, Mode::Permissive).expect("best effort");
        assert!(
            got.damage
                .iter()
                .any(|damage| damage.fourcc() == Some(*b"stsc")),
            "index {broken}: reported, got {:?}",
            got.damage
        );
        for track in [1, 2] {
            assert_eq!(
                count(&got, track),
                count(&clean, track),
                "index {broken}: track {track}"
            );
        }
    }
}

#[test]
fn strict_mode_refuses_a_description_index_that_names_nothing() {
    let original = test_fixtures::read(FIXTURE);
    for broken in [0u32, 9] {
        let bytes = with_stsc_index(&original, 0, broken);
        assert!(read(&bytes, Mode::Strict).is_err(), "index {broken}");
    }
}

/// `isobmff_whole_file` crash-722066ff: a progressive track whose `stsc` names
/// a description far past its `stsd`. The strict read refuses it, where it read
/// it and the writer's output (one `stsd` entry) then failed the same read.
#[test]
fn whole_file_crash_722066ff_is_refused_in_strict_mode() {
    let bytes = test_fixtures::read(
        "../fuzz/corpus/isobmff_whole_file/regress-4704-stsc-description-past-stsd",
    );
    assert!(read(&bytes, Mode::Strict).is_err());
}

/// A sample entry stated with `size == 0` is checked as the explicit entry it
/// is written back as: a known four-CC whose body does not parse is refused in
/// strict mode and reported otherwise, so a rewrite cannot turn a read file
/// into one the strict reader refuses (#4704, #4716).
#[test]
fn size_zero_sample_entries_are_judged_as_they_are_written_back() {
    for name in [
        "regress-4704-size0-sample-entry",
        "regress-4716-unknown-edts-child",
    ] {
        let bytes = test_fixtures::read(&format!("../fuzz/corpus/isobmff_whole_file/{name}"));
        assert!(read(&bytes, Mode::Strict).is_err(), "{name}");
        assert!(read(&bytes, Mode::Permissive).is_ok(), "{name}");
    }
}
