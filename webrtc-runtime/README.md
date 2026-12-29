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

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF RFC 9725, WHIP | Offer POST (201), Trickle ICE and ICE restart PATCH (`application/trickle-ice-sdpfrag`, `If-Match`; a missing `If-Match` is `428`), DELETE, `Link` ICE servers, Bearer (§4); the server resource checks the content type of the offer and the content type and entity tag of a PATCH | client and server | Following a 307 redirect (§4.5, reported as an HTTP error); answers to GET and to OPTIONS for CORS; a restart is known by `If-Match: *` only, not by new credentials (§4.3.3); the SDP answer built here takes one H.264 video section and has no BUNDLE group and no `rtcp-mux-only` (§4.4.1) |
| draft-ietf-wish-whep -04 (a draft; later revisions are not tracked) | Offer POST, counter-offer (406, then PATCH `application/sdp`), 409 when there is no publisher, PATCH, DELETE | client and server | What is missing for WHIP; the player does not report `valid-until` of a counter-offer or `Retry-After` of a 409, and cannot DELETE before it has answered a counter-offer; answers to HEAD; a trickle PATCH without `If-Match` is accepted; anything added after revision -04 |
| IETF RFC 8840 §4.4, RFC 8839 §5.1 | Trickle ICE SDP fragments: the prelude, parsing and validating trickle and restart fragments, planning and rendering the restart answer (`ice_fragment`, `sdp::fragment_prelude`) | both | none known (not compared with the text) |
| IETF RFC 8445, RFC 8489 | ICE and STUN in `media`: host and server-reflexive candidates, connectivity checks, `restart_ice`; checked with the RFC 5769 STUN vectors | client and server | TURN relay candidates; TCP candidates, mDNS names, more than one local address; ICE lite |
| IETF RFC 5764 | DTLS-SRTP in `media`: DTLS handshake with the profile `SRTP_AES128_CM_HMAC_SHA1_80`, SRTP key export, rekey (`needs_rekey`, `rekey`) | client and server | The other SRTP profiles and the MKI (§4.1); a rekey started by the passive side; more than one flow |
| IETF RFC 8122 | Pinning of the peer certificate to the SDP `a=fingerprint` (SHA-256) in `media` | check | none known (not compared with the text) |
| IETF RFC 3711 | SRTP and SRTCP protect and unprotect in `media`, with AES-CM and HMAC-SHA1; checked with the Appendix B vectors | both | The AES-f8 and NULL ciphers, the MKI, key derivation rates other than 0; at 2^31 packets `needs_rekey` reports the end of the key, but packets are still protected with it |
| IETF RFC 5761 | Telling STUN, DTLS, RTP and RTCP apart on one port in `media` (§4) | read | nothing; by design: RTCP packet types above 223 are taken for RTP, because marked RTP packets of payload types 96 to 126 look the same |
| IETF RFC 6750 | Bearer token in the `Authorization` header (§2.1), sent to the origin of the endpoint only | client | The error a server gives in `WWW-Authenticate` is not reported (§3) |

Rules used: SDP offers and answers are built and read through `sdp` and `offer`; the `media` rows rest on the external `rtc-*` crates, which this crate drives.

By design: no HTTP, sockets, TLS or media coding in the core; no simulcast, SVC or data channels.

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
- **`sdp`:** `session_answer`, `restart_answer`, `fragment_prelude`, `offer_codec_attributes` and `offer_mid` build RFC 8866 §5 answers from typed inputs; `offer_allows_pli` reads whether an offer's `a=rtcp-fb` lines offer `nack pli` for the chosen payload type (or the wildcard `*`, RFC 4585 §4.2), so a caller sends a Picture Loss Indication only when negotiated.
- **`offer`** (feature `media`): `ParsedOffer::parse` reads one `m=video` H.264 offer section; `negotiate_setup` picks the DTLS role (RFC 8842 §4.1).
- **`ice_fragment`:** typed Trickle ICE and ICE-restart fragment parsing and rendering.
- **`media`** (feature `media`): `MediaTransport` with `handle_datagram`, `poll_transmit`, `on_deadline`, `next_deadline`, `add_remote_candidate`, `restart_ice` (in place, keeps DTLS and SRTP), `encrypt_rtp`, `encrypt_rtcp`, `queue_rtcp` (encrypts a compound RTCP packet for the selected peer and sends it from `poll_transmit` ahead of the ICE/DTLS queues; `false` before the handshake or a selected pair), `needs_rekey`, `rekey`, `announce_ssrcs`, plus `MediaTransportConfig`, `MediaEvent` and the caller's `MediaTransportBounds` (check targets, replay window, DTLS records in error, the length and number of an unfinished DTLS handshake's messages and datagrams, SSRCs held at a time, on the read and write sides). Name the SSRCs of the peer's SDP with `announce_ssrcs`: any other that loses its place to a new one after 25 s of silence is refused when it comes back, while the finite list of the last 32 times `max_ssrcs` remembers it. A DTLS peer whose certificate uses a public-key curve `rtc-dtls` cannot verify (for example `secp224r1`) is refused by name with `MediaError::UnsupportedCertificateCurve`, not as an opaque handshake failure; P-256, P-384, Ed25519 and RSA peers are unaffected.
- **`Error`** is `#[non_exhaustive]` and distinguishes wrong-state calls, missing or wrong preconditions (`PreconditionRequired`), bad content types and media errors.

## Design notes

Sans-IO and clock-free (`media` takes `Instant` from the caller and schedules from `next_deadline`), typed `http` and `headers` accessors rather than string headers, `#[non_exhaustive]` enums and errors, golden HTTP transcripts and a no-hand-roll guard. The `media` transport is exercised by RFC test vectors and by loopback tests, not only mocks.

## Related crates

`rtp-packet`, including its `rtcp` module (the `media` feature types its output with them); `broadcast-net`. `multimux` builds its `whip` input and `whep` output on this crate.

## MSRV and licence

MSRV 1.95.0, for every feature. Licensed under MIT OR Apache-2.0.
