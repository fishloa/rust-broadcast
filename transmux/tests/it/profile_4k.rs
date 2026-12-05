//! Real 4K Dolby Vision media demuxes end to end under the smallest profile
//! (`private/fixtures/video/dolby-vision/`, PROVENANCE.md): per-unit caps are
//! ceilings, not allocations (#4809).

#![cfg(feature = "std")]

use broadcast_core::Profile;
use broadcast_core::stage::{Demand, Instant, Stage};
use test_harness::collect::{Collected, CollectedTrack, media_from_events};
use transmux::ir::CodecConfig;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::{StreamingTsDemux, TsDemuxLimits};

const TS: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
const MP4: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
const MIN_SAMPLES: usize = 200;

fn video(media: &Collected) -> &CollectedTrack {
    media
        .tracks
        .iter()
        .find(|track| matches!(track.spec.config, CodecConfig::Hevc { .. }))
        .expect("an HEVC video track")
}

fn collect_ts(bytes: &[u8]) -> Collected {
    let mut demux = StreamingTsDemux::new(TsDemuxLimits::for_profile(Profile::Embedded));
    for piece in bytes.chunks(188 * 64) {
        demux.feed(piece).expect("4K TS demux");
    }
    demux.finish().expect("4K TS finish");
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    media_from_events(events)
}

fn collect_mp4(bytes: &[u8]) -> Collected {
    let total = u64::try_from(bytes.len()).expect("fixture length");
    let config = Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Embedded))
        .with_total_len(Some(total));
    let mut demux = Mp4Demux::sequential(config);
    let mut offset = 0usize;
    while offset < bytes.len() {
        let want = match demux.demand() {
            Demand::Next { hint } => hint.max(1),
            Demand::At { offset: at, len } => {
                let end = usize::try_from(at)
                    .unwrap_or(usize::MAX)
                    .saturating_add(len);
                end.saturating_sub(offset).max(1)
            }
            _ => 1,
        };
        let take = want.min(bytes.len() - offset);
        demux
            .feed(Mp4Input::Next(&bytes[offset..offset + take]), Instant::ZERO)
            .expect("4K MP4 demux");
        offset += take;
    }
    demux.finish().expect("4K MP4 finish");
    let mut events = Vec::new();
    while let Some(event) = demux.poll() {
        events.push(event);
    }
    media_from_events(events)
}

#[test]
fn embedded_ts_profile_demuxes_the_real_4k_fixture() {
    let Some(bytes) = test_fixtures::require_bytes(TS, "profile-4k") else {
        return;
    };
    let media = collect_ts(&bytes);
    let track = video(&media);
    assert!(
        track.samples.len() >= MIN_SAMPLES,
        "only {} 4K samples",
        track.samples.len()
    );
    assert!(track.spec.dovi.is_some(), "Dolby Vision record");
    assert_eq!(
        transmux::RtpStreamLimits::for_profile(Profile::Embedded).max_au_bytes,
        broadcast_common::unit_caps::UNIT_BYTES_4K
    );
}

#[test]
fn embedded_mp4_profile_demuxes_the_real_4k_fixture() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "profile-4k") else {
        return;
    };
    let media = collect_mp4(&bytes);
    let track = video(&media);
    assert!(
        track.samples.len() >= MIN_SAMPLES,
        "only {} 4K samples",
        track.samples.len()
    );
    assert!(track.spec.dovi.is_some(), "Dolby Vision record");
    assert_eq!(
        isobmff::Limits::for_profile(Profile::Embedded).max_sample_bytes as usize,
        broadcast_common::unit_caps::UNIT_BYTES_4K
    );
}
