# webrtc-runtime

[![crates.io](https://img.shields.io/crates/v/webrtc-runtime.svg)](https://crates.io/crates/webrtc-runtime)
[![docs.rs](https://img.shields.io/docsrs/webrtc-runtime)](https://docs.rs/webrtc-runtime)

Sans-IO WHIP (RFC 9725) and WHEP (draft-ietf-wish-whep) HTTP signalling engines for WebRTC session setup, plus an optional ICE and DTLS-SRTP media transport.

The [crate-root guide](https://docs.rs/webrtc-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

## Install

```toml
[dependencies]
webrtc-runtime = "0.12"
```

## What it does / what it does not

**Does:** provide caller-driven state machines for both ends of both protocols. WHIP is ingest (`WhipClient` is the encoder, `WhipSession` is the server's session resource); WHEP is egress (`WhepPlayer` is the viewer, `WhepSession` is the server's session resource). Each client produces an `HttpRequest` descriptor (method, URL, `http::HeaderMap`, body) for you to send with any HTTP stack, and consumes the `HttpResponse` you feed back. They cover the SDP offer/answer exchange, Trickle ICE (PATCH), ICE restart, teardown (DELETE), the WHEP counter-offer (406) and no-publisher (409) paths, `ETag`/`If-Match` handling, Bearer authentication, and ICE-server discovery through `Link` headers. With the `media` feature, `media::MediaTransport` adds the ICE agent, the DTLS handshake with RFC 5764 SRTP key export, and SRTP/SRTCP encryption and decryption into this workspace's own `rtp-packet` types (including `rtp_packet::rtcp`).

**Does not:** do HTTP, sockets, TLS or an async runtime (the caller drives them; there is no tokio adapter), encode or decode media, use TURN relay candidates in `media` (host and server-reflexive only), or implement simulcast, SVC or data channels. SDP answers and ICE fragments are built by `sdp` (`session_answer`, `restart_answer`, `fragment_prelude`) and offers and fragments are interpreted by `offer::ParsedOffer::parse` and `ice_fragment::parse_fragment`; callers supply the typed inputs.

Security defaults: a Bearer token is sent only to the origin (scheme, host, port) of the configured endpoint, so a session URL on another origin gets no `Authorization`; `media` requires the remote DTLS certificate fingerprint and verifies it three ways (constant-time compare); secrets are redacted from `Debug`.

Typical users: `multimux`'s `whip` and `whep` features, a WebRTC test client, an SFU front end.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| IETF RFC 9725 WHIP | RFC 9725 (private repo: `private/specs-verified/ietf/specs/rfc9725_whip.txt`; `private/specs-verified/ietf/webrtc-runtime/whip-rfc9725.md`) | §4 offer POST (201), Trickle ICE and ICE restart PATCH (`application/trickle-ice-sdpfrag`, `If-Match`; a missing `If-Match` is `428`), DELETE, `Link` ICE servers, Bearer | Full for signalling | The server resource enforces content type and entity tags |
| draft-ietf-wish-whep | -04 (`private/specs-verified/ietf/webrtc-runtime/whep-draft-04.md`; not in the vendored index) | Offer POST, counter-offer (406 then PATCH `application/sdp`), 409 no publisher, PATCH, DELETE | Full for signalling | A draft; later revisions are not tracked |
| IETF RFC 8840 / RFC 8839 (Trickle ICE SDP fragments) | RFC 8840 §4.4 / RFC 8839 §5.1 | `sdp::fragment_prelude` renders the prelude; `ice_fragment` parses and validates trickle and restart fragments and renders the restart answer | Typed | `ice_fragment::{parse_fragment, validate_trickle, validate_restart, plan_restart, render_restart_fragment}`; no lossy passthrough |
| IETF RFC 8445 ICE, RFC 8489 STUN | RFC 8445, RFC 8489 (transcribed in `docs/`) | `media`: host and server-reflexive candidates, connectivity checks, `restart_ice` | Partial | No TURN relay. Verified with RFC 5769 STUN vectors |
| IETF RFC 5764 DTLS-SRTP, RFC 8122 fingerprints | RFC 5764 (transcribed) | `media`: DTLS handshake, SRTP key export, fingerprint pinning, rekey (`needs_rekey`, `rekey`) | Full for a single flow | Peer must match the SDP `a=fingerprint` |
| IETF RFC 3711 SRTP | RFC 3711 (transcribed) | `media`: SRTP/SRTCP protect and unprotect, 2^31 packet key lifetime | Full | Verified with the RFC 3711 Appendix B vectors |
| IETF RFC 5761 RTP/RTCP mux | RFC 5761 (transcribed) | `media`: demultiplexing STUN, DTLS, RTP and RTCP on one port | Full | |
| IETF RFC 6750 Bearer | not vendored, unverified here | Bearer token on requests | Full | Origin-scoped |

## Checked against outside implementations

With the `media` feature, the WHIP client, WHEP player and ICE + DTLS-SRTP transport are checked against mediamtx as the WebRTC server, and the answers `multimux` builds on this crate against mediamtx's WHEP source and ffmpeg's `whip` muxer. The tests live in `multimux` (`webrtc_client_mediamtx`, `whep_mediamtx`, `whip_ffmpeg`) and skip loudly when the tools are missing.

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | A feature name kept for `default-features = false` consumers. The crate is `std` regardless (it speaks `http` and `headers` types). |
| `serde` | no | `Serialize`/`Deserialize` on `IceServer`. |
| `media` | no | `media::MediaTransport`: ICE, DTLS-SRTP, SRTP over the `rtc-*` crates. Implies `std`. Optional on dependency weight only. |
| `test-seams` | no | Hidden fault-injection and loopback hooks for downstream test suites. Not public API. |

## Quick start

A WHIP encoder and a WHIP server resource talking to each other in memory (no HTTP stack):

```rust
use webrtc_runtime::whip::client::{Event as ClientEvent, WhipClient};
use webrtc_runtime::whip::server::{Event as ServerEvent, WhipSession};

let endpoint = url::Url::parse("https://whip.example.com/pub").unwrap();
let session_url = url::Url::parse("https://whip.example.com/session/abc123").unwrap();
let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint, webrtc_runtime::AuthBounds::for_profile(broadcast_core::Profile::Server)
    .with_max_replays(1)
    .with_limits(broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Server)
        .with_max_cookie_bytes(4096)
        .with_max_cookies(8)
        .with_max_path_bytes(1024)
        .with_max_header_bytes(8192)
        .with_max_challenges(8))).with_credentials(broadcast_auth::Credentials::Bearer { token: "token".into() }));
let mut session = WhipSession::new(session_url);

// 1. The client builds the POST; the server resource reads the offer.
let post = client.offer(b"v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\n".to_vec()).unwrap();
assert_eq!(post.method, http::Method::POST);
let ServerEvent::SdpOffer(offer) = session.on_post(post.body).unwrap() else { panic!() };
assert!(offer.starts_with(b"v=0"));

// 2. The server answers with 201, an ETag and the session Location.
let created = session.accept(b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n".to_vec(), "v1".into());
let event = client.on_response(created).unwrap();
assert!(matches!(event, Some(ClientEvent::SdpAnswer(_))));

// 3. Trickle ICE: the client PATCHes, the server checks If-Match and acknowledges.
let patch = client.flush_candidates(b"a=ice-ufrag:u\r\na=ice-pwd:p\r\n".to_vec()).unwrap();
session.on_patch(patch.body, &patch.headers).unwrap();
client.on_response(session.ack_trickle()).unwrap();

// 4. Teardown.
let delete = client.terminate().unwrap();
assert_eq!(delete.method, http::Method::DELETE);
session.on_delete().unwrap();
```

ICE servers advertised in `Link` headers round-trip through `ice::parse_ice_server_links` and `ice::format_ice_server_links`:

```rust
use webrtc_runtime::ice::{format_ice_server_links, parse_ice_server_links};

let servers = parse_ice_server_links(
    r#"<stun:stun.example.com>; rel="ice-server", <turn:turn.example.com>; rel="ice-server"; username="u"; credential="c""#,
);
assert_eq!(servers.len(), 2);
let header = format_ice_server_links(&servers).expect("safe link values");
assert!(header.contains("turn.example.com"));
```

Runnable programs: `whip_lifecycle`, `whip_ice_restart`, `whep_counter_offer`, `ice_server_links` and `whip_media_smoke` (the last needs `--features media`), via `cargo run -p webrtc-runtime --example <name>`.

## What is implemented

- **`whip`:** `client::WhipClient` (`offer`, `flush_candidates`, `ice_restart`, `terminate`, `on_response`) and `server::WhipSession` (`on_post`, `accept`, `on_patch`, `ack_trickle`, `ack_restart`, `on_delete`, `ack_delete`), each with a typed `State` and `Event`.
- **`session`:** the one engine behind both protocols, `client::Client<P>` and `server::Session<P>` over a sealed `Profile` (`Whip`, `Whep`); `WhipClient`, `WhepPlayer`, `WhipSession` and `WhepSession` are aliases of it, and `State` and `Event` are shared per role.
- **`whep`:** `player::WhepPlayer` and `server::WhepSession`, including the counter-offer flow and the `CounterOffered` state.
- **`ice`:** `IceServer`, `parse_ice_server_links`, `format_ice_server_links` (RFC 9725 §4.4, the `Link` header is a documented hand-rolled exception to the no-hand-roll guard because no crate parses RFC 8288 links with these parameters).
- **`sdp`:** `session_answer`, `restart_answer`, `fragment_prelude`, `offer_codec_attributes` and `offer_mid` build RFC 8866 §5 answers from typed inputs.
- **`offer`** (feature `media`): `ParsedOffer::parse` reads one `m=video` H.264 offer section; `negotiate_setup` picks the DTLS role (RFC 8842 §4.1).
- **`ice_fragment`:** typed Trickle ICE and ICE-restart fragment parsing and rendering.
- **`media`** (feature `media`): `MediaTransport` with `handle_datagram`, `poll_transmit`, `on_deadline`, `next_deadline`, `add_remote_candidate`, `restart_ice` (in place, keeps DTLS and SRTP), `encrypt_rtp`, `encrypt_rtcp`, `needs_rekey`, `rekey`, `announce_ssrcs`, plus `MediaTransportConfig`, `MediaEvent` and the caller's `MediaTransportBounds` (check targets, replay window, DTLS records in error, the length and number of an unfinished DTLS handshake's messages and datagrams, SSRCs held at a time). Name the SSRCs of the peer's SDP with `announce_ssrcs`: any other that loses its place to a new one after 25 s of silence is refused when it comes back, while the finite list of the last 32 times `max_ssrcs` remembers it. A DTLS peer whose certificate uses a public-key curve `rtc-dtls` cannot verify (for example `secp224r1`) is refused by name with `MediaError::UnsupportedCertificateCurve`, not as an opaque handshake failure; P-256, P-384, Ed25519 and RSA peers are unaffected.
- **`Error`** is `#[non_exhaustive]` and distinguishes wrong-state calls, missing or wrong preconditions (`PreconditionRequired`), bad content types and media errors.

## Design notes

Sans-IO and clock-free (`media` takes `Instant` from the caller and schedules from `next_deadline`), typed `http` and `headers` accessors rather than string headers, `#[non_exhaustive]` enums and errors, golden HTTP transcripts and a no-hand-roll guard. The `media` transport is exercised by RFC test vectors and by loopback tests, not only mocks.

## Related crates

`rtp-packet`, including its `rtcp` module (the `media` feature types its output with them); `broadcast-net`. `multimux` builds its `whip` input and `whep` output on this crate.

## MSRV and licence

MSRV 1.95.0, for every feature. Licensed under MIT OR Apache-2.0.
