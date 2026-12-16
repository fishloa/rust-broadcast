//! Regression evidence for #4948 round 1: reusing the resynchroniser packet
//! vector must not leave a chunk-sized allocation live between feeds.

use test_alloc::ProcessProfile;
use transmux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

#[global_allocator]
static ALLOC: ProcessProfile = ProcessProfile::new();

const FEED_PIECE: usize = 64 * 1024;
const PEAK_LIMIT: usize = 430_000;

#[test]
fn ts_demux_packet_vector_does_not_raise_peak_live_bytes() {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let (profile, samples) = ALLOC.measure(|| {
        let mut demux =
            StreamingTsDemux::new(TsDemuxLimits::for_profile(broadcast_core::Profile::Headend));
        let mut samples = 0usize;
        let mut drain = |demux: &mut StreamingTsDemux| {
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::Sample { sample, .. } = event {
                    samples += sample.data.len();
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
    eprintln!(
        "peak {} bytes, allocated {} bytes for {} input bytes",
        profile.peak,
        profile.bytes,
        bytes.len()
    );
    assert!(profile.peak <= PEAK_LIMIT, "{} bytes peak", profile.peak);
}
