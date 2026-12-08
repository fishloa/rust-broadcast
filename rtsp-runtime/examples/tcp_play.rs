//! `tcp_play` — the tokio adapter over a real TCP connection on 127.0.0.1:
//! an [`AsyncRtspServer`] answers, an [`AsyncRtspClient`] pulls with
//! [`AsyncRtspClient::start_play`] (`DESCRIBE`, every `SETUP`, `PLAY`), and the
//! server pushes one interleaved RTP packet the client receives with
//! [`AsyncRtspClient::recv_interleaved`].
//!
//! ```text
//! cargo run -p rtsp-runtime --features tokio --example tcp_play
//! ```

use core::time::Duration;
use std::net::{IpAddr, Ipv4Addr};

use broadcast_common::sdp::{SdpMedia, SdpMediaType};
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::client::ClientEvent;
use rtsp_runtime::sdp::SessionOrigin;
use rtsp_runtime::server::ServerEvent;
use rtsp_runtime::{
    AsyncRtspClient, AsyncRtspServer, ClientSession, Method, RtspClientConfig, RtspClientIoConfig,
    RtspLimits, RtspServerConfig, SessionIdSource, session_description,
};
use tokio::net::TcpListener;

const TIMEOUT: Duration = Duration::from_secs(5);
const LIMITS: RtspLimits = RtspLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_head_bytes(64 * 1024)
    .with_max_message_bytes(2 * 1024 * 1024)
    .with_max_inbound_bytes(1024 * 1024)
    .with_max_pending_requests(64)
    .with_max_session_warnings(16)
    .with_min_keepalive_interval(Duration::from_secs(1))
    .with_max_pending_media_frames(1024)
    .with_max_drain_items(64)
    .with_max_auth_retries(3)
    .with_max_auth_challenges(16);
const RTP: [u8; 14] = [0x80, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0xde, 0xad];

fn timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(TIMEOUT)
        .with_handshake(TIMEOUT)
        .with_read_idle(TIMEOUT)
        .with_write(TIMEOUT)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut video = SdpMedia::rtp_avp(SdpMediaType::Video, "96");
    video.add_attribute_with_value("rtpmap", "96 H264/90000");
    video.add_attribute_with_value("control", "trackID=0");
    let sdp = session_description("camera", &SessionOrigin::new(1, 1, host), host, &[video])?;

    let listener = TcpListener::bind((host, 0)).await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let config = RtspServerConfig::new(LIMITS, timeouts())
            .with_session_ids(SessionIdSource::counter(7))
            .with_describe_sdp(sdp);
        let mut server = AsyncRtspServer::from_stream(stream, config)?;
        while let Some(events) = server.next_request().await? {
            let played = events.iter().any(|event| {
                matches!(
                    event,
                    ServerEvent::RequestAccepted {
                        method: Method::Play,
                        ..
                    }
                )
            });
            if played {
                server.send_interleaved(0, &RTP).await?;
            }
        }
        Ok::<_, rtsp_runtime::Error>(())
    });

    let session = ClientSession::new(RtspClientConfig::new(LIMITS))?;
    let mut client =
        AsyncRtspClient::connect(addr, RtspClientIoConfig::new(session, timeouts())).await?;
    let url = url::Url::parse(&format!("rtsp://{addr}/stream"))?;
    let play = client.start_play(&url, 0, 8).await?;
    for track in &play.tracks {
        println!("playing {} on channel {}", track.control, track.channel);
    }
    match client.recv_interleaved().await? {
        Some(ClientEvent::MediaData { channel, data }) => {
            println!("RTP on channel {channel}: {} bytes", data.len());
        }
        other => return Err(format!("expected media, got {other:?}").into()),
    }
    client.teardown(url.as_str()).await?;
    drop(client);
    server.await??;
    Ok(())
}
