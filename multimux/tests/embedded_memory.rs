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
const SI_CAPTURE: &str = "ts/france-tnt-uhf32-si-audio.ts";
const TS_4K: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
const MP4_4K: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
/// Feed size matching a bounded network read, not a whole-file read.
const FEED_BYTES: usize = 64 * 1024;
/// Playlist URL of the HLS client paths.
const PLAYLIST_URL: &str = "http://fixture.invalid/index.m3u8";
/// Steps a host loop may take before the client is declared stuck.
const MAX_STEPS: usize = 4096;
/// SRT payload size inside one SRT packet.
const SRT_PAYLOAD_BYTES: usize = 1024;
/// SRT packets sent over loopback from the 1080p capture.
const SRT_PACKETS: usize = 512;
/// Seconds allowed for the SRT rendezvous and payload delivery.
const SRT_WAIT_SECS: u64 = 30;

fn report(name: &str, peak: usize) -> usize {
    eprintln!("EMBEDDED_PEAK {name} {peak} bytes");
    assert!(
        peak < BUDGET,
        "{name} held {peak} live bytes, over {BUDGET}"
    );
    peak
}

fn measure(name: &str, f: impl FnOnce()) -> usize {
    let (peak, ()) = ALLOC.peak_during(f);
    report(name, peak)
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
        transmux::TsDemuxLimits::for_profile(Profile::Embedded),
        broadcast_hls::limits::Limits::for_profile(Profile::Embedded),
        hls_runtime::client::ClientBounds::for_profile(Profile::Embedded),
        isobmff::Limits::for_profile(Profile::Embedded),
    )
    .with_max_queued_output_bytes(std::num::NonZeroUsize::new(1 << 20).expect("non-zero"))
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
    let mut demux = StreamingTsDemux::new(transmux::TsDemuxLimits::for_profile(Profile::Embedded));
    let trunk = trunk();
    let writer = trunk.writer().expect("a fresh trunk has a writer");
    let mut tracks = Vec::new();
    let mut segmenter = None;
    let mut events = Vec::new();
    for piece in bytes.chunks(FEED_BYTES) {
        demux.feed(piece).expect("fixture TS demux");
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    tracks.push(spec);
                    writer.set_tracks(tracks.clone());
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    writer.publish(track_id, RetentionClass::Timed, sample);
                }
                _ => {}
            }
        }
        if segmenter.is_none() && !tracks.is_empty() {
            segmenter = media_plane::segmenter::ProgramSegmenter::try_new(
                &trunk,
                segmenter_config(),
                Instant::ZERO,
            )
            .0;
        }
        if let Some(stage) = segmenter.as_mut() {
            stage.pump(ProgramId::new(0), &trunk, &mut events, &(), Instant::ZERO);
        }
    }
    let produced = segmenter.map_or(0, |stage| stage.segments_produced());
    assert!(produced > 0, "the TS-HLS stage cut no segments");
    produced
}

fn si_epg(bytes: &[u8]) -> usize {
    let mut demux =
        dvb_si::demux::SiDemux::new(dvb_si::demux::SiDemuxConfig::for_profile(Profile::Embedded));
    let mut store =
        dvb_si::epg::EpgStore::new(dvb_si::epg::EpgLimits::for_profile(Profile::Embedded));
    let mut sections = 0usize;
    for piece in bytes.chunks(FEED_BYTES) {
        for packet in piece.chunks(188) {
            for event in demux.feed(packet) {
                sections += 1;
                if (dvb_si::tables::eit::TABLE_ID_PF_ACTUAL
                    ..=dvb_si::tables::eit::TABLE_ID_SCHEDULE_OTHER_LAST)
                    .contains(&event.table_id())
                {
                    let _ = store.feed_with_pid(Some(event.pid()), event.bytes());
                }
            }
        }
    }
    assert!(
        store.event_count() > 0,
        "the Embedded EPG store collected no event"
    );
    sections + store.event_count()
}

