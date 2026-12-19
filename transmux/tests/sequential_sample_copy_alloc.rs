//! Allocation bound for the sequential MP4 demuxer (#4945, still open): each
//! sample is copied once out of the forward-only buffer, whose own
//! allocations stay small. A batch-end split that re-copies the remaining
//! buffer, or a chunk view whose small samples are copied again, spends about
//! three times the input and fails here.

use broadcast_core::stage::{Demand, Instant, Stage};
use core::num::NonZeroUsize;
use test_alloc::ThreadCounting;
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const CHUNK: usize = 64 * 1024;
/// One copy of every sample (100) plus the buffer's own growth.
const ONE_COPY_X100: usize = 115;

fn allocated_x100(name: &str) -> Option<usize> {
    let bytes = test_fixtures::require_bytes(name, "sequential_sample_copy_alloc")?;
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    let (delivered, snapshot) = ThreadCounting::measure(|| {
        let config = Mp4DemuxConfig::new(test_harness::collect::isobmff_limits())
            .with_total_len(Some(total_len))
            .with_read_window(Some(NonZeroUsize::new(CHUNK * 16).expect("window")));
        let mut demux = Mp4Demux::sequential(config);
        let mut delivered = 0usize;
        let mut drain = |demux: &mut Mp4Demux| {
            while let Some(event) = demux.poll() {
                if let DemuxEvent::Sample { sample, .. } = event {
                    delivered += sample.data.len();
                }
            }
        };
        let mut offset = 0usize;
        while offset < bytes.len() {
            let want = match demux.demand() {
                Demand::Saturated => break,
                Demand::Next { hint } => hint.max(1),
                Demand::At { len, .. } => len.max(1),
                _ => 1,
            };
            let take = want.min(CHUNK).min(bytes.len() - offset);
            demux
                .feed(Mp4Input::Next(&bytes[offset..offset + take]), Instant::ZERO)
                .expect("feed");
            offset += take;
            drain(&mut demux);
        }
        demux.finish().expect("finish");
        drain(&mut demux);
        delivered
    });
    assert!(delivered > 0, "{name}: no samples");
    let x100 = snapshot.bytes.saturating_mul(100) / bytes.len();
    eprintln!(
        "{name}: {} bytes allocated, {delivered} delivered, input {} = {x100}/100 x input",
        snapshot.bytes,
        bytes.len()
    );
    Some(x100)
}

#[test]
fn sequential_mp4_demux_copies_each_sample_once() {
    let Some(x100) = allocated_x100("video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4")
    else {
        return;
    };
    assert!(x100 <= ONE_COPY_X100, "{x100}/100 x input");
}
