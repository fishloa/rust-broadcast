//! A WHEP viewer and a WHEP server resource in memory, through the two
//! answers only WHEP has (draft-ietf-wish-whep): `409 Conflict` while no
//! publisher is live, then a `406 Not Acceptable` counter-offer the player
//! answers with a `PATCH` of its SDP answer.
//!
//! [`WhepPlayer`] builds each request; [`WhepSession`] is the server's session
//! resource. No HTTP stack is involved: each request body and header map goes
//! straight to the other side, as the caller's HTTP layer would carry it.
//!
//! ```text
//! cargo run -p webrtc-runtime --example whep_counter_offer
//! ```

use std::time::Duration;

use webrtc_runtime::AuthBounds;
use webrtc_runtime::session::client::WebRtcClientConfig;
use webrtc_runtime::whep::player::{Event as PlayerEvent, WhepPlayer};
use webrtc_runtime::whep::server::{Event as ServerEvent, WhepSession};

const VIEWER_OFFER: &[u8] = b"v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n";
const SERVER_OFFER: &[u8] = b"v=0\r\no=- 2 1 IN IP4 192.0.2.1\r\ns=-\r\nt=0 0\r\n";
const VIEWER_ANSWER: &[u8] = b"v=0\r\no=- 1 2 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n";

fn player() -> Result<WhepPlayer, Box<dyn std::error::Error>> {
    let config = WebRtcClientConfig::new(
        url::Url::parse("https://origin.example/whep/live")?,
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
    );
    Ok(WhepPlayer::new(config))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut viewer = player()?;
    let first = viewer.offer(VIEWER_OFFER.to_vec())?;
    println!("1. {} {}", first.method, first.url);
    let busy = WhepSession::no_publisher(Some(Duration::from_secs(5)));
    match viewer.on_response(busy) {
        Ok(event) => println!("   409 -> {event:?}"),
        Err(error) => println!("   409 -> {error}"),
    }

    let mut viewer = player()?;
    let mut session = WhepSession::new(url::Url::parse("https://origin.example/whep/live/s/42")?);
    let post = viewer.offer(VIEWER_OFFER.to_vec())?;
    let ServerEvent::SdpOffer(_) = session.on_post(post.body)? else {
        return Err("the server expected the viewer's offer".into());
    };
    let counter = session.counter_offer(SERVER_OFFER.to_vec(), None);
    println!("2. server answers {}", counter.status);
    let Some(PlayerEvent::CounterOffer(offer)) = viewer.on_response(counter)? else {
        return Err("expected a counter-offer".into());
    };
    println!("   the viewer answers a {}-byte server offer", offer.len());

    let patch = viewer.answer_counter_offer(VIEWER_ANSWER.to_vec())?;
    println!("3. {} {}", patch.method, patch.url);
    let ServerEvent::SdpAnswer(answer) = session.on_patch(patch.body, &patch.headers)? else {
        return Err("the server expected the viewer's answer".into());
    };
    println!("   server: a {}-byte SDP answer", answer.len());
    let acked = session.ack_answer("v1".into());
    viewer.on_response(acked)?;
    println!("   server state {:?}", session.state());

    let delete = viewer.terminate()?;
    session.on_delete()?;
    let done = viewer.on_response(session.ack_delete())?;
    println!("4. {} -> {done:?}", delete.method);
    if !matches!(done, Some(PlayerEvent::Terminated)) {
        return Err("expected the session to end".into());
    }
    Ok(())
}
