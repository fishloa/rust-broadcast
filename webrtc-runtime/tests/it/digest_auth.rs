//! Issue #4226: `Digest` credentials are answered by challenge, never sent as
//! `Basic`. Each `Digest` answer is checked by `broadcast_auth::Verifier`, an
//! implementation independent of the client's own header building, which
//! issues the challenge and verifies the replay against the method and
//! request-target the server actually received.

use broadcast_auth::{AuthResult, Credentials, RequestContext, Verifier};
use http::{Method, StatusCode};
use webrtc_runtime::AuthFailure;
use webrtc_runtime::Error;
use webrtc_runtime::session::client::{Event, HttpRequest, HttpResponse, WebRtcClientConfig};
use webrtc_runtime::whep::player::WhepPlayer;
use webrtc_runtime::whip::client::WhipClient;

const ENDPOINT: &str = "https://whip.example.com/pub";
const SESSION: &str = "/session/1";
const FOREIGN_SESSION: &str = "https://evil.example.net/session/1";
const REALM: &str = "whip";
const USER: &str = "alice";
const PASSWORD: &str = "s3cret";
const SDP_OFFER: &[u8] = b"v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\n";
const SDP_ANSWER: &[u8] = b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n";
const CANDIDATE: &[u8] = b"a=candidate:1 1 udp 1 192.0.2.1 5000 typ host\r\n";

fn endpoint() -> url::Url {
    url::Url::parse(ENDPOINT).expect("endpoint")
}

fn digest() -> Credentials {
    Credentials::Digest {
        username: USER.into(),
        password: PASSWORD.into(),
    }
}

fn digest_verifier() -> Verifier {
    Verifier::digest(
        USER,
        PASSWORD,
        REALM,
        broadcast_auth::DigestLimits {
            nonce_lifetime: std::time::Duration::from_secs(3600),
            nc_capacity: 65_536,
        },
        jiff::Timestamp::now,
    )
    .expect("OS random source")
}

fn config(credentials: Credentials) -> WebRtcClientConfig {
    WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS).with_credentials(credentials)
}

fn authorization(req: &HttpRequest) -> Option<String> {
    req.headers
        .get(http::header::AUTHORIZATION)
        .map(|v| v.to_str().expect("ASCII header").to_string())
}

fn assert_not_basic(req: &HttpRequest) {
    if let Some(value) = authorization(req) {
        assert!(
            !value.to_ascii_lowercase().starts_with("basic"),
            "a Digest-configured client sent {value:?} on {} {}",
            req.method,
            req.url
        );
    }
}

fn verify(verifier: &Verifier, req: &HttpRequest) -> AuthResult {
    let value = authorization(req).unwrap_or_default();
    let raw: &[(&str, &str)] = &[("authorization", value.as_str())];
    let target = &req.url[url::Position::BeforePath..url::Position::AfterQuery];
    verifier.verify(&RequestContext::new(req.method.as_str(), target).with_headers(raw))
}

fn unauthorized(challenge: &str) -> HttpResponse {
    let mut resp = HttpResponse::new(StatusCode::UNAUTHORIZED);
    resp.headers.insert(
        http::header::WWW_AUTHENTICATE,
        challenge.parse().expect("challenge header"),
    );
    resp
}

fn created(location: &str) -> HttpResponse {
    HttpResponse::new(StatusCode::CREATED)
        .with_content_type("application/sdp")
        .expect("content type")
        .with_location(location)
        .expect("location")
        .with_etag("e1")
        .expect("etag")
        .with_body(SDP_ANSWER.to_vec())
}

fn replay_of(event: Option<Event>) -> HttpRequest {
    match event {
        Some(Event::Replay(req)) => req,
        other => panic!("expected a replay, got {other:?}"),
    }
}

fn challenge_for(verifier: &Verifier, req: &HttpRequest) -> String {
    match authorization(req) {
        Some(_) => format!("{}, stale=true", verifier.challenge()),
        None => verifier.challenge(),
    }
}

/// Answer `req` the way a Digest server does: `401` with `verifier`'s
/// challenge (`stale=true` for a request whose nonce it no longer knows, RFC
/// 7616 §3.3) unless it already verifies.
fn serve(client: &mut WhipClient, verifier: &Verifier, req: &HttpRequest) -> HttpRequest {
    assert_ne!(verify(verifier, req), AuthResult::Ok, "{req:?}");
    let replay = replay_of(
        client
            .on_response(unauthorized(&challenge_for(verifier, req)))
            .expect("the Digest challenge is answered"),
    );
    assert_eq!(replay.method, req.method);
    assert_eq!(replay.url, req.url);
    assert_eq!(replay.body, req.body);
    assert_eq!(replay.if_match(), req.if_match());
    assert_not_basic(&replay);
    assert_eq!(
        verify(verifier, &replay),
        AuthResult::Ok,
        "the {} replay verifies",
        req.method
    );
    replay
}

