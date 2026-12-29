//! Sans-IO WebRTC signalling over HTTP: WHIP (RFC 9725) for ingest and WHEP
//! (draft-ietf-wish-whep, revision 04) for egress, with both ends of each. The
//! client engines ([`whip::client::WhipClient`], [`whep::player::WhepPlayer`])
//! produce request descriptors (method, URL, `http::HeaderMap`, body) and
//! consume the responses; the server engines ([`whip::server::WhipSession`],
//! [`whep::server::WhepSession`]) are one session resource each. Together they
//! cover the SDP offer and answer, Trickle ICE and ICE restart (`PATCH` with
//! `If-Match`), teardown, the WHEP counter-offer (`406`) and no-publisher
//! (`409`) answers, Bearer and Digest authentication through `broadcast-auth`,
//! and ICE servers from `Link` headers. [`sdp`] and [`ice_fragment`] build and
//! read the SDP answers and RFC 8840 fragments from typed values.
//!
//! The crate does no HTTP, opens no socket and needs no async runtime: the
//! caller's HTTP stack carries every request. The optional `media` feature adds
//! [`media::MediaTransport`], a sans-IO ICE agent with the DTLS handshake and
//! SRTP and SRTCP protection into `rtp-packet` types, built on the `rtc-ice`,
//! `rtc-dtls` and `rtc-srtp` crates. `multimux` builds its `whip` and `whep`
//! routes on this crate.
//!
//! # Quickstart
//!
//! A WHIP encoder and a WHIP server resource talking to each other in memory
//! (no HTTP stack):
//!
//! ```rust
//! use webrtc_runtime::whip::client::{Event as ClientEvent, WhipClient};
//! use webrtc_runtime::whip::server::{Event as ServerEvent, WhipSession};
//!
//! let endpoint = url::Url::parse("https://whip.example.com/pub").unwrap();
//! let session_url = url::Url::parse("https://whip.example.com/session/abc123").unwrap();
//! let mut client = WhipClient::new(webrtc_runtime::session::client::WebRtcClientConfig::new(endpoint, webrtc_runtime::AuthBounds::for_profile(broadcast_core::Profile::Server)
//!     .with_max_replays(1)
//!     .with_limits(broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_cookie_bytes(4096)
//!         .with_max_cookies(8)
//!         .with_max_path_bytes(1024)
//!         .with_max_header_bytes(8192)
//!         .with_max_challenges(8))).with_credentials(broadcast_auth::Credentials::Bearer { token: "token".into() }));
//! let mut session = WhipSession::new(session_url);
//!
//! // 1. The client builds the POST; the server resource reads the offer.
//! let post = client.offer(b"v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\n".to_vec()).unwrap();
//! assert_eq!(post.method, http::Method::POST);
//! let ServerEvent::SdpOffer(offer) = session.on_post(post.body).unwrap() else { panic!() };
//! assert!(offer.starts_with(b"v=0"));
//!
//! // 2. The server answers with 201, an ETag and the session Location.
//! let created = session.accept(b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n".to_vec(), "v1".into());
//! let event = client.on_response(created).unwrap();
//! assert!(matches!(event, Some(ClientEvent::SdpAnswer(_))));
//!
//! // 3. Trickle ICE: the client PATCHes, the server checks If-Match and acknowledges.
//! let patch = client.flush_candidates(b"a=ice-ufrag:u\r\na=ice-pwd:p\r\n".to_vec()).unwrap();
//! session.on_patch(patch.body, &patch.headers).unwrap();
//! client.on_response(session.ack_trickle()).unwrap();
//!
//! // 4. Teardown.
//! let delete = client.terminate().unwrap();
//! assert_eq!(delete.method, http::Method::DELETE);
//! session.on_delete().unwrap();
//! ```
//!
//! # How do I...
//!
//! - Publish to a WHIP endpoint: [`whip::client::WhipClient`],
//!   [`whip::client::HttpResponse`], `examples/whip_lifecycle.rs`.
//! - Send a Bearer token: [`session::client::WebRtcClientConfig::with_credentials`],
//!   `examples/whip_lifecycle.rs`.
//! - Serve a WHIP session resource: [`whip::server::WhipSession`],
//!   `examples/whip_ice_restart.rs`.
//! - Trickle ICE candidates and check them on the server:
//!   [`whip::client::WhipClient::flush_candidates`],
//!   [`ice_fragment::parse_fragment`], [`ice_fragment::validate_trickle`],
//!   `examples/whip_ice_restart.rs`.
//! - Restart ICE: [`whip::client::WhipClient::ice_restart`],
//!   [`ice_fragment::plan_restart`], [`whip::server::WhipSession::ack_restart`],
//!   `examples/whip_ice_restart.rs`.
//! - Play with WHEP, including a server counter-offer:
//!   [`whep::player::WhepPlayer`],
//!   [`whep::player::WhepPlayer::answer_counter_offer`],
//!   [`whep::server::WhepSession::counter_offer`],
//!   `examples/whep_counter_offer.rs`.
//! - Tell a viewer that no publisher is live:
//!   [`whep::server::WhepSession::no_publisher`],
//!   `examples/whep_counter_offer.rs`.
//! - Read and write ICE servers in `Link` headers: [`ice::IceServer`],
//!   [`ice::parse_ice_server_links`], [`ice::format_ice_server_links`],
//!   `examples/ice_server_links.rs`.
//! - Carry media over ICE and DTLS-SRTP: [`media::MediaTransport`] (feature
//!   `media`), `examples/whip_media_smoke.rs` (it waits for a browser to
//!   publish).
//! - Build an SDP answer from an offer: [`sdp::session_answer`],
//!   [`offer::ParsedOffer`]; no example yet.
//! - Number each WHEP viewer's RTP stream: [`whep::viewer::WhepSession::stamp`];
//!   no example yet.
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
//! The presets: `AuthBounds` and `MediaTransportBounds`.
//!
//! # Modules
//!
//! Signalling: [`whip`] (ingest: client and server resource), [`whep`]
//! (egress: player, server resource and, with `media`, the per-viewer stream),
//! [`session`] (the one engine both protocols share), [`error`].
//!
//! SDP and ICE: [`sdp`] (answers, restart answers, fragment prelude),
//! [`ice_fragment`] (Trickle ICE and restart fragments), [`ice`] (ICE servers
//! in `Link` headers), [`offer`] (feature `media`, reading an offer and
//! choosing the DTLS role).
//!
//! Media: [`media`] (feature `media`, ICE, DTLS and SRTP transport).
//!
//! # Feature flags
//!
//! - `std` (default): kept for `default-features = false` consumers; the crate
//!   is `std` either way.
//! - `serde`: serde on [`ice::IceServer`].
//! - `media`: [`media::MediaTransport`], [`offer`] and the WHEP viewer stream.
//! - `test-seams`: hidden test hooks on the media transport; not public API.
//!
//! # Spec citations
//!
//! RFC 9725 §4 (WHIP; `private/specs-verified/ietf/specs/rfc9725_whip.txt`,
//! `private/specs-verified/ietf/webrtc-runtime/whip-rfc9725.md`);
//! draft-ietf-wish-whep-04
//! (`private/specs-verified/ietf/webrtc-runtime/whep-draft-04.md`); RFC 8840
//! §4.4 and RFC 8839 §5.1 (ICE fragments); RFC 8445 and RFC 8489 (ICE, STUN);
//! RFC 5764 and RFC 8122 (DTLS-SRTP, fingerprints); RFC 3711 (SRTP); RFC 5761
//! (RTP and RTCP multiplexing); RFC 6750 (Bearer).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod error;
mod http_util;
pub mod ice;
pub mod ice_fragment;
#[cfg(feature = "media")]
#[cfg_attr(docsrs, doc(cfg(feature = "media")))]
pub mod media;
#[cfg(feature = "media")]
#[cfg_attr(docsrs, doc(cfg(feature = "media")))]
pub mod offer;
pub mod sdp;
pub mod session;
mod session_common;
#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
pub mod session_driver;
pub mod whep;
pub mod whip;

pub use error::{AuthFailure, Error};
pub use session_common::AuthBounds;
