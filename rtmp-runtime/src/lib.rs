//! Sans-IO RTMP 1.0 (the Adobe RTMP specification): the simple handshake,
//! chunk-stream assembly and writing, protocol control and user control
//! messages, AMF0 commands, and the session engines for both ends of a live
//! push. [`server::ServerSession`] is an ingest server that accepts a publish
//! from OBS or ffmpeg (`connect`, `createStream`, `publish`) and hands the
//! audio, video and data back as FLV bytes; [`client::ClientSession`] publishes
//! to a remote server, or plays from one in [`client::ClientMode::Play`]. The
//! crate also owns the FLV tag syntax an RTMP message carries ([`flv`]).
//!
//! `transmux`'s streaming FLV demuxer reads the FLV the server emits;
//! `multimux` builds its RTMP input and push output, and `broadcast-client` its
//! RTMP play source, on this crate. The core is `no_std` + `alloc`, opens no
//! socket and reads no clock: bytes go in, bytes to write and events come out.
//! Every bound ([`chunk::ChunkLimits`], [`amf0::Amf0Limits`], the session
//! limits) is the caller's. A discarded or undecodable message is reported as
//! damage in order with the events around it; only a stream that cannot be
//! framed is an error. The optional `tokio` feature adds socket adapters and
//! `target` the `rtmp[s]://` URL grammar.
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
//! The presets: [`chunk::ChunkLimits`], [`amf0::Amf0Limits`],
//! [`client::ClientLimits`] and [`server::ServerLimits`]. A preset delivers a
//! damaged unit flagged; dropping it is the caller's opt-in.
//!
//! # Quickstart
//!
//! Replay a real ffmpeg publish capture through the ingest server and collect
//! the FLV it produces. Every bound is the caller's:
//!
//! ```rust
//! use rtmp_runtime::amf0::Amf0Limits;
//! use rtmp_runtime::chunk::ChunkLimits;
//! use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerLimits, ServerSession};
//! use std::io::Read;
//!
//! let limits = ServerLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_chunk(ChunkLimits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_chunk_size(1 << 20)
//!         .with_max_message_len(1 << 20)
//!         .with_max_csids(64)
//!         .with_max_in_progress_bytes(1 << 22))
//!     .with_amf0(Amf0Limits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_depth(16)
//!         .with_max_values(1024))
//!     .with_max_command_len(16 * 1024)
//!     .with_max_failed_publish_attempts(3);
//! let mut capture = std::fs::File::open("../fixtures/rtmp/obs-publish.bin").unwrap();
//! let mut session = ServerSession::new(RtmpServerConfig::for_profile(broadcast_core::Profile::Server).with_limits(limits).with_chunk_size(4096).with_window_ack_size(2_500_000).with_peer_bandwidth(2_500_000));
//! let mut flv = Vec::new();
//! let mut published = false;
//! let mut chunk = [0u8; 1400];
//! loop {
//!     let read = capture.read(&mut chunk).unwrap();
//!     if read == 0 {
//!         break;
//!     }
//!     let (_reply, events) = session.handle_data(&chunk[..read]).unwrap();
//!     for ev in events {
//!         match ev {
//!             ServerEvent::Connected { app } => assert_eq!(app, "live"),
//!             ServerEvent::Publish { stream_key, .. } => {
//!                 assert_eq!(stream_key, "testkey");
//!                 published = true;
//!             }
//!             ServerEvent::Media { flv: bytes } => flv.extend_from_slice(&bytes),
//!             _ => {}
//!         }
//!     }
//! }
//! assert!(published && flv.starts_with(b"FLV"));
//! ```
//!
//! # How do I...
//!
//! - Drive the engine on the contract of `docs/ENGINES.md`: [`engine::Client`] and
//!   [`engine::Server`] (`broadcast_net::connection::Connection`), `examples/engine_loopback.rs`.
//! - Ingest a publish and get FLV out: [`server::ServerSession`],
//!   [`server::ServerEvent::Media`], `examples/ingest_to_flv.rs`.
//! - Publish to a server: [`client::ClientSession`],
//!   [`client::ClientSession::send_video`],
//!   [`client::ClientSession::send_metadata`], `examples/publish_loopback.rs`.
//! - Accept publishers on a TCP port with tokio: [`io::AsyncRtmpServer`]
//!   (feature `tokio`), `examples/capture_publish.rs` (it waits for an
//!   external publisher such as ffmpeg).
//! - Read an `rtmp://` or `rtmps://` URL: [`target::RtmpTarget`] (feature
//!   `target`), `examples/parse_target.rs`.
//! - Admit only one stream key: [`server::RtmpServerConfig`]'s
//!   `expected_stream_key`; no example yet.
//! - Play a stream from a server: [`client::ClientMode::Play`],
//!   [`client::ClientEvent::Media`]; no example yet.
//! - Walk the tags of an FLV file: [`flv::tags`], [`flv::FlvHeader`]; no
//!   example yet.
//! - Read or write an Enhanced RTMP (HEVC, AV1, VP9, Opus, ...) tag body:
//!   [`flv::VideoTag`], [`flv::AudioTag`], [`flv::ExVideoTag`],
//!   [`flv::ExAudioTag`]; no example yet.
//! - State or read E-RTMP `connect` capabilities, or ask a client to
//!   reconnect: [`ertmp::EnhancedCaps`], [`server::ServerSession::reconnect_request`].
//!
//! # Modules
//!
//! Engines on the engine contract: [`engine`] ([`engine::Client`], [`engine::Server`]). Sessions
//! they own: [`server`] (the ingest state machine), [`client`] (publish and play).
//!
//! Wire layer: [`handshake`] (C0/C1/C2 and S0/S1/S2), [`chunk`] (chunk stream
//! assembly and writing), [`message`] (message types, protocol and user
//! control), [`amf0`] (values and commands), [`ids`] (chunk stream, message
//! stream, sequence and timestamp identities), [`flv`] (FLV file, tag and
//! tag-body syntax, legacy and Enhanced RTMP), [`ertmp`] (Enhanced RTMP
//! `connect` capabilities and the reconnect request).
//!
//! Sockets and URLs: [`io`] (feature `tokio`, the async server and client),
//! [`target`] (feature `target`, the `rtmp[s]://` URL).
//!
//! Errors: [`error`].
//!
//! # Feature flags
//!
//! - `serde`: serde on the events, the AMF0 values, the limits and the FLV wire
//!   types.
//! - `tokio`: [`io::AsyncRtmpServer`] and [`io::AsyncRtmpClient`]; implies
//!   `target`.
//! - `target`: [`target::RtmpTarget`], the URL grammar (no sockets).
//!
//! # Spec citations
//!
//! Adobe RTMP specification 1.0 §5.2 (handshake), §5.3 (chunk stream), §5.4
//! (protocol control), §6 (message format), §7.1 and §7.2 (message types and
//! commands), transcribed in `private/specs-verified/rtmp/rtmp-runtime/rtmp.md`;
//! AMF0 as the RTMP specification references it; the Adobe FLV and F4V file
//! format specification v10.1 for the FLV tags; Veovera Enhanced RTMP (V2),
//! v2-2026-11-22-r2, transcribed in
//! `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(any(feature = "tokio", feature = "target", test)), no_std)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod amf0;
pub mod chunk;
pub mod client;
#[cfg(feature = "tokio")]
mod codec;
mod damage;
pub mod engine;
pub mod error;
pub mod ertmp;
pub mod flv;
pub mod handshake;
pub mod ids;
#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
pub mod io;
pub mod message;
pub mod presets;
pub mod server;
#[cfg(feature = "target")]
#[cfg_attr(docsrs, doc(cfg(feature = "target")))]
pub mod target;
#[cfg(test)]
mod test_support;

pub use error::RtmpError;
pub use message::ChunkSize;

/// The Adobe RTMP specification version this engine implements.
pub const RTMP_VERSION: &str = "RTMP 1.0";
