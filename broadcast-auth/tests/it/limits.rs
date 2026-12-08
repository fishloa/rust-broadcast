//! Every number a caller must supply: each is enforced at the value given,
//! and none has a library default.
use broadcast_auth::{AuthLimits, AuthState, DigestLimits, parse_challenges};
use broadcast_core::stage::Instant;
use http::{HeaderMap, HeaderValue};
use std::time::Duration;
use url::Url;

const NOW_US: u64 = 1_700_000_000_000_000;

fn limits(f: impl FnOnce(&mut AuthLimits)) -> AuthLimits {
    let mut l = crate::support::LIMITS;
    f(&mut l);
    l
}

fn state(l: AuthLimits) -> AuthState {
    AuthState::new(Url::parse("https://cdn.test/a").unwrap(), Vec::new(), l)
}

fn receive(s: &mut AuthState, lines: &[String]) {
    let mut headers = HeaderMap::new();
    for line in lines {
        headers.append(
            http::header::SET_COOKIE,
            HeaderValue::from_str(line).unwrap(),
        );
    }
    s.receive_cookies(
        &Url::parse("https://cdn.test/a").unwrap(),
        &headers,
        Instant::from_micros(NOW_US),
    );
}

fn names(s: &AuthState) -> Vec<String> {
    s.cookies(Instant::from_micros(NOW_US))
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

#[test]
fn the_cookie_size_limit_is_the_callers() {
    let mut s = state(limits(|l| l.max_cookie_bytes = 8));
    receive(&mut s, &["ab=1234".to_string(), "abc=123456".to_string()]);
    assert_eq!(names(&s), ["ab"]);
}

#[test]
fn the_cookie_count_limit_is_the_callers() {
    let mut s = state(limits(|l| l.max_cookies = 2));
    let lines: Vec<String> = (0..5).map(|i| format!("c{i}=v")).collect();
    receive(&mut s, &lines);
    assert_eq!(names(&s), ["c3", "c4"]);
}

#[test]
fn the_cookie_path_limit_is_the_callers() {
    let mut s = state(limits(|l| l.max_path_bytes = 4));
    receive(
        &mut s,
        &["a=1; Path=/ab".to_string(), "b=1; Path=/abcdef".to_string()],
    );
    assert_eq!(names(&s), ["a"]);
}

#[test]
fn the_cookie_header_limit_is_the_callers() {
    let mut s = state(limits(|l| l.max_header_bytes = 8));
    receive(&mut s, &["aa=11".to_string(), "bb=22".to_string()]);
    let header = s
        .request_headers(
            &Url::parse("https://cdn.test/a").unwrap(),
            Instant::from_micros(NOW_US),
        )
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        .map(|(_, v)| v);
    assert_eq!(header.as_deref(), Some("aa=11"));
}

#[test]
fn the_challenge_limit_is_the_callers() {
    let lines: Vec<String> = (0..5).map(|i| format!(r#"Basic realm="r{i}""#)).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let parsed = parse_challenges(&refs, 2);
    assert_eq!(parsed.challenges.len(), 2);
    assert!(matches!(
        parsed.errors.as_slice(),
        [broadcast_auth::Error::TooManyChallenges { max: 2, .. }]
    ));
}

#[test]
fn the_digest_nonce_lifetime_is_the_callers() {
    use broadcast_auth::{AuthResult, RequestContext, Verifier, respond};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    let now = Arc::new(AtomicI64::new(1_000_000));
    let clock = Arc::clone(&now);
    let v = Verifier::digest(
        "u",
        "p",
        "r",
        DigestLimits::for_profile(broadcast_core::Profile::Headend)
            .with_nonce_lifetime(Duration::from_secs(10))
            .with_nc_capacity(16),
        move || jiff::Timestamp::from_second(clock.load(Ordering::SeqCst)).unwrap(),
    )
    .unwrap();
    let ctx = RequestContext::new("GET", "/x");
    let header = respond(
        &v.challenge(),
        &ctx,
        broadcast_auth::Credentials::new("u", "p"),
    )
    .unwrap();
    let headers = [("authorization", header.as_str())];
    let at = |secs: i64| {
        now.store(secs, Ordering::SeqCst);
        v.verify(&RequestContext::new("GET", "/x").with_headers(&headers))
    };
    assert_eq!(at(1_000_009), AuthResult::Ok);
    assert_eq!(at(1_000_010), AuthResult::Unauthorized);
}

mod no_default {
    use broadcast_auth::{AuthLimits, DigestLimits};

    trait AmbiguousIfDefault<A> {
        fn some_item() {}
    }
    impl<T> AmbiguousIfDefault<()> for T {}
    impl<T: Default> AmbiguousIfDefault<u8> for T {}

    #[test]
    fn no_limit_type_has_a_default() {
        <AuthLimits as AmbiguousIfDefault<_>>::some_item();
        <DigestLimits as AmbiguousIfDefault<_>>::some_item();
    }
}
