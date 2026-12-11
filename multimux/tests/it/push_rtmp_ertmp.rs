//! RTMP push of Enhanced RTMP codecs ("Enhancing NetConnection connect
//! Command", "Multitrack Streaming via Enhanced RTMP") to a real RTMP server
//! (`rtmp_runtime::server::ServerSession`) over TCP loopback.
//!
//! The push states the codecs it can send in `connect`, and sends an E-RTMP
//! codec or a further track only when the server's `_result` offered it: a
//! server that states nothing (mediamtx among them) gets the legacy AVC and
//! AAC tracks and each other track is dropped with what was not offered, and
//! a server that forwards any codec with `Multitrack` gets every track and
//! reads them back.

use multimux::push::{PushTransport, RtmpTransport, RtmpTransportConfig};
use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, FourCcInfo, NotOffered};
use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerSession};
use rtmp_runtime::target::RtmpTarget;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use transmux::TrackSpec;

const GUARD: Duration = Duration::from_secs(15);

/// A loopback RTMP server stating `caps`, returning the FLV it received and
/// the capabilities the client stated.
async fn serve(listener: TcpListener, caps: Option<EnhancedCaps>) -> (Vec<u8>, EnhancedCaps) {
    let (mut sock, _) = listener.accept().await.expect("accept");
    let mut session = ServerSession::new(
        RtmpServerConfig::for_profile(broadcast_core::Profile::Server).with_enhanced(caps),
    );
    let mut flv = Vec::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = match sock.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let Ok((out, events)) = session.handle_data(&buf[..n]) else {
            break;
        };
        if !out.is_empty() && sock.write_all(&out).await.is_err() {
            break;
        }
        for event in events {
            if let ServerEvent::Media { flv: bytes } = event {
                flv.extend_from_slice(&bytes);
            }
        }
    }
    (flv, session.peer_caps().clone())
}

fn source() -> Option<test_harness::collect::Collected> {
    let bytes =
        test_fixtures::require_bytes("rtmp/enhanced/gen-h264-aac-ac3.mp4", "push_rtmp_ertmp")?;
    Some(
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("demux the H.264 + AAC + AC-3 source"),
    )
}

async fn connect(addr: std::net::SocketAddr) -> RtmpTransport {
    let url = format!("rtmp://{addr}/live/test");
    let cfg = RtmpTransportConfig::new(
        RtmpTarget::from_parts(&url, "live", "test").expect("target"),
        multimux::source::default_timeouts(),
    );
    tokio::time::timeout(GUARD, RtmpTransport::connect(&url, &cfg))
        .await
        .expect("connect must not hang")
        .expect("connect")
}

/// The tracks of `media` with their sample counts, sorted by codec name.
fn shape(media: &test_harness::collect::Collected) -> Vec<(&'static str, usize)> {
    let mut v: Vec<_> = media
        .tracks
        .iter()
        .map(|t| (t.spec.config.name(), t.samples.len()))
        .collect();
    v.sort();
    v
}

/// `media` with only the tracks whose codec `keep` accepts.
fn only(
    media: &test_harness::collect::Collected,
    keep: impl Fn(&transmux::CodecConfig) -> bool,
) -> test_harness::collect::Collected {
    let mut out = media.clone();
    out.tracks.retain(|t| keep(&t.spec.config));
    out
}

/// `media` with a second copy of its AAC track (a second language).
fn with_second_aac(media: &test_harness::collect::Collected) -> test_harness::collect::Collected {
    let mut out = only(media, |c| !matches!(c, transmux::CodecConfig::Ac3 { .. }));
    let next = out
        .tracks
        .iter()
        .map(|t| t.spec.track_id.value())
        .max()
        .expect("a track")
        + 1;
    let mut second = out
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Aac { .. }))
        .expect("an AAC track")
        .clone();
    second.spec.track_id = broadcast_core::ids::TrackId::new(next);
    out.tracks.push(second);
    out
}

/// Push `media` through `transport` to the server task, returning the FLV
/// the server received.
async fn push_all(
    transport: &mut RtmpTransport,
    media: &test_harness::collect::Collected,
) -> Result<(), multimux::push::RtmpPushError> {
    let tracks: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    tokio::time::timeout(GUARD, transport.setup(&tracks))
        .await
        .expect("setup must not hang")?;
    crate::support::shared_it::push_tracks_through_muxer(transport, &media.tracks).await;
    Ok(())
}

fn not_legacy(config: &transmux::CodecConfig) -> bool {
    !matches!(
        config,
        transmux::CodecConfig::Avc { .. } | transmux::CodecConfig::Aac { .. }
    )
}

/// A server that states no E-RTMP capability is legacy only: it gets the
/// AVC and AAC tracks, and the push names the AC-3 it dropped.
#[tokio::test]
async fn a_legacy_server_gets_the_legacy_tracks_and_the_ac3_is_dropped_by_name() {
    let Some(media) = source() else {
        return;
    };
    let ac3 = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Ac3 { .. }))
        .expect("an AC-3 track")
        .spec
        .track_id;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve(listener, None));
    let mut transport = connect(addr).await;
    push_all(&mut transport, &media)
        .await
        .expect("the legacy tracks are pushed");
    assert_eq!(
        transport.dropped_tracks(),
        &[multimux::push::DroppedTrack::new(
            ac3,
            NotOffered::Codec(*b"ac-3")
        )]
    );
    transport.close();
    drop(transport);
    let (flv, _) = tokio::time::timeout(GUARD, server)
        .await
        .expect("server task must not hang")
        .expect("server task");
    let back = test_harness::collect::media_from_flv(&flv).expect("re-demux");
    assert_eq!(shape(&back), shape(&only(&media, |c| !not_legacy(c))));
}

