//! RTMP push of Enhanced RTMP codecs ("Enhancing NetConnection connect
//! Command", "Multitrack Streaming via Enhanced RTMP") to a real RTMP server
//! (`rtmp_runtime::server::ServerSession`) over TCP loopback.
//!
//! The push states the codecs it can send in `connect`, and sends an E-RTMP
//! codec or a further track only when the server's `_result` offered it: a
//! legacy server gets a typed refusal naming the codec, a server that
//! forwards any codec with `Multitrack` gets every track and reads them back.

use multimux::push::{PushTransport, RtmpTransport, RtmpTransportConfig};
use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, FourCcInfo};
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

/// A server that states no E-RTMP capability gets no E-RTMP codec: the
/// push refuses, naming the codec.
#[tokio::test]
async fn a_legacy_server_is_refused_the_ac3_track_by_name() {
    let Some(media) = source() else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve(listener, None));
    let mut transport = connect(addr).await;
    let tracks: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let refused = tokio::time::timeout(GUARD, transport.setup(&tracks))
        .await
        .expect("setup must not hang")
        .expect_err("the server offered no E-RTMP codec");
    assert!(refused.to_string().contains("ac-3"), "{refused}");
    transport.close();
    drop(transport);
    let _ = tokio::time::timeout(GUARD, server).await;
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
