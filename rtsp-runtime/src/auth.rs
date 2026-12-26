//! Authentication wiring — RFC 2326 §16 (RTSP reuses HTTP auth).
//!
//! RTSP shares HTTP's Basic and Digest schemes verbatim (RFC 2326 §16); see
//! `private/specs-verified/rtp/rtsp-runtime/auth.md`. The [`Credentials`] model and the
//! challenge-parsing/response-computation logic now live in the shared
//! [`broadcast_auth`] crate; callers import `Credentials` from there. This crate
//! contributes only the one RTSP-specific rule: the `uri` used in the digest
//! computation is the RTSP request URI (e.g. `rtsp://host/stream`), not an
//! HTTP URL (RFC 2326 §14) — [`client::ClientSession`](crate::client::ClientSession)
//! passes it through as-is.
//!
//! Sharing this logic with HTTP clients (rather than re-implementing it per
//! client) is the point: `broadcast-auth` also backs `multimux`'s HTTP input
//! adapters (TS-over-HTTP, HLS-pull) and adds Bearer (RFC 6750), which this
//! crate did not previously support.

use broadcast_auth::{Authenticator, Credentials};
use rtsp_types::{Request, Response, headers};

use crate::error::{Error, Result};
use crate::limits::RtspLimits;

type Body = Vec<u8>;

/// What a `401` asks of a client holding credentials.
#[derive(Debug)]
pub(crate) struct RetryPlan {
    /// Rebuilt from this response's challenge, kept even when no retry follows.
    pub(crate) authenticator: Authenticator,
    /// Whether the request should be sent again with an `Authorization` header.
    pub(crate) retry: bool,
}

/// Whether a `401` refuses the credentials the request was sent again with and
/// asks for no others: some servers (gortsplib) answer a wrong password without
/// a `WWW-Authenticate`. The caller is told of the `401` then; nothing is wrong
/// with the connection.
pub(crate) fn refuses_for_good(response: &Response<Body>, already: u8) -> bool {
    already > 0 && response.header(&headers::WWW_AUTHENTICATE).is_none()
}

/// Decides whether the request behind a `401` is retried, shared by every RTSP client.
///
/// `already` is how many times this logical request was already retried.
///
/// # Errors
/// [`Error::MissingAuthChallenge`] when the response has no `WWW-Authenticate`, or the
/// authenticator's own error for a challenge it cannot answer.
pub(crate) fn plan_retry(
    response: &Response<Body>,
    credentials: Credentials,
    already: u8,
    limits: &RtspLimits,
) -> Result<RetryPlan> {
    let challenge = response
        .header(&headers::WWW_AUTHENTICATE)
        .map(headers::HeaderValue::as_str)
        .ok_or(Error::MissingAuthChallenge)?;
    let stale = broadcast_auth::is_stale_challenge(challenge, limits.max_auth_challenges);
    // Always rebuilt from THIS challenge: a server can rotate its nonce per session or per time
    // window without `stale=true`, and signing with the old nonce got a rotated-but-not-stale
    // challenge abandoned instead of retried with the fresh one.
    let authenticator = Authenticator::from_challenge(challenge, credentials)?;
    // A request already retried and still refused without `stale=true` has wrong credentials,
    // so the caller sees the 401. `stale=true` says only the nonce needs refreshing: one more
    // retry, never an unbounded series.
    let retry = already < limits.max_auth_retries && (already == 0 || stale);
    Ok(RetryPlan {
        authenticator,
        retry,
    })
}

/// The body and every header of `request` that a retry carries over. `CSeq`, `Session`,
/// `Authorization` and `User-Agent` are set again by the retry itself, and `Content-Length` is
/// recomputed from the body.
pub(crate) fn replay_parts(request: &Request<Body>) -> (Body, Vec<(headers::HeaderName, String)>) {
    let set_again = [
        headers::CSEQ,
        headers::SESSION,
        headers::AUTHORIZATION,
        headers::USER_AGENT,
        headers::CONTENT_LENGTH,
    ];
    let extra = request
        .headers()
        .filter(|(name, _)| !set_again.iter().any(|h| h == *name))
        .map(|(name, value)| (name.clone(), value.as_str().to_string()))
        .collect();
    (request.body().clone(), extra)
}

#[cfg(test)]
mod tests {
    use broadcast_auth::{Authenticator, Credentials, RequestContext};

    const CHALLENGE: &str = "Digest realm=\"IP Camera\",nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\",qop=\"auth\",algorithm=MD5";

