//! WHIP (RFC 9725) state-machine round-trip tests.
//!
//! Exercises the full client and server lifecycle — SDP offer/answer,
//! trickle ICE, ICE restart, teardown — and verifies state transitions
//! and wrong-state rejections at each step.

use headers::HeaderMapExt;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use webrtc_runtime::Error;
use webrtc_runtime::whip::client::{self, WhipClient};
use webrtc_runtime::whip::server::{self, WhipSession};

/// The endpoint and session URL as the parsed values the state machines take.
fn endpoint() -> url::Url {
    url::Url::parse(ENDPOINT).expect("endpoint")
}

fn session_url() -> url::Url {
    url::Url::parse(SESSION).expect("session URL")
}

const ENDPOINT: &str = "https://whip.example.com/pub";
const SESSION: &str = "https://whip.example.com/session/abc123";
const SDP_OFFER: &[u8] = b"v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\n";
const SDP_ANSWER: &[u8] = b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n";
const ICE_FRAG: &[u8] = b"a=ice-ufrag:test\r\na=ice-pwd:test\r\n";

/// Headers of a PATCH request carrying `If-Match: <value>`.
/// PATCH headers: the RFC 9725 §4 trickle-ICE media type, plus `If-Match`.
fn if_match(value: &str) -> HeaderMap {
    let mut m = trickle_ct();
    m.insert(header::IF_MATCH, HeaderValue::from_str(value).unwrap());
    m
}

fn trickle_ct() -> HeaderMap {
    let mut m = HeaderMap::new();
    m.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/trickle-ice-sdpfrag"),
    );
    m
}

// ---------------------------------------------------------------------------
// Client tests
// ---------------------------------------------------------------------------

#[test]
fn whip_client_full_lifecycle() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    assert_eq!(*client.state(), client::State::Idle);

    // 1. offer() — transitions Idle -> OfferSent
    let req = client.offer(SDP_OFFER.to_vec()).unwrap();
    assert_eq!(req.method, http::Method::POST);
    assert_eq!(req.url.as_str(), ENDPOINT);
    assert_eq!(req.content_type().unwrap().to_string(), "application/sdp");
    assert_eq!(req.body, SDP_OFFER);
    assert_eq!(*client.state(), client::State::OfferSent);

    // 2. on_response(201) — transitions OfferSent -> Established
    let event = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("etag1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();
    assert!(matches!(event, Some(client::Event::SdpAnswer(ref a)) if a == SDP_ANSWER));
    assert!(matches!(
        client.state(),
        client::State::Established { session_url, etag }
            if session_url.as_str() == SESSION && etag.as_deref() == Some("etag1")
    ));

    // 3. flush_candidates() — stays Established, sends PATCH
    let req = client.flush_candidates(ICE_FRAG.to_vec()).unwrap();
    assert_eq!(req.method, http::Method::PATCH);
    assert_eq!(req.url.as_str(), SESSION);
    assert_eq!(
        req.content_type().unwrap().to_string(),
        "application/trickle-ice-sdpfrag"
    );
    // If-Match header should carry the ETag
    let if_match = req.headers.get("If-Match");
    assert!(if_match.is_some());
    assert_eq!(if_match.unwrap(), "\"etag1\"");

    // 4. on_response(204) — trickle acknowledged, no event
    let event = client
        .on_response(client::HttpResponse::new(StatusCode::NO_CONTENT))
        .unwrap();
    assert!(event.is_none());

    // 5. terminate() — sends DELETE
    let req = client.terminate().unwrap();
    assert_eq!(req.method, http::Method::DELETE);
    assert_eq!(req.url.as_str(), SESSION);
    assert!(req.body.is_empty());

    // 6. on_response(200, no ETag) — transitions Established -> Closed
    let event = client
        .on_response(client::HttpResponse::new(StatusCode::OK))
        .unwrap();
    assert!(matches!(event, Some(client::Event::Terminated)));
    assert_eq!(*client.state(), client::State::Closed);
}

