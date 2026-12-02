//! A large NAL fed in small pieces is copied a bounded number of times, not
//! once per push.

use broadcast_bitstream::au::AccessUnitSplitter;
use broadcast_bitstream::nal::NalCodec;
use test_alloc::ThreadCounting;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

const NAL_BYTES: usize = 4 * 1024 * 1024;
const PIECE_BYTES: usize = 2 * 1024;
const START_CODE: [u8; 4] = [0, 0, 0, 1];
const NON_IDR_SLICE_HEADER: u8 = 0x41;
const FILL: u8 = 0xAB;
const COPY_FACTOR: usize = 8;

#[test]
fn a_large_open_nal_is_not_copied_on_every_push() {
    let mut stream = START_CODE.to_vec();
    stream.push(NON_IDR_SLICE_HEADER);
    stream.resize(NAL_BYTES, FILL);
    stream.extend_from_slice(&START_CODE);
    stream.push(NON_IDR_SLICE_HEADER);
    stream.push(FILL);
    let mut splitter = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
    let (_, snapshot) = ThreadCounting::measure(|| {
        for piece in stream.chunks(PIECE_BYTES) {
            splitter.push(piece).expect("push");
        }
        splitter.finish();
    });
    let produced: usize = core::iter::from_fn(|| splitter.pop())
        .map(|au| au.len())
        .sum();
    assert!(produced >= NAL_BYTES - START_CODE.len());
    assert!(
        snapshot.bytes <= COPY_FACTOR * NAL_BYTES,
        "{} bytes allocated feeding a {NAL_BYTES}-byte NAL",
        snapshot.bytes
    );
}
