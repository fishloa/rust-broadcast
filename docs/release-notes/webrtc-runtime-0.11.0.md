# webrtc-runtime 0.11.0

_Released 2026-12-04._

This release follows `webrtc-runtime` 0.10.0 and is breaking. It moves all HTTP signing through `broadcast-auth`, adds SRTP replay protection and WHEP viewer sessions, and turns the media transport's queue sizes and clock origin into caller-owned inputs. Upgrade for the replay protection and to serve viewers that offer audio beside video; expect to supply new bounds and to rework any `401` handling that pre-emptively sent Digest credentials.

## Highlights

- **Replay protection and source control.** SRTP and SRTCP reject a captured packet on second use and report `MediaEvent::AuthFailure`; a datagram from an address other than the selected pair is dropped and reported as `MediaEvent::UnselectedSource`.
- **WHEP viewer sessions.** `whep::viewer::WhepSession` stamps each viewer's RTP sequence, timestamp, SSRC and payload type, and rescales onto the 90 kHz video clock. `DecryptedRtp::to_wire` keeps RFC 8285 `mid`/`rid`/CVO intact for a depacketiser.
- **Offers with extra sections.** `sdp::session_answer` takes declined sections and answers an `m=audio` beside `m=video` with port zero, as mediamtx and browsers send, instead of refusing the offer.
- **No timer spin.** `MediaTransport::timer_floor`, `timer_fire_at` and `timer_due` own the floor between deadline calls and the absolute firing instant.

```rust
use webrtc_runtime::ice_fragment::parse_fragment;

let fragment = parse_fragment(patch_body)?;
```

## Breaking changes and migration

