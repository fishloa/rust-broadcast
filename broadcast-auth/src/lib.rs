//! HTTP and RTSP authentication shared by the workspace's clients and
//! servers. The client side turns a `WWW-Authenticate` challenge into an
//! `Authorization` value for Basic (RFC 7617), Digest (RFC 7616, MD5, SHA-256 or
//! SHA-512-256 with `qop=auth` or `auth-int`, the nonce count advancing across a session) or Bearer (RFC
//! 6750), and [`AuthState`] carries a whole pull session's credentials,
//! challenge and cookie jar. The server side, [`Verifier`], renders the
//! challenge for a `401` and verifies a request, including two workspace
//! schemes: a trusted reverse-proxy user header and HMAC-signed URLs.
//! Challenge parsing and Digest hashing are `http-auth`'s; RTSP (RFC 2326 §14
//! and §16) reuses Basic and Digest with its own request URI.
//!
//! The crate does no I/O: a request is described by a [`RequestContext`]
//! (method, URI, body, headers, peer address), and every budget (cookies,
//! challenges, the Digest nonce lifetime and window) is the caller's
//! ([`AuthLimits`], [`DigestLimits`]); clocks are passed in. Secrets are wiped
//! on drop, compared in constant time and never printed by `Debug`.
//! `rtsp-runtime`, `broadcast-client`, `webrtc-runtime` and `multimux` build on
//! it.
//!
//! # Quickstart
//!
//! A loopback of the whole flow: an origin issues a Digest challenge, a client
//! answers it, the origin verifies.
//!
//! ```rust
//! use broadcast_auth::{AuthResult, Authenticator, Credentials, DigestLimits, RequestContext, Verifier};
//! use std::time::Duration;
//!
//! let creds = Credentials::new("admin", "12345");
//! // The origin states how long a nonce lives and how many it tracks.
//! let limits = DigestLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_nonce_lifetime(Duration::from_secs(60))
//!     .with_nc_capacity(1024);
//! // The verifier's clock is the caller's; a fixed instant keeps this example deterministic.
//! let clock = || jiff::Timestamp::from_second(1_765_000_000).unwrap();
//! let verifier = Verifier::digest("admin", "12345", "cameras", limits, clock).unwrap();
//!
//! // 401 response: the server renders the challenge.
//! let challenge = verifier.challenge();
//! assert!(challenge.starts_with("Digest "));
//!
//! // Client answers it and keeps the Authenticator for later requests.
//! let mut client = Authenticator::from_challenge(&challenge, creds).unwrap();
//! let authorization = client
//!     .authorization(&RequestContext::new("DESCRIBE", "rtsp://cam/stream"))
//!     .unwrap();
//!
//! // Server verifies the retried request.
//! let headers = [("Authorization", authorization.as_str())];
//! let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/stream").with_headers(&headers);
//! assert_eq!(verifier.verify(&ctx), AuthResult::Ok);
//!
//! // A wrong password is refused.
//! let mut bad = Authenticator::from_challenge(&challenge, Credentials::new("admin", "nope")).unwrap();
//! let wrong = bad.authorization(&RequestContext::new("DESCRIBE", "rtsp://cam/stream")).unwrap();
//! let headers = [("Authorization", wrong.as_str())];
//! let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/stream").with_headers(&headers);
//! assert_eq!(verifier.verify(&ctx), AuthResult::Unauthorized);
//! ```
//!
//! # How do I...
//!
//! - Answer a Basic, Digest or Bearer challenge: [`respond`],
//!   [`Authenticator`], [`Credentials`], `examples/client_respond.rs`.
//! - Run a client's auth flow with cookies across requests: [`AuthState`],
//!   [`AuthState::handle_unauthorized`], [`AuthState::request_headers`],
//!   `examples/client_flow.rs`.
//! - Take credentials out of a URL: [`credentials_from_url`],
//!   [`strip_userinfo`], `examples/client_flow.rs`.
//! - Read what a server offers: [`parse_challenges`],
//!   `examples/client_flow.rs`.
//! - Challenge and verify on a server: [`Verifier`], [`AuthResult`],
//!   `examples/server_verify.rs`.
//! - Trust the user a reverse proxy forwards: [`Verifier::forwarded_from`],
//!   [`TrustedProxy`], `examples/server_verify.rs`.
//! - Mint and check signed URLs: [`SignedUrlKeySet`],
//!   [`Verifier::signed_url`], `examples/signed_url.rs`.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: `AuthLimits` and `DigestLimits`.
//!
//! # Modules
//!
//! The client, server and session types are at the crate root. Two modules
//! are public:
//!
//! - [`challenge`]: typed `WWW-Authenticate` challenges, schemes and Bearer
//!   error codes.
//! - [`signed_url`]: the signed-URL wire form and its key set.
//!
//! # Feature flags
//!
//! None. The crate is `std`.
//!
//! # Spec citations
//!
//! RFC 7617 (Basic), RFC 7616 (Digest, including §3.4.4 `username*`), RFC
//! 6750 (Bearer), RFC 7235 and RFC 9110 §11.6.1 (the challenge framework), RFC
//! 9728 §5 (`resource_metadata`), RFC 2326 §14 and §16
//! (`private/specs-verified/ietf/specs/rfc2326_rtsp.txt`). The forwarded and
//! signed-URL schemes are this workspace's own, not standards.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod auth;
mod authenticator;
pub mod challenge;
mod constant_time;
mod cookies;
mod credentials;
mod error;
mod request;
mod server;
pub mod signed_url;
mod trusted_proxy;
mod userinfo;

