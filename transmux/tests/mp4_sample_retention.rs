//! Retention bound for the sequential MP4 demuxer (#4945): whatever samples a
//! consumer keeps, the live bytes are the kept payloads plus the demuxer's
//! own bounded buffer, never a larger allocation a kept sample pins.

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
/// Keep every sample, or one in twenty.
const HOLD_EVERY: &[usize] = &[1, 20];
/// The demuxer's own share of the peak: one read window, one feed chunk and
/// its structure boxes, with room to spare.
const OWN_BYTES: usize = 4 * WINDOW;

fn held_profile(
    bytes: &[u8],
    window: Option<NonZeroUsize>,
    hold_every: usize,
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
                    if count.is_multiple_of(hold_every) {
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
fn held_mp4_samples_pin_only_their_own_bytes() {
    let bytes = test_fixtures::require_bytes(
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        "mp4_sample_retention",
    )
    .expect("fixture must be present");
    for window in [None, NonZeroUsize::new(WINDOW)] {
        for &hold_every in HOLD_EVERY {
            let (profile, held, held_bytes, count) = held_profile(&bytes, window, hold_every);
            assert!(count > 100, "only {count} samples");
            assert!(!held.is_empty());
            eprintln!(
                "window {window:?}, every {hold_every}: peak {} bytes, held {held_bytes} bytes",
                profile.peak
            );
            assert!(
                profile.peak <= held_bytes + OWN_BYTES,
                "window {window:?}, every {hold_every}: {} byte peak for {held_bytes} held bytes",
                profile.peak
            );
        }
    }
}
