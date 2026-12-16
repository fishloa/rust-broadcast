//! Regression evidence for #4924: a forward-only read of a progressive MP4
//! holds one read window, not the file's whole `mdat`.

use broadcast_core::stage::{Demand, Instant, Stage};
use core::num::NonZeroUsize;
use test_alloc::{ProcessProfile, ProfileSample};
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

#[global_allocator]
static ALLOC: ProcessProfile = ProcessProfile::new();

const CHUNK: usize = 64 * 1024;
const PEAK_LIMIT: usize = 8 * 1024 * 1024;

fn windowed_peak(bytes: &[u8], read_window: Option<NonZeroUsize>) -> (ProfileSample, usize) {
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    ALLOC.measure(|| {
        let config = Mp4DemuxConfig::new(test_harness::collect::isobmff_limits())
            .with_total_len(Some(total_len))
            .with_read_window(read_window);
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
    })
}

#[test]
fn sequential_progressive_mp4_holds_one_read_window_not_the_whole_file() {
    let bytes = test_fixtures::require_bytes(
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        "progressive_mp4_peak",
    )
    .expect("fixture must be present");
    let (profile, delivered) = windowed_peak(&bytes, None);
    assert!(delivered > 0);
    eprintln!(
        "peak {} bytes for {} input bytes, delivered {delivered}",
        profile.peak,
        bytes.len()
    );
    assert!(profile.peak <= PEAK_LIMIT, "{} bytes live", profile.peak);
}
