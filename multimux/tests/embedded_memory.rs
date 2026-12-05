//! Peak native memory of the `Embedded` preset over its four real paths
//! (issue #4834). The whole process runs under one counting allocator; each
//! path reports the live-byte high-water mark above the bytes it entered with.
//!
//! The budget is the device target, not a per-unit byte cap: every byte cap is
//! 4K-equal across profiles, so a 4K fixture is carried by every profile.

use std::sync::Arc;

use broadcast_client::{Action, Config, Event, Session, SourceKind, Status};
use broadcast_core::Profile;
use broadcast_core::stage::{Instant, Stage};
use broadcast_hls::MediaSequence;
use hls_runtime::client::{HlsClient, HlsClientConfig, Output as HlsOutput, ResourceId};
use media_plane::ProgramId;
use media_plane::trunk::{RetentionClass, Trunk};
use test_alloc::ProcessPeak;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::{DemuxEvent, StreamingTsDemux};
use url::Url;

#[global_allocator]
static ALLOC: ProcessPeak = ProcessPeak::new();

/// Live bytes one Embedded path may add to the harness, 256 MiB.
const BUDGET: usize = 256 << 20;
/// Public 1080p TS capture.
const TS_1080P: &str = "ts/h264-aac-40s.ts";
/// Private 4K Dolby Vision captures.
const TS_4K: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
const MP4_4K: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
/// Feed size matching a bounded network read, not a whole-file read.
const FEED_BYTES: usize = 64 * 1024;
/// Playlist URL of the HLS client paths.
const PLAYLIST_URL: &str = "http://fixture.invalid/index.m3u8";
/// Steps a host loop may take before the client is declared stuck.
const MAX_STEPS: usize = 4096;

fn private(rel: &str) -> Option<Vec<u8>> {
    let path = test_fixtures::private(rel)?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("private fixture {}: {e}", path.display())))
}

fn measure(name: &str, f: impl FnOnce()) -> usize {
    let (peak, ()) = ALLOC.peak_during(f);
    eprintln!("EMBEDDED_PEAK {name} {peak} bytes");
    assert!(
        peak < BUDGET,
        "{name} held {peak} live bytes, over {BUDGET}"
    );
    peak
}

