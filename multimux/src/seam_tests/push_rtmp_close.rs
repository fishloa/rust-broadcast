//! Issue #5028 review (MEDIUM): the held tail write and the closing command
//! sequence share one close deadline (`PUSH_CLOSE_FLUSH_TIMEOUT` from the
//! start of the close); once the last write was cut off mid-message, no
//! closing command is sent and the transport is closed synchronously.

use std::time::Duration;

use crate::defaults::{EGRESS_REBIND_GRACE, PUSH_CLOSE_FLUSH_TIMEOUT};
use crate::push::{PushTransport, PushTransportEgress, RtmpTransport, RtmpTransportConfig};
use broadcast_core::ParseWith;
use media_plane::SampleCursorItem;
use media_plane::egress::PushEgress;
use rtmp_runtime::amf0::Command;
use rtmp_runtime::chunk::ChunkAssembler;
use rtmp_runtime::server::{ServerEvent, ServerSession};
use rtmp_runtime::target::RtmpTarget;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static FLV: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("flv/av.flv"));

/// The RTMP peer's receive buffer: small, so a few frames fill the TCP window
/// once the peer stops reading.
const PEER_RCVBUF: usize = 4096;
/// Synthetic video samples published before the close: enough bytes to fill
/// the window and leave a held tail the close cannot write.
const FILL_FRAMES: usize = 600;
/// Bytes of each synthetic video sample.
const FILL_BYTES: usize = 8 * 1024;

/// The client's C0+C1+C2 simple handshake before its first RTMP chunk (Adobe
/// RTMP 1.0 §5.2).
const HANDSHAKE_PREFIX: usize = 1 + 2 * rtmp_runtime::handshake::HANDSHAKE_PACKET_LEN;

/// A peer that accepts a real RTMP publish, then stops reading the socket so
/// the TCP window fills. Once the client has closed, it drains what arrived
/// and returns the commands it decoded from those wire bytes.
fn spawn_stalled_peer(
    listener: TcpListener,
    resume_reading: tokio::sync::oneshot::Receiver<()>,
) -> tokio::task::JoinHandle<Vec<String>> {
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut raw = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            let n = sock.read(&mut buf).await.expect("server read");
            assert!(n > 0, "the publish must precede the stall");
            raw.extend_from_slice(&buf[..n]);
            let (out, events) = session.handle_data(&buf[..n]).expect("server decode");
            if !out.is_empty() {
                sock.write_all(&out).await.expect("server reply");
            }
            if events
                .iter()
                .any(|e| matches!(e, ServerEvent::Publish { .. }))
            {
                break;
            }
        }
        // Stop reading until the test says the close is over: the client's
        // writes fill the TCP window. What reached this side before the
        // client closed is drained and decoded below.
        let _ = resume_reading.await;
        while let Ok(n) = sock.read(&mut buf).await {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let mut tap = ChunkAssembler::new(rtmp_runtime::chunk::ChunkLimits::for_profile(
            broadcast_core::Profile::Server,
        ));
        let bytes = &raw[HANDSHAKE_PREFIX.min(raw.len())..];
        tap.feed(bytes);
        let mut commands = Vec::new();
        while let Ok(Some(msg)) = tap.next_message() {
            if let Some(rtmp_runtime::message::ProtocolControl::SetChunkSize(size)) =
                rtmp_runtime::message::ProtocolControl::from_message(&msg).expect("control")
            {
                tap.adopt_peer_chunk_size(size).expect("chunk size");
            }
            if msg.message_type_id == rtmp_runtime::message::MessageTypeId::CommandAmf0
                && let Ok(cmd) = Command::parse_with(
                    &msg.payload,
                    &rtmp_runtime::amf0::Amf0Limits::for_profile(broadcast_core::Profile::Server),
                )
            {
                commands.push(cmd.name);
            }
        }
        commands
    })
}

/// Bind the IPv6 loopback with a small receive buffer: an IPv6 literal target
/// connects without a DNS lookup, whose blocking thread a paused clock would
/// outrun.
fn listener_with_small_window() -> Option<TcpListener> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )
    .ok()?;
    sock.set_only_v6(true).ok()?;
    sock.set_recv_buffer_size(PEER_RCVBUF).ok()?;
    sock.set_reuse_address(true).ok()?;
    sock.bind(&"[::1]:0".parse::<std::net::SocketAddr>().ok()?.into())
        .ok()?;
    sock.listen(16).ok()?;
    sock.set_nonblocking(true).ok()?;
    TcpListener::from_std(sock.into()).ok()
}

