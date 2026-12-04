# rtsp-runtime 0.15.0

_Released 2026-12-04._

This release follows `rtsp-runtime` 0.14.0 and is breaking. The crate now owns its RTSP method and status-code vocabulary, keeps TLS library types out of its signatures, and takes every session bound from the caller. It also reports junk resynchronisation and refused SETUPs as damage while the rest of the session carries on. Upgrade when the application can state the session bounds and use the crate's own `tls` and `sdp` types.

## Highlights

- **Resync over junk.** Bytes between interleaved `$` frames are reported as one `Damage` with their absolute byte range, and decoding continues with the next frame. A head whose lines end in bare LF or lone CR is accepted by rewriting to CRLF (#4210, #4488).
- **Partial play plans.** A refused `SETUP` drops only that media section, reports `TrackDropped`, and plays the others; `start_play` fails only when no section can be set up.
- **Caller-owned TLS and limits.** `AsyncRtspClient::connect_tls` takes `&tls::TlsClientConfig`, and `RtspClientConfig::new(RtspLimits)` / `RtspServerConfig::new(RtspLimits, Timeouts)` replace `Default` and the old constants.
- **One authority.** `PlayPlan` sends every request to the authority the caller connected to; a foreign `Content-Base` supplies its path only, and a foreign absolute control is skipped and reported (#4707).

```rust
use rtsp_runtime::RtspClientConfig;

let config = RtspClientConfig::new(limits);
```

## Breaking changes and migration

**Own vocabulary and TLS (#4702, #4700).** `Method` and `StatusCode` are this crate's enums with `name()` and `Display`; `Method::as_str` gives the request token, and `StatusCode::code`/`from_code` the number. `From<&str> for Method` becomes `TryFrom<&str>`, and `StatusCode::from_code` is fallible outside `100..=999`; `StatusCode::Extension` is built only through `from_code`, and `Method::Extension` through the new `ExtensionMethod`. Four previously missing RFC 2326 status names are added. The `tls` feature exposes `tls::{TlsClientConfig, TlsServerConfig, TlsRoots, TlsIdentity}`; replace `io::default_tls_client_config()` with `TlsClientConfig::platform_roots()` and connect through `tls::connect`/`tls::accept`.

**Caller-supplied session bounds (#4389, #4427).** `RtspLimits` is a required argument of `RtspClientConfig::new`, `RtspServerConfig::new(limits, timeouts)` and `RtspClientIoConfig::new(session, timeouts)`. No session config has `Default`, and the old `MAX_*`, `MIN_KEEPALIVE_INTERVAL` and `Timeouts::default()` are gone. `RtspLimits::validate` refuses a zero bound. `ClientEvent::Damage(Box<broadcast_core::damage::Damage>)` joins the event stream; `RtspClientConfig` has a `damage_policy`, and `Error::Damage` ends the session when that policy is `Fail`. `Client::{poll_timeout, handle_timeout, mark_activity}` become `next_deadline`, `on_deadline` and `Instant`-carrying (#4485, #4513).

**Moved types and renamed verbs.** The `auth` module and its `broadcast-auth` re-exports are deleted: import `Authenticator`, `Credentials`, `RequestContext` and `is_stale_challenge` from `broadcast-auth`. No `sdp-types` type is public: `sdp::session_description` takes `sdp::SessionOrigin` and `&[broadcast_common::sdp::SdpMedia]`, `MediaDescription` is deleted, and the closure of `PlayPlan::from_describe_selecting` sees `&SdpMedia`. `sdp::resolve_control` and `PlayPlan` follow RFC 2326 C.1.1 base order. `ClientSession::poll_timeout` is `next_deadline` and `handle_timeout` is `on_deadline`. `Parse`, `Serialize`, damage and error kinds follow `broadcast-core` 0.1; third-party errors are boxed sources, and struct-like error variants need `..` in a pattern.

## Fixed

- **Transport and Session headers (#4707):** the server ignores a client-chosen `destination`, `source` and `ttl`, and a client adopts a `Session` id only from `SETUP`.
- **Codec performance (#4713):** blank lines before a request are dropped instead of re-parsing the whole growing buffer; a fuzz case that took about 45 s in a debug build no longer does.
- **Framing (#4366, #4488):** head and parser share CRLF CRLF, with a bare line feed refused early and bare-LF/lone-CR heads rewritten inside the cap.
- **Async adapter (#4210):** `recv_interleaved` and `drain_inbound` return resync `Damage` in wire order instead of swallowing it.
- **Docs (#4479):** the doubled `control_url` sentence is one sentence.

## Full changelog


### Breaking

- `StatusCode::from_code` is the only way to build `StatusCode::Extension`; its private `ExtensionStatus` cannot hold a code outside `100..=999`. Codes 99 and 1000 are refused, 100 and 999 are three-digit, and a malformed response status is reported as damage (R5-7, #4700).
- `ClientEvent::AuthRetry::request` is a `RequestBytes` (derefs to `[u8]`, `into_bytes()`), whose `Debug` prints only its length; `ClientSession`'s `Debug` no longer prints a pending request's `Authorization` header (R8-6, #4707).
- `PlayPlan` sends every request to the authority the caller connected to: a `Content-Base` or `Content-Location` on another authority (a camera behind NAT) supplies its path only; an absolute control on another authority is skipped and reported, for a session control as `PlayPlan::skipped_session_control` and a damage report (R8-5, #4707).
- `Method::Extension` holds the new `ExtensionMethod` and `StatusCode::Extension` the new `ExtensionStatus`: neither can be built outside the crate, so `Extension("PLAY")` and `Extension(200)` (a second value for a named variant) and an extension that renders a malformed request line or status line no longer exist. `From<&str> for Method` becomes `TryFrom<&str>` (refuses a non-RFC 2326 `token`; method names stay case-sensitive) and `StatusCode::from_code` and `From<u16>` become fallible (`InvalidStatusCode` outside `100..=999`). A response whose status is not three digits is reported as damage instead of being read as an extension code (#4702, R6-9).
- `sdp::resolve_control` and `PlayPlan` resolve a media section with no `a=control` to the Content-Base (else Content-Location, else request URL) as RFC 2326 C.1.1 orders the bases, the same as `a=control:*`; the code used the request URL and the documentation said the base. `SdpDescription` documents the lines it drops: it is a lossy view with no serializer (#4702, R6-10, R6-12).
- The `tls` feature names no TLS library type: `AsyncRtspClient::connect_tls` takes `&tls::TlsClientConfig`, `AsyncRtspServer::accept_tls` takes `&tls::TlsServerConfig`, both over the crate's own `tls::{TlsRoots, TlsIdentity}` (roots, client identity, ALPN; certificates and the PKCS#8 key as DER), and the connected types are `AsyncRtspClient<tls::TlsClientStream<TcpStream>>` and `AsyncRtspServer<tls::TlsServerStream<TcpStream>>`. `io::default_tls_client_config` is `TlsClientConfig::platform_roots()`; `tls::connect` and `tls::accept` run a handshake over any stream. A configuration the TLS library refuses is `Error::TlsConfig` when the handshake starts, not when the value is built.
- `ClientSession::poll_timeout` is `next_deadline` and `handle_timeout` is `on_deadline`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The `auth` module and the `Authenticator`/`Credentials`/`RequestContext` re-exports of `broadcast-auth` are deleted: import them from `broadcast_auth`.
- No `sdp-types` type is in the public API: `sdp::session_description` takes a `sdp::SessionOrigin`, the connection address and `&[broadcast_common::sdp::SdpMedia]`; `sdp::MediaDescription` is deleted (build a `SdpMedia`); `PlayPlan::from_describe_selecting`'s closure receives a `&SdpMedia`; `sdp::SdpDescription::parse` reads a session description into its attributes and media sections.
- `Method` and `StatusCode` are this crate's own enums (the RFC 2326 names, with an `Extension` catch-all, `name()` and `Display`) instead of a re-export of `rtsp_types`'; `Method::as_str` gives the request-line token and `StatusCode::code`/`from_code` the number. A match on the old variants keeps its names.
- `Error::MessageWrite`, `Error::Tls`, `Error::TlsConfig` and `MessageParseError::Codec` carry no third-party error type: the writer's, TLS library's or codec's error is a boxed `dyn Error` source (or, for the codec, its message), so a release of `rtsp-types` or `rustls` is not a release of this crate. All four are `#[non_exhaustive]` struct variants.
- `PlayPlan::from_describe` and `AsyncRtspClient::start_play` take `max_setups` (the number of media sections set up), which `from_describe` used to fill with `usize::MAX`.
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `broadcast-common` dependency is removed; `Timeouts::default()` is gone, so callers pass `Timeouts::new(..)`.
- The session bounds are the caller's (#4389, #4427): `RtspLimits` (head, message and inbound bytes, pending requests, session warnings, keepalive floor, pending media frames, drain items, auth retries, challenges read) is a required field of `RtspClientConfig::new(limits)`, `RtspServerConfig::new(limits, timeouts)` and, through the session, `RtspClientIoConfig::new(session, timeouts)`. `RtspClientConfig`, `RtspServerConfig`, `RtspClientIoConfig` and `ClientSession` have no `Default`; `MAX_INBOUND_BYTES`, `MAX_PENDING_REQUESTS`, `MAX_SESSION_WARNINGS`, `MIN_KEEPALIVE_INTERVAL` and `MAX_TRACKS` are deleted. `RtspLimits::validate` refuses a zero bound as `Error::InvalidLimits`; `ClientSession::set_credentials` and `ClientSession::limits` are added. The stale-challenge reader is `broadcast_auth::is_stale_challenge`.
- `ClientEvent` gains `Damage(Box<broadcast_core::damage::Damage>)`: the one
  report of content the session skipped or resynchronised past, in wire order
  with the events around it. `RtspClientConfig` gains `damage_policy`
  (`with_damage_policy`); with `Fail` the session ends with
  `Error::Damage` carrying the same report. `Error` gains `Damage`.
- `SkippedMedia` gains a public `new(media_index, control)` constructor, and a
  media section dropped from the play plan converts to a `Damage`
  (`SkippedMedia::damage`, `From<&SkippedMedia>`).
- `Client::{poll_timeout, handle_timeout, mark_activity}` take and return `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `PlayPlan::refuse_setup` and `PlaySession::damage`: a media section whose
  `SETUP` the server refuses is left out of the plan, reported as
  `TrackDropped`, and the remaining sections still play. `start_play` now does
  this instead of failing the whole flow on the first refusal, and ends with
  `Error::UnexpectedResponse` only when no section could be set up.
- `StatusCode` names the four RFC 2326 §7.1.1 codes it was missing: `Created` (201), `LowOnStorageSpace` (250), `MultipleChoices` (300) and `LengthRequired` (411); `from_code` used to return `Extension(n)` for them, and `StatusCode` is `#[non_exhaustive]`.

### Changed

- Junk between interleaved `$` frames is resynchronised over rather than
  ending the session: the client scans to the next frame, reports the bytes it
  jumped over as one `Damage` (with their absolute byte range) and keeps
  decoding the frames after it. A run of junk longer than a whole header block
  (or a header block past the framing cap) is still a terminal
  `Error::MessageParse`, because the framing is then gone. A response with no
  or an unmatched `CSeq`, and an unusable `Session` or `Transport` header, are
  now also reported as informational `MetadataSkipped` reports.

### Fixed

- The server ignores a client-chosen `destination`, `source` and `ttl` in `Transport`, and always answers a UDP `SETUP` with its configured `server_port` (RFC 2326 section 12.39, R8-11, #4707).
- The client adopts a `Session` id only from a `SETUP` response; a different id on a later response is reported and ignored instead of overwriting the session's (R8-12, #4707).
- The server codec drops blank lines (CR and LF bytes) that precede a request instead of re-parsing the whole growing buffer on every feed: a peer sending only blank lines made the codec re-run `Message::parse` over up to 64 KiB for each 2 bytes (about 45 s in a debug build for the `rtsp_server_codec` fuzz input `0C 0A 0D`). The parser skips leading empty lines itself, so no message is read differently. (#4713)
- A message head whose lines end in a bare LF, a lone CR or a mix is accepted: the framing rewrites it to CRLF inside the head cap (and the cap applies to the rewritten head) instead of refusing it (#4488, RFC 2326 section 4). `MessageParseError::BareLineFeed` is deleted. A lone CR as the very last byte of the buffer stays undecided until the next byte arrives.
- The doubled, fused `control_url` doc sentence is one sentence (#4479).
- The framing check and the parser share one head terminator, CRLF CRLF: a bare line feed in a header block is refused at once with the new `MessageParseError::BareLineFeed` instead of a head the parser calls incomplete growing the server codec's buffer without limit; an incomplete head past the head cap is `TooLarge` (#4366).
- `test-seams` feature and the hidden `fuzz_support::ServerFraming`, which the `rtsp_server_codec` fuzz target drives.
- The async adapter no longer discards the report for junk between interleaved
  frames: a send-only pusher's `drain_inbound` kept only `MediaData`, so the
  resync report fell into its catch-all, and `AsyncRtspClient::recv_interleaved`
  swallowed it too. Both now treat `ClientEvent::Damage` as media-class content
  and return it in wire order, before the frame that follows the junk (#4210).

---

Published from tag `rtsp-runtime-v0.15.0`.