**Auth (#4427, #4226).** `WebRtcClientConfig::new(endpoint_url, auth)` takes `AuthBounds { max_replays, .. }` with the shared `broadcast_auth::AuthLimits`; every `Authorization` header comes from `broadcast-auth`. `Credentials::Digest` no longer sends Basic before a challenge, and a `401` the client cannot answer is `Error::Unauthorized { cause: AuthFailure }` with `NoCredentials`, `CrossOrigin`, `UnsupportedChallenge` or `Rejected`. A second `401` after one replay is `Rejected`. A plain re-challenge of an already authenticated request is `AuthFailure::Rejected`.

**Caller-owned transport inputs (#4702, #4432, #4393, #4583).** `MediaTransport::new` takes `MediaTransportBounds { epoch, max_remote_candidates, timer_floor, replay_window, max_consecutive_bad_dtls_records, .. }`; a zero timer floor or candidate cap, or a replay window below `MIN_REPLAY_WINDOW`, is `MediaError::InvalidBounds`. `WebRtcClientConfig::new` also takes a signed TSBPD-free monotonic clock origin from the caller; the transport no longer reads `Instant::now()` at construction.

**Renamed verbs and shared contract.** `MediaTransport::poll_timeout` is `next_deadline`, `handle_timeout` is `on_deadline`, and `restart_ice`/`handle_datagram` take the clock last. `broadcast_core::stage::Instant` replaces the old timestamp in `handle_timeout`, `handle_datagram`, `restart_ice`, `close`, `rekey`, `now_at` and `stamp_of`; its constructors and arithmetic are unchanged (#4485, #4513). `Parse`, `Serialize`, damage and error kinds follow `broadcast-core` 0.1, with `#[non_exhaustive]` struct-like variants. No `sdp-types` or `headers` type remains in the public API: `ParsedOffer::media` and `AnswerTransport::offer` are `broadcast_common::sdp::SdpMedia`.

**Security (#4684).** The certificate-curve check now runs only until SRTP keys are installed; a later spoofed plaintext Certificate is left to the DTLS endpoint.

## Fixed

- **Replay (#4707):** a captured RTP packet or RTCP BYE is rejected on second use and reported; media from an unselected address is reported.
- **ICE restart (#4707):** a selected-pair change moves the live DTLS association instead of opening a second handshake.
- **Bad DTLS records (#4707):** an undecodable record is discarded and reported; only `max_consecutive_bad_dtls_records` in a row gives up the association.
- **Certificate curve (#4610):** a peer certificate on a curve `rtc-dtls` cannot verify is named in `MediaError::UnsupportedCertificateCurve`.

## Full changelog


### Breaking

- `media::MediaTransportBounds` gains `replay_window` (the SRTP and SRTCP replay-list size in packets, at least the new `MIN_REPLAY_WINDOW` of 64, RFC 3711 section 3.3.2; `MediaTransport::new` refuses less) and `max_consecutive_bad_dtls_records`. `MediaEvent` gains `UnselectedSource` and `DtlsRecordDiscarded`.
- `HttpRequest` and `HttpResponse` no longer derive `Debug`: theirs prints the method, origin and path, the header names and the body length, never a header value, userinfo or query (R8-6).
- `MediaTransport::new` refuses a `MediaTransportBounds` with a zero `timer_floor` (the floor that stops `on_deadline` spinning a core) or a zero `max_remote_candidates` (every datagram from every peer was dropped without an event) as the new `MediaError::InvalidBounds { field, rule }`; `MediaTransportBounds::validate` is added (#4702, R6-7).
- `MediaTransport::poll_timeout` is `next_deadline`, `handle_timeout` is `on_deadline`, and `restart_ice` / `handle_datagram` take the clock last.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The transport hands back the exact deadline it scheduled (a sub-microsecond part was dropped, so the deadline loop could spin on one instant).
- `sdp::session_answer` takes a `declined: &[sdp::DeclinedMedia]` argument, and `offer::ParsedOffer` has a `declined` field: an offer with sections beside its one `m=video` (a viewer's or publisher's `m=audio`) is now parsed, and the answer carries each of those sections with port zero in the offer's order (RFC 3264 section 6) instead of the offer being refused. Pass `&[]` for a single-section offer. An offer with no video section, or two, is still `offer::Error::Sections`. Found by mediamtx's WHEP source, which always offers audio and video.
- `sdp::CodecAttributeName` gains `Ssrc` (`a=ssrc`, RFC 5576 section 4.1), which a receiver with more than one media section needs to attribute the stream.
- `media::MediaTransportBounds` gains `timer_floor`, the minimum between two `handle_timeout` calls; `MediaTransport::timer_floor` is no longer `const` and the 1 ms `MIN_TIMER_INTERVAL` is gone (#4583).
- No `sdp-types` or `headers` type is in the public API: `ParsedOffer::media` and `sdp::AnswerTransport::offer` are a `broadcast_common::sdp::SdpMedia`, `sdp::offer_codec_attributes` and `sdp::offer_mid` take one, `AnswerTransport::media` is crate-private, and `HttpRequest::content_type` and `HttpRequest::if_match` return the header's text (`Option<String>`).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `broadcast-common` dependency is removed.
- `WebRtcClientConfig::new(endpoint_url, auth)` takes an `AuthBounds` (`max_replays`, the shared `broadcast_auth::AuthLimits`); the client's own `replayed` flag, challenge negotiation and Digest-only replay rules are gone and every `401` is decided by `broadcast_auth::AuthState::handle_unauthorized`. A plain (non-`stale`) re-challenge of a request that already carried credentials is now `AuthFailure::Rejected`, as for every other client (#4427).
- `MediaTransport::new` takes a `MediaTransportBounds { epoch, max_remote_candidates }`: the clock origin the transport's timers count from is the caller's (it no longer reads `Instant::now()` at construction, #4432) and the remote-candidate cap is the caller's (`MediaTransportConfig::max_remote_candidates` and `with_max_remote_candidates` are gone, #4393). `MAX_REMOTE_CANDIDATES` remains as RFC 8445's recommended value.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `client::Event::Replay(HttpRequest)`: on a `401` with an answerable `Digest` challenge, `on_response` asks the caller to send the request again with credentials and feed its response back in its place. Each request is replayed at most once.
- A `401` the client cannot answer is now `Error::Unauthorized { cause: AuthFailure }` (`NoCredentials`, `CrossOrigin`, `UnsupportedChallenge`, `Rejected`) instead of `Error::Http { status: 401 }`; a second `401` after a replay is `Rejected`, never another replay. `AuthFailure` is exported at the crate root.
- `MediaTransport::{handle_timeout, handle_datagram, restart_ice, close, rekey, now_at, stamp_of}` take and return `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `error::MediaError::UnsupportedCertificateCurve { curve }`: the `media` transport reads the public-key curve of the certificate a DTLS peer presents (an unfragmented Certificate message in its first flight) and refuses a curve `rtc-dtls` cannot verify, by name (`secp224r1` for a GnuTLS-built ffmpeg publisher), instead of the handshake failing as an opaque key-signature mismatch (#4610). P-256, P-384, Ed25519 and RSA peers are unaffected. Adds `x509-parser` (the version `rtc-dtls` already builds) under `media`.
- `offer` (feature `media`): `ParsedOffer::parse` reads a WHIP or WHEP offer's ICE credentials, DTLS fingerprint, candidates, `a=mid`, `a=setup` and H.264 payload with typed `OfferError`s, `negotiate_setup` picks this side's DTLS role (RFC 8842 §4.1), and `ICE_UFRAG_BYTES`, `ICE_PASSWORD_BYTES` and `ETAG_BYTES` are the signalling token sizes. multimux no longer parses offers itself (#4444).
- `ice_fragment`, the one model of the Trickle-ICE and ICE-restart SDP fragments a WHIP/WHEP `PATCH` carries (RFC 8840 §4.4, RFC 9725 §4.3): `parse_fragment` reads a fragment against `sdp::fragment_prelude`, `validate_trickle` decides whether it is an acceptable update for the session's ICE generation, `validate_restart` returns the peer's new credentials (refusing an empty or unchanged one before the `200` is sent, RFC 9725 §4.3.3), `render_restart_fragment` renders this side's answer, and `plan_restart` works the whole change out — peer credentials, candidates, this side's fresh credentials from a caller-supplied token source, and the answer — as a `RestartPlan`. `IceFragment` and `IceRestart` name the ufrags but never render a password in `Debug`; `ICE_UFRAG_LEN`/`ICE_PWD_LEN` are the lengths `plan_restart` asks for.
- `media::DecryptedRtp::to_wire` rebuilds the RTP wire packet a decrypted packet came from (fixed header, CSRC list, RFC 3550 §5.3.1 extension, payload), so an inbound relayed stream reaches a depacketiser with its RFC 8285 `mid`/`rid`/CVO intact.
- `media::MediaTransport::timer_floor`, `timer_fire_at` and `timer_due`: the transport now owns the floor between two `handle_timeout` calls and the absolute instant a deadline fires (floored from the real previous fire, never from "now"), so a driver of a transport whose `poll_timeout` is stuck cannot spin a core.
- `whep::viewer::WhepSession` (feature `media`), the sans-IO WHEP viewer session: per-viewer RTP stamping (`stamp` writes this viewer's sequence number, timestamp, SSRC and payload type, burning one sequence number per packet; `stamp_decrypted` does the same for a decrypted relayed packet; `timestamp_at` rescales onto the 90 kHz video clock), plus `ViewerIdentity`, `is_liveness_event` (a decrypted RTP/RTCP packet or the DTLS handshake completion, never ICE bookkeeping), `is_handshake_complete` and `timer_error`, and `VIDEO_CLOCK_RATE`.

### Changed

- The same-origin check is `broadcast_common::url_ref::same_origin` (#4437).

### Security

- The DTLS certificate-curve check ran on every datagram from the selected pair, so one spoofed plaintext epoch-0 Certificate with an unsupported curve tore down an established session; it now runs only until the SRTP keys are installed, and a later record of that shape is left to the DTLS endpoint (R3-4, #4684).
- A client configured with `Credentials::Digest` (including `Credentials::new`) sent the password as `Authorization: Basic` on every request; the `401` challenge flow was never used (#4226). Every `Authorization` header is now computed by `broadcast-auth`: `Basic` and `Bearer` pre-emptively as before, `Digest` never before a challenge and never downgraded to `Basic`. The first request goes without credentials; a `401` carrying a `Digest` challenge is answered for the request's own method and request-target (POST offer, PATCH trickle/ICE restart/counter-offer answer, DELETE). Credentials still go only to the endpoint's origin.

### Fixed

- SRTP and SRTCP replay protection is on: a captured packet, including an RTCP BYE, is rejected the second time and reported as `MediaEvent::AuthFailure` (R8-1, #4707). Media from an address other than the selected pair's is dropped before decryption and reported as `MediaEvent::UnselectedSource`.
- A selected-pair change to a new address (an ICE restart after a network change) moves the live DTLS association there instead of dialling a second handshake that ended in an error; outbound DTLS follows the pair (R8-7, #4707).
- A DTLS record from the selected address that does not decode is discarded and reported (`MediaEvent::DtlsRecordDiscarded`) instead of ending the association; only `max_consecutive_bad_dtls_records` in a row, or a lost association, give it up (R8-8, #4707).

---

Published from tag `webrtc-runtime-v0.11.0`.
