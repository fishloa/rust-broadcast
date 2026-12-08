//! `play_plan` — pull a two-track stream the way a sans-IO host does:
//! `DESCRIBE`, one `SETUP` per media section, `PLAY`, then a keepalive
//! (RFC 2326 §10.2, §10.4, §10.5, Appendix C.1.1).
//!
//! The server's `DESCRIBE` body is built with [`session_description`] and
//! served through [`RtspServerConfig::with_describe_sdp`]. The client plans from
//! that body with [`PlayPlan::from_describe`] (absolute `SETUP` URIs and an
//! interleaved channel pair per track), hands each negotiated `Transport` back
//! with [`PlayPlan::accept_setup`], and sends `PLAY` to [`PlayPlan::play_uri`].
//! When [`ClientSession::next_deadline`] passes, [`ClientSession::on_deadline`]
//! produces the keepalive request. Everything runs in memory.
//!
//! ```text
//! cargo run -p rtsp-runtime --example play_plan
//! ```

use core::time::Duration;
use std::net::{IpAddr, Ipv4Addr};

use broadcast_common::sdp::{SdpMedia, SdpMediaType};
use broadcast_core::stage::Instant;
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::sdp::SessionOrigin;
use rtsp_runtime::{
    ClientEvent, ClientSession, PlayPlan, RtspClientConfig, RtspLimits, RtspServerConfig,
    ServerSession, SessionIdSource, SessionState, session_description,
};

const URL: &str = "rtsp://127.0.0.1/stream";
const TIMEOUT: Duration = Duration::from_secs(10);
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

fn describe_body() -> Result<String, rtsp_runtime::Error> {
    let mut video = SdpMedia::rtp_avp(SdpMediaType::Video, "96");
    video.add_attribute_with_value("rtpmap", "96 H264/90000");
    video.add_attribute_with_value("control", "trackID=0");
    let mut audio = SdpMedia::rtp_avp(SdpMediaType::Audio, "97");
    audio.add_attribute_with_value("rtpmap", "97 MPEG4-GENERIC/48000/2");
    audio.add_attribute_with_value("control", "trackID=1");
    let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    session_description(
        "camera",
        &SessionOrigin::new(1, 1, host),
        host,
        &[video, audio],
    )
}

fn exchange(
    client: &mut ClientSession,
    server: &mut ServerSession,
    request: &[u8],
) -> Result<Vec<ClientEvent>, rtsp_runtime::Error> {
    let (response, _) = server.handle_request(request)?;
    client.handle_data_strict(&response)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sdp = describe_body()?;
    let mut server = ServerSession::new(
        RtspServerConfig::new(
            LIMITS,
            Timeouts::for_profile(broadcast_core::Profile::Headend)
                .with_connect(TIMEOUT)
                .with_handshake(TIMEOUT)
                .with_read_idle(TIMEOUT)
                .with_write(TIMEOUT),
        )
        .with_session_ids(SessionIdSource::counter(0x0123_4567_89ab_cdef))
        .with_describe_sdp(sdp),
    )?;
    let mut client = ClientSession::new(RtspClientConfig::new(LIMITS))?;

    let request = client.describe(URL)?;
    let body = match exchange(&mut client, &mut server, &request)?.pop() {
        Some(ClientEvent::Response { body, .. }) => String::from_utf8(body)?,
        other => return Err(format!("expected the DESCRIBE answer, got {other:?}").into()),
    };
    let url = url::Url::parse(URL)?;
    let mut plan = PlayPlan::from_describe(&url, None, None, &body, 0, 8)?;

    for index in 0..plan.setups().len() {
        let setup = plan.setups()[index].clone();
        let request = client.setup(&setup.control, &setup.transport)?;
        exchange(&mut client, &mut server, &request)?;
        let negotiated = client.take_negotiated_transport();
        plan.accept_setup(index, negotiated.as_ref())?;
        println!(
            "SETUP {} -> channels {:?}",
            setup.control,
            plan.channels(index)
        );
    }
    let request = client.play(plan.play_uri())?;
    exchange(&mut client, &mut server, &request)?;
    println!("PLAY {} -> {:?}", plan.play_uri(), client.state());

    let session = plan.into_session(body);
    for track in &session.tracks {
        println!(
            "track {} on interleaved channel {}",
            track.control, track.channel
        );
    }

    let now = Instant::from_millis(0);
    client.mark_activity(now);
    let due = client
        .next_deadline()
        .ok_or("a playing session keeps the server's timeout alive")?;
    if let Some(keepalive) = client.on_deadline(due)? {
        println!(
            "keepalive {} due after {:?}",
            client.keepalive_method(),
            client.keepalive_interval()
        );
        exchange(&mut client, &mut server, &keepalive)?;
    }
    if client.state() != SessionState::Playing || session.tracks.len() != 2 {
        return Err("expected two tracks playing".into());
    }
    Ok(())
}
