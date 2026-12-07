//! Trickle ICE and an ICE restart on an established WHIP session (RFC 9725
//! §4.3), both ends in memory.
//!
//! The encoder ([`WhipClient`]) sends its candidates with
//! [`WhipClient::flush_candidates`]; the server resource ([`WhipSession`])
//! checks the `If-Match` entity tag, and the fragment is read with
//! [`ice_fragment::parse_fragment`] and checked against the session's ICE
//! credentials with [`ice_fragment::validate_trickle`]. The encoder then
//! restarts ICE with new credentials: the server plans the restart with
//! [`ice_fragment::plan_restart`] (new local credentials and the answer
//! fragment) and answers with [`WhipSession::ack_restart`] and a new entity
//! tag.
//!
//! ```text
//! cargo run -p webrtc-runtime --example whip_ice_restart
//! ```

use webrtc_runtime::AuthBounds;
use webrtc_runtime::ice_fragment::{parse_fragment, plan_restart, validate_trickle};
use webrtc_runtime::session::client::WebRtcClientConfig;
use webrtc_runtime::whip::client::{Event as ClientEvent, WhipClient};
use webrtc_runtime::whip::server::{Event as ServerEvent, WhipSession};

const OFFER: &[u8] = b"v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n";
const ANSWER: &[u8] = b"v=0\r\no=- 2 1 IN IP4 192.0.2.1\r\ns=-\r\nt=0 0\r\n";
const ENCODER_UFRAG: &str = "encA";
const TRICKLE: &str = "a=ice-ufrag:encA\r\na=ice-pwd:encoderpassword0000000a\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\n\
a=candidate:1 1 udp 2130706431 198.51.100.7 50000 typ host\r\n";
const RESTART: &str = "a=ice-ufrag:encB\r\na=ice-pwd:encoderpassword0000000b\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\n\
a=candidate:1 1 udp 2130706431 198.51.100.7 50002 typ host\r\n";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = WhipClient::new(WebRtcClientConfig::new(
        url::Url::parse("https://origin.example/whip/live")?,
        AuthBounds::for_profile(broadcast_core::Profile::Headend)
            .with_max_replays(1)
            .with_limits(
                broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_cookie_bytes(4096)
                    .with_max_cookies(8)
                    .with_max_path_bytes(1024)
                    .with_max_header_bytes(8192)
                    .with_max_challenges(8),
            ),
    ));
    let mut session = WhipSession::new(url::Url::parse("https://origin.example/whip/s/7")?);
    let post = client.offer(OFFER.to_vec())?;
    session.on_post(post.body)?;
    client.on_response(session.accept(ANSWER.to_vec(), "v1".into()))?;
    println!("established: session resource {}", session.session_url());

    let patch = client.flush_candidates(TRICKLE.as_bytes().to_vec())?;
    println!(
        "trickle {} with If-Match {:?}",
        patch.method,
        patch.headers.get(http::header::IF_MATCH)
    );
    if let ServerEvent::TrickleIce { .. } = session.on_patch(patch.body.clone(), &patch.headers)? {
        let fragment = parse_fragment(&patch.body)?;
        validate_trickle(&fragment, ENCODER_UFRAG)?;
        println!(
            "  {} candidate(s): {:?}",
            fragment.candidates.len(),
            fragment.candidates
        );
    }
    client.on_response(session.ack_trickle())?;

    let restart = client.ice_restart(RESTART.as_bytes().to_vec())?;
    session.on_patch(restart.body.clone(), &restart.headers)?;
    let local_candidates = ["1 1 udp 2130706431 192.0.2.1 40000 typ host".to_owned()];
    let plan = plan_restart(&restart.body, ENCODER_UFRAG, &local_candidates, |len| {
        "s".repeat(len)
    })?;
    println!(
        "restart: remote ufrag {} -> {}, new local ufrag of {} chars",
        ENCODER_UFRAG,
        plan.restart.remote_ufrag,
        plan.restart.local_ufrag.len()
    );
    let answered =
        client.on_response(session.ack_restart(plan.answer.into_bytes(), "v2".into()))?;
    match answered {
        Some(ClientEvent::IceRestart { new_etag, .. }) => {
            println!("client restarted, ETag now {new_etag:?}")
        }
        other => return Err(format!("expected the restart answer, got {other:?}").into()),
    }
    Ok(())
}