#[test]
fn whip_client_wrong_state_errors() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));

    // flush_candidates in Idle -> error
    let err = client.flush_candidates(ICE_FRAG.to_vec());
    assert!(matches!(err, Err(webrtc_runtime::Error::WrongState { .. })));
    assert!(
        matches!(err.unwrap_err(), Error::WrongState { operation, .. } if operation.contains("established"))
    );

    // terminate in Idle -> error
    assert!(matches!(
        client.terminate(),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));

    // ice_restart in Idle -> error
    assert!(matches!(
        client.ice_restart(ICE_FRAG.to_vec()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));

    // on_response in Idle -> error
    let err = client.on_response(client::HttpResponse::new(StatusCode::OK));
    assert!(matches!(err.unwrap_err(), Error::WrongState { .. }));

    // Advance to OfferSent
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    assert_eq!(*client.state(), client::State::OfferSent);

    // offer() again in OfferSent -> error
    let err = client.offer(SDP_OFFER.to_vec());
    assert!(matches!(
        err.unwrap_err(),
        Error::WrongState { operation, .. } if operation == "offer"
    ));

    // flush_candidates in OfferSent -> error
    assert!(matches!(
        client.flush_candidates(ICE_FRAG.to_vec()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));

    // Advance to Established
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("e1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();

    // Move to Closed
    let _ = client.terminate().unwrap();
    let _ = client
        .on_response(client::HttpResponse::new(StatusCode::OK))
        .unwrap();
    assert_eq!(*client.state(), client::State::Closed);

    // Everything fails in Closed
    assert!(matches!(
        client.offer(SDP_OFFER.to_vec()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
    assert!(matches!(
        client.flush_candidates(ICE_FRAG.to_vec()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
    assert!(matches!(
        client.terminate(),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
}

#[test]
fn whip_client_ice_restart() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("etag-v1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();

    // ICE restart — sends PATCH with If-Match: "*"
    let restart_frag = b"a=ice-ufrag:new\r\na=ice-pwd:new\r\n";
    let req = client.ice_restart(restart_frag.to_vec()).unwrap();
    assert_eq!(req.method, http::Method::PATCH);
    assert_eq!(req.url.as_str(), SESSION);
    let if_match = req.headers.get("If-Match").map(|v| v.to_str().unwrap());
    assert_eq!(if_match, Some("*"));

    // Server responds 200 with new ETag + server's new fragment
    let server_frag = b"a=ice-ufrag:srv\r\na=ice-pwd:srv\r\n";
    let event = client
        .on_response(
            client::HttpResponse::new(StatusCode::OK)
                .with_content_type("application/trickle-ice-sdpfrag")
                .unwrap()
                .with_etag("etag-v2")
                .unwrap()
                .with_body(server_frag.to_vec()),
        )
        .unwrap();

    match event {
        Some(client::Event::IceRestart {
            sdp_fragment,
            new_etag,
        }) => {
            assert_eq!(sdp_fragment, server_frag);
            assert_eq!(new_etag, "etag-v2");
        }
        other => panic!("expected IceRestart event, got {other:?}"),
    }

    // Verify ETag was updated in state
    assert!(matches!(
        client.state(),
        client::State::Established { etag: Some(e), .. } if e == "etag-v2"
    ));
}

// Regression (audit run-09 W21): a trickle-ICE PATCH answered `200` with an
// `ETag` must NOT be misread as an ICE-restart answer — before request-kind
// tracking, `handle_established_response` classified ANY `200` + `ETag` as
// `Event::IceRestart`, so a perfectly normal trickle ack (RFC 9725 allows a
// server to answer `200` with an updated `ETag` instead of `204`) produced a
// bogus restart event carrying the trickle body as a fake "server fragment".
#[test]
fn whip_client_trickle_ack_with_200_and_etag_is_not_misread_as_ice_restart() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("etag-v1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();

    let _ = client.flush_candidates(ICE_FRAG.to_vec()).unwrap();
    let event = client
        .on_response(
            client::HttpResponse::new(StatusCode::OK)
                .with_etag("etag-v2")
                .unwrap(),
        )
        .unwrap();
    assert!(
        event.is_none(),
        "a trickle ack must never produce an event, got {event:?}"
    );
    // The fresh ETag is still picked up for the next If-Match.
    assert!(matches!(
        client.state(),
        client::State::Established { etag: Some(e), .. } if e == "etag-v2"
    ));
}

// Regression (audit run-09 W21): a `DELETE` answered `204` (very common —
// RFC 9725 §4.5 shows `200`, but a `204 No Content` ack is standard REST
// practice) must still transition to `Closed` and emit `Terminated`, not
// silently match the old `NO_CONTENT => Ok(None)` arm meant for a trickle
// ack and leave the client `Established` forever.
#[test]
fn whip_client_terminate_ack_with_204_transitions_to_closed() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("etag-v1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();

    let _ = client.terminate().unwrap();
    let event = client
        .on_response(client::HttpResponse::new(StatusCode::NO_CONTENT))
        .unwrap();
    assert!(matches!(event, Some(client::Event::Terminated)));
    assert_eq!(*client.state(), client::State::Closed);
}

#[test]
fn whip_client_bearer_auth() {
    let token = "my-secret-token";
    let mut client = WhipClient::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(broadcast_auth::Credentials::Bearer {
                token: token.into(),
            }),
    );

    // POST offer — should have Authorization header
    let req = client.offer(SDP_OFFER.to_vec()).unwrap();
    let auth = req
        .headers
        .get("Authorization")
        .map(|v| v.to_str().unwrap());
    assert_eq!(auth, Some("Bearer my-secret-token"));

    // Establish session
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("e")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();

    // PATCH — should also have Authorization header
    let req = client.flush_candidates(ICE_FRAG.to_vec()).unwrap();
    let auth = req
        .headers
        .get("Authorization")
        .map(|v| v.to_str().unwrap());
    assert_eq!(auth, Some("Bearer my-secret-token"));

    // DELETE — should also have Authorization header
    let req = client.terminate().unwrap();
    let auth = req
        .headers
        .get("Authorization")
        .map(|v| v.to_str().unwrap());
    assert_eq!(auth, Some("Bearer my-secret-token"));
}

#[test]
fn whip_client_missing_location_on_201() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();

    let err = client.on_response(
        client::HttpResponse::new(StatusCode::CREATED)
            .with_content_type("application/sdp")
            .unwrap()
            .with_etag("e")
            .unwrap()
            .with_body(SDP_ANSWER.to_vec()),
    );
    assert!(matches!(
        err.unwrap_err(),
        Error::MissingHeader {
            header: "Location",
            ..
        }
    ));
}

#[test]
fn whip_client_http_error_propagated() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();

    let err = client.on_response(client::HttpResponse::new(StatusCode::SERVICE_UNAVAILABLE));
    assert!(matches!(err.unwrap_err(), Error::Http { status: 503, .. }));
}

// ---------------------------------------------------------------------------
// Server tests
// ---------------------------------------------------------------------------

#[test]
fn whip_server_full_lifecycle() {
    let mut session = WhipSession::new(session_url());
    assert_eq!(*session.state(), server::State::AwaitingOffer);
    assert_eq!(session.session_url().as_str(), SESSION);

    // 1. on_post() — emits SdpOffer event
    let event = session.on_post(SDP_OFFER.to_vec()).unwrap();
    assert!(matches!(event, server::Event::SdpOffer(ref o) if o == SDP_OFFER));

    // 2. accept() — transitions to Established, returns 201
    let resp = session.accept(SDP_ANSWER.to_vec(), "etag1".into());
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(
        resp.headers
            .typed_get::<headers::ContentType>()
            .unwrap()
            .to_string(),
        "application/sdp"
    );
    assert_eq!(resp.body, SDP_ANSWER);
    // Location header
    let location = resp.headers.get("Location");
    assert_eq!(location.unwrap(), SESSION);
    // ETag header
    let etag = resp.headers.get("ETag");
    assert_eq!(etag.unwrap(), "\"etag1\"");
    assert!(matches!(
        session.state(),
        server::State::Established { etag } if etag == "etag1"
    ));

    // 3. on_patch() — trickle ICE (matching ETag)
    let event = session
        .on_patch(ICE_FRAG.to_vec(), &if_match("\"etag1\""))
        .unwrap();
    assert!(matches!(event, server::Event::TrickleIce { .. }));

    // 4. ack_trickle() — returns 204
    let resp = session.ack_trickle();
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
    assert!(resp.body.is_empty());

    // 5. on_delete() — transitions to Closed
    let event = session.on_delete().unwrap();
    assert!(matches!(event, server::Event::Terminated));
    assert_eq!(*session.state(), server::State::Closed);

    // 6. ack_delete() — returns 200
    let resp = session.ack_delete();
    assert_eq!(resp.status, StatusCode::OK);
}

#[test]
fn whip_server_ice_restart() {
    let mut session = WhipSession::new(session_url());
    let _ = session.on_post(SDP_OFFER.to_vec()).unwrap();
    let _ = session.accept(SDP_ANSWER.to_vec(), "e1".into());

    // ICE restart — If-Match: "*"
    let restart_frag = b"a=ice-ufrag:new\r\n";
    let event = session
        .on_patch(restart_frag.to_vec(), &if_match("*"))
        .unwrap();
    assert!(matches!(event, server::Event::IceRestart { .. }));

    // ack_restart — updates ETag, returns 200
    let server_frag = b"a=ice-ufrag:srv\r\n";
    let resp = session.ack_restart(server_frag.to_vec(), "e2".into());
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.headers
            .typed_get::<headers::ContentType>()
            .unwrap()
            .to_string(),
        "application/trickle-ice-sdpfrag"
    );
    assert_eq!(resp.body, server_frag);
    let etag = resp.headers.get("ETag");
    assert_eq!(etag.unwrap(), "\"e2\"");
    assert!(matches!(
        session.state(),
        server::State::Established { etag } if etag == "e2"
    ));
}

#[test]
fn whip_server_etag_mismatch() {
    let mut session = WhipSession::new(session_url());
    let _ = session.on_post(SDP_OFFER.to_vec()).unwrap();
    let _ = session.accept(SDP_ANSWER.to_vec(), "correct".into());

    let err = session.on_patch(ICE_FRAG.to_vec(), &if_match("\"wrong\""));
    assert!(matches!(
        err.unwrap_err(),
        Error::ETagMismatch { expected, got, .. } if expected == "correct" && got == "\"wrong\""
    ));
}

#[test]
fn whip_server_wrong_state_errors() {
    let mut session = WhipSession::new(session_url());

    // PATCH before offer accepted -> error
    let err = session.on_patch(ICE_FRAG.to_vec(), &HeaderMap::new());
    assert!(matches!(err.unwrap_err(), Error::WrongState { .. }));

    // DELETE before established -> error
    let err = session.on_delete();
    assert!(matches!(err.unwrap_err(), Error::WrongState { .. }));

    // Accept and then try on_post again -> error
    let _ = session.on_post(SDP_OFFER.to_vec()).unwrap();
    let _ = session.accept(SDP_ANSWER.to_vec(), "e".into());
    let err = session.on_post(SDP_OFFER.to_vec());
    assert!(matches!(err.unwrap_err(), Error::WrongState { .. }));

    // Close and try everything -> errors
    let _ = session.on_delete().unwrap();
    assert!(matches!(
        session.on_post(SDP_OFFER.to_vec()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
    assert!(matches!(
        session.on_patch(ICE_FRAG.to_vec(), &trickle_ct()),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
    assert!(matches!(
        session.on_delete(),
        Err(webrtc_runtime::Error::WrongState { .. })
    ));
}

#[test]
fn whip_server_trickle_without_if_match_is_428() {
    let mut session = WhipSession::new(session_url());
    let _ = session.on_post(SDP_OFFER.to_vec()).unwrap();
    let _ = session.accept(SDP_ANSWER.to_vec(), "e".into());

    // RFC 9725 section 4.3.1: a missing entity-tag is 428 Precondition Required.
    let err = session
        .on_patch(ICE_FRAG.to_vec(), &trickle_ct())
        .unwrap_err();
    assert!(matches!(err, Error::PreconditionRequired { .. }), "{err:?}");
}

#[test]
fn whip_client_406_is_a_plain_http_error_not_a_counter_offer() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let err = client
        .on_response(
            client::HttpResponse::new(StatusCode::NOT_ACCEPTABLE)
                .with_location(SESSION)
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap_err();
    assert!(
        matches!(err, Error::Http { status: 406, .. }),
        "got {err:?}"
    );
    assert_eq!(*client.state(), client::State::Idle);
}

#[test]
fn whip_client_409_is_a_plain_http_error_not_no_publisher() {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let err = client
        .on_response(client::HttpResponse::new(StatusCode::CONFLICT))
        .unwrap_err();
    assert!(
        matches!(err, Error::Http { status: 409, .. }),
        "got {err:?}"
    );
}

fn established_client() -> WhipClient {
    let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(
        endpoint(),
        crate::AUTH_BOUNDS,
    ));
    let _ = client.offer(SDP_OFFER.to_vec()).unwrap();
    let _ = client
        .on_response(
            client::HttpResponse::new(StatusCode::CREATED)
                .with_content_type("application/sdp")
                .unwrap()
                .with_location(SESSION)
                .unwrap()
                .with_etag("etag-v1")
                .unwrap()
                .with_body(SDP_ANSWER.to_vec()),
        )
        .unwrap();
    client
}

#[test]
fn whip_client_trickle_412_with_a_current_etag_refreshes_it_for_the_retry() {
    let mut client = established_client();
    let _ = client.flush_candidates(ICE_FRAG.to_vec()).unwrap();
    let err = client
        .on_response(
            client::HttpResponse::new(StatusCode::PRECONDITION_FAILED)
                .with_etag("etag-v3")
                .unwrap(),
        )
        .unwrap_err();
    assert!(matches!(err, Error::Http { status: 412, .. }), "{err:?}");
    assert!(matches!(
        client.state(),
        client::State::Established { etag: Some(e), .. } if e == "etag-v3"
    ));
    let retry = client.flush_candidates(ICE_FRAG.to_vec()).unwrap();
    assert_eq!(
        retry.headers.get(header::IF_MATCH).unwrap(),
        &HeaderValue::from_static("\"etag-v3\"")
    );
}

#[test]
fn whip_client_failed_delete_can_be_retried_and_still_terminates() {
    let mut client = established_client();
    let _ = client.terminate().unwrap();
    let err = client
        .on_response(client::HttpResponse::new(StatusCode::SERVICE_UNAVAILABLE))
        .unwrap_err();
    assert!(matches!(err, Error::Http { status: 503, .. }), "{err:?}");
    let _ = client.terminate().unwrap();
    let event = client
        .on_response(client::HttpResponse::new(StatusCode::NO_CONTENT))
        .unwrap();
    assert!(event.is_some());
    assert!(matches!(client.state(), client::State::Closed));
}