/// A Digest-configured WHIP client sends no credentials before the challenge,
/// then answers it for POST, PATCH and DELETE, each verified by an
/// independent `Verifier`; a re-challenge (a server with a fresh nonce) is
/// answered for the method of the request it refused.
#[test]
fn digest_is_answered_by_challenge_for_post_patch_and_delete() {
    let server = digest_verifier();
    let mut client = WhipClient::new(config(digest()));

    let offer = client.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_eq!(authorization(&offer), None, "Digest is never pre-emptive");
    let replay = serve(&mut client, &server, &offer);
    assert_eq!(replay.method, Method::POST);
    assert!(matches!(
        client.on_response(created(SESSION)).expect("201"),
        Some(Event::SdpAnswer(_))
    ));

    let patch = client.flush_candidates(CANDIDATE.to_vec()).expect("PATCH");
    assert_not_basic(&patch);
    assert_eq!(
        verify(&server, &patch),
        AuthResult::Ok,
        "the negotiated Digest answers the next request for its own method"
    );
    assert!(
        client
            .on_response(HttpResponse::new(StatusCode::NO_CONTENT))
            .expect("204")
            .is_none()
    );

    let rechallenging = digest_verifier();
    let patch = client.flush_candidates(CANDIDATE.to_vec()).expect("PATCH");
    let replay = serve(&mut client, &rechallenging, &patch);
    assert_eq!(replay.method, Method::PATCH);
    client
        .on_response(HttpResponse::new(StatusCode::NO_CONTENT))
        .expect("204");

    let rechallenging = digest_verifier();
    let delete = client.terminate().expect("DELETE");
    let replay = serve(&mut client, &rechallenging, &delete);
    assert_eq!(replay.method, Method::DELETE);
    assert!(matches!(
        client
            .on_response(HttpResponse::new(StatusCode::OK))
            .expect("200"),
        Some(Event::Terminated)
    ));
}

/// The WHEP player shares the engine: its offer is answered by challenge too.
#[test]
fn whep_player_answers_a_digest_challenge() {
    let server = digest_verifier();
    let mut player = WhepPlayer::new(config(digest()));
    let offer = player.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_eq!(authorization(&offer), None);
    let replay = replay_of(
        player
            .on_response(unauthorized(&server.challenge()))
            .expect("answered"),
    );
    assert_eq!(verify(&server, &replay), AuthResult::Ok);
}

/// Issue #4226: a Digest-configured client never emits `Authorization: Basic`
/// — not before a challenge, not in answer to one that offers Basic alongside
/// Digest, and not to a Basic-only challenge (refused with a typed error).
#[test]
fn a_digest_client_never_sends_basic() {
    let server = digest_verifier();
    let mut client = WhipClient::new(config(digest()));
    let offer = client.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_not_basic(&offer);
    let both = format!("Basic realm=\"{REALM}\", {}", server.challenge());
    let replay = replay_of(client.on_response(unauthorized(&both)).expect("answered"));
    assert_not_basic(&replay);
    assert_eq!(verify(&server, &replay), AuthResult::Ok);
    client.on_response(created(SESSION)).expect("201");
    for req in [
        client.flush_candidates(CANDIDATE.to_vec()).expect("PATCH"),
        client.ice_restart(CANDIDATE.to_vec()).expect("PATCH"),
        client.terminate().expect("DELETE"),
    ] {
        assert_not_basic(&req);
    }

    let mut client = WhipClient::new(config(digest()));
    let offer = client.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_not_basic(&offer);
    assert_eq!(
        client
            .on_response(unauthorized(&format!("Basic realm=\"{REALM}\"")))
            .unwrap_err(),
        Error::Unauthorized {
            cause: AuthFailure::UnsupportedChallenge
        }
    );
}

/// A replayed request refused again is a typed error, never a second replay;
/// a refused offer returns the client to idle.
#[test]
fn a_second_401_after_the_replay_is_a_typed_error() {
    let server = digest_verifier();
    let mut client = WhipClient::new(config(digest()));
    client.offer(SDP_OFFER.to_vec()).expect("offer");
    replay_of(
        client
            .on_response(unauthorized(&server.challenge()))
            .expect("answered"),
    );
    assert_eq!(
        client
            .on_response(unauthorized(&server.challenge()))
            .unwrap_err(),
        Error::Unauthorized {
            cause: AuthFailure::Rejected
        }
    );
    assert_eq!(
        client.state(),
        &webrtc_runtime::session::client::State::Idle
    );

    let mut anonymous = WhipClient::new(WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS));
    anonymous.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_eq!(
        anonymous
            .on_response(unauthorized(&server.challenge()))
            .unwrap_err(),
        Error::Unauthorized {
            cause: AuthFailure::NoCredentials
        }
    );
}