fn dash_pull() -> usize {
    let config = dash_runtime::client::DashConfig::new(
        dash_runtime::client::DashTimings::for_profile(Profile::Embedded),
        dash_runtime::client::DashBounds::for_profile(Profile::Embedded),
    );
    let mut opts = test_harness::dash::loopback::Drive {
        dash: config,
        ..test_harness::dash::loopback::Drive::default()
    };
    let run = test_harness::dash::loopback::drive(
        &format!("http://{}/manifest.mpd", test_harness::dash::loopback::HOST),
        dash_runtime::client::PullLimits::for_profile(Profile::Embedded),
        &mut test_harness::dash::loopback::Origin::new(),
        &mut opts,
    );
    run.samples().values().map(Vec::len).sum()
}

async fn srt_receive(bytes: &[u8]) -> usize {
    use srt_runtime::io::{SrtSocket, SrtSocketConfig};
    use tokio::net::UdpSocket;

    let handshake = srt_runtime::HandshakeConfig::for_profile(Profile::Embedded);
    let io = srt_runtime::io::IoConfig::for_profile(Profile::Embedded);
    let config = SrtSocketConfig::new(handshake, io, broadcast_net::net::UdpOptions::new());
    let first = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind the first loopback socket");
    let second = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind the second loopback socket");
    let first_addr = first.local_addr().expect("first peer address");
    let second_addr = second.local_addr().expect("second peer address");
    let (sender, receiver) =
        tokio::time::timeout(std::time::Duration::from_secs(SRT_WAIT_SECS), async {
            tokio::join!(
                SrtSocket::rendezvous_from_socket(first, second_addr, config.clone()),
                SrtSocket::rendezvous_from_socket(second, first_addr, config),
            )
        })
        .await
        .expect("SRT rendezvous timed out");
    let (mut sender, mut receiver) = (
        sender.expect("sender rendezvous"),
        receiver.expect("receiver rendezvous"),
    );
    let packets: Vec<_> = bytes.chunks(SRT_PAYLOAD_BYTES).take(SRT_PACKETS).collect();
    tokio::time::timeout(std::time::Duration::from_secs(SRT_WAIT_SECS), async {
        for packet in &packets {
            sender.send(packet).await.expect("send SRT payload");
        }
        let mut delivered = 0usize;
        for (index, sent) in packets.iter().enumerate() {
            let got = receiver
                .recv()
                .await
                .expect("receive SRT payload")
                .expect("SRT stream ended early");
            assert_eq!(
                got.as_ref(),
                *sent,
                "SRT payload {index} differs from what was sent"
            );
            delivered += 1;
        }
        delivered
    })
    .await
    .expect("SRT payload delivery timed out")
}

fn rtmp_ingest(bytes: &[u8]) -> usize {
    let mut config = rtmp_runtime::client::RtmpClientConfig::for_profile(Profile::Embedded);
    config.app = "live".into();
    config.stream_key = "embedded".into();
    config.tc_url = Some("rtmp://fixture.invalid/live".into());
    let mut client = rtmp_runtime::client::ClientSession::new(config);
    let mut server = rtmp_runtime::server::ServerSession::new(
        rtmp_runtime::server::RtmpServerConfig::for_profile(Profile::Embedded),
    );
    let mut to_server = client.start();
    for _ in 0..MAX_STEPS {
        if client.is_publishing() {
            break;
        }
        let (reply, _) = server.handle_data(&to_server).expect("server handshake");
        to_server = client.handle_data(&reply).expect("client handshake").0;
    }
    assert!(client.is_publishing(), "the RTMP client never published");
    let timestamp = rtmp_runtime::ids::Timestamp::ZERO;
    let mut media = 0usize;
    for piece in bytes.chunks(FEED_BYTES) {
        let (_, events) = server
            .handle_data(&client.send_video(timestamp, piece).expect("video message"))
            .expect("server ingest");
        media += events
            .iter()
            .filter(|event| matches!(event, rtmp_runtime::server::ServerEvent::Media { .. }))
            .count();
    }
    assert!(media > 0, "the RTMP server emitted no media event");
    media
}