/// Await `future` while a zero-duration sleep keeps the paused clock from
/// jumping to a pending timer deadline before the socket readiness the future
/// waits on is delivered: the nearest timer stays at "now", so auto-advance
/// moves time by zero and the runtime polls the reactor again.
async fn hold_paused_time<F: std::future::Future>(future: F) -> F::Output {
    let ticker = tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::ZERO).await;
        }
    });
    let output = future.await;
    ticker.abort();
    output
}

/// An RTMP peer that stops reading (TCP window full) followed by a graceful
/// stop: the held tail's write is cut off at the close deadline, the closing
/// commands are not queued after it, and the close returns before the egress
/// rebind grace.
#[tokio::test(start_paused = true)]
async fn a_cut_off_rtmp_tail_skips_the_closing_commands_and_ends_before_the_grace() {
    let media =
        test_harness::collect::media_from_flv(FLV.as_slice()).expect("demux av.flv fixture");
    let video = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("a video track")
        .spec
        .clone();

    let Some(listener) = listener_with_small_window() else {
        eprintln!(
            "SKIP a_cut_off_rtmp_tail_skips_the_closing_commands_and_ends_before_the_grace: \
             no IPv6 loopback on this host"
        );
        return;
    };
    let addr = listener.local_addr().expect("addr");
    let (resume_reading, resume_rx) = tokio::sync::oneshot::channel();
    let peer = spawn_stalled_peer(listener, resume_rx);

    let url = format!("rtmp://{addr}/live/test");
    let cfg = RtmpTransportConfig::new(
        RtmpTarget::parse(&url).expect("a valid test target"),
        crate::source::default_timeouts(),
    );
    // The clock is paused from the start so every timer of the connection is
    // a paused-clock timer. A zero-duration sleep keeps the next timer at
    // "now" while the connection handshakes, so the paused clock does not
    // jump to the handshake deadline while the socket's readiness for the
    // connect is on its way.
    let mut transport = hold_paused_time(RtmpTransport::connect(&url, &cfg))
        .await
        .expect("connect");
    hold_paused_time(transport.setup(std::slice::from_ref(&video)))
        .await
        .expect("setup");

    let mut egress = PushTransportEgress::new(transport);
    let specs = vec![video.clone()];
    assert!(matches!(
        egress.negotiate(&specs),
        media_plane::egress::NegotiationOutcome::Accepted(_)
    ));

    // Feed enough frames that the socket write blocks against the window the
    // peer already closed; the last frames stay held by the interleave.
    let frame_ticks = i64::from(video.timescale.get()) / 25;
    for frame in 0..FILL_FRAMES {
        let ticks = i64::try_from(frame).expect("small") * frame_ticks;
        let sample = transmux::ir::Sample::new(
            vec![0x17, 0x01, 0, 0, 0]
                .into_iter()
                .chain(std::iter::repeat_n(0x55u8, FILL_BYTES))
                .collect::<Vec<u8>>(),
            Some(ticks),
            Some(ticks),
            u32::try_from(frame_ticks).ok(),
            true,
        )
        .expect("sample timing");
        egress
            .send(&SampleCursorItem::Timed {
                track_id: video.track_id,
                sample,
            })
            .expect("send");
    }

    let started = tokio::time::Instant::now();
    crate::push::finish_and_close(&mut egress, "").await;
    let elapsed = started.elapsed();
    assert!(
        egress.write_cut_off(),
        "the held tail's write was cut off before the close finished"
    );
    assert!(
        elapsed < EGRESS_REBIND_GRACE,
        "the close took {elapsed:?}, past the rebind grace (one deadline of {PUSH_CLOSE_FLUSH_TIMEOUT:?})"
    );
    assert!(
        elapsed >= PUSH_CLOSE_FLUSH_TIMEOUT,
        "the held tail must be cut at the deadline, took {elapsed:?}"
    );

    let _ = resume_reading.send(());
    let commands = hold_paused_time(peer).await.expect("peer task");
    assert!(
        !commands
            .iter()
            .any(|c| c == "deleteStream" || c == "FCUnpublish"),
        "no closing command may be queued after the cut-off: {commands:?}"
    );
}
