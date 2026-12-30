//! A file carrying many top-level `sidx` boxes must not make the reader keep
//! one seen-offset or seen-time entry per box.

use isobmff::{BoxIter, Limits, Reader, ReaderConfig, SampleOrder, Step};
use test_harness::growth::assert_linear;

#[global_allocator]
static ALLOC: test_alloc::ThreadPeak = test_alloc::ThreadPeak::new();

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";
const SMALL: usize = 80_000;
const LARGE: usize = 320_000;
const SEEN_SET_ALLOWANCE: usize = 1 << 16;
const GROWTH_START: usize = 20_000;

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(8 + body.len())
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn full_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut inner = vec![0u8; 4];
    inner.extend_from_slice(body);
    boxed(kind, &inner)
}

fn with_sidx(original: &[u8], count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for item in BoxIter::new(original).filter_map(Result::ok) {
        out.extend_from_slice(item.bytes);
        if item.four_cc() != *b"moov" {
            continue;
        }
        let mut indexes = Vec::new();
        for index in 0..u32::try_from(count).expect("count") {
            let mut sidx = 1u32.to_be_bytes().to_vec();
            sidx.extend_from_slice(&1000u32.to_be_bytes());
            sidx.extend_from_slice(&index.to_be_bytes());
            sidx.extend_from_slice(&0u32.to_be_bytes());
            sidx.extend_from_slice(&0u16.to_be_bytes());
            sidx.extend_from_slice(&0u16.to_be_bytes());
            indexes.extend_from_slice(&full_box(b"sidx", &sidx));
        }
        out.extend_from_slice(&indexes);
    }
    out
}

fn read(bytes: &[u8]) -> usize {
    let config = ReaderConfig::new(Limits::for_profile(broadcast_core::Profile::Server))
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let mut damage = 0;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Damage(_) => damage += 1,
            Step::Done => return damage,
            _ => {}
        }
    }
}

#[test]
fn many_sidx_boxes_keep_the_reader_work_bounded() {
    let original = test_fixtures::read(FIXTURE);
    let small = with_sidx(&original, SMALL);
    let large = with_sidx(&original, LARGE);
    let (small_peak, _) = test_alloc::ThreadPeak::peak_during(|| read(&small));
    let (large_peak, _) = test_alloc::ThreadPeak::peak_during(|| read(&large));
    assert!(
        large_peak < small_peak.saturating_add(SEEN_SET_ALLOWANCE),
        "{SMALL} sidx boxes peaked at {small_peak} bytes, {LARGE} at {large_peak}"
    );
}

#[test]
fn many_sidx_boxes_read_in_linear_work() {
    assert_linear(
        "reading n top-level sidx boxes",
        GROWTH_START,
        |count| with_sidx(&test_fixtures::read(FIXTURE), count),
        |bytes| {
            read(&bytes);
        },
    );
}