/// A session URL on another origin receives no credentials, and its challenge
/// is not answered.
#[test]
fn a_cross_origin_session_url_gets_no_credentials() {
    let server = digest_verifier();
    let mut client = WhipClient::new(config(digest()));
    client.offer(SDP_OFFER.to_vec()).expect("offer");
    replay_of(
        client
            .on_response(unauthorized(&server.challenge()))
            .expect("answered"),
    );
    client.on_response(created(FOREIGN_SESSION)).expect("201");
    let delete = client.terminate().expect("DELETE");
    assert_eq!(authorization(&delete), None);
    assert_eq!(
        client
            .on_response(unauthorized(&server.challenge()))
            .unwrap_err(),
        Error::Unauthorized {
            cause: AuthFailure::CrossOrigin
        }
    );
}

/// `Basic` and `Bearer` are sent pre-emptively on every request to the
/// endpoint's origin, as before; a `401` to them is refused, not replayed.
#[test]
fn basic_and_bearer_are_pre_emptive() {
    let basic = Credentials::Basic {
        username: USER.into(),
        password: PASSWORD.into(),
    };
    let basic_server = Verifier::new(basic.clone(), REALM).expect("verifier");
    let bearer = Credentials::bearer("tok-1");
    let cases = [
        (basic, "Basic YWxpY2U6czNjcmV0", basic_server),
        (
            bearer.clone(),
            "Bearer tok-1",
            Verifier::new(bearer, REALM).expect("verifier"),
        ),
    ];
    for (credentials, expected, server) in cases {
        let mut client = WhipClient::new(config(credentials));
        let offer = client.offer(SDP_OFFER.to_vec()).expect("offer");
        assert_eq!(authorization(&offer).as_deref(), Some(expected));
        assert_eq!(verify(&server, &offer), AuthResult::Ok);
        client.on_response(created(SESSION)).expect("201");
        let patch = client.flush_candidates(CANDIDATE.to_vec()).expect("PATCH");
        assert_eq!(authorization(&patch).as_deref(), Some(expected));
        assert_eq!(
            client
                .on_response(unauthorized(&server.challenge()))
                .unwrap_err(),
            Error::Unauthorized {
                cause: AuthFailure::Rejected
            }
        );
        let delete = client.terminate().expect("DELETE");
        assert_eq!(authorization(&delete).as_deref(), Some(expected));
    }
}

/// The shared `AuthState` policy decides every replay: a quoted `stale="true"`
/// re-challenge of a request that carried credentials is answered once, a
/// plain re-challenge of it is a rejection, and the caller's cap bounds the
/// replays of one request.
#[test]
fn replay_policy_is_the_shared_auth_state_policy() {
    let server = digest_verifier();
    let stale_cases = [
        (format!("{}, stale=true", server.challenge()), true),
        (format!("{}, stale=\"true\"", server.challenge()), true),
        (format!("{}, stale=false", server.challenge()), false),
        (server.challenge(), false),
    ];
    for (challenge, replayed) in stale_cases {
        let mut client = WhipClient::new(config(digest()));
        client.offer(SDP_OFFER.to_vec()).expect("offer");
        replay_of(
            client
                .on_response(unauthorized(&server.challenge()))
                .expect("answered"),
        );
        client.on_response(created(SESSION)).expect("201");
        client.flush_candidates(CANDIDATE.to_vec()).expect("PATCH");
        let outcome = client.on_response(unauthorized(&challenge));
        assert_eq!(outcome.is_ok(), replayed, "{challenge}: {outcome:?}");
        if let Ok(event) = outcome {
            replay_of(event);
            assert_eq!(
                client
                    .on_response(unauthorized(&format!("{}, stale=true", server.challenge())))
                    .unwrap_err(),
                Error::Unauthorized {
                    cause: AuthFailure::Rejected
                }
            );
        }
    }

    let bounds = webrtc_runtime::AuthBounds {
        max_replays: 0,
        ..crate::AUTH_BOUNDS
    };
    let mut client =
        WhipClient::new(WebRtcClientConfig::new(endpoint(), bounds).with_credentials(digest()));
    client.offer(SDP_OFFER.to_vec()).expect("offer");
    assert_eq!(
        client
            .on_response(unauthorized(&server.challenge()))
            .unwrap_err(),
        Error::Unauthorized {
            cause: AuthFailure::Rejected
        }
    );
}
