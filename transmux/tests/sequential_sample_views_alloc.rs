//! Allocation evidence for #4945: a sequential MP4 demuxer hands out large
//! samples as views and copies small ones so a held sample cannot pin a whole
//! read window. The allocation byte budget therefore includes the copies and
//! the per-batch keep-back buffer; the retention bound is pinned by
//! `mp4_sample_retention`.

use broadcast_core::stage::{Demand, Instant, Stage};
use core::num::NonZeroUsize;
use test_alloc::ThreadCounting;
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const CHUNK: usize = 64 * 1024;

fn allocated_x100(name: &str) -> usize {
    let bytes = test_fixtures::require_bytes(name, "sequential_sample_views_alloc")
        .expect("fixture must be present");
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
    x100
}

#[test]
fn sequential_mp4_demux_does_not_copy_sample_bytes() {
    let x100 = allocated_x100("video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4");
    assert!(x100 <= 300, "{x100}/100 x input");
}
