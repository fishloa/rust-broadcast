//! Sans-IO RTSP 1.0 (RFC 2326): the client and server session state machines
//! of Appendix A, request building with `CSeq` correlation, the typed
//! `Transport` (§12.39) and `Session` (§12.37) headers, `$`-interleaved RTP and
//! RTCP framing (§10.12), the `DESCRIBE` to `SETUP` to `PLAY` plan, Basic,
//! Digest and Bearer client authentication through `broadcast-auth`, and the
//! keepalive timer. The message codec is `rtsp-types` and SDP is written and
//! read through `sdp-types`; RTP and RTCP payloads stay bytes for `rtp-packet`.
//! `broadcast-client` (RTSP pull) and `multimux` (RTSP pull and push) build on
//! it.
//!
//! The core opens no socket and reads no clock: requests come out as bytes,
//! responses and frames go in as bytes, and the keepalive asks for the caller's
//! `broadcast_core::stage::Instant`. Every framing cap and queue depth is the
//! caller's [`RtspLimits`]. Junk between frames, an uncorrelated response or a
//! media section left out of a plan is reported as [`ClientEvent::Damage`],
//! and the caller's damage policy decides whether it ends the session. The
//! optional `tokio` feature puts both roles on real TCP connections, and `tls`
//! adds `rtsps://`.
//!
//! The `rtsp2` feature, on by default, adds `v2`: a client engine and a server
//! engine for RTSP 2.0 (RFC 7826) and its typed header values. No engine falls
//! back to the other version. `--no-default-features` builds RTSP 1.0 only.
//!
//! # Quickstart
//!
//! A client talking to a server entirely in memory (no socket):
//!
//! ```rust
//! use rtsp_runtime::{
//!     ClientEvent, ClientSession, InterleavedFrame, RtspClientConfig, RtspServerConfig, ServerSession,
//!     SessionIdSource, SessionState, Transport, TransportSpec,
//! };
//!
//! use core::time::Duration;
//! use broadcast_net::timeouts::Timeouts;
//! use rtsp_runtime::RtspLimits;
//!
//! // The caller supplies every bound; the library holds no default.
//! let limits = RtspLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_head_bytes(64 * 1024)
//!     .with_max_message_bytes(2 * 1024 * 1024)
//!     .with_max_inbound_bytes(1024 * 1024)
//!     .with_max_pending_requests(64)
//!     .with_max_session_warnings(16)
//!     .with_min_keepalive_interval(Duration::from_secs(1))
//!     .with_max_pending_media_frames(1024)
//!     .with_max_drain_items(64)
//!     .with_max_auth_retries(3)
//!     .with_max_auth_challenges(16);
//! let timeouts = Timeouts::for_profile(broadcast_core::Profile::Server).with_connect(Duration::from_secs(10)).with_handshake(Duration::from_secs(10)).with_read_idle(Duration::from_secs(30)).with_write(Duration::from_secs(10));
//!
//! let url = "rtsp://127.0.0.1/stream";
//! let track = "rtsp://127.0.0.1/stream/trackID=0";
//!
//! // A fixed id is fine here; a real server draws ids from the CSPRNG
//! // (`SessionIdSource::default()`).
//! let mut server = ServerSession::new(
//!     RtspServerConfig::new(limits, timeouts)
//!         .with_session_ids(SessionIdSource::counter(0x0123_4567_89ab_cdef)),
//! )
//! .unwrap();
//! let mut client = ClientSession::new(RtspClientConfig::new(limits)).unwrap();
//!
//! let req = client.options(url).unwrap();
//! let (resp, _) = server.handle_request(&req).unwrap();
//! client.handle_data_strict(&resp).unwrap();
//!
//! let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
//! let req = client.setup(track, &transport).unwrap();
//! let (resp, _) = server.handle_request(&req).unwrap();
//! client.handle_data_strict(&resp).unwrap();
//! assert_eq!(client.state(), SessionState::Ready);
//! assert!(client.session_id().is_some());
//!
//! let req = client.play(url).unwrap();
//! let (resp, _) = server.handle_request(&req).unwrap();
//! client.handle_data_strict(&resp).unwrap();
//! assert_eq!(client.state(), SessionState::Playing);
//!
//! // While playing, RTP is tunnelled on interleaved channel 0 over the same connection.
//! let rtp = [0x80, 0x60, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 1, 0xde, 0xad];
//! let wire = InterleavedFrame::slice_to_bytes(0, &rtp).unwrap();
//! let events = client.handle_data_strict(&wire).unwrap();
//! assert!(matches!(&events[0], ClientEvent::MediaData { channel: 0, data } if data.as_ref() == rtp));
//!
//! let req = client.teardown(url).unwrap();
//! let (resp, _) = server.handle_request(&req).unwrap();
//! client.handle_data_strict(&resp).unwrap();
//! assert_eq!(client.state(), SessionState::Init);
//! ```
//!
//! # How do I...
//!
//! - Drive the RTSP 1.0 engine on the contract of `docs/ENGINES.md`: [`v1::Client`] and
//!   [`v1::Server`] (`broadcast_net::connection::Connection`), `examples/v1_engine_loopback.rs`.
//! - Run a client and a server without sockets: [`ClientSession`],
//!   [`ServerSession`], `examples/client_server_loopback.rs`.
//! - Pull a stream from a `DESCRIBE` answer (one `SETUP` per track, then
//!   `PLAY`): [`PlayPlan`], [`PlayPlan::accept_setup`], `examples/play_plan.rs`.
//! - Serve a `DESCRIBE` body: [`session_description`],
//!   [`RtspServerConfig::with_describe_sdp`], `examples/play_plan.rs`.
//! - Keep a session alive: [`ClientSession::next_deadline`],
//!   [`ClientSession::on_deadline`], `examples/play_plan.rs`.
//! - Answer a `401` with Basic, Digest or Bearer credentials:
//!   [`ClientSession::with_credentials`], [`ClientEvent::AuthRetry`],
//!   `examples/client_auth.rs`.
//! - Parse, offer and serialize a `Transport` header: [`Transport`],
//!   [`Transport::parse`], `examples/transport_and_framing.rs`.
//! - Demultiplex interleaved RTP and RTCP from a TCP byte stream:
//!   [`InterleavedFrame`], [`interleaved::parse_frames`],
//!   `examples/transport_and_framing.rs`.
//! - Pull over a real TCP connection with tokio: `AsyncRtspClient::start_play`,
//!   `AsyncRtspServer`, `examples/tcp_play.rs`.
//! - Play from an RTSP 2.0 server (feature `rtsp2`): `v2::Client`,
//!   `examples/v2_client.rs`.
//! - Serve RTSP 2.0 clients (feature `rtsp2`): `v2::Server`,
//!   `examples/v2_server.rs`.
//! - Find out which RTSP version a server speaks, or serve both on one port (feature `rtsp2`):
//!   `v2::Probe`, `v2::Router`, `examples/v2_router.rs`.
//! - Read and write RTSP 2.0 headers (feature `rtsp2`): the `v2` module,
//!   `examples/v2_headers.rs`.
//! - Publish with `ANNOUNCE` and `RECORD`: `AsyncRtspClient::start_record`;
//!   no example yet.
//! - Connect to an `rtsps://` server: `tls::TlsClientConfig`,
//!   `AsyncRtspClient::connect_tls`; no example yet.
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
//! The presets: `limits::RtspLimits`, and with the default feature `rtsp2` `v2::Rtsp2Limits`,
//! `v2::Rtsp2ServerLimits`, `v2::HeaderLimits` and `v2::ParameterLimits`. `v2::Rtsp2Timings` and
//! `v2::Rtsp2ServerTimings` have the values RFC 7826 names.
//!
//! # Modules
//!
//! Engines on the engine contract: [`v1`] ([`v1::Client`], [`v1::Server`]). Sessions they own:
//! [`client`] (the client engine and its events), [`server`] (the
//! server engine and its events), [`state`] (the Appendix A states),
//! [`play`] (the pull plan), [`config`] (one configuration per role),
//! [`limits`] (the caller's bounds).
//!
//! Wire: [`transport`] (the `Transport` header), [`session_header`] (the
//! `Session` header), [`interleaved`] (`$` framing), [`sdp`] (the SDP builder
//! and typed view).
//!
//! RTSP 2.0: `v2` (feature `rtsp2`: the two engines and the header values), and `auto` (feature `rtsp2`):
//! `AutoClient`, one client that chooses the version for one connection, `KnownServers`, and, with
//! `tokio`, `auto::drive::AsyncAutoClient` over the shared driver.
//!
//! Sockets: `io` (feature `tokio`, the async client and server), `tls`
//! (feature `tls`, `rtsps://` configuration and streams).
//!
//! Errors: [`error`].
//!
//! # Feature flags
//!
//! - `serde`: `Serialize` on the public wire and event types.
//! - `tokio`: `AsyncRtspClient` and `AsyncRtspServer` over `tokio-util`
//!   framing; keepalive at half the session timeout.
//! - `tls`: implies `tokio`; `rtsps://` through `tokio-rustls`.
//! - `rtsp2` (default): the RFC 7826 client and server engines and header types
//!   of `v2`, over `jiff`. Off with `--no-default-features`: RTSP 1.0 only.
//! - `test-seams`: implies `tokio`; hidden framing seams for the fuzz target,
//!   not supported API.
//!
//! The core is `std` and needs no async runtime.
//!
//! # Spec citations
//!
//! RFC 2326 Appendix A (state machines), §10 (methods), §10.12 (interleaved
//! data), §12.17 (`CSeq`), §12.37 (`Session`), §12.39 (`Transport`), §14
//! (authentication), Appendix C.1.1 (control URLs)
//! (`private/specs-verified/ietf/specs/rfc2326_rtsp.txt`, transcribed in
//! `private/specs-verified/rtp/rtsp-runtime/rfc2326.md`); RFC 8866 for SDP;
//! RFC 7826 for `v2` (`private/specs-verified/rtp/rtsp2/`).
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod auth;
#[cfg(feature = "rtsp2")]
pub mod auto;
pub mod client;
#[cfg(feature = "tokio")]
mod codec;
pub mod config;
pub mod error;
mod framer;
#[cfg(all(test, feature = "tokio"))]
mod framer_differential;
mod framing;
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub mod fuzz_support;
mod inlet;
pub mod interleaved;
#[cfg(feature = "tokio")]
pub mod io;
mod lex;
pub mod limits;
mod method;
pub mod play;
pub mod range;
pub mod sdp;
pub mod server;
mod server_config;
pub mod session_header;
mod session_id;
#[cfg(any(test, feature = "rtsp2"))]
mod start_version;
pub mod state;
mod status;
#[cfg(test)]
mod test_support;
#[cfg(feature = "tls")]
pub mod tls;
#[cfg(feature = "tls")]
#[doc(hidden)]
pub mod tls_provider;
pub mod transport;
pub mod v1;
#[cfg(feature = "rtsp2")]
pub mod v2;

