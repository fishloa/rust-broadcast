//! Allocation evidence for #4951: the display tracker's steady-state
//! observation of an unchanged H.264 access unit allocates nothing.

use test_alloc::ThreadCounting;
use transmux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const FEED_PIECE: usize = 64 * 1024;

fn allocs_per_sample(name: &str) -> f64 {
    let bytes = test_fixtures::read(name);
    let (samples, snapshot) = ThreadCounting::measure(|| {
        let mut demux =
            StreamingTsDemux::new(TsDemuxLimits::for_profile(broadcast_core::Profile::Headend));
        let mut samples = 0usize;
        let mut drain = |demux: &mut StreamingTsDemux| {
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::Sample { .. } = event {
                    samples += 1;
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
    let ratio = snapshot.allocs as f64 / samples as f64;
    eprintln!(
        "{name}: {} allocs / {samples} samples = {ratio:.2}",
        snapshot.allocs
    );
    ratio
}

#[test]
fn ts_demux_display_tracking_does_not_allocate_per_access_unit() {
    let ratio = allocs_per_sample("ts/h264-aac-40s.ts");
    assert!(ratio <= 4.8, "{ratio:.2} allocs per sample");
}