pub use auth::{AuthDecision, AuthEvent, AuthLimits, AuthState, CookieWatch, carries_credentials};
pub use authenticator::{Authenticator, DigestAlgorithm, respond};
pub use challenge::{
    BearerError, Challenge, ParsedChallenges, Scheme, is_stale_challenge, parse_challenges,
};
pub use constant_time::constant_time_eq;
pub use credentials::Credentials;
pub use error::{Error, HttpAuthError, Result};
pub use request::RequestContext;
pub use server::{AuthResult, DigestLimits, NC_WINDOW, Verifier};
pub use signed_url::SignedUrlKeySet;
pub use trusted_proxy::TrustedProxy;
pub use userinfo::{credentials_from_url, strip_userinfo};

#[cfg(test)]
mod tests {
    use super::*;

    // The exact nonce rtsp-runtime's own digest test vector uses
    // (`rtsp-runtime/tests/it/io_loopback.rs::digest_auth_over_loopback` and
    // `rtsp-runtime/src/auth.rs` unit tests), reused here so both crates are
    // known to agree on the same wire bytes.
    const DIGEST_CHALLENGE: &str = "Digest realm=\"IP Camera\",\
        nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\",qop=\"auth\",algorithm=MD5";

    #[test]
    fn basic_header_value_is_base64_of_user_colon_pass() {
        let value = respond(
            "Basic realm=\"IP Camera\"",
            &RequestContext::new("DESCRIBE", "rtsp://c/live"),
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        // base64("admin:12345")
        assert_eq!(value, "Basic YWRtaW46MTIzNDU=");
    }

    #[test]
    fn digest_response_matches_known_challenge_shape() {
        let mut auth =
            Authenticator::from_challenge(DIGEST_CHALLENGE, Credentials::new("admin", "12345"))
                .unwrap();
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
        assert!(value.contains("nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\""));
    }

    #[test]
    fn digest_nc_advances_across_calls_on_the_same_authenticator() {
        let mut auth =
            Authenticator::from_challenge(DIGEST_CHALLENGE, Credentials::new("admin", "12345"))
                .unwrap();
        let ctx = RequestContext::new("DESCRIBE", "rtsp://camera.example.com/live");
        let first = auth.authorization(&ctx).unwrap();
        let second = auth.authorization(&ctx).unwrap();
        assert_ne!(first, second, "nc=00000001 vs nc=00000002 must differ");
        assert!(first.contains("nc=00000001"), "got: {first}");
        assert!(second.contains("nc=00000002"), "got: {second}");
    }

    #[test]
    fn bearer_header_value_is_bearer_token_no_challenge_needed() {
        let mut auth =
            Authenticator::from_challenge("", Credentials::bearer("mytoken123")).unwrap();
        let value = auth
            .authorization(&RequestContext::new("GET", "/stream"))
            .unwrap();
        assert_eq!(value, "Bearer mytoken123");
    }

    #[test]
    fn bearer_via_one_shot_respond_ignores_challenge_value() {
        let value = respond(
            "Basic realm=\"irrelevant, bearer never challenges\"",
            &RequestContext::new("GET", "/stream"),
            Credentials::bearer("t"),
        )
        .unwrap();
        assert_eq!(value, "Bearer t");
    }

    #[test]
    fn credentials_new_is_answered_as_whichever_scheme_the_challenge_advertises() {
        let creds = Credentials::new("admin", "12345");
        let basic = respond(
            "Basic realm=\"r\"",
            &RequestContext::new("GET", "/x"),
            creds.clone(),
        )
        .unwrap();
        assert!(basic.starts_with("Basic "));

        let digest = respond(DIGEST_CHALLENGE, &RequestContext::new("GET", "/x"), creds).unwrap();
        assert!(digest.starts_with("Digest "));
    }

    #[test]
    fn unparseable_challenge_is_a_structured_error() {
        let err = respond(
            "not a real challenge",
            &RequestContext::new("GET", "/x"),
            Credentials::new("u", "p"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::ChallengeParse(_)));
    }
}
