//! `segment_track_spans` states where a track of a media segment starts and how long it lasts the
//! way the reader that plays the same bytes does, also when a `moof` carries two `traf` for the
//! track.

use isobmff::track_select::segment_track_spans;
use isobmff::{Reader, ReaderConfig, SampleOrder, Step};

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";

fn played_span(bytes: &[u8]) -> (u64, u64, u64) {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = Reader::new(config);
    let mut first = None;
    let mut shown = i64::MAX;
    let mut end = 0;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let stop = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..stop).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Sample(sample) => {
                first.get_or_insert(sample.decode_time);
                shown = shown.min(sample.decode_time as i64 + i64::from(sample.composition_offset));
                end = sample.decode_time + u64::from(sample.duration);
            }
            Step::Done => break,
            _ => {}
        }
    }
    let first = first.expect("samples");
    (first, end - first, shown as u64)
}

fn spans(bytes: &[u8]) -> Vec<(u32, u64, u64)> {
    segment_track_spans(bytes, &test_harness::isobmff_limits())
        .expect("spans")
        .into_iter()
        .map(|(track, span)| (track.value(), span.start, span.duration))
        .collect()
}

#[test]
fn a_track_starts_and_lasts_as_the_reader_plays_it() {
    let original = test_fixtures::read(FIXTURE);
    let (start, duration, _) = played_span(&original);
    let [(_, got_start, got_duration)] = spans(&original)[..] else {
        panic!("one track");
    };
    assert_eq!((got_start, got_duration), (start, duration));
    assert!(duration > 0);
}

#[test]
fn two_track_fragments_for_one_track_are_one_span() {
    let original = test_fixtures::read(FIXTURE);
    let split = crate::frag_two_trafs::split_in_two(&original);
    assert_eq!(spans(&split), spans(&original));
}

#[test]
fn a_track_is_shown_from_its_earliest_picture() {
    let original = test_fixtures::read(FIXTURE);
    let (start, _, shown) = played_span(&original);
    let spans = segment_track_spans(&original, &test_harness::isobmff_limits()).expect("spans");
    assert_eq!(spans[0].1.shown, shown);
    assert!(
        shown > start,
        "the fixture reorders pictures: {shown} against {start}"
    );
}
