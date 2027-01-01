# Changelog

All notable changes to this crate will be documented in this file.

## [Unreleased]

## [0.12.2] - 2027-01-01
### Added

- `MediaTransport::queue_rtcp`: encrypts a compound RTCP packet for the selected remote address and queues it for `poll_transmit`, which sends it ahead of anything ICE or DTLS queued; `false` and nothing queued before the handshake or a selected pair. The WHIP ingest sends its keyframe requests (Picture Loss Indications) through it.
- `sdp::offer_allows_pli`: whether an offer's `a=rtcp-fb` lines offer the Picture Loss Indication (`nack pli`) for the chosen payload type, or the wildcard `*` (RFC 4585 §4.2).
- `whip::check_offer_content_type` (and `whep::`) and `Session::on_post_with_headers`: a `POST` that states a content type other than `application/sdp` is refused with `Error::UnsupportedMediaType`, as RFC 9725 §4.2 demands. Parameters (`charset`) and letter case do not matter, and a missing header or `text/plain`, which `fetch` puts on a string body by itself, counts as not stated. `on_post` is as before (#5286).
- `MediaTransport::selected_remote_addr`: the remote address of the candidate pair ICE selected, the one place to send media (#5184).
- `MediaTransportBounds::max_remote_candidates_per_ip` (`with_max_remote_candidates_per_ip`; 8 Embedded, 14 Device, 20 Server and Headend): how many addresses checked over a session may be ports of one IP address, an IPv6 /64 counting as one (#5184). Further ones are ignored. The most a browser has on one address is six at a time, the relays of one TURN server over UDP, TCP and TLS from two interfaces; 20 holds them for a connection and two network changes.
- `MediaTransportBounds::max_ssrcs` (`with_max_ssrcs`; 16 Embedded, 32 Device, 64 Server and Headend): the SSRCs whose SRTP state is held at a time (#5226). Three simulcast layers with a retransmission stream each, FEC, audio and receiver reports are nine. A new one takes the place of the longest silent, if that sent nothing for 25 seconds (RFC 3550 section 6.3.5); otherwise its packets are dropped and the new `MediaEvent::SsrcRefused` says so once a session. A source in use never loses its place. A source that lost its place and comes back is refused until the keys change, unless it was announced: its replay list is gone, so its packets cannot be told from replays. The last 32 times `max_ssrcs` of them are remembered (2048 with 64 places); one forgotten before those is taken for a new source again, and recorded packets of it are too.
- `MediaTransport::announce_ssrcs` and `offer::ParsedOffer::announced_ssrcs`: the SSRCs the peer's SDP names (`a=ssrc`) always have a place, silent or not, up to half of `max_ssrcs`.
- `MediaTransportBounds::max_dtls_handshake_message` (`with_max_dtls_handshake_message`; 8 KiB Embedded, 16 KiB otherwise) and `max_dtls_handshake_datagrams` (`with_max_dtls_handshake_datagrams`; 128 Embedded, 256 Device, 512 Server and Headend): the longest DTLS handshake message read, and the DTLS datagrams read before the handshake completes (#5226). What is over them is discarded and reported like a record that does not decode.
- `ice_fragment::MAX_ICE_CREDENTIAL_CHARS`: 256, the longest `ice-ufrag` and `ice-pwd` (RFC 8839 section 5.4).
- `session_driver` (feature `tokio`): one tokio driver for a `MediaTransport` session over a UDP socket — resource control (`PATCH` trickle and ICE restart, `DELETE`), the transport's own next deadline and its floor, inbound and outbound datagrams, the establish and read-idle/silence bounds, and the session ends (DTLS close from the peer, refused certificate curve, fatal timer, a stray datagram skipped before and after the handshake, cancellation by one future). The protocol is a `SessionHandler` (one trait, default no-op methods); `DatagramIo` is the socket seam (a datagram flood in tests). WHIP ingest and WHEP egress both run it.
- `session_driver::EndReason::UnsupportedCertificateCurve` (the curve's name) and `plan_restart`.
- `offer::ParsedOffer` now carries `ssrcs`, `clock_rate` and `pli_negotiated` (read from `a=ssrc`, `a=rtpmap` and `a=rtcp-fb`, reusing `sdp::offer_allows_pli`).
- `whip::content_type_is` (and `whep::`): the runtime's `Content-Type` essence check, public for the hosts that gate `PATCH`.

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- The `media` feature needs `rtc-ice`, `rtc-dtls`, `rtc-srtp`, `rtc-stun` and `rtc-shared` 0.21.5 or later, and is on `x509-parser` 0.18 as they are (#5226). An SRTP packet whose RFC 8285 one-byte or two-byte header extension is malformed is now an `AuthFailure`, and a DTLS retransmission waits twice as long each time.
- `MediaTransportBounds::max_remote_candidates` counts the addresses checked over the whole session: an ICE restart no longer starts it over (#5184). Candidates that only repeat an address, and those the ICE agent ignores (TCP active, mDNS), do not count.

### Fixed

- A peer could abort the process: 30 000 one-byte DTLS fragments (780 KB) overflowed the stack in `rtc-dtls` 0.21.1 (#5226). With 0.21.5 also gone are the rescan of every stored fragment for each record (10 datagrams took 1.8 s with 4000 stored), empty fragments that escaped the 2 MB limit, SRTP state kept for packets that did not authenticate, and a forged first packet that moved the replay window.
- A peer that held its DTLS handshake back after a 128 KB certificate message made each further 25-byte datagram cost 1.1 ms (`rtc-dtls` reads the messages it holds again for each one). It is at most 0.13 ms now, for at most 512 datagrams a session (#5226).
- A peer that used a new SSRC for each packet added about 310 bytes for each until the session ended (#5226).
- `MediaTransport::encrypt_rtp` and `encrypt_rtcp` keep no more SSRCs than `MediaTransportBounds::max_ssrcs`: the SRTP write context (`rtc-srtp`) keeps a rollover count and an SRTCP index for every SSRC it has sent under and never drops one, so a sender that varied its SSRC grew the transport without end (about 50 to 110 bytes for each SSRC, 820 MB in 60 s of one flood); a new SSRC past the bound is refused with `Error::Media`, and the SSRCs already sent carry on.
- What a peer can have sent to addresses it only names is bounded (#5184): candidates that name one address are one check target, one budget holds for the session with its ICE restarts, and a remote ICE credential over 256 characters is refused (`MediaTransport::new`, `restart_ice`, `ice_fragment::validate_restart`). A request of 8.2 KB drew 454 KB of STUN checks at an address of the sender's choice.
- `media::SocketDemux` keeps a session's current and previous ufrag instead of every one its ICE restarts introduced: 800000 restarts held 155 MB (#5184).
- `MediaTransport` follows a controlling peer that nominates another candidate pair without an ICE restart, as browsers do on a network change: DTLS and SRTP move to the new address once it answered a check of ours and the peer no longer nominates the old one, also in the middle of a DTLS handshake. Datagrams from the new address were dropped until the session timed out.
- `offer::ParsedOffer::parse` reads the `a=rtpmap` lines once instead of once for each payload type of the `m=` line (#5184): a 64 KiB offer made for it took 334 ms.

## [0.12.1] - 2026-12-17
### Changed

- Internal: the `media` transport's tests moved out of `src/media/transport.rs` into `src/media/transport/tests.rs`, and the ICE agent and DTLS configuration are built by one function each instead of once per role. No public API or behaviour changes (#4574).

## [0.12.0] - 2026-12-08
### Changed

- Technically breaking: `MediaTransportBounds`, `AuthBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.11.1] - 2026-12-05

### Added

- `AuthBounds::for_profile` and `MediaTransportBounds::for_profile` size the replay and transport caps for the four deployment profiles; the latter takes the caller's clock epoch as its one non-limit argument (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.11.0] - 2026-12-04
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

## [0.10.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-auth` 0.8 -> 0.9, `broadcast-common` 13 -> 14, `rtp-packet` 0.8 -> 0.9). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Fixed
- `media::gather` now closes its server-reflexive gather when the STUN Binding transaction exhausts its retransmissions (RFC 8489 §6.2.1): `handle_timeout` drains the terminal event, so a STUN server that never answers settles the gather instead of leaving `MediaTransport` to schedule it forever (audit 22 finding 37).

## [0.9.0] - 2026-11-17
### Changed
- BREAKING: `media::SocketDemux::register` takes the session's local `ice-pwd` as well as its local `ice-ufrag`, and `classify` maps a source address only when the check's `MESSAGE-INTEGRITY` verifies under that password (RFC 8445 §6.1.3). A check naming a known ufrag without the password maps nothing, so a sender who knows only the ufrag (not secret) can neither fill a session's tuple budget nor steal a mapped source address; the type's `Debug` names the registered ufrags but never a password (audit 20 finding 40). Migration: `register(ufrag, session)` -> `register(ufrag, pwd, session)`.
- BREAKING: `ice::format_ice_server_links` returns `Result<String, Error>`, rejecting a `url` that would end the `<...>` value or forge the next link (a control character, `<`, `>` or `"`) and a `username`/`credential` holding a control character, as `Error::InvalidHeader { header: "Link" }`. Migration: `format_ice_server_links(&servers)` -> `format_ice_server_links(&servers)?` (#2859).

### Fixed
- `media::MediaTransport` admits a new STUN source address to its remote-candidate budget only after the check's `USERNAME` and `MESSAGE-INTEGRITY` verify (the same RFC 8445 §6.1.3 checks the ICE agent applies), so junk or spoofed STUN datagrams can no longer exhaust `max_remote_candidates` before the peer's peer-reflexive address arrives (audit 20 finding 11).
- `WhepSession::counter_offer` rejects a `valid_until` holding a control character, `"` or `>` with the documented `500` and unchanged state, instead of interpolating it between the `Content-Type` parameter quotes (#2859).

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: `WebRtcClientConfig`'s `bearer_token: Option<String>`/`with_bearer_token` are `credentials: Option<broadcast_auth::Credentials>`/`with_credentials(Credentials)`, the rtsp-runtime shape: one auth vocabulary across the runtimes. Bearer is applied as before; Basic is applied pre-emptively (a WHIP endpoint behind a proxy); the redacting `Debug` now hides `credentials`. Migration: `.with_bearer_token(t)` -> `.with_credentials(broadcast_auth::Credentials::Bearer { token: t })` (#2661 2.2).
- BREAKING: `media::MediaTransportConfig`, `HttpRequest` and `HttpResponse` are now `#[non_exhaustive]`; build them with `MediaTransportConfig::new(..)`/`HttpRequest::new(..)`/`HttpResponse::new(..)` + `with_*` instead of struct literals (#2664).
- BREAKING: `session::client::ClientConfig` is `session::client::WebRtcClientConfig` (the crate no longer names a type `ClientConfig`), and `WebRtcClientConfig::new(endpoint_url: impl Into<String>)` takes any string-like endpoint. Migration: `ClientConfig::new(URL.into())` -> `WebRtcClientConfig::new(URL)` (#2660).
- BREAKING: `MediaEvent::IceStateChanged` now carries `IceConnectionState` instead of a `String`; `LocalCandidateGathered` carries `IceCandidate`; `AuthFailure`/`TimerError` carry `MediaError`; `Error::Media(String)` becomes `Media(#[from] MediaError)`; `DecryptedRtp.payload`/extension data use `bytes::Bytes` (#2658).

- Narrowed the `tokio` dev-dependency from `features = ["full"]` to the features the tests use (`net`, `io-util`, `rt`, `rt-multi-thread`, `macros`, `time`, `sync`).

## [0.7.0] - 2026-11-14
### Changed
- BREAKING: `Client::new(endpoint_url, bearer_token)` (`WhipClient`, `WhepPlayer`) takes a `session::client::ClientConfig` (`ClientConfig::new(endpoint_url).with_bearer_token(token)`), the same `Config` + `with_*` shape as the other engines (#2514).
- BREAKING: the non-default test-hook feature is renamed `test-support` -> `test-seams`; only a test suite enabling it by name is affected (c6 C6-09).

### Added
- `media::SocketDemux<K>` (feature `media`): a sans-IO demultiplexer that lets many `MediaTransport`s share one UDP socket. A session is registered by its local `ice-ufrag`; `classify(datagram, from)` routes a STUN connectivity check by the receiver ufrag in its `USERNAME` (RFC 8445 §7.2.2) and maps the sender's address to that session, then routes DTLS, SRTP/SRTCP and STUN responses by that address. A check naming an unknown ufrag maps nothing, an address from an unmapped source is dropped, and each session maps at most `max_tuples_per_session` addresses (a further one is dropped, never evicting a working mapping).
- `sdp`, the one place a WHIP/WHEP SDP document is built: `session_answer` renders the whole answer (origin, session name, timing and the single media section with its ICE/DTLS attributes) from typed inputs — the local `IpAddr`, `LocalMediaIdentity` (ICE ufrag/pwd and the `sha-256` certificate fingerprint), the `AnswerTransport` narrowed to one payload type, `CodecAttribute`s and the gathered candidates — and `restart_answer` renders the ICE-restart answer fragment. `offer_codec_attributes` picks the offer's `a=rtpmap`/`a=fmtp`/`a=rtcp-fb` entries naming the chosen payload type for an answer to echo, `offer_mid` the `a=mid` to echo back, and `fragment_prelude` the session header lines a fragment has to be parsed against. Rendering reports `Error::SdpWrite` instead of a lossy conversion, and `LocalMediaIdentity`'s `Debug` redacts the ICE password. `sdp-types` is now a plain dependency (the builder is in the default build), so the `media` feature no longer enables it.
- `sdp-types` is now a required dependency (it was optional behind `media`): the `sdp` builder is part of the default build.

### Fixed
- The bearer-token origin check resolves the target through `broadcast_common::url_ref::resolve`, so a target with a control character is a different origin instead of being repaired into the endpoint's own (RFC 3986 §2) (#2585).
- `sdp::offer_codec_attributes` now echoes `a=rtcp-fb` attributes whose payload-type token is `*` (RFC 4585 wildcard), in addition to the chosen payload type.
- A trickle PATCH answered `412 Precondition Failed` (RFC 9725 §4.3.1, outdated entity-tag) adopts the `ETag` the response carries, so the retry sends the current `If-Match` instead of the stale one. A failed `DELETE` consuming its pending marker is not a defect: each request pushes its own marker, and a retried `DELETE` terminates (pinned).
- The client and player track every in-flight request in send order, so a trickle PATCH's `204` can no longer be taken for the answer to a `DELETE` sent after it (the session closed and emitted `Terminated` before the server answered the `DELETE`).
- A non-2xx answer to the offer `POST` (a `503`, a `307` the engine does not follow, a `409`) returns the client to `Idle`, so it can send the offer again; it used to stay in `OfferSent`, where `offer` is refused.
- `Session::accept`, `ack_restart` and `ack_answer` no longer reopen a closed session: a `DELETE` that wins the race against an in-flight restart stays final, and the late response is a `404` with the state unchanged (`ack_restart` needs `Established`, `ack_answer` needs `CounterOffered`).
- `WhepSession::ack_answer` validates the entity-tag like `accept` and `ack_restart` do (a bad tag is a `500` and leaves the state unchanged) and sends it as the `ETag` of the `204`, which is what the player's counter-offer path already read.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `rtp-packet` 0.6 -> 0.7.

## [0.6.0] - 2026-11-08
### Changed
- **BREAKING:** WHIP and WHEP run on one engine, `session::client::Client<P>` and `session::server::Session<P>`, generic over a sealed `session::Profile` (`Whip`, `Whep`). `WhipClient`, `WhepPlayer`, `WhipSession` and `WhepSession` are aliases of it, so construction and method calls read the same. The `State` and `Event` enums are now shared per role: `whip::client::State`/`Event` gain the WHEP-only `CounterOffered`/`CounterOffer` variants, `whip::server::State`/`Event` gain `CounterOffered`/`SdpAnswer`; a WHIP session never enters or emits them. `whep::player::State`/`Event` and `whep::server::State`/`Event` are the same types as the WHIP ones. `whip::content_type` and `whep::content_type` are one `session::content_type`. What stays direction-specific is selected by `Profile::EGRESS`: client `406` counter-offer and `409` no-publisher, server `PATCH` without `If-Match` (WHIP `428`, WHEP accepted), and the WHEP-only `counter_offer`, `ack_answer`, `no_publisher`, `answer_counter_offer`, `trickle_ice` (WHIP: `flush_candidates`) methods (#1725).

## [0.5.0] - 2026-11-07
### Changed
- The `media` feature builds on `rtp-packet`'s `rtcp` module instead of the absorbed `rtcp-packet` crate; the types are unchanged.
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The WHIP client and WHEP player share one private `session_common` (request building with origin-bound bearer, trickle/restart/delete PATCH and DELETE, established-response classification); public API unchanged (dedupe D1). The WHIP/WHEP servers differ in state machine and `If-Match` policy and are left separate.
- The WHIP client and WHEP player share a `SessionCore` (endpoint, bearer token, pending request, request builders, redacting `Debug`) (c2 M3).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `rtp-packet` 0.5 -> 0.6. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.1] - 2026-11-01
### Added
- `MediaEvent::DtlsClosed`, reported when the peer ends the DTLS association with `close_notify`, and `MediaTransport::close` to send one. Requires `rtc-dtls` >= 0.21.1 (the release that adds `EndpointEvent::PeerClosed`); a peer's graceful close used to surface as `Error::Media("unrecognised rtc-dtls endpoint event")`.

### Fixed
- `MediaTransport::handle_datagram` tears down the DTLS association when a DTLS read fails. `rtc-dtls` 0.21.1 now sends the fatal alert it queues when a read errors, and a received fatal alert is echoed back as a fatal alert, so two transports whose handshake failed (for example a `remote_fingerprint` mismatch) answered each other's alerts endlessly. A wrong fingerprint is now rejected promptly with `Error::Media("dtls read: ...")` under both 0.21.0 and 0.21.1 (#1628).

### Changed
- Dependency `sdp-types` 0.2 -> 0.3 (optional, `media` feature; used internally; no public API exposure).

## [0.4.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `rtcp-packet` 0.5 -> 0.6, `rtp-packet` 0.4 -> 0.5). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- **BREAKING (behaviour):** `WhipSession::on_patch` returns the new `Error::PreconditionRequired` for a PATCH with no `If-Match` (RFC 9725 sections 4.3.1/4.3.2: the session issues an `ETag`, so a missing entity-tag is `428 Precondition Required`); it used to be a `TrickleIce` event with `if_match: None`. `Event::TrickleIce::if_match` is therefore always `Some` from `WhipSession`. `Error` is `#[non_exhaustive]`, so the new variant is additive. (`WhepSession` is unchanged.)

### Security (secrets and identity handling, #1142)

- **BREAKING (behaviour):** `WhipClient`/`WhepPlayer` send the bearer token only to the origin of the configured endpoint. A session URL (`Location`) on another scheme, host or port gets no `Authorization` header. `url` is now a non-optional dependency (it was `media`-only).
- `Debug` of `WhipClient`, `WhepPlayer`, `IceServer` (TURN credential) and `MediaTransportConfig` (ICE passwords) no longer prints the secret.
- The DTLS certificate-fingerprint comparison uses `subtle::ConstantTimeEq` (new optional `subtle` dependency under `media`) instead of a hand-written fold.
- New `tests/secret_hygiene.rs`, `tests/secret_debug_guard.rs`.
### Changed
- **BREAKING (behaviour):** `WhipSession::on_patch` now rejects a PATCH whose `Content-Type` is missing or is not `application/trickle-ice-sdpfrag` (RFC 9725 section 4; parameters such as `charset` are ignored) with `Error::InvalidSdpFragment`, matching `WhepSession::on_patch` (audit r09-W21). Migrate: send the trickle-ICE media type on every WHIP PATCH.
### Added
- `MediaTransport::restart_ice` (feature `media`): an in-place ICE restart (RFC 8445 section 9, as WHIP/WHEP need for RFC 9725 section 4.3.2). Installs new local and remote ICE credentials, drops the previous remote candidates and pairs, restarts connectivity checks and resets the remote-candidate budget; local candidates, DTLS and SRTP are untouched, so media keeps flowing and no new handshake runs. Covered by a two-transport loopback test (pair re-nominated, same SRTP session decrypts both ways).

## [0.3.0] - 2026-10-13
### Fixed

- `MediaTransport::encrypt_rtp`/`encrypt_rtcp` return `Error::Media` for an unserializable packet instead of panicking.

## [0.2.0] - 2026-10-05

### Security
Fixes two security issues: the DTLS peer certificate was never verified, and
the remote-ICE-candidate cap could be bypassed via STUN peer-reflexive
candidates. Upgrade if you use the `media` feature.

### Changed (breaking)
- `media::MediaTransportConfig` has a new required field `remote_fingerprint` (the remote SDP's
  `a=fingerprint`). The DTLS handshake now fails unless the peer's certificate matches it, the
  passive role requires a client certificate, DTLS is accepted only from the ICE-selected
  address, and an established session's SRTP keys cannot be replaced by another association.
- `media::MediaTransportConfig` has a new required field `max_remote_candidates`.
  `media::MediaTransport::add_remote_candidate` previously admitted an unbounded number of
  remote ICE candidates; a caller (e.g. a WHIP offer or a trickle ICE fragment) that supplied a
  very large number of candidates aimed at arbitrary IP/port pairs could make the transport
  originate an unbounded number of STUN connectivity checks. RFC 8445 §6.1.2.5 requires this
  cap to be configurable, so every constructor must now supply a value; pass the new
  `MAX_REMOTE_CANDIDATES` constant (100, the spec's own recommended default) unless a stricter
  cap is wanted. Candidates past the configured cap are rejected with `Error::Media`, never
  silently dropped.

- BREAKING: `MediaTransport` takes the caller's monotonic clock as `broadcast_common::stage::Timestamp` (the type every sans-IO engine and `media-plane` driver in the workspace passes), not `std::time::Instant`: `new(config, now)`, `handle_timeout(now)`, `handle_datagram(now, ..)`, `close(now)`, `rekey(now)` and `restart_ice(now, ..)`. The transport keeps its own `Instant` epoch internally and converts at that boundary; `now_at(Timestamp) -> Instant` and `stamp_of(Instant) -> Timestamp` are the two converters a caller needs to place its `Instant`-based reads (a socket timeout, a tokio wake) on the same epoch. A caller whose `now` precedes the epoch clamps to it, which only makes an overdue timer fire at once. Migration: `MediaTransport::new(cfg, Instant::now())` becomes `MediaTransport::new(cfg, Timestamp::from_instant(clock_start, Instant::now()))` (one `clock_start` per transport).
- BREAKING: URLs are `url::Url` throughout: `WebRtcClientConfig::new(endpoint: url::Url)` and its `endpoint_url` field, `Session::new(session_url: url::Url)` (and `Session::session_url() -> &url::Url`), `HttpRequest::new(method, url: url::Url)` and its `url` field, and the client `State::CounterOffered`/`State::Established` `session_url` fields. A `Location` is resolved against the endpoint with `broadcast_common::url_ref::resolve` when the response is read (a relative `Location` becomes absolute; one that does not resolve is the existing `Error::MissingHeader { header: "Location" }`), and credentials stay bound by comparing origins, not by re-parsing text. Migration: `WebRtcClientConfig::new("https://h/path")` becomes `WebRtcClientConfig::new(Url::parse("https://h/path")?)`, `Session::new("https://h/s".into())` becomes `Session::new(Url::parse("https://h/s")?)`, and a `String` URL handed to the caller's HTTP stack is `req.url.as_str()`/`req.url.to_string()` (#2697).
- The crate is `std` (the `std` feature is kept as a name but no longer gates anything) and left CI's `thumbv7em-none-eabi` list: the WHIP/WHEP state machines now speak `http`/`headers` types. `HttpRequest`/`HttpResponse` (one shared definition, re-exported from `whip::{client,server}` and `whep::{player,server}`) carry `http::Method`, `http::StatusCode` and an `http::HeaderMap` (`HttpRequest::content_type()`/`if_match()`, `HttpResponse::new()`/`with_body()`/`with_content_type()`/`with_location()`/`with_etag()`); the old `Method` enums are `http::Method`. `WhipSession::on_patch(fragment, &HeaderMap)`, `WhepSession::on_patch(body, &HeaderMap)` (content type from the headers) and `WhepSession::no_publisher(Option<Duration>)` (typed `Retry-After`). New `Error::InvalidHeader { header }`.
- `If-Match` is read as an RFC 9110 entity-tag list with strong comparison. `If-Match: *` is an ICE restart and the current quoted tag (`"etag1"`) a trickle update, as before; an unquoted tag (`etag1`), a quoted star (`"*"`) and a weak tag (`W/"etag1"`) no longer match (they fail with `Error::ETagMismatch`, whose `got` is now the raw header text, `"\"old\""`). A duplicated `Content-Type` on a PATCH is rejected. A session URL (non-ASCII) or ETag that cannot be sent as a header makes `accept` answer `500` with no `Location` instead of emitting a bad header. Header names are lower-case in the `HeaderMap`.
- `media::parse_remote_fingerprint` reads the SDP with `sdp-types` (`Session::parse`): the text must be a well-formed session (`v=`/`o=`/`s=`/`t=`), the first media section carrying an `a=fingerprint` wins over the session level, and the result is the typed attribute's normalised text (`a=fingerprint:SHA-256 ab:cd:0f` gives `sha-256 AB:CD:0F`). A digest without colons is accepted when it is 32 bytes. The first level (media section, else session) that carries an `a=fingerprint` decides: an unparseable one now gives `None` instead of falling through to a later one. A weak server `ETag` is no longer reused as a strong `If-Match` tag by the WHIP/WHEP clients (it is treated as absent). `MediaTransportConfig::remote_fingerprint` is validated the same way.
- `MediaTransport::handle_timeout` now returns `Vec<MediaEvent>` (was `()`); a failed ICE or
  DTLS timer drive is now surfaced as `MediaEvent::TimerError` instead of silently discarded
  (#1090).
- `MediaTransport::handle_srtp_datagram`'s SRTP/SRTCP authentication failure (spoofed or
  garbage traffic in the RFC 5764 §5.1.2 band) is now `MediaEvent::AuthFailure`, not `Err` from
  `handle_datagram` — this is the expected outcome for unsolicited traffic on an open UDP port,
  not a transport error (#1090).
- `DecryptedRtp` gained an `extension: Option<DecryptedRtpExtension>` field (RFC 3550 §5.3.1,
  e.g. RFC 8285 CVO/AV1-dependency-descriptor/`mid`/`rid`), which used to be dropped between
  decrypt and the caller (#1090).
- `MediaTransport::rekey` now returns `Error::Media` for `SetupRole::Passive` instead of tearing
  down the association: `maybe_start_active_dtls` never dials out for Passive, so the old
  behavior left a Passive side waiting forever for a `ClientHello` a browser/OBS peer never
  sends without a new SDP offer, silently ending media for good. Drive an ICE restart or SDP
  renegotiation instead (#1090).
- `WhipClient::add_candidate` and its `buffered_candidates` field are removed: `flush_candidates`
  never read them (it takes its own aggregated fragment), so they were dead, unbounded-until-
  flush state with no consumer (#1090).
- `WhipClient::flush_candidates`/`ice_restart`/`terminate` and `WhepPlayer::trickle_ice`/
  `ice_restart`/`terminate` now record which request is in flight and dispatch the response on
  that, rather than guessing from status code and `ETag` alone. `WhepPlayer::trickle_ice`/
  `ice_restart` now take `&mut self` (previously `&self`) to record it. Before this, a trickle
  ack answered `200` with an `ETag` (RFC 9725 permits either `204` or `200`+`ETag`) was
  misread as an ICE-restart answer, and a `DELETE` answered `204` (as common as the `200` the
  code checked for) left the client `Established` forever instead of `Closed` (#1090).

### Added
- `parse_remote_fingerprint(sdp)` to read `a=fingerprint` from an SDP body.
- `media::MediaEvent::RtcpUnsupported(rtcp_packet::Error)`: an inbound SRTCP packet that
  decrypted and authenticated but is not an RFC 3550 §6 compound `rtcp-packet` decodes (e.g.
  RFC 4585 PLI/NACK/REMB feedback, which is most of what a browser receiver sends).

- `test-support` feature (non-default, `#[doc(hidden)]` hooks, not public API): `MediaTransport::with_certificate_for_test`, `force_next_timer_error`, `force_stuck_timer` and `media::certificate_fingerprint`, used by `multimux`'s loopback/fault-injection tests. None of it exists in a default build (guarded by `tests/test_support_is_gated.rs`). The `rtc-dtls` dependency `multimux` lists is a `[dev-dependencies]` entry of `multimux` only; `webrtc-runtime`'s own dependency set is unchanged.

- `MediaTransport::poll_timeout()` (earliest deadline over the ICE agent, every DTLS association, the STUN gatherer and the retired-key purge; schedule `handle_timeout` there, not on a fixed tick) and `MediaTransport::local_candidates()` (the host candidate as an `a=candidate:` body, from `rtc-ice`'s own marshaller).

### Fixed
- `MediaTransport::handle_datagram` no longer returns `Err` for such a packet. It passed SRTCP
  authentication, so it is a genuine packet from the peer, not a transport error. It also now
  counts toward the RFC 3711 key-lifetime read counter.
- `media::MediaTransport::add_remote_candidate`'s cap on remote ICE candidates
  (RFC 8445 §6.1.2.5) could be bypassed entirely: an authenticated STUN Binding
  Request from a source address the transport didn't already recognize made
  the ICE agent create its own peer-reflexive remote candidate, uncounted by
  the cap. Since the remote peer already knows the negotiated ICE
  ufrag/password, it could grow the remote-candidate (and pair) count without
  bound by sending from many source ports (RFC 8445 §19.5.1). New STUN
  source addresses are now checked against the same configured cap before
  being handed to the ICE agent; an address already admitted keeps working.

- The server-reflexive candidate's `stun:` URL brackets an IPv6 host (`stun:[2001:db8::1]:3478`).
- `StunGather`'s deadline is the first instant at which `handle_timeout` does work: `rtc-stun` collects an expired transaction only when `deadline < now`, so a driver sleeping until the raw deadline and calling `handle_timeout` there would spin.
- `ice::parse_ice_server_links`/`format_ice_server_links`: a `Link` header parameter value
  (`username`/`credential`) containing `;`, `,` or `"` — all legal in an RFC 8288
  `quoted-string`, e.g. a static TURN operator password — now round-trips through format ->
  parse instead of being split or silently corrupted; `rel` matching is now case-insensitive
  and accepts a space-separated list of relation types, per RFC 8288 (#1090).
- `whep::server::WhepSession::on_patch` now matches `Content-Type` by media type only (ignoring
  any `; parameter=value`), so `application/sdp; charset=utf-8` is accepted like the bare
  `application/sdp` it used to require exactly (#1090).
- `MediaEvent::RtcpUnsupported` was the outcome for nearly every real
  browser SRTCP datagram (RFC 4585 PSFB/RTPFB feedback or RFC 3611 XR, most
  of what a WebRTC peer sends), because `rtcp_packet::CompoundPacket::parse`
  rejected the whole datagram on the unrecognized `PT` — discarding a
  leading SR/RR's real stats along with the feedback, not just failing to
  decode the feedback itself. Fixed upstream by `rtcp-packet` 0.4 (issue
  #1071, `RtcpPacket::Unknown`); `decrypt_srtp` needed no logic change, but
  `MediaEvent::RtcpUnsupported`'s doc comment is corrected (it no longer
  names RTPFB/PSFB/XR as the typical cause) and WHEP liveness behavior is
  unchanged — `multimux`'s `is_liveness_event` already treated both
  `MediaEvent::Rtcp` and `MediaEvent::RtcpUnsupported` as proof of life.

### Changed
- Dependency bumps, non-breaking (no public API change): `rtc-dtls`/`rtc-ice`/`rtc-shared`/`rtc-srtp`/`rtc-stun` 0.21, and dev-only RustCrypto 0.13 (`aes` 0.9, `cipher` 0.5, `ctr` 0.10, `hmac` 0.13, `sha1` 0.11, `sha2` 0.11). rtc 0.21 takes its crypto provider explicitly; this crate uses the default provider (ring), so the provider choice is unchanged, but ring now implements the primitives that were previously RustCrypto underneath (a different backend, same provider).

## [0.1.0] - 2026-08-11

### Fixed

- The advertised `no_std` build now works. `std` was declared as an empty
  feature (`std = []`) that forwarded nothing, so `--no-default-features`
  still resolved `broadcast-common` and `thiserror` with their default
  features and the crate could never link without the std runtime — the
  crate-root `cfg_attr` and the README claim were both unreachable.
  `std` now forwards to both dependencies, and `broadcast-auth` and `log`
  are dropped: they were declared but referenced by no line of this crate,
  and being std-only they alone made a bare-metal build impossible. The
  crate is now in CI's `no_std` (`thumbv7em-none-eabi`) job.

### Added

- `MediaTransport::needs_rekey()` / `MediaTransport::rekey()` (issue #948
  item 3): RFC 3711 §8.2/§9.2's `2^31`-packet key-usage limit (RFC 5764
  §4.4's `maximum_lifetime`) is now tracked per direction/type and
  actionable — `rekey()` tears down the DTLS association and establishes a
  fresh one (§4.4's own "a new DTLS session SHOULD be used" mechanism, not
  §5.2's in-band-renegotiation one, which the `rtc-dtls` dependency has no
  API for — see `MediaTransport::rekey`'s doc). The old read key is
  retained for 2 minutes (this crate's chosen MSL, RFC 5764 §5.2) so a
  packet reordered across the rekey boundary still decrypts.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Removed

- The `tokio` feature (and its `dep:tokio`/`dep:reqwest` optional
  dependencies) has been removed. It gated zero code — enabling it pulled in
  two heavy async dependencies for no behavioural effect, while `src/lib.rs`
  claimed present-tense that it "provides real HTTP client/server adapters"
  and `README.md` called the same row "(planned)". Since the crate is
  unpublished, removing it as a no-op breaks no downstream consumer; no
  adapter was implemented. `src/lib.rs`/`README.md`/`Cargo.toml` now agree:
  there is no IO adapter, by design (#939).
- Four public items that were never constructed anywhere in the crate, each
  implying a capability the engine does not have, were removed rather than
  left as misleading dead API (#939):
  - `whip::client::Method::Options` and `whep::player::Method::Options`
    (both `Method` enums are `#[non_exhaustive]`, so this is not breaking
    for downstream `match`es).
  - `whep::player::Method::Head`.
  - `Error::InvalidSdp` — implied SDP validation that categorically does not
    happen; SDP is carried as an opaque `Vec<u8>`.
  - `Error::CounterOfferExpired` — implied `valid-until` deadline
    enforcement that the player never performs (the server emits the header
    but nothing consumes it).

### Added

- Sans-IO WHIP client (`WhipClient`) and server (`WhipSession`) state
  machines — SDP offer/answer via HTTP POST, Trickle ICE via PATCH,
  ICE restart, and session teardown via DELETE (RFC 9725).
- Sans-IO WHEP player (`WhepPlayer`) and server (`WhepSession`) state
  machines — direct-accept and counter-offer (406) flows, no-publisher
  409 detection (draft-ietf-wish-whep-04).
- ICE server Link header parsing and formatting (`ice` module) for
  STUN/TURN server discovery (RFC 9725 §4.4).
- Bearer token authentication on all requests.
- `no_std` + `alloc` support (`std` feature on by default).
- Spec transcriptions: `private/specs-verified/ietf/webrtc-runtime/whip-rfc9725.md`, `private/specs-verified/ietf/webrtc-runtime/whep-draft-04.md`.
