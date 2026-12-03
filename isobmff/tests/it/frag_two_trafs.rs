//! A `moof` that carries two `traf` for one track: the samples of both are
//! delivered once, in order, and a rewrite writes each `traf` with its own
//! samples (#4715).

use broadcast_core::Serialize;
use isobmff::movie_fragment::{MoofChild, MovieFragmentBox};
use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";
const HEADER_LEN: usize = 8;
const ZERO_BUDGET: usize = 1 << 20;

pub(crate) fn split_in_two(original: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in BoxIter::new(original).filter_map(Result::ok) {
        if item.four_cc() != *b"moof" {
            out.extend_from_slice(item.bytes);
            continue;
        }
        let mut moof =
            MovieFragmentBox::parse_body_budgeted(&item.bytes[HEADER_LEN..], &mut { ZERO_BUDGET })
                .expect("moof");
        let first = moof.traf[0].clone();
        let mut second = first.clone();
        let samples = &first.trun[0].samples;
        let half = samples.len() / 2;
        assert!(half > 0, "needs several samples");
        let head: Vec<_> = samples[..half].to_vec();
        let tail: Vec<_> = samples[half..].to_vec();
        let head_bytes: u32 = head.iter().map(|s| s.sample_size.expect("sizes")).sum();
        moof.traf[0].trun[0].samples = head;
        moof.traf[0].trun[0].first_sample_flags = first.trun[0].first_sample_flags;
        second.trun[0].samples = tail;
        second.trun[0].first_sample_flags = None;
        second.tfdt = None;
        let base = first.trun[0].data_offset.expect("a data offset");
        moof.traf.push(second);
        if !moof.order.is_empty() {
            moof.order.push(MoofChild::Traf(1));
        }
        let extra = i32::try_from(moof.serialized_len()).expect("size")
            - i32::try_from(item.bytes.len()).expect("size");
        moof.traf[0].trun[0].data_offset = Some(base + extra);
        moof.traf[1].trun[0].data_offset =
            Some(base + extra + i32::try_from(head_bytes).expect("bytes"));
        let mut bytes = vec![0u8; moof.serialized_len()];
        moof.serialize_into(&mut bytes).expect("serialise");
        out.extend_from_slice(&bytes);
    }
    out
}

fn play(bytes: &[u8]) -> (Vec<(u32, u64)>, Vec<broadcast_core::damage::Damage>) {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = Reader::new(config);
    let mut samples = Vec::new();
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
            Step::Sample(sample) => samples.push((sample.index, sample.decode_time)),
            Step::Damage(report) => damage.push(report),
            Step::Done => return (samples, damage),
            _ => {}
        }
    }
}

#[test]
fn two_track_fragments_for_one_track_deliver_each_sample_once() {
    let original = test_fixtures::read(FIXTURE);
    let split = split_in_two(&original);
    let (expected, _) = play(&original);
    let (got, damage) = play(&split);
    assert_eq!(got, expected, "{damage:?}");
}
