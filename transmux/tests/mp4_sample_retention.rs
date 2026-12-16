//! Regression evidence for #4945 round 1: a sample view must not pin a much
//! larger backing allocation when the consumer holds only some samples.

use broadcast_core::stage::{Demand, Instant, Stage};
use bytes::Bytes;
use core::num::NonZeroUsize;
use test_alloc::{ProcessProfile, ProfileSample};
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

#[global_allocator]
static ALLOC: ProcessProfile = ProcessProfile::new();

const CHUNK: usize = 64 * 1024;
const WINDOW: usize = 1024 * 1024;
const HOLD_EVERY: usize = 20;

fn held_profile(
    bytes: &[u8],
    window: Option<NonZeroUsize>,
) -> (ProfileSample, Vec<Bytes>, usize, usize) {
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    let (profile, (held, held_bytes, count)) = ALLOC.measure(|| {
        let config = Mp4DemuxConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(total_len))
            .with_read_window(window);
        let mut demux = Mp4Demux::sequential(config);
        let mut held: Vec<Bytes> = Vec::new();
        let mut count = 0usize;
        let mut drain = |demux: &mut Mp4Demux| {
            while let Some(event) = demux.poll() {
                if let DemuxEvent::Sample { sample, .. } = event {
                    count += 1;
                    if count.is_multiple_of(HOLD_EVERY) {
                        held.push(sample.data);
                    }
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
        let held_bytes: usize = held.iter().map(Bytes::len).sum();
        (held, held_bytes, count)
    });
    (profile, held, held_bytes, count)
}

#[test]
fn held_mp4_sample_views_do_not_pin_the_whole_read_window() {
    let bytes = test_fixtures::require_bytes(
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        "mp4_sample_retention",
    )
    .expect("fixture must be present");
    let (profile, held, held_bytes, count) =
        held_profile(&bytes, Some(NonZeroUsize::new(WINDOW).expect("window")));
    assert!(count > 100, "only {count} samples");
    assert!(!held.is_empty());
    eprintln!(
        "peak {} bytes, held {} bytes across {} samples",
        profile.peak, held_bytes, count
    );
    assert!(
        profile.peak <= held_bytes.saturating_mul(8),
        "{} byte peak for {} held bytes",
        profile.peak,
        held_bytes
    );
}