fn ts_samples(bytes: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(transmux::TsDemuxLimits::for_profile(Profile::Embedded));
    let mut samples = 0usize;
    for piece in bytes.chunks(FEED_BYTES) {
        demux.feed(piece).expect("fixture TS demux");
        while let Some(event) = demux.poll_event() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    samples
}

fn mp4_samples(bytes: &[u8]) -> usize {
    let mut demux = Mp4Demux::sequential(Mp4DemuxConfig::new(isobmff::Limits::for_profile(
        Profile::Embedded,
    )));
    let mut samples = 0usize;
    let mut segments = bytes.chunks(FEED_BYTES).peekable();
    while let Some(piece) = segments.next() {
        demux
            .feed(Mp4Input::Next(piece), Instant::ZERO)
            .expect("fixture MP4 demux");
        if segments.peek().is_none() {
            let _ = demux.feed(Mp4Input::SegmentEnd, Instant::ZERO);
        }
        while let Some(event) = demux.poll() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    samples
}

fn hls_client(config: HlsClientConfig, playlist: &[u8], init: &[u8], segment: &[u8]) -> usize {
    let mut client = HlsClient::new(config);
    client.on_playlist(playlist).expect("playlist accepted");
    client
        .on_resource(ResourceId::Init, init)
        .expect("init accepted");
    client
        .on_resource(
            ResourceId::Segment {
                msn: MediaSequence::new(0),
            },
            segment,
        )
        .expect("segment accepted");
    let mut samples = 0usize;
    while let Some(output) = client.next_output() {
        if let HlsOutput::Samples { samples: batch, .. } = output {
            samples += batch.len();
        }
    }
    let _ = client.poll();
    samples
}

fn hls_config() -> HlsClientConfig {
    HlsClientConfig::new(
        Url::parse(PLAYLIST_URL).expect("a test names a URL"),
        std::num::NonZeroUsize::new(1 << 20).expect("non-zero"),
        transmux::TsDemuxLimits::for_profile(Profile::Embedded),
        broadcast_hls::limits::Limits::for_profile(Profile::Embedded),
        hls_runtime::client::ClientBounds::for_profile(Profile::Embedded),
        isobmff::Limits::for_profile(Profile::Embedded),
    )
}

fn playlist(init: bool) -> Vec<u8> {
    let map = if init {
        "#EXT-X-MAP:URI=\"init.mp4\"\n"
    } else {
        ""
    };
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n\
         #EXT-X-MEDIA-SEQUENCE:0\n{map}#EXTINF:6.0,\nseg0.m4s\n#EXT-X-ENDLIST\n"
    )
    .into_bytes()
}

fn trunk() -> Arc<Trunk> {
    let limits = media_plane::trunk::TrunkLimits::for_profile(Profile::Embedded);
    Trunk::new(media_plane::trunk::TrunkConfig::new(limits))
}

fn segmenter_config() -> media_plane::segmenter::SegmenterConfig {
    use media_plane::segmenter::program::{
        IdrWaitBound, SegmenterLimits, SegmenterTargets, TsHlsIdrFallback,
    };

    let targets = SegmenterTargets {
        target_duration: std::time::Duration::from_secs(6),
        part_target: std::time::Duration::from_secs(1),
        window_segments_cap: std::num::NonZeroUsize::new(8).expect("non-zero"),
        ts_idr_fallback: TsHlsIdrFallback::After(IdrWaitBound {
            targets: 3,
            floor: std::time::Duration::from_secs(6),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Embedded)),
    };
    media_plane::segmenter::SegmenterConfig::new(
        SegmenterLimits::for_profile(Profile::Embedded),
        targets,
    )
    .with_container(transmux::Container::MpegTs)
}

fn segment_ts(bytes: &[u8]) -> usize {
    let collected = test_harness::collect::media_from_ts(bytes).expect("collect the TS fixture");
    let trunk = trunk();
    let writer = trunk.writer().expect("a fresh trunk has a writer");
    let specs: Vec<_> = collected.tracks.iter().map(|t| t.spec.clone()).collect();
    writer.set_tracks(specs);
    let mut published = 0usize;
    for track in &collected.tracks {
        for sample in &track.samples {
            writer.publish(track.spec.track_id, RetentionClass::Timed, sample.clone());
            published += 1;
        }
    }
    let (made, _startup) = media_plane::segmenter::ProgramSegmenter::try_new(
        &trunk,
        segmenter_config(),
        Instant::ZERO,
    );
    let mut segmenter = made.expect("a segmenter over the published tracks");
    let mut events = Vec::new();
    segmenter.pump(ProgramId::new(0), &trunk, &mut events, &(), Instant::ZERO);
    published + segmenter.segments_produced()
}

fn broadcast_client(config: Config, playlist: &[u8]) -> usize {
    let mut session = Session::open(
        Url::parse(PLAYLIST_URL).expect("a test names a URL"),
        config,
        Instant::ZERO,
    )
    .expect("Embedded client opens");
    let mut events = 0usize;
    for _ in 0..MAX_STEPS {
        while let Some(action) = session.poll(Instant::ZERO) {
            if let Action::HttpRequest { conn, url, .. } = action
                && url.as_str() == PLAYLIST_URL
            {
                let mut headers = http::HeaderMap::new();
                headers.insert(
                    http::header::CONTENT_LENGTH,
                    http::HeaderValue::from_str(&playlist.len().to_string())
                        .expect("a test writes a valid length"),
                );
                session.on_response(conn, http::StatusCode::OK, &headers, Instant::ZERO);
                session.on_data(conn, playlist, Instant::ZERO);
                session.on_closed(conn, None, Instant::ZERO);
            }
        }
        while let Some(event) = session.next_event() {
            events += 1;
            if matches!(event, Event::Status(Status::Ended)) {
                return events;
            }
        }
    }
    events
}

#[test]
fn embedded_paths_stay_under_the_256_mib_budget() {
    let ts_1080 = test_fixtures::read(TS_1080P);
    let ts_4k = private(TS_4K);
    let mp4_4k = private(MP4_4K);

    measure("ts-1080p-demux", || {
        assert!(ts_samples(&ts_1080) > 0, "no samples from the 1080p TS");
    });

    measure("ts-4k-demux", || {
        if let Some(bytes) = ts_4k.as_deref() {
            assert!(ts_samples(bytes) > 0, "no samples from the 4K TS");
        } else {
            eprintln!("SKIPPED: private 4K TS fixture is not checked out");
        }
    });

    measure("fmp4-4k-demux", || {
        if let Some(bytes) = mp4_4k.as_deref() {
            assert!(mp4_samples(bytes) > 0, "no samples from the 4K MP4");
        } else {
            eprintln!("SKIPPED: private 4K MP4 fixture is not checked out");
        }
    });

    measure("ts-1080p-segmenter-trunk", || {
        assert!(
            segment_ts(&ts_1080) > 0,
            "no samples published to the trunk"
        );
    });

    measure("hls-client-1080p", || {
        let bytes = test_fixtures::read("mp4/h264-aac-frag.mp4");
        let split = test_harness::fmp4_split::split(&bytes).expect("split the fMP4 fixture");
        let samples = hls_client(
            hls_config(),
            &playlist(true),
            &split.init,
            split.segments.first().expect("one segment"),
        );
        assert!(samples > 0, "the HLS client delivered no sample");
    });

    measure("broadcast-client-embedded", || {
        let config = Config::for_profile(Profile::Embedded, SourceKind::Hls);
        assert!(
            broadcast_client(config, &playlist(false)) > 0,
            "the Embedded client reported no event"
        );
    });
}
