//! The client's whole authentication flow, sans-IO, as `broadcast-client`
//! and `multimux` drive it: credentials taken out of the URL, a `401` that
//! names a Digest challenge, the replay with `Authorization`, and a session
//! cookie kept for later requests.
//!
//! [`credentials_from_url`] and [`strip_userinfo`] split `user:password@` off
//! the URL so the secret never reaches a request line or a log.
//! [`parse_challenges`] shows what the server offered. [`AuthState`] holds the
//! origin, the credentials, the challenge and the cookie jar under the caller's
//! [`AuthLimits`]; [`AuthState::handle_unauthorized`] decides whether to replay
//! or wait for credentials, and [`AuthState::request_headers`] builds the
//! headers of the next request.
//!
//! # Usage
//!
//! ```bash
//! cargo run --example client_flow -p broadcast-auth
//! ```

use broadcast_auth::{
    AuthDecision, AuthLimits, AuthState, credentials_from_url, parse_challenges, strip_userinfo,
};
use broadcast_core::stage::Instant;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use url::Url;

const LIMITS: AuthLimits = AuthLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_cookie_bytes(4096)
    .with_max_cookies(50)
    .with_max_path_bytes(1024)
    .with_max_header_bytes(16 * 1024)
    .with_max_challenges(16);
const CHALLENGE: &str = "Digest realm=\"cameras\", nonce=\"7a2c91\", qop=\"auth\", algorithm=MD5";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let configured = Url::parse("https://viewer:hunter2@origin.example/live/master.m3u8")?;
    let credentials = credentials_from_url(&configured)?.ok_or("the URL names a user")?;
    let url = strip_userinfo(&configured)?;
    println!("requesting {url}");

    let mut state = AuthState::new(url.clone(), Vec::new(), LIMITS);
    let now = Instant::from_micros(0);
    let first = state.request_headers(&url, now);
    println!("first request carries {} auth header(s)", first.len());

    let mut unauthorized = HeaderMap::new();
    unauthorized.insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(CHALLENGE),
    );
    for challenge in parse_challenges(&[CHALLENGE], LIMITS.max_challenges).challenges {
        println!("401 offers {}", challenge.scheme.name());
    }
    match state.handle_unauthorized(StatusCode::UNAUTHORIZED, &unauthorized, false, false) {
        AuthDecision::Wait(events) => {
            println!("no credentials yet: {} event(s) for the host", events.len())
        }
        other => println!("decision without credentials: {other:?}"),
    }
    state.set_credentials(credentials);
    let replay = state.request_headers(&url, now);
    let authorization = replay
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .ok_or("the replay carries Authorization")?;
    println!(
        "replay: {} {}",
        authorization.0,
        authorization.1.split(',').next().unwrap_or("")
    );

    let mut ok = HeaderMap::new();
    ok.insert(
        header::SET_COOKIE,
        HeaderValue::from_static("session=abc123; Path=/live; Secure"),
    );
    state.receive_cookies(&url, &ok, now);
    println!(
        "cookies kept for the next request: {}",
        state.cookies(now).len()
    );
    if !authorization.1.starts_with("Digest ") || state.cookies(now).len() != 1 {
        return Err("expected a Digest answer and one kept cookie".into());
    }
    Ok(())
}
