//! The reader must not deep-copy a fragment's layout on its way to the
//! caller: those allocations are per fragment, not per file.

use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const FIXTURE: &str = "mp4/frag/h264-high.frag.mp4";
const FRAGMENTS: usize = 128;
const ALLOCATIONS_PER_FRAGMENT: usize = 28;

fn many_fragments(original: &[u8], count: usize) -> Vec<u8> {
    let mut head = Vec::new();
    let mut fragment = Vec::new();
    let mut seen_pair = false;
    for item in BoxIter::new(original).filter_map(Result::ok) {
        match item.four_cc() {
            kind if kind == *b"moof" && !seen_pair => {
                fragment.extend_from_slice(item.bytes);
            }
            kind if kind == *b"mdat" && !fragment.is_empty() => {
                fragment.extend_from_slice(item.bytes);
                seen_pair = true;
            }
            _ if !seen_pair => head.extend_from_slice(item.bytes),
            _ => {}
        }
    }
    assert!(!fragment.is_empty(), "fixture has a moof and an mdat");
    for _ in 0..count {
        head.extend_from_slice(&fragment);
    }
    head
}

fn read(bytes: &[u8]) -> usize {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let mut fragments = 0;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Fragment(_) => fragments += 1,
            Step::Done => return fragments,
            _ => {}
        }
    }
}

#[test]
fn fragment_layout_is_not_copied_twice_per_fragment() {
    let original = test_fixtures::read(FIXTURE);
    let bytes = many_fragments(&original, FRAGMENTS);
    let (fragments, snapshot) = test_alloc::ThreadCounting::measure(|| read(&bytes));
    let per_fragment = snapshot.allocs / fragments;
    assert!(
        per_fragment <= ALLOCATIONS_PER_FRAGMENT,
        "{} allocations for {fragments} fragments ({per_fragment} per fragment)",
        snapshot.allocs
    );
}
