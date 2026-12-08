//! Async `tokio` adapters over the synchronous DVB demuxers: a file, TCP
//! stream or UDP/multicast source goes in, owned SI section or T2-MI events
//! come out as [`futures_core::Stream`]s. Framing is the 188-byte alignment and
//! resync of `mpeg-ts` (ITU-T H.222.0 / ISO/IEC 13818-1 §2.4.3.2) behind a
//! `tokio_util::codec::Decoder`, with RTP-wrapped TS datagrams unwrapped through
//! `rtp-packet` (RFC 3550 §5.1, RFC 2250 §2).
//!
//! The crate parses nothing itself: [`SectionStream`] drives `dvb-si`'s
//! `SiDemux` (ETSI EN 300 468) and [`T2miEventStream`] drives `dvb-t2mi`'s
//! `T2miPump` (ETSI TS 102 773). It also uses `broadcast-net` to bind UDP
//! sockets. It is `std` only, spawns no tasks (dropping a stream cancels it),
//! and keeps `tokio` out of the pure parser crates.
//!
//! # Quickstart
//!
//! Stream the SI sections of a committed capture and count the PATs:
//!
//! ```rust
//! use dvb_si::tables::AnyTableSection;
//! use dvb_stream::SectionStream;
//! use futures_util::StreamExt;
//!
//! # fn main() -> std::io::Result<()> {
//! let rt = tokio::runtime::Builder::new_current_thread().build()?;
//! let pats = rt.block_on(async {
//!     let file = tokio::fs::File::open("../fixtures/ts/m6-single.ts").await?;
//!     let config = dvb_si::demux::SiDemuxConfig::for_profile(broadcast_core::Profile::Server);
//!     let mut stream = SectionStream::new(file, config);
//!     let mut pats = 0u32;
//!     while let Some(event) = stream.next().await {
//!         if let Ok(AnyTableSection::PatSection(_)) = event.table_section() {
//!             pats += 1;
//!         }
//!     }
//!     Ok::<_, std::io::Error>(pats)
//! })?;
//! assert!(pats >= 1);
//! # Ok(())
//! # }
//! ```
//!
//! # How do I...
//!
//! - Stream SI sections from a file or TCP socket: [`SectionStream`],
//!   `examples/count_sections.rs`.
//! - Tally table types and read demux and resync statistics:
//!   [`SectionStream::stats`], [`SectionStream::resync_stats`],
//!   `examples/stream_stats.rs`.
//! - Stream T2-MI packets from a capture: [`T2miEventStream`],
//!   `examples/t2mi_events.rs`.
//! - Receive sections over UDP: [`UdpSectionStream`],
//!   `examples/udp_loopback.rs`.
//! - Join a multicast group: [`UdpSectionStream::bind_multicast`] (the README
//!   shows binding through `broadcast_net::udp_bind::bind_udp` with
//!   `UdpOptions`), no example yet.
//! - Receive T2-MI over UDP: [`UdpT2miStream`], no example yet.
//! - Frame TS packets in your own pipeline: [`TsDecoder`], no example yet.
//! - Find out why a stream ended: [`T2miEventStream::take_io_error`],
//!   `examples/t2mi_events.rs`.
//!
//! # Modules
//!
//! Streams: [`section_stream`] (SI section events over any `AsyncRead`, and
//! over UDP with the `udp` feature), [`t2mi_stream`] (T2-MI events likewise),
//! [`udp`] (UDP helpers, `udp` feature).
//!
//! Framing is the [`TsDecoder`] codec, re-exported at the root; the shared
//! [`ResyncStats`] counter type is defined here.
//!
//! # Feature flags
//!
//! - `udp` (default): [`UdpSectionStream`], [`UdpT2miStream`] and the `udp`
//!   module, with socket binding through `broadcast-net`.
//!
//! # Spec citations
//!
//! ITU-T H.222.0 / ISO/IEC 13818-1 §2.4.3.2 (packet alignment and sync byte);
//! RFC 3550 §5.1 (RTP fixed header) and RFC 2250 §2 (MPEG-2 TS payload);
//! ETSI EN 300 468 and ETSI TS 102 773 are delegated to `dvb-si` and
//! `dvb-t2mi`.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

// Drift-guard exemption (issue #806): this crate defines no `pub enum` at
// all (only stream adapter structs and `ResyncStats` below), so neither the
// `label` (#204 Display convention) nor the `non_exhaustive`
// (`#[non_exhaustive]`) guard has anything to police. Recorded in the EXEMPT
// lists of `workspace-guards`.

mod pump;
pub mod section_stream;
pub mod t2mi_stream;
mod ts_codec;
#[cfg(feature = "udp")]
pub mod udp;

pub use section_stream::SectionStream;
#[cfg(feature = "udp")]
pub use section_stream::UdpSectionStream;
pub use t2mi_stream::T2miEventStream;
#[cfg(feature = "udp")]
pub use t2mi_stream::UdpT2miStream;
pub use ts_codec::TsDecoder;

/// Statistics tracking resynchronisation events and discarded bytes in a TS
/// byte stream.
///
/// Returned by [`SectionStream::resync_stats`] and
/// [`T2miEventStream::resync_stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResyncStats {
    /// Number of times the stream re-aligned on a new sync byte.
    pub resyncs: u64,
    /// Total bytes discarded due to resync alignment or mid-stream desync.
    pub bytes_discarded: u64,
    /// Number of mid-stream alignment losses detected (a packet whose first
    /// byte was not `0x47`).
    pub desyncs: u64,
}