fn flv_demux(bytes: &[u8]) -> usize {
    let mut demux =
        transmux::StreamingFlvDemux::new(transmux::FlvDemuxLimits::for_profile(Profile::Embedded));
    let mut samples = 0usize;
    for piece in bytes.chunks(FEED_BYTES) {
        demux.feed(piece).expect("fixture FLV demux");
        while let Some(event) = demux.poll() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    samples
}

fn ps_demux(bytes: &[u8]) -> usize {
    let mut demux =
        transmux::StreamingPsDemux::new(transmux::PsDemuxLimits::for_profile(Profile::Embedded));
    let mut samples = 0usize;
    for piece in bytes.chunks(FEED_BYTES) {
        demux.feed(piece, Instant::ZERO).expect("fixture PS demux");
        while let Some(event) = demux.poll() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    samples
}

fn interleave(bytes: &[u8]) -> usize {
    let media = test_harness::collect::media_from_flv(bytes).expect("collect the FLV fixture");
    let mut stage = transmux::mux_stage::InterleaveStage::new(
        transmux::mux_stage::InterleaveLimits::for_profile(Profile::Embedded),
        transmux::mux_stage::InterleaveOrder::Arrival,
    );
    for track in &media.tracks {
        stage
            .feed(
                transmux::mux_stage::MuxInput::Track(Box::new(track.spec.clone())),
                Instant::ZERO,
            )
            .expect("announce track");
    }
    let mut out = 0usize;
    for track in &media.tracks {
        for sample in &track.samples {
            stage
                .feed(
                    transmux::mux_stage::MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("interleave sample");
            while stage.poll().is_some() {
                out += 1;
            }
        }
    }
    out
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

#[tokio::test(flavor = "current_thread")]
async fn embedded_paths_stay_under_the_256_mib_budget() {
    let ts_1080 = test_fixtures::read(TS_1080P);
    let ts_4k = test_fixtures::require_bytes(TS_4K, "embedded_memory");
    let mp4_4k = test_fixtures::require_bytes(MP4_4K, "embedded_memory");
    let si_capture = test_fixtures::require_bytes(SI_CAPTURE, "embedded_memory");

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

    measure("si-epg-dvb-capture", || {
        if let Some(bytes) = si_capture.as_deref() {
            assert!(si_epg(bytes) > 0, "no SI sections from the DVB capture");
        }
    });

    measure("dash-client-fixture", || {
        assert!(dash_pull() > 0, "the DASH client delivered no sample");
    });

    ALLOC.reset();
    let base = ALLOC.live();
    let delivered = srt_receive(&ts_1080).await;
    assert_eq!(delivered, SRT_PACKETS, "SRT loopback lost payload packets");
    report("srt-receive-loopback", ALLOC.peak().saturating_sub(base));

    measure("rtmp-ingest-sans-io", || {
        let bytes = test_fixtures::read("flv/av.flv");
        assert!(rtmp_ingest(&bytes) > 0, "the RTMP server ingested no media");
    });

    measure("flv-demux", || {
        let bytes = test_fixtures::read("flv/av.flv");
        assert!(flv_demux(&bytes) > 0, "no samples from the FLV fixture");
    });

    measure("ps-demux", || {
        let bytes = test_fixtures::read("ps/h264-ac3.ps");
        assert!(ps_demux(&bytes) > 0, "no samples from the PS fixture");
    });

    measure("interleave", || {
        let bytes = test_fixtures::read("flv/av.flv");
        assert!(
            interleave(&bytes) > 0,
            "the interleave stage emitted nothing"
        );
    });

    measure("broadcast-client-embedded", || {
        let config = Config::for_profile(Profile::Embedded, SourceKind::Hls);
        assert!(
            broadcast_client(config, &playlist(false)) > 0,
            "the Embedded client reported no event"
        );
    });
}
