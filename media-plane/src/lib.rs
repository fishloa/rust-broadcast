//! The ingress and egress spine of a live media origin. Protocol adapters
//! dial or listen for sources, pass bytes through [`ByteStage`] work, and feed
//! an [`IngestSession`]; the demuxed samples, segments and timed events land
//! in a per-program [`Trunk`] that egress consumers read through bounded
//! cursors. This crate depends on `broadcast-core` (stage contract, ids,
//! damage) and, under `std`, on `transmux`, `timed-metadata` and
//! `broadcast-hls`. It opens no sockets and muxes no containers: `multimux`,
//! `hls-runtime`, `rtsp-runtime` and the other runtimes build on it.
//!
//! # Quickstart
//!
//! Merge two byte sources into one bounded stream, then poll the merged
//! messages in arrival order:
//!
//! ```
//! use broadcast_core::stage::Instant;
//! use bytes::Bytes;
//! use media_plane::{ByteMerge, MergePolicy, SourceId};
//!
//! let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 64).unwrap();
//! merge.feed(SourceId::new(0), Bytes::from_static(b"ts-packet"), Instant::ZERO).unwrap();
//! merge.feed(SourceId::new(1), Bytes::from_static(b"next-packet"), Instant::ZERO).unwrap();
//! let (first, _) = merge.poll().expect("two messages queued");
//! let (second, _) = merge.poll().expect("one message left");
//! assert_eq!(&first[..], b"ts-packet");
//! assert_eq!(&second[..], b"next-packet");
//! ```
//!
//! With `std`, the full ingest → [`Trunk`] → cursor path is
//! `examples/ingest_trunk_playback.rs`; the non-blocking byte observer is
//! `examples/byte_tap_wire_observer.rs`.
//!
//! # How do I...
//!
//! - **Observe raw bytes without blocking a source?** [`ByteTap`] and
//!   [`TapPoint`] in `examples/byte_tap_wire_observer.rs`.
//! - **Reduce several byte inputs to one stream?** [`ByteMerge`] and
//!   [`MergePolicy`] in `examples/ingest_trunk_playback.rs`.
//! - **Drive a protocol session into a trunk?** [`IngestDriver`],
//!   [`ListenDriver`], [`IngestSession`] and [`AdmittedDriver`] in
//!   `examples/ingest_trunk_playback.rs`.
//! - **Publish and read samples and segments?** [`Trunk`], [`TrunkWriter`],
//!   [`SampleCursor`] and [`SegmentCursor`] in
//!   `examples/ingest_trunk_playback.rs`.
//! - **Cut a programme into parts and segments?** [`segmenter::program::ProgramSegmenter`] in
//!   `media-plane/src/segmenter/program.rs`; hosts drive it through
//!   `multimux::source::segment`.
//! - **Serve a request from a trunk?** [`ServedEgress`], [`SegmentEgress`]
//!   and [`PushEgress`]; the working implementations live in `hls-runtime`
//!   and `multimux`.
//! - **Read a bounded file input?** [`file_stream::StreamingFileSession`] and
//!   [`file_stream::FileInput`] in `file_stream`.
//! - **Reclaim old segments into storage?** [`RetentionDriver`] and
//!   [`SegmentSink`] in `retention`.
//!
//! # Modules
//!
//! Byte layer (`no_std` + `alloc`):
//! - [`byte_merge`]: bounded N-to-1 merge of whole byte messages.
//! - [`byte_stage`]: sans-IO byte-to-byte work built on `broadcast_core::stage::Stage`.
//! - [`byte_tap`]: non-blocking positional observer with in-band `Lagged` reports.
//! - [`ids`]: checked segment sequence and generation identifiers.
//!
//! Ingress (`std`):
//! - [`ingress`]: dial/listen traits, handshake policy, generic drivers and admitted sessions.
//! - [`ts_session`]: the shared MPEG-2 TS ingest session carrying demux events into a trunk.
//! - [`file_source`]: bounded-prefix container detection and file-reader errors.
//! - [`file_stream`]: bounded-memory streaming playout of file inputs.
//!
//! Shared state (`std`):
//! - [`trunk`]: bounded sample, segment, part and event rings, cursors and single-writer handover.
//! - [`publish_queue`]: the non-blocking queue a segmenter drains into a segment writer.
//! - [`retention`]: retention policy, sink driver and evicted-segment lookup.
//!
//! Egress and segmentation (`std`):
//! - [`egress`]: the three consumer shapes a host adapts to its transport.
//! - [`push_session`]: sans-IO decision core for a connected push output.
//! - [`segmenter`]: per-programme segmenting plus audio and subtitle followers.
//!
//! # Feature flags
//!
//! - `std` (default): trunk, ingress, egress, retention, segmenter and their dependencies.
//!   Without it only the byte layer and [`ids`] build.
//! - `test-support`: `ts_session::test_support` builders for a host's TS transport tests;
//!   meant for `[dev-dependencies]`.
//! - `serde`: `Deserialize` for `segmenter::program::TsHlsIdrFallback`.
//!
//! # Spec citations
//!
//! This crate implements an architecture, not a wire format, so it defines no
//! new wire fields. The timestamps it stores use the 90 kHz MPEG-2 Systems
//! time base (ISO/IEC 13818-1); timed events arrive as `timed_metadata`
//! values, and teletext page numbers follow ETSI EN 300 468 §6.2.43. Wire
//! field layouts stay in the crates that parse them (`transmux`, `broadcast-hls`).
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
#![doc(html_root_url = "https://docs.rs/media-plane")]

extern crate alloc;

pub mod byte_merge;
pub mod byte_stage;
pub mod byte_tap;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod egress;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod file_source;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod file_stream;
pub mod ids;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod ingress;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod publish_queue;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod push_session;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod retention;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod segmenter;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod trunk;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod ts_session;

pub use byte_merge::{ByteMerge, MergeError, MergePolicy, SourceId};
pub use byte_stage::ByteStage;
pub use byte_tap::{ByteTap, TapError, TapItem, TapPoint};
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use egress::{
    AwaitPolicy, CachePolicy, EgressResponse, NegotiationOutcome, PushEgress, SegmentEgress,
    ServedEgress, TrackSelection,
};
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use ingress::{
    AcceptOutcome, AdmittedDriver, DialAttempt, DialSupervisor, Dialer, HandshakePolicy,
    HealthState, IngestConfig, IngestDriver, IngestSession, ListenDriver, Listener, ProgramId,
    SessionEvent, SessionId, run_dial, run_listen,
};
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use retention::{Retention, RetentionDriver, SegmentLocation, SegmentSink, SinkOutcome};
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use trunk::{
    ArchiveOverrun, EventAnchor, EventCursor, EventCursorItem, EventEntry, RetentionClass,
    SampleCursor, SampleCursorItem, SegmentCursor, SegmentCursorItem, SegmentEntry, Trunk,
    TrunkConfig, TrunkLimits, TrunkWriter,
};
