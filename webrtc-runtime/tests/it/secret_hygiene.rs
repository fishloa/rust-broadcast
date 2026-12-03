//! Secret handling (audit umbrella #1142): `Debug` never prints a bearer token,
//! TURN credential or ICE password, and a bearer token is sent only to the
//! origin it was configured for — a `Location` naming another host never
//! receives it.

use http::StatusCode;
use webrtc_runtime::ice::IceServer;
use webrtc_runtime::whep::player::{self, WhepPlayer};
use webrtc_runtime::whip::client::{self, WhipClient};

/// The endpoint URL as the parsed value the state machines take.
fn endpoint() -> url::Url {
    url::Url::parse(ENDPOINT).expect("endpoint")
}

const ENDPOINT: &str = "https://whip.example.com/pub";
const SDP_OFFER: &[u8] = b"v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\n";
const SDP_ANSWER: &[u8] = b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n";
const TOKEN: &str = "tok-7c1f0d2e-secret";

fn bearer_of(req: &client::HttpRequest) -> Option<String> {
    req.headers
        .get("Authorization")
        .map(|v| v.to_str().unwrap().to_string())
}

fn established_client(location: &str) -> WhipClient {
    let mut c = WhipClient::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(broadcast_auth::Credentials::Bearer {
                token: TOKEN.into(),
            }),
    );
    let _ = c.offer(SDP_OFFER.to_vec()).unwrap();
    c.on_response(
        client::HttpResponse::new(StatusCode::CREATED)
            .with_content_type("application/sdp")
            .unwrap()
            .with_location(location)
            .unwrap()
            .with_etag("e")
            .unwrap()
            .with_body(SDP_ANSWER.to_vec()),
    )
    .unwrap();
    c
}

fn established_player(location: &str) -> WhepPlayer {
    let mut p = WhepPlayer::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(broadcast_auth::Credentials::Bearer {
                token: TOKEN.into(),
            }),
    );
    let _ = p.offer(SDP_OFFER.to_vec()).unwrap();
    p.on_response(
        player::HttpResponse::new(StatusCode::CREATED)
            .with_content_type("application/sdp")
            .unwrap()
            .with_location(location)
            .unwrap()
            .with_etag("e")
            .unwrap()
            .with_body(SDP_ANSWER.to_vec()),
    )
    .unwrap();
    p
}

#[test]
fn whip_client_sends_the_bearer_only_to_its_own_origin() {
    // Same-origin absolute and relative session URLs carry the token.
    for location in ["https://whip.example.com/session/1", "/session/1"] {
        let mut c = established_client(location);
        assert_eq!(
            bearer_of(&c.terminate().unwrap()),
            Some(format!("Bearer {TOKEN}")),
            "{location}"
        );
    }
    // Another host, another port, another scheme, or a network-path
    // reference to another host never does.
    for location in [
        "https://evil.example.net/session/1",
        "https://whip.example.com:8443/session/1",
        "http://whip.example.com/session/1",
        "//evil.example.net/session/1",
    ] {
        let mut c = established_client(location);
        assert_eq!(bearer_of(&c.terminate().unwrap()), None, "{location}");
        let mut c = established_client(location);
        assert_eq!(
            bearer_of(&c.flush_candidates(b"a=ice-ufrag:t\r\n".to_vec()).unwrap()),
            None,
            "{location}"
        );
    }
}

#[test]
fn whep_player_sends_the_bearer_only_to_its_own_origin() {
    let mut p = established_player("/session/1");
    assert_eq!(
        p.terminate()
            .unwrap()
            .headers
            .get("Authorization")
            .map(|v| v.to_str().unwrap().to_string()),
        Some(format!("Bearer {TOKEN}"))
    );
    let mut p = established_player("https://evil.example.net/session/1");
    assert!(
        p.terminate()
            .unwrap()
            .headers
            .get("Authorization")
            .is_none()
    );
}

