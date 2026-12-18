//! Issue #942 acceptance: `crate::push::drive_push` negotiates a mixed
//! track set through a real RTMP server, carrying only what FLV.as_slice() can
//! actually hold.
//!
//! `multimux/tests/it/push_rtmp.rs` already proves the RTMP transport's muxer
//! produces byte-identical FLV.as_slice() over a real, independent RTMP server; that
//! test drives the transport directly, never through `drive_push`. This
//! file closes the gap issue #942 asked about: does the *production*
//! `drive_push` loop, going through `push::egress::PushTransportEgress`'s
//! `negotiate`, actually (a) carry the AVC+AAC tracks the fixture has and
//! (b) never even attempt to carry a track FLV.as_slice() cannot hold, rather than
//! either refusing the whole push or crashing trying to frame it?

use broadcast_core::ids::TrackId;
use std::sync::Arc;
use std::time::Duration;

use crate::config::PushFormat;
use crate::push::{RtmpTransport, RtmpTransportConfig, drive_push};
use crate::support::shared_it::nz;
use broadcast_net::backoff::ReconnectPolicy;
use media_plane::trunk::{RetentionClass, Trunk};
use rtmp_runtime::server::{ServerEvent, ServerSession};
use rtmp_runtime::target::RtmpTarget;
use test_harness::values::timescale;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use transmux::TrackSpec;

static FLV: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("flv/av.flv"));

/// HANG GUARD (workspace precedent, issue #826).
const GUARD: Duration = Duration::from_secs(20);

/// A `TrackSpec` no push output in this crate can carry (neither FLV.as_slice()'s
/// AVC+AAC nor — deliberately, to make the point sharpest — anything TS
/// couldn't carry either would prove much; the point here is specifically
/// FLV.as_slice()'s narrower restriction): opaque PES private data, exactly the
/// fallback `crate::push::mod`'s pre-#942 `media_from_samples` used to
/// synthesize for an unmatched track, now instead a genuinely *declared*
/// track this test asserts gets refused rather than silently mis-framed.
fn opaque_spec(track_id: TrackId) -> TrackSpec {
    TrackSpec::new(
        track_id,
        timescale(90_000),
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        },
    )
}