/// A second AAC track is an E-RTMP multitrack message: a legacy server gets
/// the first one, and the second is dropped naming `mp4a`.
#[tokio::test]
async fn a_legacy_server_gets_the_first_of_two_aac_tracks() {
    let Some(media) = source() else {
        return;
    };
    let media = with_second_aac(&media);
    let second = media.tracks.last().expect("a track").spec.track_id;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve(listener, None));
    let mut transport = connect(addr).await;
    push_all(&mut transport, &media)
        .await
        .expect("the legacy tracks are pushed");
    assert_eq!(
        transport.dropped_tracks(),
        &[multimux::push::DroppedTrack::new(
            second,
            NotOffered::Codec(*b"mp4a")
        )]
    );
    transport.close();
    drop(transport);
    let (flv, _) = tokio::time::timeout(GUARD, server)
        .await
        .expect("server task must not hang")
        .expect("server task");
    let back = test_harness::collect::media_from_flv(&flv).expect("re-demux");
    let mut first = media.clone();
    first.tracks.pop();
    assert_eq!(shape(&back), shape(&first));
}

/// A server whose capabilities leave nothing to send fails the push with
/// what it did not offer.
#[tokio::test]
async fn a_push_with_nothing_offered_fails_naming_the_codec() {
    let Some(media) = source() else {
        return;
    };
    let media = only(&media, |c| matches!(c, transmux::CodecConfig::Ac3 { .. }));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve(listener, None));
    let mut transport = connect(addr).await;
    let refused = push_all(&mut transport, &media)
        .await
        .expect_err("nothing was offered");
    assert!(refused.to_string().contains("ac-3"), "{refused}");
    transport.close();
    drop(transport);
    let _ = tokio::time::timeout(GUARD, server).await;
}

/// mediamtx states no capability in its `_result` (it forwards E-RTMP
/// without saying so): the AVC + AAC + AC-3 source and the two-AAC source
/// both publish, carrying the legacy tracks.
#[tokio::test]
async fn mediamtx_takes_the_legacy_tracks_of_a_broadcast_source() {
    let Some(media) = source() else {
        return;
    };
    if !test_fixtures::process::require_tool(
        "mediamtx",
        "--version",
        test_fixtures::process::REQUIRE_EXTERNAL_TOOLS,
    ) {
        return;
    }
    let server = crate::support::mediamtx::Mediamtx::start_rtmp("push-ertmp", "  all_others:\n");
    for (path, source) in [("ac3", media.clone()), ("twoaac", with_second_aac(&media))] {
        let url = server.rtmp_url(&format!("live/{path}"));
        let cfg = RtmpTransportConfig::new(
            RtmpTarget::from_parts(&url, "live", path).expect("target"),
            multimux::source::default_timeouts(),
        );
        let mut transport = tokio::time::timeout(GUARD, RtmpTransport::connect(&url, &cfg))
            .await
            .expect("connect must not hang")
            .expect("connect to mediamtx");
        push_all(&mut transport, &source)
            .await
            .expect("mediamtx takes the legacy tracks");
        assert_eq!(transport.dropped_tracks().len(), 1, "{path}");
        let wanted = format!(
            "[path live/{path}] stream is available and online, 2 tracks (H264, MPEG-4 Audio)"
        );
        let deadline = std::time::Instant::now() + GUARD;
        while !server.log().contains(&wanted) {
            assert!(
                std::time::Instant::now() < deadline,
                "mediamtx never published {path} with the two legacy tracks:\n{}",
                server.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        transport.close();
    }
}

/// A server forwarding any codec with `Multitrack` gets all three tracks,
/// and the push stated what it can send.
#[tokio::test]
async fn a_forwarding_server_gets_every_track_and_reads_the_push_caps() {
    let Some(media) = source() else {
        return;
    };
    let caps = EnhancedCaps::new()
        .with_video_fourcc_info(vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)])
        .with_audio_fourcc_info(vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)])
        .with_caps_ex(CapsEx::MULTITRACK);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve(listener, Some(caps)));
    let mut transport = connect(addr).await;
    let tracks: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    tokio::time::timeout(GUARD, transport.setup(&tracks))
        .await
        .expect("setup must not hang")
        .expect("the server offered every codec");
    crate::support::shared_it::push_tracks_through_muxer(&mut transport, &media.tracks).await;
    transport.close();
    drop(transport);
    let (flv, stated) = tokio::time::timeout(GUARD, server)
        .await
        .expect("server task must not hang")
        .expect("server task");
    assert!(
        stated.lists(*b"ac-3") && stated.lists(*b"hvc1"),
        "{stated:?}"
    );
    assert!(
        stated
            .caps_ex
            .is_some_and(|c| c.contains(CapsEx::MULTITRACK))
    );
    let back = test_harness::collect::media_from_flv(&flv).expect("re-demux");
    let shape = |m: &test_harness::collect::Collected| {
        let mut v: Vec<_> = m
            .tracks
            .iter()
            .map(|t| (t.spec.config.name(), t.samples.len()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(shape(&back), shape(&media), "every track over real RTMP");
}