    #[test]
    fn digest_authorization_contains_required_fields() {
        let mut auth =
            Authenticator::from_challenge(CHALLENGE, Credentials::new("admin", "12345")).unwrap();
        let value = auth
            .authorization(&RequestContext::new(
                "DESCRIBE",
                "rtsp://camera.example.com/live",
            ))
            .unwrap();
        assert!(value.starts_with("Digest "), "got: {value}");
        for needle in ["response=", "realm=", "nonce=", "uri=", "cnonce=", "nc="] {
            assert!(value.contains(needle), "missing {needle} in {value}");
        }
        assert!(value.contains("uri=\"rtsp://camera.example.com/live\""));
    }

    #[test]
    fn basic_authorization_is_computed() {
        let mut auth = Authenticator::from_challenge(
            "Basic realm=\"IP Camera\"",
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        let value = auth
            .authorization(&RequestContext::new("DESCRIBE", "rtsp://c/live"))
            .unwrap();
        assert!(value.starts_with("Basic "));
        assert_ne!(value, "Basic ");
    }

    #[test]
    fn bearer_authorization_is_computed() {
        let mut auth =
            Authenticator::from_challenge("", Credentials::bearer("mytoken123")).unwrap();
        let value = auth
            .authorization(&RequestContext::new("DESCRIBE", "rtsp://c/live"))
            .unwrap();
        assert_eq!(value, "Bearer mytoken123");
    }

    mod retry {
        use broadcast_auth::Credentials;
        use rtsp_types::{Response, Version, headers};

        use crate::auth::{plan_retry, replay_parts};
        use crate::error::Error;

        const FRESH: &str = "Digest realm=\"r\",nonce=\"n\",qop=\"auth\"";
        const STALE: &str = "Digest realm=\"r\",nonce=\"n2\",qop=\"auth\",stale=true";

        fn unauthorized(challenge: Option<&str>) -> Response<Vec<u8>> {
            let mut builder =
                Response::builder(Version::V1_0, rtsp_types::StatusCode::Unauthorized);
            if let Some(challenge) = challenge {
                builder = builder.header(headers::WWW_AUTHENTICATE, challenge);
            }
            builder.build(Vec::new())
        }

        fn creds() -> Credentials {
            Credentials::new("u", "p")
        }

        #[test]
        fn a_first_401_is_retried_and_a_repeat_without_stale_is_not() {
            let limits = crate::test_support::limits();
            let first = plan_retry(&unauthorized(Some(FRESH)), creds(), 0, &limits).unwrap();
            assert!(first.retry);
            let again = plan_retry(&unauthorized(Some(FRESH)), creds(), 1, &limits).unwrap();
            assert!(!again.retry, "wrong credentials are not retried forever");
        }

        #[test]
        fn stale_earns_a_retry_up_to_the_callers_cap() {
            let limits = crate::test_support::limits();
            let last = limits.max_auth_retries - 1;
            assert!(
                plan_retry(&unauthorized(Some(STALE)), creds(), last, &limits)
                    .unwrap()
                    .retry
            );
            let capped = plan_retry(
                &unauthorized(Some(STALE)),
                creds(),
                limits.max_auth_retries,
                &limits,
            )
            .unwrap();
            assert!(!capped.retry);
        }

        #[test]
        fn a_401_without_a_challenge_is_a_typed_error() {
            let limits = crate::test_support::limits();
            assert!(matches!(
                plan_retry(&unauthorized(None), creds(), 0, &limits),
                Err(Error::MissingAuthChallenge)
            ));
        }

        #[test]
        fn the_replay_keeps_the_body_and_drops_what_the_retry_sets_again() {
            let request = rtsp_types::Request::builder(rtsp_types::Method::Announce, Version::V1_0)
                .request_uri(url::Url::parse("rtsp://h/s").unwrap())
                .header(headers::CSEQ, "7")
                .header(headers::CONTENT_TYPE, "application/sdp")
                .header(headers::USER_AGENT, "ua")
                .build(b"v=0".to_vec());
            let (body, extra) = replay_parts(&request);
            assert_eq!(body, b"v=0");
            let names: Vec<&str> = extra.iter().map(|(n, _)| n.as_str()).collect();
            assert!(
                names.iter().any(|n| n.eq_ignore_ascii_case("content-type")),
                "{names:?}"
            );
            assert!(
                !names.iter().any(|n| n.eq_ignore_ascii_case("cseq")),
                "{names:?}"
            );
            assert!(
                !names.iter().any(|n| n.eq_ignore_ascii_case("user-agent")),
                "{names:?}"
            );
        }
    }
}
