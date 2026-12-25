//! A `moof` that carries many track fragments for one track is resolved once
//! for that track, not once per track fragment.

use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};
use test_harness::growth::assert_linear;

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";
const TRAFS: usize = 2_000;
const UNDECLARED_TRAFS: usize = 2_000;
const DISTINCT_TRAFS: usize = 2_000;
const GROWTH_START: usize = 500;
const TFHD_DEFAULT_BASE_IS_MOOF: u32 = 0x02_0000;
const UNDECLARED_TRACK: u32 = 0xDEAD;

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(8 + body.len())
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn with_many_trafs(original: &[u8], count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for item in BoxIter::new(original).filter_map(Result::ok) {
        if item.four_cc() != *b"moof" {
            out.extend_from_slice(item.bytes);
            continue;
        }
        let track = BoxIter::new(item.body)
            .filter_map(Result::ok)
            .find(|child| child.four_cc() == *b"traf")
            .and_then(|traf| {
                BoxIter::new(traf.body)
                    .filter_map(Result::ok)
                    .find(|child| child.four_cc() == *b"tfhd")
                    .map(|tfhd| u32::from_be_bytes(tfhd.body[4..8].try_into().expect("track")))
            })
            .expect("a traf with a tfhd");
        let mut tfhd = TFHD_DEFAULT_BASE_IS_MOOF.to_be_bytes().to_vec();
        tfhd.extend_from_slice(&track.to_be_bytes());
        let traf = boxed(b"traf", &boxed(b"tfhd", &tfhd));
        let mfhd = BoxIter::new(item.body)
            .filter_map(Result::ok)
            .find(|child| child.four_cc() == *b"mfhd")
            .expect("an mfhd")
            .bytes
            .to_vec();
        let mut body = mfhd;
        for _ in 0..count {
            body.extend_from_slice(&traf);
        }
        out.extend_from_slice(&boxed(b"moof", &body));
    }
    out
}

fn with_undeclared_trafs(original: &[u8], count: usize, distinct: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut replaced = false;
    for item in BoxIter::new(original).filter_map(Result::ok) {
        if item.four_cc() != *b"moof" || replaced {
            if item.four_cc() != *b"moof" {
                out.extend_from_slice(item.bytes);
            }
            continue;
        }
        replaced = true;
        let mfhd = BoxIter::new(item.body)
            .filter_map(Result::ok)
            .find(|child| child.four_cc() == *b"mfhd")
            .expect("an mfhd")
            .bytes
            .to_vec();
        let mut body = mfhd;
        for index in 0..count {
            let mut tfhd = TFHD_DEFAULT_BASE_IS_MOOF.to_be_bytes().to_vec();
            let track = if distinct {
                u32::try_from(index)
                    .expect("track id")
                    .saturating_add(0xDEAD_0000)
            } else {
                UNDECLARED_TRACK
            };
            tfhd.extend_from_slice(&track.to_be_bytes());
            body.extend_from_slice(&boxed(b"traf", &boxed(b"tfhd", &tfhd)));
        }
        out.extend_from_slice(&boxed(b"moof", &body));
    }
    out
}

fn drive(bytes: &[u8]) -> Vec<broadcast_core::damage::Damage> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let mut damage = Vec::new();
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Damage(report) => damage.push(report),
            Step::Done => break,
            _ => {}
        }
    }
    damage
}

#[test]
fn repeated_undeclared_track_fragments_report_once() {
    let bytes = with_undeclared_trafs(&test_fixtures::read(FIXTURE), UNDECLARED_TRAFS, false);
    let damage = drive(&bytes);
    let undeclared = damage
        .iter()
        .filter(|report| report.what() == "undeclared-track")
        .count();
    assert_eq!(
        undeclared, 1,
        "one report for the track, not {undeclared} reports"
    );
}

#[test]
fn many_distinct_undeclared_tracks_do_not_make_warning_drain_quadratic() {
    let bytes = with_undeclared_trafs(&test_fixtures::read(FIXTURE), DISTINCT_TRAFS, true);
    let damage = drive(&bytes);
    let undeclared = damage
        .iter()
        .filter(|report| report.what() == "undeclared-track")
        .count();
    assert_eq!(undeclared, DISTINCT_TRAFS, "one report per track id");
}

#[test]
fn a_moof_of_many_track_fragments_is_not_resolved_once_per_fragment() {
    let bytes = with_many_trafs(&test_fixtures::read(FIXTURE), TRAFS);
    let damage = drive(&bytes);
    let repeated = damage
        .iter()
        .filter(|report| report.what() == "repeated-track-fragment")
        .count();
    assert_eq!(
        repeated, 1,
        "one report for the track, not one per fragment: {damage:?}"
    );
}

#[test]
fn repeated_track_fragments_read_in_linear_work() {
    assert_linear(
        "one moof of n track fragments for one declared track",
        GROWTH_START,
        |count| with_many_trafs(&test_fixtures::read(FIXTURE), count),
        |bytes| {
            drive(&bytes);
        },
    );
}

#[test]
fn repeated_undeclared_track_fragments_read_in_linear_work() {
    assert_linear(
        "one moof of n track fragments for one undeclared track",
        GROWTH_START,
        |count| with_undeclared_trafs(&test_fixtures::read(FIXTURE), count, false),
        |bytes| {
            drive(&bytes);
        },
    );
}

#[test]
fn distinct_undeclared_track_fragments_read_in_linear_work() {
    assert_linear(
        "one moof of n track fragments for n undeclared tracks",
        GROWTH_START,
        |count| with_undeclared_trafs(&test_fixtures::read(FIXTURE), count, true),
        |bytes| {
            drive(&bytes);
        },
    );
}
