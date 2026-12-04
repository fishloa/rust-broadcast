# broadcast-auth 0.10.0

_Released 2026-12-04._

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

---

Published from tag `broadcast-auth-v0.10.0`.