#[test]
fn debug_never_prints_the_bearer_token_or_turn_credential() {
    let c = WhipClient::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(broadcast_auth::Credentials::Bearer {
                token: TOKEN.into(),
            }),
    );
    let p = WhepPlayer::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(broadcast_auth::Credentials::Bearer {
                token: TOKEN.into(),
            }),
    );
    for text in [format!("{c:?}"), format!("{p:?}")] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(text.contains("redacted"), "{text}");
        assert!(
            text.contains(endpoint().host_str().expect("endpoint host")),
            "{text}"
        );
    }
    let ice = IceServer {
        url: "turn:turn.example.com".into(),
        username: Some("alice".into()),
        credential: Some("turn-credential-xyz".into()),
    };
    let text = format!("{ice:?}");
    assert!(!text.contains("turn-credential-xyz"), "{text}");
    assert!(text.contains("alice"), "{text}");
}

/// Audit-22 #3006: a WHIP endpoint behind a proxy that challenges for HTTP
/// Basic gets the credentials pre-emptively on the first POST (RFC 7617),
/// and — like the bearer token — never on another origin. Bite test:
/// removing the `Basic` arm of `Origin::request` sends no `Authorization`
/// at all, which no test covered.
#[test]
fn whip_client_sends_basic_credentials_to_the_endpoint_only() {
    use broadcast_auth::Credentials;

    let basic = || Credentials::Basic {
        username: "alice".into(),
        password: "s3cret".into(),
    };

    let mut c = WhipClient::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(basic()),
    );
    let offer = c.offer(SDP_OFFER.to_vec()).expect("the offer request");
    assert_eq!(offer.method, http::Method::POST);
    assert_eq!(offer.url, endpoint());
    assert_eq!(
        bearer_of(&offer).as_deref(),
        Some("Basic YWxpY2U6czNjcmV0"),
        "RFC 7617 base64 of \"alice:s3cret\""
    );

    let mut c = WhipClient::new(
        webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint(), crate::AUTH_BOUNDS)
            .with_credentials(basic()),
    );
    c.offer(SDP_OFFER.to_vec()).unwrap();
    c.on_response(
        client::HttpResponse::new(StatusCode::CREATED)
            .with_content_type("application/sdp")
            .unwrap()
            .with_location("https://evil.example.net/session/1")
            .unwrap()
            .with_etag("e")
            .unwrap()
            .with_body(SDP_ANSWER.to_vec()),
    )
    .unwrap();
    assert_eq!(
        bearer_of(&c.terminate().unwrap()),
        None,
        "Basic credentials are bound to the endpoint's origin"
    );
}

#[cfg(feature = "media")]
#[test]
fn media_transport_config_debug_hides_the_ice_passwords() {
    use webrtc_runtime::media::{MediaTransportConfig, SetupRole};
    let cfg = MediaTransportConfig::new(
        "127.0.0.1:9".parse().unwrap(),
        "lufrag".into(),
        "local-ice-password-123456".into(),
        "rufrag".into(),
        "remote-ice-password-123456".into(),
        SetupRole::Passive,
        "sha-256 00".into(),
    );
    let text = format!("{cfg:?}");
    assert!(!text.contains("local-ice-password"), "{text}");
    assert!(!text.contains("remote-ice-password"), "{text}");
    assert!(text.contains("lufrag"), "{text}");
}

#[test]
fn http_request_and_response_debug_never_print_header_values_or_userinfo() {
    let mut request = client::HttpRequest::new(
        http::Method::POST,
        url::Url::parse("https://user:urlpass@whip.example.com/pub?token=querysecret").unwrap(),
    );
    request.headers.insert(
        "Authorization",
        http::HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap(),
    );
    request.headers.insert(
        "Cookie",
        http::HeaderValue::from_static("session=cookiesecret"),
    );
    let rendered = format!("{request:?}");
    for secret in [TOKEN, "urlpass", "querysecret", "cookiesecret"] {
        assert!(!rendered.contains(secret), "{rendered}");
    }
    assert!(rendered.contains("whip.example.com"), "{rendered}");

    let mut response = client::HttpResponse::new(StatusCode::CREATED);
    response.headers.insert(
        "Set-Cookie",
        http::HeaderValue::from_static("session=setcookiesecret"),
    );
    let rendered = format!("{response:?}");
    assert!(!rendered.contains("setcookiesecret"), "{rendered}");
}
