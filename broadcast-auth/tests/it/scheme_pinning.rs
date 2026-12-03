//! The caller's credential variant pins the wire scheme; the server's challenge cannot choose a
//! weaker one (RFC 9110 §11 protection spaces; RFC 2326 §16 leaves the choice to the client).
use broadcast_auth::{
    AuthDecision, AuthState, Authenticator, Credentials, DigestAlgorithm, Error, RequestContext,
};
use broadcast_core::stage::Instant;
use http::{HeaderMap, HeaderValue, StatusCode};
use url::Url;

const BASIC: &str = "Basic realm=\"cameras\"";
const DIGEST_MD5: &str = "Digest realm=\"cameras\", nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", \
                          qop=\"auth\", algorithm=MD5";
const DIGEST_SHA256: &str = "Digest realm=\"cameras\", nonce=\"7ypf/xlj9XXwfDPEoM4URrv\", \
                             qop=\"auth\", algorithm=SHA-256";

fn digest() -> Credentials {
    Credentials::Digest {
        username: "admin".into(),
        password: "pw".into(),
    }
}

fn basic() -> Credentials {
    Credentials::Basic {
        username: "admin".into(),
        password: "pw".into(),
    }
}

fn answer(challenge: &str, credentials: Credentials) -> Result<String, Error> {
    let mut authenticator = Authenticator::from_challenge(challenge, credentials)?;
    authenticator.authorization(&RequestContext::new("DESCRIBE", "rtsp://cam/live"))
}

#[test]
fn digest_credentials_are_never_sent_as_basic() {
    assert_eq!(answer(BASIC, digest()), Err(Error::SchemeNotOffered));
}

#[test]
fn basic_credentials_never_answer_a_digest_challenge() {
    assert_eq!(answer(DIGEST_MD5, basic()), Err(Error::SchemeNotOffered));
}

#[test]
fn digest_credentials_skip_a_basic_challenge_listed_first() {
    let header = format!("{BASIC}, {DIGEST_MD5}");
    assert!(answer(&header, digest()).unwrap().starts_with("Digest "));
}

#[test]
fn password_credentials_take_whichever_scheme_is_offered() {
    assert!(
        answer(BASIC, Credentials::new("admin", "pw"))
            .unwrap()
            .starts_with("Basic ")
    );
    let both = format!("{BASIC}, {DIGEST_MD5}");
    assert!(
        answer(&both, Credentials::new("admin", "pw"))
            .unwrap()
            .starts_with("Digest ")
    );
}

#[test]
fn the_strongest_offered_digest_algorithm_wins() {
    let header = format!("{DIGEST_MD5}, {DIGEST_SHA256}");
    let value = answer(&header, digest()).unwrap();
    assert!(value.contains("algorithm=SHA-256"), "{value}");
}

#[test]
fn a_floor_refuses_a_downgrade_to_a_weaker_algorithm() {
    let refused =
        Authenticator::from_challenge_with_floor(DIGEST_MD5, digest(), DigestAlgorithm::Sha256);
    assert!(matches!(refused, Err(Error::SchemeNotOffered)));
    let header = format!("{DIGEST_MD5}, {DIGEST_SHA256}");
    let mut accepted =
        Authenticator::from_challenge_with_floor(&header, digest(), DigestAlgorithm::Sha256)
            .unwrap();
    let value = accepted
        .authorization(&RequestContext::new("GET", "/"))
        .unwrap();
    assert!(value.contains("algorithm=SHA-256"), "{value}");
}

#[test]
fn a_malformed_allowed_challenge_is_a_parse_error_not_a_missing_scheme() {
    let result = Authenticator::from_challenge("Digest realm=\"x\"", digest());
    assert!(
        matches!(result, Err(Error::ChallengeParse(_))),
        "{result:?}"
    );
}

fn origin() -> Url {
    Url::parse("https://cameras.test/live").unwrap()
}

fn challenged(creds: Credentials, challenge: &str) -> (AuthState, AuthDecision) {
    let mut state = AuthState::new(origin(), Vec::new(), crate::support::LIMITS);
    state.set_credentials(creds);
    let mut headers = HeaderMap::new();
    headers.append(
        "www-authenticate",
        HeaderValue::from_str(challenge).unwrap(),
    );
    let decision = state.handle_unauthorized(StatusCode::UNAUTHORIZED, &headers, false, false);
    (state, decision)
}

#[test]
fn a_basic_challenge_to_digest_credentials_waits_and_sends_nothing() {
    let (mut state, decision) = challenged(digest(), BASIC);
    assert!(matches!(decision, AuthDecision::Wait(_)), "{decision:?}");
    assert!(!state.is_authenticated());
    let sent = state.request_headers(&origin(), Instant::from_micros(0));
    assert!(
        sent.iter()
            .all(|(name, _)| !name.eq_ignore_ascii_case("authorization")),
        "{sent:?}"
    );
}

#[test]
fn credentials_never_leave_the_origin_after_a_redirect() {
    let (mut state, decision) = challenged(digest(), DIGEST_MD5);
    assert!(matches!(decision, AuthDecision::Replay));
    let same = state.request_headers(&origin(), Instant::from_micros(0));
    assert!(
        same.iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("authorization"))
    );
    for elsewhere in [
        "https://other.test/live",
        "http://cameras.test/live",
        "https://cameras.test:8443/live",
    ] {
        let sent = state.request_headers(&Url::parse(elsewhere).unwrap(), Instant::from_micros(0));
        assert!(
            sent.iter()
                .all(|(n, _)| !n.eq_ignore_ascii_case("authorization")),
            "{elsewhere}: {sent:?}"
        );
    }
}
