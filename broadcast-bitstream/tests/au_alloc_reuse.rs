//! Allocation bound for the streaming access-unit splitter: the working AU
//! buffer and the start-code index vectors are reused across pushes.

use broadcast_bitstream::au::AccessUnitSplitter;
use broadcast_bitstream::nal::NalCodec;
use test_alloc::ThreadCounting;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

const AUD: [u8; 6] = [0, 0, 0, 1, 9, 0xf0];
const IDR: [u8; 7] = [0, 0, 1, 0x65, 0x88, 0x84, 0];
const SPS: [u8; 8] = [0, 0, 0, 1, 0x67, 0x42, 0, 0x1e];
const AUS: usize = 64;
const ALLOCS_PER_AU: usize = 2;

#[test]
fn finished_access_units_reuse_the_splitter_buffers() {
    let mut stream = Vec::new();
    for _ in 0..AUS {
        stream.extend_from_slice(&AUD);
        stream.extend_from_slice(&SPS);
        stream.extend_from_slice(&IDR);
    }
    let mut splitter = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
    let mut emitted = 0;
    let (_, snapshot) = ThreadCounting::measure(|| {
        for chunk in stream.chunks(1316) {
            splitter.push(chunk).expect("push");
            while splitter.pop().is_some() {
                emitted += 1;
            }
        }
        splitter.finish();
        while splitter.pop().is_some() {
            emitted += 1;
        }
    });
    assert_eq!(emitted, AUS, "every access unit must be emitted");
    assert!(
        snapshot.allocs <= ALLOCS_PER_AU * AUS,
        "{} allocations for {AUS} access units; each AU costs one exact-size copy at most",
        snapshot.allocs
    );
}