pub use client::{ClientEvent, ClientSession, HandleOutcome, RequestBytes, RtpInfoEntry};
#[cfg(feature = "tokio")]
pub use config::RtspClientIoConfig;
pub use config::{DEFAULT_USER_AGENT, FIRST_CSEQ, RtspClientConfig, SessionIdSource};
pub use error::{
    Error, FrameError, HeaderSerializeError, IoContext, MessageKind, Result, SdpParseError,
    SessionParseError, TransportParseError,
};
pub use interleaved::InterleavedFrame;
#[cfg(feature = "tokio")]
pub use io::{AsyncRtspClient, AsyncRtspServer, pacing_now, sleep_until_pacing};
pub use limits::RtspLimits;
pub use play::{PlannedSetup, PlayPlan, PlaySession, PlayTrack, SkippedMedia};
pub use server::{ServerEvent, ServerSession};
pub use server_config::{DEFAULT_SERVER_HEADER, RtspServerConfig};
pub use session_header::SessionHeader;
pub use session_id::SessionId;
pub use state::SessionState;
pub use transport::{Delivery, LowerTransport, Transport, TransportMode, TransportSpec};

pub use sdp::session_description;

pub use method::{ExtensionMethod, InvalidMethod, Method};
pub use range::Range;
pub use status::{ExtensionStatus, InvalidStatusCode, StatusCode};

/// Default TCP port for `rtsp://` (RFC 2326 §1 / IANA `rtsp`).
pub const RTSP_DEFAULT_PORT: u16 = 554;

/// Default TCP port for `rtsps://` (RTSP over TLS; IANA `rtsps`).
pub const RTSPS_DEFAULT_PORT: u16 = 322;

/// The RFC this engine implements.
pub const RFC: &str = "RFC 2326";
