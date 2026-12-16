//! Allocation evidence for #4948: feeding a TS stream reuses the
//! resynchroniser's packet vector across calls instead of allocating one
//! vector per chunk.

use test_alloc::ThreadCounting;
use transmux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const FEED_PIECE: usize = 64 * 1024;

#[test]
fn ts_demux_reuses_the_resync_packet_buffer() {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let (samples, snapshot) = ThreadCounting::measure(|| {
        let mut demux = StreamingTsDemux::new(TsDemuxLimits::for_profile(
            broadcast_core::Profile::Headend,
        ));
        let mut samples = 0usize;
        let mut drain = |demux: &mut StreamingTsDemux| {
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::Sample { sample, .. } = event {
                    samples += usize::try_from(sample.data.len()).unwrap_or(0);
                }
            }
        };
        for piece in bytes.chunks(FEED_PIECE) {
            demux.feed(piece).expect("feed");
            drain(&mut demux);
        }
        demux.finish().expect("finish");
        drain(&mut demux);
        samples
    });
    assert!(samples > 0);
    let x100 = snapshot.bytes.saturating_mul(100) / bytes.len();
    eprintln!(
        "allocated {} bytes for {} input bytes = {x100}/100, delivered {samples}",
        snapshot.bytes,
        bytes.len()
    );
    assert!(x100 <= 300, "{x100}/100 x input");
}
