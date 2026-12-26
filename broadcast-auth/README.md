# broadcast-auth

[![crates.io](https://img.shields.io/crates/v/broadcast-auth.svg)](https://crates.io/crates/broadcast-auth)
[![docs.rs](https://img.shields.io/docsrs/broadcast-auth)](https://docs.rs/broadcast-auth)

Shared multi-scheme HTTP and RTSP authentication: a client that answers `WWW-Authenticate` challenges, and a server that issues and verifies them (Basic, Digest, Bearer, reverse-proxy Forwarded, signed URLs).

The [crate-root guide](https://docs.rs/broadcast-auth) has the quickstart, the `How do I...` task index with an example for each task and the module map.

## Install

```toml
[dependencies]
broadcast-auth = "0.11"
```

## What it does / what it does not

**Does:** one `Credentials` model (`Basic`/`Digest` user and password, or a `Bearer` token); a client side (`Authenticator`, `respond`) that turns a server challenge into an `Authorization` value and keeps Digest's nonce count advancing across a session; a server side (`server::Verifier`) that renders the `WWW-Authenticate` challenge for a `401` and verifies an incoming `RequestContext` (method, URI, body, headers, peer address); and typed `WWW-Authenticate` challenge parsing (`challenge::parse_challenges`) including RFC 9728 `resource_metadata`. Secrets are wiped on drop and compared in constant time.

**Does not:** do any IO (sockets, header framing, TLS), store credentials or parse config, or implement OAuth flows. Digest offers `qop=auth` with MD5 only (the shape every camera and player in the workspace uses); `auth-int` and SHA-256 Digest are not offered by the verifier. Each client or server owns its transport: `rtsp-runtime`, `hls-runtime` and `multimux` call into this crate.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| RFC 7617 HTTP Basic | RFC 7617 (not vendored, unverified here) | Client response, server verify (constant-time) | Full | Challenge parsing delegated to `http-auth` |
| RFC 7616 HTTP Digest | RFC 7616 (not vendored, unverified here) | Client response (MD5, `qop=auth`, advancing `nc`), server verify incl. §3.4.4 `username*` and claimed-`uri` check | Partial | MD5 and `qop=auth` only. Server nonces are signed (HMAC-SHA256), expire after the caller's `DigestLimits::nonce_lifetime` and carry a 64-value anti-replay window per `(nonce, cnonce)`, with the number of tracked windows capped at the caller's `DigestLimits::nc_capacity` (`Verifier::digest` takes both; there is no default) |
| RFC 6750 Bearer token | RFC 6750 (not vendored, unverified here) | `Authorization: Bearer <token>` | Full | No challenge round-trip |
| RFC 7235 HTTP authentication framework | RFC 7235 (not vendored, unverified here) | `WWW-Authenticate` / `Authorization` header handling | Full | Via `http-auth`'s `ChallengeParser` |
| RFC 2326 RTSP 1.0 §14 and §16 | RFC 2326 (private repo: `private/specs-verified/ietf/specs/rfc2326_rtsp.txt`) | RTSP reuses Basic and Digest; only the request URI differs | Full | Used by `rtsp-runtime` |
| Forwarded (reverse-proxy trust) | Workspace scheme, not a standard | Trusts a configured header (default convention `X-Forwarded-User`) | Full, server only | Safe only behind a proxy that strips client-supplied copies |
| Signed URLs (HMAC-SHA256 over method, path and the whole canonical query; `exp`/`kid`/`sig`, optional `ip`) | Workspace scheme, CDN-style, not a standard | Mint and verify, key rotation across `kid`s, optional IP scope, constant-time compare | Full: mint (`SignedUrlKeySet::sign`) and verify (`Verifier::signed_url`) | `signed_url::SignedUrlKeySet` |

## Features

None. The crate has no Cargo features, is `std`, and has `#![forbid(unsafe_code)]`.

## Quick start

A loopback of the whole flow: an origin issues a Digest challenge, a client answers it, the origin verifies.

```rust
use broadcast_auth::{AuthResult, Authenticator, Credentials, DigestLimits, RequestContext, Verifier};
use std::time::Duration;

let creds = Credentials::new("admin", "12345");
// The origin states how long a nonce lives and how many it tracks.
let limits = DigestLimits::for_profile(broadcast_core::Profile::Server)
    .with_nonce_lifetime(Duration::from_secs(60))
    .with_nc_capacity(1024);
let verifier = Verifier::digest("admin", "12345", "cameras", limits, jiff::Timestamp::now).unwrap();

// 401 response: the server renders the challenge.
let challenge = verifier.challenge();
assert!(challenge.starts_with("Digest "));

// Client answers it and keeps the Authenticator for later requests.
let mut client = Authenticator::from_challenge(&challenge, creds).unwrap();
let authorization = client
    .authorization(&RequestContext::new("DESCRIBE", "rtsp://cam/stream"))
    .unwrap();

// Server verifies the retried request.
let headers = [("Authorization", authorization.as_str())];
let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/stream").with_headers(&headers);
assert_eq!(verifier.verify(&ctx), AuthResult::Ok);

// A wrong password is refused.
let mut bad = Authenticator::from_challenge(&challenge, Credentials::new("admin", "nope")).unwrap();
let wrong = bad.authorization(&RequestContext::new("DESCRIBE", "rtsp://cam/stream")).unwrap();
let headers = [("Authorization", wrong.as_str())];
let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/stream").with_headers(&headers);
assert_eq!(verifier.verify(&ctx), AuthResult::Unauthorized);
```

Signed URLs, with no `Authorization` header at all:

```rust
use broadcast_auth::{AuthResult, RequestContext, SignedUrlKeySet, Verifier};

let keys = SignedUrlKeySet::new([("key-1".to_string(), vec![0u8; 32])]).unwrap();
let query = keys
    .sign("key-1", "GET", "/stream/media.m3u8", &[("window_secs", "60")], 4_000_000_000, None)
    .unwrap();
let verifier = Verifier::signed_url(keys, jiff::Timestamp::now);
let uri = format!("/stream/media.m3u8?{query}");
assert_eq!(verifier.verify(&RequestContext::new("GET", &uri)), AuthResult::Ok);
```

Runnable programs: `cargo run -p broadcast-auth --example <name>` with `client_respond`, `client_flow`, `server_verify` or `signed_url`.

## What is implemented

- **Client:** `Credentials::new` (a `Password` credential answering whichever of Basic or Digest the challenge advertises, Digest preferred), `Credentials::{Basic,Digest,Bearer}` to pin one wire scheme, and `Credentials::bearer`; `Authenticator::from_challenge` / `from_challenge_with_floor` (algorithm floor) plus `authorization` for session reuse; one-shot `respond`. An offer the credentials refuse is `Error::SchemeNotOffered`.
- **Challenge helpers:** `Challenge::is_stale`, `is_stale_challenge`, `parse_challenges` (explicit `max_challenges`), `Scheme`, `DigestAlgorithm` and `BearerError` with `name()` / `Display`.
- **Server:** `Verifier::new` (scheme chosen by the `Credentials` variant: Basic, Digest or Bearer; returns `Error::RandomSource` when the OS random source is unavailable), `Verifier::forwarded_from`, `Verifier::signed_url`, `challenge` / `challenge_for`, `verify` returning `AuthResult`; the Digest and signed-URL verifiers take their clock as a required argument.
- **Sans-IO flow:** `AuthState::new(origin, extra_headers, AuthLimits)`, `request_headers`, `handle_unauthorized`, `receive_cookies`, `authorization` and `CookieWatch`; `AuthLimits` holds the cookie/challenge/path budgets (no library default).
- **`RequestContext`:** method, URI, optional body and headers (case-insensitive `header` lookup), peer address.
- **Security properties:** `Credentials`, `Verifier`, nonce keys and `SignedUrlKeySet` zeroize on drop; comparisons use `subtle::ConstantTimeEq`; Digest nonces are stateless-signed and replay-windowed; a `secret_debug_guard` test forbids derived `Debug` over secrets.

## Design notes

Delegates challenge parsing and Digest hashing to `http-auth`; types are `#[non_exhaustive]` where they may grow; errors are structured (`Error`); a lexical `dehandroll_guard` test keeps hand-rolled HTTP or base64 out of the source.

## Related crates

Consumed by `rtsp-runtime` (which takes `broadcast_auth::Credentials`), `hls-runtime` (client adapter) and `multimux` (input adapters and the shared output-auth gate). It depends on `broadcast-core` (types and spec helpers), `broadcast-common` (base64 and time units) and `broadcast-net` (URL helpers).

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
