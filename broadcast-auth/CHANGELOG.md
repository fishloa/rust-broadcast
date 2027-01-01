# Changelog

All notable changes to `broadcast-auth` are documented here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.1] - 2027-01-01
### Added

- `Error::LoginRefused`: the server refused the credentials, or asked for some when there are none (#5276).
- `Verifier::user`: who sent a request that `verify` accepted, for a server that keeps something per user (the sessions of `rtsp_runtime::v2::Server`, #5136).

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- `AuthState::handle_unauthorized` decides on a replay only when the credentials can answer the challenge with an `Authorization` header; otherwise it returns `Wait` with `AuthRejected`. Credentials that cannot be sent in a header (a bearer token outside ASCII, for example) used to be answered with `Replay` every time (#5334).
- Digest: a server offering `qop="auth,auth-int"` is answered with `auth`, whatever the request body (#5152). `http-auth` 0.1 took `auth-int` over `auth` whenever it was given a body, which `RequestContext::new` always did (`Some(&[])`), and then hashed the body itself where RFC 7616 §3.4.3 puts `H(entity-body)` into `H(A2)`; the response never verified. When only `auth-int` is offered it is now computed correctly (MD5, SHA-256, SHA-512-256; an absent body is empty).

## [0.11.0] - 2026-12-08
### Changed

- Technically breaking: `AuthLimits`, `DigestLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.10.1] - 2026-12-05

### Added

- `AuthLimits::for_profile` and `DigestLimits::for_profile` size the cookie jar and Digest replay table for the four deployment profiles (#4766).

### Changed

- `AuthLimits::for_profile` per-header caps are their old Headend values on every profile: cookie 32 KiB, path 8 KiB, header 256 KiB (was 4/8/16/32 KiB, 512 B/1/4/8 KiB and 8/16/64/256 KiB) (#4809). Counts still scale by profile.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `HttpAuthError` keeps its diagnostic string private: build it with `HttpAuthError::new` and read it with `get` (#4800).

## [0.10.0] - 2026-12-04
### Breaking

- The `Credentials` variant pins the wire scheme: `Basic` answers only a Basic challenge and `Digest` only a Digest one, so a Digest caller is never sent as cleartext Basic by whoever sends the 401. A challenge offering nothing the credentials allow is the new `Error::SchemeNotOffered`. `Credentials::Password` (what `Credentials::new` now builds) is the opt-in to either, Digest preferred. Among several Digest challenges the strongest algorithm wins, and `Authenticator::from_challenge_with_floor` refuses one below a `DigestAlgorithm` floor (R8-4, #4707).
- A signed URL covers the whole request (#4711): the HMAC is over `METHOD\npath\ncanonical query`, the canonical query being every parameter except `sig` (including `exp`, `kid`, `ip` and any other), form-decoded, sorted by key then value and re-encoded; adding, removing or changing a parameter, another method or another path invalidates the token, and a duplicated `sig`, `exp`, `kid` or `ip` is refused. `SignedUrlKeySet::sign(kid, method, path, params, exp, ip)` takes the method and the request's own parameters and returns the complete query (`params`, `exp`, `kid`, `ip`, then `sig`). Migration: every token minted before this change stops verifying; mint new ones with the method and every parameter the client will send, e.g. `keys.sign("key-1", "GET", "/cam1/catchup.m3u8", &[("program", "7"), ("window_secs", "60")], exp, None)` gives the query to append after `?`. A client must send exactly those parameters (reordering and percent-hex case are fine).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403).
- The verifier's clock is a required argument (#4428): `Verifier::digest(.., limits, clock)` and `Verifier::signed_url(keys, clock)` take it, `Verifier::with_clock` is deleted, and the crate no longer reads `jiff::Timestamp::now` itself; `tests/it/no_clock_guard.rs` pins it.
- The cookie jar, challenge and nonce limits are the caller's, with no library default (#4392): `AuthState::new` takes an `AuthLimits` (cookie bytes, cookie count, path bytes, `Cookie` header bytes, challenges per response); `parse_challenges` takes `max_challenges` (`challenge::MAX_CHALLENGES` is gone); Digest verifiers are built with `Verifier::digest(username, password, realm, DigestLimits { nonce_lifetime, nc_capacity })`, `Verifier::new` refuses `Credentials::Digest` with `Error::DigestLimitsRequired`, and `DIGEST_NONCE_LIFETIME`, `DIGEST_NC_TRACK_CAP` and `with_digest_nc_capacity` are deleted.
- `AuthState::{request_headers, receive_cookies, cookies}` and `CookieWatch::cookies` take `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `AuthState::authorization(&RequestContext)` returns the `Authorization` value for the caller's own method, target and body under the negotiated scheme (#4427).
- `Challenge::is_stale` and `is_stale_challenge`: the one reader of a `stale=true` Digest challenge, used by `AuthState` and `rtsp-runtime` (#4427).

### Changed

- The same-origin test is `broadcast_common::url_ref::same_origin` (#4437).

### Fixed

- A percent-encoded `sig` key in a request target is redacted like a plain one (#4434).
- Signed-URL expiry is decided by the clock the caller passes to `Verifier::signed_url` instead of a second read of the system clock (#4428).

## [0.9.0] - 2026-11-22
### Breaking

- **BREAKING:** `Verifier::with_clock` takes `impl Fn() -> jiff::Timestamp` (was `Fn() -> std::time::SystemTime`), the same wall-clock type the signed-URL expiry gate now reads; a caller returning `UNIX_EPOCH + Duration` builds `jiff::Timestamp::from_second` instead (#3957).
- **BREAKING:** builds against `broadcast-common` 14 (the `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single `broadcast-common` 14 and a single `jiff` 1.x.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- Hex and base64 go through `broadcast_common::{hex, base64}` and `form_urlencoded` through `url::form_urlencoded`; the direct `hex`, `base64` and `form_urlencoded` dependencies are gone. Output is byte-identical, pinned by an independent HMAC vector for `SignedUrlKeySet::sign` (#3957).

### Tests

- The wire golden's `GOLDEN_BLESS` switch refuses to write when `CI` is set, with a regression test, and `fixtures/golden/http/PROVENANCE.md` names the `http-auth` round-trip as its independent oracle (audit 21 finding 62).
- `AuthState`'s 401/407 decision table is exercised inside this crate: no-credential `AuthRequired`, the first `Replay` and the following `AuthRejected`, the `stale=true` `ReplayStale` once per lineage (including `Stale`/`TRUE` spellings), `stale=false`, the proxy vs origin challenge header and answer header, `carries_credentials`, and the stored-challenge/accessor behaviour (audit 22 #2989).
- The cookie jar is tested through `AuthState`/`CookieWatch`: `Secure` and `__Secure-`/`__Host-` rules, origin/domain/path matching, the 4096-byte cookie, 1024-byte path, 50-cookie and 16 KiB header caps (boundary-inclusive), same-name-different-path coexistence and longest-path-first ordering, `Max-Age=0` leaving siblings, the seeded-prefix skip, and redacted `Debug` (audit 22 #2990).
- The Digest nonce-count anti-replay window is pinned directly: a jump records every value below the new highest as unseen, an accepted `nc` is refused on replay, and a jump past the 64-bit window drops what is too old, plus an end-to-end out-of-order `nc` replay that must be rejected (audit 22 #2991).
- The Digest `Authorization` field-rejection branches each have a case that only that check can reject: a claimed username or realm that differs from the configured one while the response hash is still correct, an empty `cnonce`, six-hex-digit `nc`, the inclusive 64-parameter cap, the `username*` `attr-char` syntax gate, and whitespace inside an unquoted token (audit 22 #2992).
- The signed-URL expiry gate is tested through the real wall clock: an `exp` a minute in the past and `exp=1` are rejected by `Verifier::verify`, and `exp = now + 3600` is accepted, so a clock read that stopped advancing cannot make expired URLs pass (audit 22 #2993).
- Secret hygiene is pinned: `Authenticator`/`AuthState` `Debug` name their type and never a password or header secret, `Scheme`/`BearerError` `name()` and `Display` agree on the spec tokens, `HttpAuthError` renders its diagnostic, and a Bearer challenge keeps `error_uri` (a repeat still refused) (audit 22 #2994).

## [0.8.1] - 2026-11-17
### Changed
- `[package.metadata.cargo-machete]` records `md-5` (imported as `md5`) as a false positive, so the unused-dependency lint can run over this crate without a manual exception (audit 20 #2871).

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: the string errors are typed (#2734): `Error::InvalidTrustedProxy(String)` is a struct variant `InvalidTrustedProxy { input, kind: TrustedProxyFailure }` (`NotIpAddress`/`PrefixOutOfRange`), `Error::UnknownSignedUrlKeyId(String)` is `UnknownSignedUrlKeyId { kid }`, and `Error::InvalidUserinfo(String)` is a unit variant (the percent-decode failure has one mode, so no reason is carried). A caller branches on the typed kind rather than the message text.
- BREAKING: `AuthState::handle_unauthorized` takes `status: http::StatusCode` and `&HeaderMap` (was `u16` and `&[(String, String)]`), `AuthState::receive_cookies` takes `&HeaderMap`, `AuthEvent::AuthRejected { status }` is a `http::StatusCode`, and `carries_credentials` takes `&HeaderMap`. The `Authorization`/`WWW-Authenticate` values come from the response's own header map instead of hand-built pairs (#2692).

- BREAKING: `RequestContext` is now `#[non_exhaustive]`; build it with `RequestContext::new(method, uri)` + `with_body`/`with_headers`/`with_peer_addr` (the only external construction path, unchanged) (#2664).
- BREAKING: `AuthState::{request_headers, receive_cookies, cookies}` and `CookieWatch::cookies` take the caller's clock as a `broadcast_common::stage::Timestamp` (the type every sans-IO engine takes) instead of `now_us: u64`.
- BREAKING: `Error::ChallengeParse` and `Error::ResponseCompute` now wrap `HttpAuthError` (which implements `std::error::Error` as `#[source]`) instead of a bare `String`; construct via `HttpAuthError(...)` (#2659).

## [0.7.0] - 2026-11-14
### Changed
- BREAKING: `Verifier::new` returns `Result<Verifier>`; building a Digest verifier when the OS random source is unavailable is the new `Error::RandomSource` instead of a panic. There is no panicking variant (#2591).

### Added
- `AuthState`, `AuthDecision`, `AuthEvent` and `carries_credentials`: the sans-IO 401/407 challenge-answer flow with its cookie jar, moved here from `broadcast-client` so a client primitive is not reached for through the session crate. `AuthState` scopes credentials to one origin (RFC 6454 §4), tries every line of a multi-line `WWW-Authenticate`, replays once after a Digest `stale=true` re-challenge, and stores `Set-Cookie` (RFC 6265) for the origin's later requests; it is `Clone` only as a way to start a fresh exchange (a clone carries no negotiated authenticator and no cookies). `broadcast-client`, `hls-runtime` and `multimux` all answer challenges through it. `broadcast_client::auth` re-exports the same types.

### Fixed
- `credentials_from_url` returns credentials for an empty username with a password (`scheme://:pw@host/`) instead of `None`: RFC 3986 §3.2.1 allows an empty user, and RFC 7617 §2 and RFC 7616 §3.4 carry it (#2587).

### Dependencies
- New sibling dependencies: `broadcast-common` 12.

## [0.6.0] - 2026-11-10
### Changed
- Digest: an absolute-form `uri` must name the request's own `Host` (RFC 7616 section 3.4, RFC 9110 section 7.2), closing a cross-origin replay; an absolute-form `uri` with no `Host` is refused.
- BREAKING: `Verifier::forwarded` is removed. It trusted `X-Forwarded-User` from any transport peer, so a client reaching the origin directly could forge it; `Verifier::forwarded_from(user_header, forwarded_for_header, trusted_proxies)` is the only constructor, and an empty list trusts nobody. Every in-workspace caller moved to `forwarded_from`.
- BREAKING: `AuthResult::BadRequest` (the enum is `#[non_exhaustive]`, so the variant is additive; a caller that treats every non-`Ok` result as a 401 now has to map it to 400): a Basic, Digest or Bearer verifier returns it when the request carries more than one `Authorization` header, where the first used to win silently. New `RequestContext::header_count`.
### Added
- `Verifier::forwarded_from` and `TrustedProxy` (IP/CIDR, IPv4-mapped peers canonicalised, `TrustedProxy::loopback()`): the `forwarded` scheme can now require the transport peer to be a listed proxy, so a client reaching the origin directly cannot forge `X-Forwarded-User`. `Error::InvalidTrustedProxy` (`Error` is `#[non_exhaustive]`).
### Fixed
- `RequestContext`'s `Debug` redacts the signed-URL `sig` query value and the `Cookie`, `Set-Cookie` and `X-Api-Key` header values (previously only `Authorization`/`Proxy-Authorization`).
- An IP-bound signed URL accepts an IPv4-mapped IPv6 peer (`::ffff:a.b.c.d`) for the same IPv4 address, in both directions; both sides are compared after `to_canonical()`.
- Digest: an absolute-form `uri` must name the request's own `Host` (RFC 7616 §3.4 `uri`, RFC 9110 §7.2); a response computed for another origin no longer authenticates here, and an absolute-form `uri` with no `Host` is refused.
- A blank (empty or whitespace-only) configured Bearer token never verifies a blank `Authorization: Bearer` credential.

## [0.5.2] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The Digest server nonce-signing secret is filled with `getrandom::fill` instead of `rand::random`; the `rand` dependency is dropped (c4 T7).
### Added
- `credentials_from_url` / `strip_userinfo` (and `Error::InvalidUserinfo` / `Error::UserinfoNotRemovable`): decode a URL's percent-encoded userinfo into `Credentials` and remove it, shared by `multimux` instead of three private copies (dedupe D7).
- Public `constant_time_eq`, the single constant-time comparison used by the Basic/Digest/Bearer verifiers, credentials and signed URLs (c2 L1).

## [0.5.1] - 2026-11-01
### Changed
- Dependency `lru` 0.18 -> 0.19.
- Dependency `rand` 0.8 -> 0.10 (internal use only: the per-verifier Digest nonce-signing secret; CSPRNG `rand::random()` / `ThreadRng` unchanged). No public API exposure.

### Added
- Typed `WWW-Authenticate` challenge parsing (`challenge::parse_challenges`): `Scheme`, `BearerError`, `Challenge` with RFC 6750 fields and RFC 9728 `resource_metadata` as a validated `url::Url`.
- `challenge::ParsedChallenges` and `challenge::MAX_CHALLENGES` (16); `Error::TooManyChallenges`.

### Added (continued: behaviour of the new `challenge` module)
- `challenge::parse_challenges` returns `ParsedChallenges { challenges, errors }`: a malformed challenge, a duplicate parameter or a bad `resource_metadata` no longer discards the valid challenges around it. More than 16 challenges in one call records `Error::TooManyChallenges` and ignores the rest. The `token68` form (`Bearer abc123==`) stays unsupported by `http-auth` and is reported in `errors`.
- A `resource_metadata` must be an absolute `https` URL (RFC 9728 §3); `http:`, `file:` and `javascript:` are `Error::InvalidResourceMetadata`.

## [0.5.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Security (secrets and identity handling, #1142)

- **BREAKING:** `Credentials` now implements `Drop` (the password/token is wiped via `zeroize`), so a value can no longer be destructured by move; clone the fields or borrow them. `PartialEq` on `Credentials` compares secrets in constant time (`subtle`).
- `Verifier`, the Digest nonce-signing key and `SignedUrlKeySet` wipe their secrets when dropped.
- New `tests/secret_debug_guard.rs`: no derived `Debug` over a secret-named field and no hand-rolled constant-time compare.

### Changed
- `Verifier`: the Basic/Bearer/Digest constant-time compare now uses `subtle::ConstantTimeEq` (one implementation, shared with `signed_url`) instead of a hand-rolled `fold` (audit r09-O1).

## [0.4.0] - 2026-10-05

### Security
Security fix. Upgrade if you use `Verifier`'s Digest scheme.

### Fixed
- Digest `Verifier`: nonces are now issued per challenge as `issue-time ‖
  issue-sequence ‖ HMAC-SHA256` under a per-verifier random secret and expire
  `DIGEST_NONCE_LIFETIME` (3600 s) after issue. Each `(nonce, cnonce)` pair
  keeps its highest `nc` plus a 64-value anti-replay window (RFC 4303
  §3.4.3 style), so pipelined requests may arrive out of order but no `nc`
  verifies twice (RFC 7616 §3.3/§3.4). Up to `DIGEST_NC_TRACK_CAP` (65 536)
  pairs are tracked with least-recently-used eviction; a dropped pair is
  answered as stale rather than becoming replayable. A clock stepping back is
  clamped to the latest issue time. `Verifier::challenge` therefore returns a
  different nonce on every call.

- `Verifier::verify` now matches the `Basic`/`Digest`/`Bearer` auth-scheme
  token case-insensitively (RFC 7235 §2.1: `auth-scheme` is a `token`), and
  the Digest field-list parser now treats a `"…"` quoted field value as
  opaque rather than splitting a literal comma inside it (#1087).
- `check_digest` now rejects a request whose `qop` is not `auth` or whose
  `algorithm` (when present) is not `MD5` — previously neither field's value
  was checked before being hashed into the response formula, so a request
  that mislabeled either but still matched this server's fixed `qop=auth`/
  MD5 hash construction was accepted (#1087).
- `WWW-Authenticate` realm is rendered as an escaped quoted-string (a `"`, `\`, CR or LF in the realm can no longer break or split the header); Bearer header injection (above); a Digest `username` with `"`/`\` now verifies. HTAB is kept in the realm (legal `qdtext`, RFC 9110 §5.6.4).

### Added
- `Verifier::challenge_for(&RequestContext)`: the challenge for a rejected
  request, carrying `stale=true` when only the Digest nonce had expired or
  its pair was dropped, so compliant clients retry without re-prompting.
- `Verifier::with_clock`: replace the clock nonce ages are measured against.
- `Verifier::with_digest_nc_capacity`: change how many pairs are tracked.
- `DIGEST_NONCE_LIFETIME`, `DIGEST_NC_TRACK_CAP`, `NC_WINDOW` (crate root).

- Digest `username*` support (above); new dependencies `percent-encoding`, `url`, `form_urlencoded`, `headers`, `lru`, `hex`.

### Changed
- Dependency bumps, non-breaking (no public API change): `hmac` 0.13, `sha2` 0.11, `md-5` 0.11 (RustCrypto 0.13 generation) and `base64` 0.23. Digest MD5 responses and HMAC-SHA256 signed URLs are byte-identical; new tests pin the RFC 2617 §3.5 and RFC 7617 §2 examples.
- `lru` for the Digest nonce-count table, `hex` for nonces (no behaviour change).
- The configured realm is stored as it is rendered (control characters other than HTAB dropped), so a realm containing CR/LF now authenticates a Digest client; Bearer tokens are compared trimmed on both sides (a configured token with surrounding spaces verifies, as before).

### Changed (breaking)
- Signed-URL query is `application/x-www-form-urlencoded`: `kid` (defect 6) and `ip` are percent-encoded (`ip=2001:db8::1` -> `ip=2001%3Adb8%3A%3A1`; verification percent-decodes, so a `+` in a URL minted by an older version now reads as a space). A bare `ip` key (no `=`) is rejected instead of ignored.
- Digest `Authorization` is parsed with `http-auth`'s `ChallengeParser`: quoted-pairs are honoured, parameter names are case-insensitive, a repeated parameter or a second challenge is rejected, and a raw non-ASCII `username` is rejected — a non-ASCII user authenticates through the now-supported RFC 7616 §3.4.4 `username*` (RFC 8187 `UTF-8''<pct-encoded>`; other charsets, malformed percent-encoding, invalid UTF-8, and `username` together with `username*` are rejected); `userhash=true` is rejected.
- Basic/Bearer use `headers::Authorization`: a Basic user-id containing `:` can no longer match (RFC 7617 §2); non-UTF-8 payloads are `Unauthorized`.
- `Error::InvalidBearerToken` (new, `#[non_exhaustive]`): a Bearer token that cannot be a header value is refused instead of emitted.
- `digest-uri` match requires the client's absolute-form `uri` in normalised spelling (`url::Url` round-trip) and an exact path+query match: a client that hashed `http://H:80/x` or `rtsp://[2001:DB8::1]/x` (upper-case host/IPv6 literal, default port) was accepted before and now gets a 401; send the normalised spelling. This is the substitution guard (`http://h/a/../b`, `%2e%2e`, `HTTP://` stay rejected).

## [0.3.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- Doc accuracy (#941 row 5): README "Schemes" section now lists the
  shipped `SignedUrl` scheme (`Verifier::signed_url`, issue #747) — it was
  documented in the crate-root doc comment but omitted from the README.

## [0.2.1] - 2026-08-02

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.
- HMAC signed-URL output-auth scheme (issue #747): `SignedUrlKeySet` (a
  rotatable set of `(kid, secret)` HMAC-SHA256 keys, each secret enforced to
  be at least 32 bytes at construction time) + `Verifier::signed_url` for a
  new `SignedUrl` scheme alongside Basic/Digest/Bearer/Forwarded. Verifies a
  `?exp=<unix-seconds>&kid=<key-id>&sig=<base64url-nopad>[&ip=<addr>]` query
  string against the canonical `<path>\n<exp>\n<ip-or-empty-string>` string —
  the path is always part of what's signed, so a token minted for one route
  cannot replay against another. Constant-time signature compare via
  `subtle::ConstantTimeEq`; every rejection reason (expired, unknown `kid`,
  bad/missing `sig`, wrong `ip`, malformed input) folds into the same
  `AuthResult::Unauthorized`. New `fuzz/fuzz_targets/auth_signed_url.rs`
  target for the token parser.

## [0.2.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.1.1] - 2026-07-22

### Fixed
- **`Verifier::verify`'s Digest check wrongly rejected the absolute-form
  request-target (RFC 7616/RFC 7230 §5.3.2)** — issue #724. Two related
  faults in `verify_digest`:
  1. `HA2` was computed as `MD5(method:request_uri)` using the *server's*
     request URI, not the client's own claimed `uri` field (the
     `digest-uri-value` RFC 7616 §3.4.1 actually defines `HA2` over). A
     client whose challenge round-trip legitimately hashed a
     different-but-equivalent request-target (e.g. the absolute-form URL)
     could never produce a `response` this recomputation would match, even
     with the correct password.
  2. The RFC 7616 §3.4.1 SHOULD uri-match was a strict `get("uri") !=
     request_uri` reject, which rejected the absolute-form representation
     outright rather than recognising it as the same target.

  This wrongly rejected `multimux`'s own outbound HTTP client
  (`source::http_auth::authenticated_get`), which sends the absolute URL as
  `uri` — a form RFC 7616 and this crate's own `RequestContext` docs already
  permitted, but that `Verifier::verify` couldn't actually accept. `HA2` now
  uses the client's own `uri` field; the SHOULD-check is now
  [`digest_uri_matches`] (new, crate-internal), which accepts either
  origin-form (`/path[?query]`) or absolute-form
  (`scheme://authority/path[?query]`) whose path(+query) is byte-identical
  to the server's request URI — a genuinely different `uri` (in either form)
  is still rejected exactly as before, and the constant-time response
  comparison is unchanged.

## [0.1.0] - 2026-07-21

### Added
- **`Verifier::forwarded` — reverse-proxy forwarded-auth scheme** (issue #663
  extensibility wave part 1): trusts that a fronting reverse proxy has
  already authenticated the caller and forwards the authenticated username
  in a configured header (conventionally `X-Forwarded-User`) — authenticated
  iff that header is present and non-empty. Unlike Basic/Digest/Bearer this
  scheme has no `Credentials`/challenge-response round-trip at all;
  [`Verifier::challenge`] just names the scheme (`"Forwarded"`) for
  diagnostics. `Verifier::forwarded_for` reads back a second configured
  header (conventionally `X-Forwarded-For`) for tracing/observability only —
  no trust decision is made from it. **Safe ONLY behind a trusted reverse
  proxy that strips any client-supplied copies of both headers before
  forwarding** — see the `server` module docs' trust-assumption note.

### Changed (breaking)
- **`RequestContext` gained `headers`/`peer_addr`.** `headers: &[(&str,
  &str)]` (every request header, looked up case-insensitively via the new
  `RequestContext::header`) and `peer_addr: Option<SocketAddr>` (the
  transport peer), attached via the new `with_headers`/`with_peer_addr`
  builders. `RequestContext::new` defaults both to empty/`None`, so every
  existing 2-arg call site (client-side `respond`/`Authenticator` use) is
  unaffected. This is what lets a server-side `Verifier` scheme see beyond
  `Authorization` — the mechanism `Verifier::forwarded` needs.
- **`Verifier::verify` now takes `&RequestContext` instead of
  `(Option<&str>, &str, &str)`.** Basic/Digest/Bearer verification is
  unchanged in outcome — they now read the `Authorization` header out of
  `ctx.headers` instead of taking it as a direct argument. Every in-tree
  caller (this crate's own tests, `multimux`'s output-auth gate) is updated;
  external callers must build a `RequestContext` (`RequestContext::new(method,
  uri).with_headers(headers)`) instead of passing the header directly.
- **`Credentials`/`AuthSpec`/`OutputAuthSpec`-adjacent enums are
  `#[non_exhaustive]` where not already** (see `multimux`'s changelog for
  its own enums) — a future scheme addition is now non-breaking. Internal
  matches across this crate and its consumers were already/are now
  exhaustive with no wildcard needed (all matched from within the crate that
  defines them); this only affects external crates matching on these types.

### Security
- **`Credentials`'s `Debug` no longer leaks the raw password/token.** Pre-
  release audit finding: `#[derive(Debug)]` printed `Basic`/`Digest`'s
  `password` and `Bearer`'s `token` verbatim under `{:?}` — reachable through
  any embedding struct that also derives `Debug` (e.g.
  `ll-hls-runtime::client::tokio_client::TokioClientConfig`,
  `rtsp-runtime::client::ClientSession`). Replaced with a manual `Debug` (the
  same pattern already used for `Authenticator`/`Verifier` one file over)
  that shows the username (not secret) for `Basic`/`Digest` and redacts
  `password`/`token` as `"***"`.
- **`RequestContext`'s `Debug` no longer leaks the `Authorization`/
  `Proxy-Authorization` header value.** Pre-release audit finding: the
  derived `Debug` printed every header verbatim, including a Basic
  credential's reversible base64 `user:pass` — reachable through a bare
  `tracing::debug!(?ctx, ...)` call. Replaced with a manual `Debug` (the same
  redaction pattern as `Credentials`) that renders the value of any header
  case-insensitively named `authorization`/`proxy-authorization` as
  `"<redacted>"`; every other field/header renders normally.
- **`Verifier::verify`'s Digest field parse is now capped at 64 fields.**
  Pre-release audit finding: `verify_digest` split the `Authorization`
  header's fields into a `HashMap` with no bound, so a pathologically large
  header forced an unbounded per-request allocation. A real Digest response
  carries under 15 fields; a header with more than `MAX_DIGEST_FIELDS` (64)
  comma-separated fields is now rejected (`AuthResult::Unauthorized`) before
  the map is built. Not a substitute for a transport-level header-size cap,
  which callers should also enforce.

### Added
- Initial release: a shared, scheme-agnostic `Credentials` model (`Basic` /
  `Digest` / `Bearer`, `#[non_exhaustive]`) and a challenge->response helper
  (`respond`, and the stateful `Authenticator` for session reuse) — Basic and
  Digest delegate to `http-auth` (RFC 7617/7616; RTSP's reuse per RFC 2326
  §14/§16), Bearer needs no challenge round-trip (RFC 6750). Extracted from
  `rtsp-runtime::auth` so RTSP and (future) HTTP clients share one auth
  implementation instead of duplicating it (#663 multimux-hub P3b).
- `tests/label_coverage.rs` #204 drift-guard (`Error`/`Credentials`
  SKIP-listed — see the test's doc comment for why `Credentials` has no
  `Display`).
- **`server::Verifier` — the server-side challenge+verify half** (issue #663
  "shared output auth", `docs/history/specs/2026-07-18-multimux-hub-design.md`):
  built from a configured `Credentials` + realm, `Verifier::challenge()`
  renders the `WWW-Authenticate` value for a `401` (Basic/Digest realm+nonce,
  Bearer the bare `"Bearer"` token) and `Verifier::verify(authorization,
  method, uri) -> AuthResult` checks an incoming `Authorization` header.
  Promoted from `multimux::testutil`'s test-only mock auth server (which
  already did a real, independent RFC 7616 §3.4.1 Digest computation rather
  than a literal-string match) into this shared crate, so it is now the
  *production* verifier multimux's output-auth middleware uses, not a
  test-only fixture duplicated elsewhere. Basic/Bearer compare in constant
  time; Digest recomputes `HA1`/`HA2`/`response` (`qop=auth`/`algorithm=MD5`)
  and also checks the client's claimed `uri` against the actual request URI.
  A `Digest`-scheme `Verifier` generates one random server nonce at
  construction and holds it for its lifetime — see the module doc's
  replay caveat. New `base64`/`md-5`/`rand` dependencies (all already
  transitive via `http-auth` at the same versions — no new lock entries).
