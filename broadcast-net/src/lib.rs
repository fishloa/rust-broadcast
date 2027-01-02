//! The runtime foundation of the rust-broadcast workspace: the policy and
//! network vocabulary that more than one sans-IO runtime, pull client or
//! origin needs and no wire format does. It holds the one jittered retry
//! schedule and reconnect policy, connection timeouts, the consecutive-failure
//! counter, adaptive-bitrate variant choice, UDP and multicast socket options
//! as data, and the HTTP helpers for RFC 9110 `Range`, `Content-Range` and
//! `Date` and RFC 3986 reference resolution.
//!
//! It sits above `broadcast-core` (whose [`ByteRange`] and [`Instant`] it
//! uses) and below the runtimes (`hls-runtime`, `dash-runtime`,
//! `broadcast-client`, `rtsp-runtime`, `srt-runtime`, `multimux`, ...); no
//! wire or syntax crate may depend on it, which a workspace guard enforces.
//! The core reads no clock and performs no I/O: every number (a retry step, a
//! timeout, a bound) is the caller's, and only the opt-in `socket2` feature
//! touches a real socket. Without `std` it is `no_std` + `alloc`.
//!
//! [`ByteRange`]: broadcast_core::range::ByteRange
//! [`Instant`]: broadcast_core::stage::Instant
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
//! The presets: [`backoff::RetrySchedule`], [`backoff::ReconnectPolicy`] and
//! [`timeouts::Timeouts`]. A preset delivers a damaged unit flagged; dropping
//! it is the caller's opt-in.
//!
//! # Reference pages
//!
//! - [`pages::modules`]: broadcast-net modules
//!
//! # Quickstart
//!
//! Answer an HTTP `Range` request from a representation held in memory, then
//! read the `Content-Range` a server sent back:
//!
//! ```
//! use broadcast_net::content_range::ContentRange;
//! use broadcast_net::range_request::{RangeStatus, select};
//!
//! let representation: Vec<u8> = (0..=255u8).collect();
//! let length = representation.len() as u64;
//!
//! let selection = select(Some("bytes=-16"), None, length);
//! assert_eq!(selection.status(), RangeStatus::PartialContent);
//! assert_eq!(selection.bytes(&representation), Some(&representation[240..]));
//! assert_eq!(select(Some("bytes=1000-"), None, length).status().code(), 416);
//!
//! let reply = ContentRange::parse("bytes 240-255/256").expect("a satisfied range");
//! assert_eq!((reply.first, reply.last, reply.complete_length), (240, 255, Some(256)));
//! ```
//!
//! # How do I...
//!
//! - Answer a `Range` request as an origin: [`range_request::select`],
//!   `examples/byte_range.rs`.
//! - Read a `Content-Range` reply: [`content_range::ContentRange`],
//!   `examples/byte_range.rs`.
//! - Drive a protocol engine over one connection: [`connection::Connection`],
//!   [`connection::Action`]; its module documentation has a small engine and
//!   the loop that drives it. Queue its sends and events and end it in one
//!   order: [`connection::Outbox`].
//! - Write the `Range: bytes=` header for a pull: [`range::range_header`];
//!   no example yet.
//! - Schedule jittered reconnect delays and decide when to give up:
//!   [`backoff::ReconnectPolicy`], [`backoff::RetryLimit`],
//!   `examples/retry_schedule.rs`.
//! - Track a connection's retries across connects and drops:
//!   [`backoff::ConnectionState`]; no example yet.
//! - Count consecutive failures per resource: [`failures::FailureCounter`],
//!   [`failures::verdict`]; no example yet.
//! - Pick a variant under bandwidth, height and codec limits:
//!   [`abr::choose_variant`], [`abr::Policy`]; see the [`abr`] module
//!   documentation.
//! - Carry connect, handshake, read and write bounds:
//!   [`timeouts::Timeouts`]; no example yet.
//! - Describe and bind a UDP or multicast socket: [`net::UdpOptions`],
//!   [`net::MulticastJoin`], [`udp_bind::bind_udp`] (feature `socket2`); no
//!   example yet.
//! - Parse an HTTP `Date` or `Retry-After` date: [`http_date::parse_http_date`]
//!   (feature `http-date`); no example yet.
//! - Resolve a manifest-relative URL safely: [`url_ref::resolve`] (feature
//!   `url`); no example yet.
//!
//! # Modules
//!
//! Retry and failure policy: [`backoff`] (retry schedules, reconnect policy,
//! connection state), [`failures`] (consecutive-failure counting and the
//! give-up verdict), [`timeouts`] (per-I/O bounds).
//!
//! Driving a protocol engine: [`connection`] (`Connection`, `Action`: the
//! engine contract of `docs/ENGINES.md`; `Outbox`: what an engine has queued).
//!
//! Choosing what to fetch: [`abr`] (variant model and choice),
//! [`weighted_queue`] (a FIFO that tracks its byte weight).
//!
//! HTTP vocabulary: [`range`] (the `Range` request header),
//! [`range_request`] (an origin's `Range` answer), [`content_range`]
//! (`Content-Range` replies), [`range_conv`] (a DASH `ByteRangeSpec` as a
//! byte range, feature `dash`), [`http_date`] (`Date` and `Retry-After`,
//! feature `http-date`), [`url_ref`] (guarded reference resolution, feature
//! `url`), [`canonical`] (canonical decimal numbers in resource names).
//!
//! Sockets and clocks: [`net`] (UDP and multicast options as data),
//! [`udp_bind`] (applies them with `socket2`, feature `socket2`), [`mono_utc`]
//! (a monotonic-to-UTC anchor, feature `jiff`).
//!
//! # Feature flags
//!
//! - `std` (default): links `std`; off gives `no_std` + `alloc`.
//! - `jiff`: [`mono_utc`].
//! - `http-date`: [`http_date`] (implies `std`).
//! - `url`: [`url_ref`].
//! - `socket2`: [`udp_bind`] (implies `std`).
//! - `serde`: `Serialize`/`Deserialize` on the reconnect policy's parts.
//! - `dash`: [`range_conv`] over `broadcast_dash::ByteRangeSpec` (implies
//!   `std`).
//!
//! # Spec citations
//!
//! RFC 9110 §5.6.7 (`Date`), §13.1.5 and §14.2 (`Range`), §14.4
//! (`Content-Range`); RFC 3986 §5 (reference resolution). The remaining
//! modules are policy, not a standard.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod abr;
pub mod backoff;
pub mod canonical;
pub mod connection;
pub mod content_range;
#[cfg(feature = "driver")]
pub mod driver;
pub mod failures;
#[cfg(feature = "http-date")]
pub mod http_date;
#[cfg(feature = "jiff")]
pub mod mono_utc;
pub mod net;
pub mod presets;
pub mod range;
pub mod range_conv;
pub mod range_request;
pub mod timeouts;
#[cfg(feature = "socket2")]
pub mod udp_bind;
#[cfg(feature = "url")]
pub mod url_ref;
pub mod weighted_queue;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/MODULES.md")]
    pub mod modules {}
}
