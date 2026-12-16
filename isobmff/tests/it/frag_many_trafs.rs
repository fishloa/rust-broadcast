//! A `moof` that carries many track fragments for one track is resolved once
//! for that track, not once per track fragment.

use std::time::{Duration, Instant};

use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";
const TRAFS: usize = 40_000;
const UNDECLARED_TRAFS: usize = 160_000;
const DISTINCT_TRAFS: usize = 320_000;
const WALL_BOUND: Duration = Duration::from_secs(5);
const UNDECLARED_WALL_BOUND: Duration = Duration::from_secs(10);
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

fn with_many_trafs(original: &[u8]) -> Vec<u8> {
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
        for _ in 0..TRAFS {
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

fn drive(bytes: &[u8]) -> (Vec<broadcast_core::damage::Damage>, Duration) {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let started = Instant::now();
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
    (damage, started.elapsed())
}

#[test]
fn repeated_undeclared_track_fragments_report_once() {
    let bytes = with_undeclared_trafs(&test_fixtures::read(FIXTURE), UNDECLARED_TRAFS, false);
    let (damage, took) = drive(&bytes);
    assert!(
        took < UNDECLARED_WALL_BOUND,
        "{UNDECLARED_TRAFS} undeclared trafs took {took:?}"
    );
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
    let (damage, took) = drive(&bytes);
    assert!(
        took < UNDECLARED_WALL_BOUND,
        "{DISTINCT_TRAFS} distinct undeclared trafs took {took:?}"
    );
    let undeclared = damage
        .iter()
        .filter(|report| report.what() == "undeclared-track")
        .count();
    assert_eq!(undeclared, DISTINCT_TRAFS, "one report per track id");
}

#[test]
fn a_moof_of_many_track_fragments_is_not_resolved_once_per_fragment() {
    let bytes = with_many_trafs(&test_fixtures::read(FIXTURE));
    let (damage, took) = drive(&bytes);
    assert!(took < WALL_BOUND, "{TRAFS} track fragments took {took:?}");
    let repeated = damage
        .iter()
        .filter(|report| report.what() == "repeated-track-fragment")
        .count();
    assert_eq!(
        repeated, 1,
        "one report for the track, not one per fragment: {damage:?}"
    );
}
