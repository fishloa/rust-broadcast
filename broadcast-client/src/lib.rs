//! A generic sans-IO client session for live and on-demand media. One
//! [`Session`] plays TS over HTTP, HLS (RFC 8216 and RFC 8216bis, through
//! `hls-runtime`), MPEG-DASH (ISO/IEC 23009-1, through `dash-runtime`), Smooth
//! Streaming (MS-SSTR, through `smooth-runtime`), RTSP 1.0 (RFC 2326, through
//! `rtsp-runtime`; RTSP 2.0, RFC 7826, under the caller-set version policy, see `rtsp_version`), RTMP play (`rtmp-runtime`), an SRT caller (`srt-runtime`)
//! and MPEG-TS over plain UDP or RTP (RFC 3550, `rtp-packet`), and owns the
//! decisions those sources share: authentication (Basic, Digest and Bearer
//! through `broadcast-auth`), redirects, cookies, retry and backoff, buffering
//! (`buffering-runtime`) and the join. Demuxing goes through `transmux`;
//! `multimux` builds its pull inputs on this crate.
//!
//! The session opens no socket, runs no TLS and reads no clock. The host
//! executes each [`Action`] (an HTTP request, a TCP connection, a datagram
//! socket, a write, a wake-up), feeds the results back through the `on_*`
//! methods with its own monotonic [`broadcast_core::stage::Instant`], and reads
//! [`Event`]s: tracks, samples, status, buffer events, authentication prompts,
//! damage reports and errors. Every limit and timing is the caller's: a
//! [`Config`] is built from the plain groups in [`bounds`], none of which has a
//! `Default`, or from [`Config::for_profile`] with a
//! [`broadcast_core::Profile`] and a [`SourceKind`]. Reading
//! is best effort: what the reader skips or repairs is reported as
//! [`Event::Damage`] and playback goes on.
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
//! [`Config::for_profile`] builds every group at once and validates the result.
//! A preset delivers a damaged unit flagged; dropping it is the caller's opt-in.
//!
//! # Quickstart
//!
//! Open a session and run the host loop. The host's HTTP stack answers each
//! [`Action::HttpRequest`]; the session decides what to fetch next, and when.
//!
//! ```no_run
//! use broadcast_client::{Action, Config, Event, Session};
//! use broadcast_core::stage::Instant;
//! use http::{HeaderMap, StatusCode};
//! use url::Url;
//!
//! # fn fetch(_url: &Url) -> (StatusCode, HeaderMap, Vec<u8>) { unimplemented!() }
//! # fn monotonic_now() -> Instant { unimplemented!() }
//! fn play(config: Config) -> Result<(), broadcast_client::Error> {
//!     let url = Url::parse("http://origin.example/live/master.m3u8").expect("a valid URL");
//!     let mut session = Session::open(url, config, monotonic_now())?;
//!     loop {
//!         let now = monotonic_now();
//!         while let Some(action) = session.poll(now) {
//!             match action {
//!                 Action::HttpRequest { conn, url, .. } => {
//!                     let (status, headers, body) = fetch(&url);
//!                     session.on_response(conn, status, &headers, now);
//!                     session.on_data(conn, &body, now);
//!                     session.on_closed(conn, None, now);
//!                 }
//!                 Action::WakeAt(_at) => { /* keep it; sleep until the earliest kept, then poll */ }
//!                 _ => { /* TCP, datagram, send and close actions for the other sources */ }
//!             }
//!         }
//!         while let Some(event) = session.next_event() {
//!             match event {
//!                 Event::Tracks(tracks) => println!("{} tracks", tracks.len()),
//!                 Event::Sample { .. } => { /* hand to the decoder */ }
//!                 Event::Error { fatal: true, .. } => return Ok(()),
//!                 _ => {}
//!             }
//!         }
//!     }
//! }
//! ```
//!
//! # How do I...
//!
//! - Pull TS over HTTP: [`Session::open`], [`Action::HttpRequest`],
//!   `examples/session_loop.rs`.
//! - Pull HLS and choose a variant: [`Event::Variants`],
//!   [`Session::select_variant`], `examples/hls_variants.rs`.
//! - Pull an on-demand DASH presentation: [`Session::open`] on a `.mpd` URL,
//!   [`Action::WakeAt`], `examples/dash_static.rs`.
//! - Pull MPEG-TS from UDP multicast or RTP: [`Action::UdpBind`],
//!   [`Session::on_connected`], [`Session::datagram_stats`],
//!   `examples/udp_datagrams.rs`.
//! - Answer a `401` with Basic, Digest or Bearer credentials:
//!   [`Event::AuthRequired`], [`Session::set_credentials`],
//!   `examples/auth_wait.rs`.
//! - Follow redirects and honour `Retry-After`: [`Event::ServerRefused`],
//!   [`Action::WakeAt`], `examples/redirect_retry.rs`.
//! - React to damaged input: [`Event::Damage`], [`Config::with_damage_policy`],
//!   `examples/damage_report.rs`.
//! - Pull RTSP, SRT, RTMP or Smooth Streaming: [`Action::TcpConnect`],
//!   [`Action::UdpConnect`], [`SrtCallerConfig`]; no example yet.
//! - Present a client certificate for mutual TLS: [`ClientIdentity`],
//!   [`ClientIdentityScope`]; no example yet.
//! - Read a remote MP4 by HTTP byte ranges: [`mp4_range::RangeReader`]; no
//!   example yet (the crate README has a sketch).
//!
//! # Modules
//!
//! Session: [`session`] (the [`Session`] itself), [`events`] (actions, events,
//! status and [`Config`]), [`error`] (open and configuration errors).
//!
//! Configuration: [`bounds`] (the caller's limits, timings and retry bounds),
//! [`identity`] (client certificates), [`playout`] (the segment and lead
//! playout gate), [`srt`] (the SRT caller configuration), [`udp`] (datagram
//! socket options, reorder settings and counters).
//!
//! Helpers: [`mp4_range`] (HTTP range driver for a remote MP4), [`source`]
//! (the per-protocol source adapters, internal).
//!
//! # Feature flags
//!
//! - `serde`: `Serialize` on `TsHttpConfig`, `TracksHold`, `ReadAhead` and the
//!   configuration errors, forwarded to the dependencies.
//! - `test-seams`: hooks for this crate's own test suites; not public API.
//!
//! The crate is `std`-only and has no `std` feature.
//!
//! # Reference pages
//!
//! - [`pages::sources`]: source selection and the behaviour of each source
//! - [`pages::host`]: what the host does for every [`Action`], client
//!   certificates, cookies and custom headers
//! - [`pages::control`]: read-ahead, buffer events, timeline jumps, encrypted
//!   HLS, the clock and DASH
//! - [`pages::mutation_tables`]: the session's and the DASH source's mutants
//!
//! # Spec citations
//!
//! Each protocol is cited by the crate that implements it: RFC 8216 and RFC
//! 8216bis (`hls-runtime`), ISO/IEC 23009-1 (`dash-runtime`), MS-SSTR
//! (`smooth-runtime`), RFC 2326 (`rtsp-runtime`), RFC 3550 and RFC 3551 payload
//! type 33 (`rtp-packet`), RFC 9110 for redirects, `Retry-After` and ranges, RFC
//! 7617, RFC 7616 and RFC 6750 for authentication (`broadcast-auth`). The host
//! contract and the design decisions are in
//! [`docs/broadcast-client/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/broadcast-client/DESIGN.md).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/SOURCES.md")]
    pub mod sources {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/HOST.md")]
    pub mod host {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CONTROL.md")]
    pub mod control {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/MUTATION-TABLES.md")]
    pub mod mutation_tables {}
}

extern crate alloc;
#[cfg(test)]
extern crate self as broadcast_client;

pub mod bounds;
mod buffer;
mod content_encoding;
pub mod error;

pub mod events;
mod headers;
pub mod identity;
mod join;
pub mod mp4_range;
pub mod playout;
pub mod presets;
mod queue;
mod read_ahead;
pub(crate) mod redirect;
mod rendered;
mod report_once;
pub mod rtsp_version;
pub mod session;
pub mod source;
pub mod srt;
#[cfg(test)]
#[path = "../../test-harness/src/client.rs"]
mod test_support;
pub(crate) mod tshttp;
pub mod udp;

pub use error::{ConfigField, Error, TransportError};
pub use events::{
    AUDIO_TRACK_ID_OFFSET, Action, AttemptFailure, BufferEvent, BufferStats, Config, ErrorKind,
    Event, LossCause, PauseReason, ReadAhead, RequestPhase, ResumeMode, SourceKind, Status,
    StreamKind, TracksHold,
};
pub use identity::{ClientIdentity, ClientIdentityScope};
pub use playout::PlayoutConfig;
pub use session::Session;
pub use srt::{SrtCallerConfig, SrtEncryption, SrtEntropySeed, SrtKeyLength};
pub use tshttp::StarveKind;
pub use tshttp::{TsHttpConfig, TsHttpConfigError};
pub use udp::{DatagramStats, UdpConfig, UdpMode};

/// Connection identifier, naming one host-side socket the session's actions
/// and callbacks refer to.
///
/// A newtype over `u32` rather than an alias, so a connection id cannot be
/// passed where a track id, a sequence number or any other `u32` belongs (and
/// vice versa). [`Session`] hands them out via its actions; the host feeds one
/// back to [`Session::on_connected`]/[`Session::on_data`]/
/// [`Session::on_closed`]/[`Session::on_response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ConnId(u32);

impl ConnId {
    /// The plain `u32` this identifier wraps, for a host that stores it in a
    /// numeric registry of its own.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Build an identifier from a plain `u32` — for a host replaying values it
    /// persisted, or a test constructing a specific id.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
}

impl core::fmt::Display for ConnId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::ConnId;

    #[test]
    fn a_connection_id_is_a_distinct_type_over_a_plain_u32() {
        // a connection id is not interchangeable with a track id or any other u32
        assert_eq!(ConnId::new(7).get(), 7);
        assert_eq!(ConnId::new(7).to_string(), "7");
        assert_eq!(ConnId::new(3), ConnId::new(3));
        assert_ne!(ConnId::new(3), ConnId::new(4));
        // copy, hash and ord work, so a host can key a registry by connection id
        let a = ConnId::new(9);
        let b = a;
        assert_eq!(a, b);
        assert!(ConnId::new(1) < ConnId::new(2));
        assert_eq!(core::mem::size_of::<ConnId>(), core::mem::size_of::<u32>());
    }
}