#[tokio::test]
async fn drive_push_negotiates_and_carries_only_flv_compatible_tracks() {
    let media =
        test_harness::collect::media_from_flv(FLV.as_slice()).expect("demux av.flv fixture");
    assert_eq!(media.tracks.len(), 2, "fixture must carry AVC + AAC");

    // A real `Trunk`, exactly as a driver-backed ingest route mints one --
    // three tracks: the fixture's real AVC + AAC, plus one opaque track
    // `drive_push` must negotiate around, never attempt to frame.
    let trunk: Arc<Trunk> = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(256))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(64)),
    );
    let opaque_track_id = 99;
    let mut specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    specs.push(opaque_spec(TrackId::new(opaque_track_id)));
    let writer = trunk
        .writer()
        .expect("trunk has a writer (nothing else holds it yet)");
    writer.set_tracks(specs);

    // The server side: a real, independent RTMP ingest implementation --
    // same shape as `push_rtmp.rs`'s own server task.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut flv_bytes: Vec<u8> = Vec::new();
        let mut saw_publish = false;
        let mut buf = vec![0u8; 65536];
        loop {
            let n = match tokio::time::timeout(GUARD, sock.read(&mut buf)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => n,
                Ok(Err(e)) => panic!("server read failed: {e}"),
            };
            let (out, events) = session
                .handle_data(&buf[..n])
                .expect("server-side RTMP decode must not error");
            if !out.is_empty() {
                sock.write_all(&out).await.expect("server write reply");
            }
            for ev in events {
                match ev {
                    ServerEvent::Publish { .. } => saw_publish = true,
                    ServerEvent::Media { flv } => flv_bytes.extend_from_slice(&flv),
                    _ => {}
                }
            }
            // Stop on a CONTENT condition, never a byte count. The publish
            // loop sends every AVC sample, then every AAC sample, then the
            // opaque one; `av.flv`'s video track alone exceeds any small
            // byte threshold, so `flv_bytes.len() > N` could fire after the
            // video tags and before the first audio tag -- leaving the
            // assertion below to recover one track and fail. That is exactly
            // what it did: ~1 run in 8 locally, and on both CI lanes as soon
            // as a job change let this test run at all.
            //
            // Waiting for both tracks keeps the opaque-track bite intact.
            // The opaque sample is published on every cycle immediately
            // after the real ones, so by the time audio has arrived
            // `drive_push` has already been offered it and either refused it
            // (2 tracks) or framed it (3, which the assertion catches). The
            // `GUARD` read timeout is the backstop if a regression means a
            // track never arrives at all.
            let carried = test_harness::collect::media_from_flv(&flv_bytes)
                .map(|m| m.tracks.iter().filter(|t| !t.samples.is_empty()).count())
                .unwrap_or(0);
            if carried >= 2 && flv_bytes.len() > 4096 {
                break;
            }
        }
        (flv_bytes, saw_publish)
    });

    // The client side: `drive_push` itself -- the production entry point
    // `crate::origin::spawn_push_outputs` calls for a configured
    // `rtmp_push` output.
    let url = format!("rtmp://{addr}/live/test");
    let cfg = RtmpTransportConfig::new(
        RtmpTarget::parse(&url).expect("a valid test target"),
        crate::source::default_timeouts(),
    );
    let cancel = CancellationToken::new();
    let push_cancel = cancel.clone();
    let push_task = tokio::spawn(async move {
        drive_push::<RtmpTransport>(
            trunk,
            url,
            cfg,
            PushFormat::Ts,
            ReconnectPolicy::doubling(
                Duration::from_millis(100),
                Duration::from_millis(1_000),
                broadcast_net::backoff::RetryLimit::Forever,
            ),
            push_cancel,
        )
        .await
    });

    // Publish the fixture's real samples (and one opaque-track sample the
    // negotiated selection must exclude) on a loop -- `Trunk::subscribe`
    // starts from "now", not backlog, so `drive_push`'s cursor must already
    // be subscribed before a publish is visible to it; resending covers the
    // race the same way `dispatch_ingest.rs`'s own UDP-resend loop does.
    let opaque_sample = transmux::ir::Sample::new(
        bytes::Bytes::from_static(&[0xAA, 0xBB, 0xCC, 0xDD]),
        Some(0),
        Some(0),
        Some(3_000),
        true,
    )
    .expect("valid timing");
    let publish_media = media.clone();
    let publish_task = tokio::spawn(async move {
        loop {
            for track in &publish_media.tracks {
                for sample in &track.samples {
                    writer.publish(track.spec.track_id, RetentionClass::Timed, sample.clone());
                }
            }
            writer.publish(
                TrackId::new(opaque_track_id),
                RetentionClass::Timed,
                opaque_sample.clone(),
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let (flv_bytes, saw_publish) = tokio::time::timeout(GUARD, server)
        .await
        .expect("server task must not hang")
        .expect("server task panicked");
    publish_task.abort();
    cancel.cancel();
    let _ = tokio::time::timeout(GUARD, push_task).await;

    assert!(saw_publish, "server must have accepted the publish");
    assert!(!flv_bytes.is_empty(), "server must have received media");

    // THE BITE: re-demux what the real server received. If `drive_push`
    // had tried to carry the opaque track through RTMP's FLV.as_slice() framing (the
    // pre-#942 shape had no structured way to refuse it at all), this
    // would either fail to demux or recover garbage frames; if `negotiate`
    // had refused the *whole* push over one non-carriable track (an
    // overly blunt fix), no media would ever have arrived at all.

    let media2 = test_harness::collect::media_from_flv(&flv_bytes)
        .expect("re-demux the RTMP-received FLV.as_slice() tags");
    assert_eq!(
        media2.tracks.len(),
        2,
        "server must recover exactly AVC + AAC -- never a third, opaque track"
    );
    for track in &media2.tracks {
        assert!(
            media
                .tracks
                .iter()
                .any(|t| t.spec.track_id == track.spec.track_id),
            "every recovered track must be one of the fixture's real AVC/AAC tracks"
        );
        assert!(
            !track.samples.is_empty(),
            "each carried track must have real samples"
        );
    }
}

/// Issue #5028: on a graceful stop the RTMP push sends the closing command
/// sequence (`FCUnpublish`, then `deleteStream`) through the session engine
/// before it drops the TCP connection, after the FLV tail. The server session
/// is the real ingest engine; the test also decodes the socket bytes itself
/// so it sees every command in arrival order.
#[tokio::test]
async fn a_graceful_rtmp_push_stop_sends_fcunpublish_then_delete_stream_before_eof() {
    use broadcast_core::ParseWith;
    use rtmp_runtime::amf0::Command;
    use rtmp_runtime::chunk::ChunkAssembler;
    use tokio::sync::mpsc;

    let media =
        test_harness::collect::media_from_flv(FLV.as_slice()).expect("demux av.flv fixture");
    let trunk: Arc<Trunk> = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(256))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(64)),
    );
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let writer = trunk
        .writer()
        .expect("trunk has a writer (nothing else holds it yet)");
    writer.set_tracks(specs);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let (saw_media_tx, mut saw_media_rx) = mpsc::channel::<()>(1);
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut tap = ChunkAssembler::new(rtmp_runtime::chunk::ChunkLimits::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut handshake_bytes_left = tap_handshake_bytes();
        let mut saw_eof = false;
        let mut messages: Vec<WireMessage> = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            let n = match tokio::time::timeout(GUARD, sock.read(&mut buf)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => n,
                Ok(Err(e)) => panic!("server read failed: {e}"),
            };
            let (out, events) = session
                .handle_data(&buf[..n])
                .expect("server-side RTMP decode must not error");
            if !out.is_empty() {
                sock.write_all(&out).await.expect("server write reply");
            }
            for ev in events {
                match ev {
                    ServerEvent::Eof => saw_eof = true,
                    ServerEvent::Media { .. } => {
                        let _ = saw_media_tx.try_send(());
                    }
                    _ => {}
                }
            }
            let mut chunk_bytes = &buf[..n];
            if handshake_bytes_left > 0 {
                let skip = handshake_bytes_left.min(chunk_bytes.len());
                handshake_bytes_left -= skip;
                chunk_bytes = &chunk_bytes[skip..];
            }
            if chunk_bytes.is_empty() {
                continue;
            }
            tap.feed(chunk_bytes);
            while let Some(msg) = tap.next_message().expect("tap decodes the push") {
                if let Some(rtmp_runtime::message::ProtocolControl::SetChunkSize(size)) =
                    rtmp_runtime::message::ProtocolControl::from_message(&msg)
                        .expect("protocol control")
                {
                    tap.adopt_peer_chunk_size(size).expect("tap chunk size");
                }
                match msg.message_type_id {
                    rtmp_runtime::message::MessageTypeId::CommandAmf0 => {
                        let cmd = Command::parse_with(
                            &msg.payload,
                            &rtmp_runtime::amf0::Amf0Limits::for_profile(
                                broadcast_core::Profile::Server,
                            ),
                        )
                        .expect("amf0 command");
                        messages.push(WireMessage::Command(cmd.name));
                    }
                    rtmp_runtime::message::MessageTypeId::Audio
                    | rtmp_runtime::message::MessageTypeId::Video => {
                        messages.push(WireMessage::Media);
                    }
                    _ => {}
                }
            }
        }
        (messages, saw_eof)
    });

    let url = format!("rtmp://{addr}/live/test");
    let cfg = RtmpTransportConfig::new(
        RtmpTarget::parse(&url).expect("a valid test target"),
        crate::source::default_timeouts(),
    );
    let cancel = CancellationToken::new();
    let push_cancel = cancel.clone();
    let push_task = tokio::spawn(async move {
        drive_push::<RtmpTransport>(
            trunk,
            url,
            cfg,
            PushFormat::Ts,
            ReconnectPolicy::doubling(
                Duration::from_millis(100),
                Duration::from_millis(1_000),
                broadcast_net::backoff::RetryLimit::Forever,
            ),
            push_cancel,
        )
        .await
    });

    let publish_media = media.clone();
    let publish_task = tokio::spawn(async move {
        loop {
            for track in &publish_media.tracks {
                for sample in &track.samples {
                    writer.publish(track.spec.track_id, RetentionClass::Timed, sample.clone());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    tokio::time::timeout(GUARD, saw_media_rx.recv())
        .await
        .expect("the server must receive media")
        .expect("channel open");
    cancel.cancel();
    let _ = tokio::time::timeout(GUARD, push_task)
        .await
        .expect("the push task must end on cancel");
    publish_task.abort();

    let (messages, saw_eof) = tokio::time::timeout(GUARD, server)
        .await
        .expect("server task must not hang")
        .expect("server task panicked");
    assert!(saw_eof, "the server must see the stream end");
    let position = |name: &str| {
        messages
            .iter()
            .position(|m| matches!(m, WireMessage::Command(c) if c == name))
    };
    let delete = position("deleteStream").expect("deleteStream must be sent before the close");
    let unpublish = position("FCUnpublish").expect("FCUnpublish must be sent before deleteStream");
    assert!(
        unpublish < delete,
        "FCUnpublish must precede deleteStream: {messages:?}"
    );
    assert!(
        !messages[delete + 1..]
            .iter()
            .any(|m| matches!(m, WireMessage::Media)),
        "no media may follow the closing commands on the wire: {messages:?}"
    );
}

/// One message the server decoded from the push's wire bytes, in arrival
/// order.
#[derive(Debug, PartialEq, Eq)]
enum WireMessage {
    /// An AMF0 command, by name.
    Command(String),
    /// An audio or video message.
    Media,
}

/// Bytes of the client's C0+C1+C2 simple handshake before its first RTMP
/// chunk (Adobe RTMP 1.0 §5.2).
fn tap_handshake_bytes() -> usize {
    1 + 2 * rtmp_runtime::handshake::HANDSHAKE_PACKET_LEN
}
