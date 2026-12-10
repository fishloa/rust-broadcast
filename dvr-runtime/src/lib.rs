//! A sans-IO DVR archive for a live origin, and the one owner of its on-disk
//! format: one directory per archive, one *period* per media file
//! (`pN.ts` or `pN.m4s`) indexed by a standard HLS Media Playlist
//! (RFC 8216 and RFC 8216bis, `PLAYLIST-TYPE:EVENT`, one `EXT-X-BYTERANGE`
//! record appended per segment). [`ArchiveWriter`] turns the segments a
//! `media_plane::Trunk` publishes into an ordered [`Plan`] of storage
//! operations and commits its own state only when the host reports the plan
//! done, rolling periods on a sequence gap, the target duration, the byte
//! budget, the playlist size, an init change, the period duration or a
//! programme change (from the DVB EIT, through `dvb-si`). [`read`] parses a
//! period back and plans catch-up over the archive plus the live tail;
//! [`recover`] rebuilds an fMP4 period's index from its box headers.
//!
//! The core reads no clock, starts no thread and does no I/O: the host
//! supplies every instant and executes every operation, and every limit and
//! retry count is the caller's ([`ArchiveConfig`], [`RetentionLimits`]). The
//! `fs` feature adds the blocking `std::fs` adapter: a recorder, its lock and
//! handover, retention, and a reader with a bounded playlist cache. An archive
//! that cannot be read is a typed error, never an empty one. Playlist lines
//! are rendered and parsed by `broadcast-hls`; `multimux` builds its DVR and
//! catch-up routes on this crate.
//!
//! # Quickstart
//!
//! Record three TS segments into one period with an in-memory store, close
//! it, and read the playlist back:
//!
//! ```
//! # #[cfg(feature = "fs")] {
//! use std::collections::BTreeMap;
//! use std::num::NonZeroUsize;
//! use std::time::Duration;
//!
//! use broadcast_core::stage::Instant;
//! use bytes::Bytes;
//! use dvr_runtime::read::parse_period_playlist;
//! use dvr_runtime::writer::{PlanOutcome, Step, StoreOp};
//! use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveWriter, PeriodNum, RetentionLimits};
//! use media_plane::ids::SegmentSeq;
//! use media_plane::trunk::{SegmentCursorItem, SegmentEntry};
//!
//! let config = ArchiveConfig::for_profile(broadcast_core::Profile::Headend, ArchiveContainer::Ts, Duration::from_secs(2)).with_retention(RetentionLimits::unlimited().with_periods(NonZeroUsize::new(8).unwrap())).with_store_retries(3).with_max_queued_inits(NonZeroUsize::new(4).unwrap()).with_max_playlist_bytes(4 << 20)
//! .with_period_duration(Some(Duration::from_secs(3600)));
//! let mut writer = ArchiveWriter::new(config).unwrap();
//! let mut playlist = String::new();
//! let mut media = Vec::new();
//! let mut run = |writer: &mut ArchiveWriter, step: Step| {
//!     let Step::Execute(plan) = step else { return };
//!     for op in &plan.ops {
//!         match op {
//!             StoreOp::CreatePlaylist { text, .. } | StoreOp::AppendPlaylist { text, .. } => {
//!                 playlist.push_str(text)
//!             }
//!             StoreOp::AppendData { bytes, .. } => media.extend_from_slice(bytes),
//!             _ => {}
//!         }
//!     }
//!     writer.complete(plan.id, PlanOutcome::Done).unwrap();
//! };
//!
//! for seq in 1..=3u32 {
//!     let now = Instant::from_nanos(u64::from(seq) * 2_000_000_000);
//!     let segment = SegmentEntry::new(
//!         Bytes::from(vec![0x47; 188]),
//!         SegmentSeq::new(seq),
//!         Duration::from_secs(2),
//!         now,
//!         false,
//!     );
//!     let step = writer.on_item(now, None, &SegmentCursorItem::Segment(segment)).unwrap();
//!     run(&mut writer, step);
//! }
//! let step = writer.on_close().unwrap();
//! run(&mut writer, step);
//!
//! let limits = broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_playlist_bytes(4 << 20)
//!     .with_max_segments(1_000_000)
//!     .with_max_segment_bytes(64 << 20);
//! let period =
//!     parse_period_playlist(PeriodNum::new(0), ArchiveContainer::Ts, playlist.as_bytes(), &limits)
//!         .unwrap();
//! assert_eq!(period.segments.len(), 3);
//! assert!(period.closed);
//! assert_eq!(media.len(), 3 * 188);
//! # }
//! ```
//!
//! # How do I...
//!
//! - Drive the writer with storage of my own: [`ArchiveWriter`],
//!   [`writer::StoreOp`], [`ArchiveWriter::complete`],
//!   `examples/plan_in_memory.rs`.
//! - See why a period rolled: [`writer::WriterEvent::PeriodOpened`],
//!   [`writer::RollReason`], `examples/plan_in_memory.rs`.
//! - Read a period back: [`read::parse_period_playlist`],
//!   `examples/plan_in_memory.rs`.
//! - Plan catch-up over the archive and the live tail: [`read::merge`],
//!   [`read::LiveSegment`], [`read::window`], `examples/plan_in_memory.rs`.
//! - Record a live trunk to disk: [`fs::FsRecorder`] (feature `fs`),
//!   `examples/record_ts_file.rs`.
//! - Mark programme boundaries from the DVB EIT:
//!   [`ArchiveConfig::with_programme_service`], [`ProgrammeService`],
//!   [`fs::FsRecorder::feed`], `examples/list_programmes.rs`.
//! - Serve segments out of an archive: [`fs::FsArchive`] (feature `fs`); no
//!   example yet.
//! - Hand an archive from one recorder run to the next: [`fs::RecorderSlot`],
//!   [`lifecycle`]; no example yet.
//! - Prune an archive nobody records any more: [`fs::enforce_retention`]; no
//!   example yet.
//! - Rebuild a lost fMP4 period index: [`recover::Fmp4Scan`]; no example yet.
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
//! The presets: `RetentionLimits` and `fs::CacheLimits`. A preset delivers a damaged unit flagged; dropping it
//! is the caller's opt-in.
//!
//! # Modules
//!
//! Writing (feature `fs`): [`writer`] (the plan-returning state machine),
//! [`feed`] (what the ingest side queues for a recorder: fMP4 inits and EIT
//! bytes), [`format`](mod@format) (the vendor tags and the programme
//! `EXT-X-DATERANGE`). Always available: [`layout`] (file and directory names).
//!
//! Reading (feature `fs`): [`read`] (period playlists, catch-up planning and
//! rendering). Always available: [`recover`] (fMP4 period rescan).
//!
//! On disk (feature `fs`): [`fs`] (recorder, slot, retention, archive
//! reader), [`lifecycle`] (what a recorder fault or handover means, as typed
//! events).
//!
//! # Feature flags
//!
//! - `fs`: [`fs::FsRecorder`], [`fs::RecorderSlot`], [`fs::enforce_retention`]
//!   and [`fs::FsArchive`], all blocking, the [`lifecycle`] module, and the
//!   `media-plane` Trunk vocabulary used by [`writer`], [`feed`], [`mod@format`]
//!   and [`read`]. Without it the archive keeps its own segment sequence
//!   number and depends on neither `media-plane` nor `transmux`.
//!
//! The core is `std` but has no
//! async, tokio, tracing, metrics or serde.
//!
//! # Spec citations
//!
//! RFC 8216 and RFC 8216bis §4.1, §4.2, §4.4.4, §4.4.5 and §6.3.1
//! (`private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`);
//! ETSI EN 300 468 §5.2.4 (EIT present/following), decoded by `dvb-si`.
//!
//! # The archive format
//!
//! One directory per archive, one *period* per media file:
//!
//! ```text
//! <archive_root>/<archive_name>/
//!   pN.m4s | pN.ts   period media file (N = period number, decimal, no padding)
//!   pN.m3u8          period playlist (the index)
//!   .pN.m3u8.tmp     transient, during playlist creation only
//! ```
//!
//! The playlist is a standard HLS Media Playlist (RFC 8216 / RFC 8216bis):
//! `PLAYLIST-TYPE:EVENT`, one segment record appended at a time, closed with
//! `#EXT-X-ENDLIST`. Every segment is an `EXT-X-BYTERANGE` into the period's
//! single media file, so a raw `pN.m4s`/`pN.ts` is playable on its own (the
//! fMP4 init is the file's head). Two vendor tags carry what a standard
//! playlist cannot:
//!
//! * `#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=2,CONTAINER=FMP4|TS,PERIOD=<N>,DISCONTINUITIES=<count>`
//!   (playlist level) marks the file as an archive period and names its
//!   format version, container and period number.
//! * `#EXT-X-RUSTBROADCAST-TIMING:SEQ=<s>,DTS=<t>,DUR=<d>,TIMESCALE=<ts>`
//!   (segment scoped) carries the exact Trunk timeline values, because
//!   `#EXTINF` is a rounded decimal and catch-up needs the sequence, the
//!   start and the duration it was written with.
//!
//! Both are built and read by `broadcast-hls` ([`broadcast_hls::CustomTag`]),
//! as is every other line of the playlist; this crate never assembles tag
//! text by hand. RFC 8216bis §4.1 makes every `#EXT` line a tag and §6.3.1
//! requires clients to ignore unknown tags, which is why a standard player
//! skips both.
//!
//! Programme identity is an `EXT-X-DATERANGE` (RFC 8216bis §4.4.5.1) with
//! `CLASS="io.github.fishloa.rust-broadcast.programme"` and the `X-DVB-*`
//! client attributes, so one recording period can be found by programme.
//!
//! # Append-only and crash-safe
//!
//! There is no seek-and-overwrite anywhere. A period's header is written
//! once (temp file, `sync_all`, rename, directory `sync_all`); each segment
//! record is one append of the lines `broadcast-hls` renders; the close is
//! one appended `#EXT-X-ENDLIST`. A crash can therefore only leave a torn
//! line at the end of the playlist, which [`read::parse_period_playlist`]
//! cuts away and reports as `torn_bytes`/`torn_records`; every complete
//! record before it is read intact.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
#![cfg_attr(doctest, doc = include_str!("../README.md"))]

use broadcast_core::range::ByteRange;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

pub use ids::SegmentSeq;

/// The byte range at `offset` for `length` bytes, or `None` for a zero length:
/// an archive never records an empty range.
pub(crate) fn span(offset: u64, length: u64) -> Option<ByteRange> {
    (length > 0).then(|| ByteRange::new(offset, length))
}

pub mod ids;
pub mod layout;
pub mod recover;

#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod feed;
#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod format;
#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod read;
#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod writer;

#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod fs;

#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub mod lifecycle;

#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub use feed::{ProgrammeLatch, RecorderFeed};
#[cfg(feature = "fs")]
#[cfg_attr(docsrs, doc(cfg(feature = "fs")))]
pub use writer::{
    ArchiveWriter, InitGeneration, Plan, PlanId, PlanOutcome, RollReason, Step, StoreFailure,
    StoreOp, WriterCounters, WriterEvent,
};

/// The longest accepted [`ArchiveName`], in bytes — one filesystem path
/// component.
pub const MAX_ARCHIVE_NAME_LEN: usize = 255;

/// A validated archive directory name: a single, safe path component.
///
/// The rules are the ones the archive always applied at the point the name
/// becomes a path: non-empty, not `.` or `..`, no `..` component, no path
/// separator (either platform's), no NUL byte, and at most
/// [`MAX_ARCHIVE_NAME_LEN`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ArchiveName(String);

impl ArchiveName {
    /// Validate `name`.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] naming which rule it broke.
    pub fn new(name: &str) -> Result<Self, ConfigError> {
        if name.is_empty() {
            return Err(ConfigError::EmptyName);
        }
        if name == "." || name == ".." || name.contains("..") {
            return Err(ConfigError::TraversalName);
        }
        if name.len() > MAX_ARCHIVE_NAME_LEN {
            return Err(ConfigError::NameTooLong {
                len: name.len(),
                max: MAX_ARCHIVE_NAME_LEN,
            });
        }
        const FORBIDDEN: [char; 3] = ['/', '\\', '\u{0}'];
        if name
            .chars()
            .any(|c| FORBIDDEN.contains(&c) || c == std::path::MAIN_SEPARATOR)
        {
            return Err(ConfigError::SeparatorInName);
        }
        Ok(Self(name.to_owned()))
    }

    /// The name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ArchiveName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ArchiveName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The container a period's media file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ArchiveContainer {
    /// Fragmented MP4: the period's one init first, then its segments.
    Fmp4,
    /// MPEG-2 TS: the segments' own packets, concatenated.
    Ts,
}

impl ArchiveContainer {
    /// The marker tag's `CONTAINER` token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Fmp4 => "FMP4",
            Self::Ts => "TS",
        }
    }

    /// The period media file's extension, including the dot.
    #[must_use]
    pub fn ext(&self) -> &'static str {
        match self {
            Self::Fmp4 => ".m4s",
            Self::Ts => ".ts",
        }
    }
}

broadcast_core::impl_spec_display!(ArchiveContainer);

/// A period's own number: the `N` in `pN.m4s`/`pN.m3u8`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub struct PeriodNum(u32);

impl PeriodNum {
    /// The period numbered `value`.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The number itself.
    #[must_use]
    pub const fn value(self) -> u32 {
        self.0
    }

    /// The next period's number, or `None` when the `u32` range is exhausted.
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

impl std::fmt::Display for PeriodNum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

/// Embedded: a few closed periods on a small device. Provisional until measured (#4834): an archive write would exercise it.
const RETENTION_PERIODS_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(8) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: about thirty seconds of periods.
const RETENTION_PERIODS_DEVICE: NonZeroUsize = match NonZeroUsize::new(16) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: a few hours of closed periods.
const RETENTION_PERIODS_SERVER: NonZeroUsize = match NonZeroUsize::new(64) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: a full DVR window.
const RETENTION_PERIODS_HEADEND: NonZeroUsize = match NonZeroUsize::new(256) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// Embedded: a small archive on a 32-bit device. Provisional until measured (#4834): an archive write would exercise it.
const RETENTION_BYTES_EMBEDDED: NonZeroU64 = match NonZeroU64::new(512 << 20) {
    Some(n) => n,
    None => NonZeroU64::MIN,
};
/// Device: a playback device's archive.
const RETENTION_BYTES_DEVICE: NonZeroU64 = match NonZeroU64::new(4 << 30) {
    Some(n) => n,
    None => NonZeroU64::MIN,
};
/// Server: a several-program archive.
const RETENTION_BYTES_SERVER: NonZeroU64 = match NonZeroU64::new(64 << 30) {
    Some(n) => n,
    None => NonZeroU64::MIN,
};
/// Headend: a whole multiplex's DVR.
const RETENTION_BYTES_HEADEND: NonZeroU64 = match NonZeroU64::new(512 << 30) {
    Some(n) => n,
    None => NonZeroU64::MIN,
};

/// One axis of whole-period retention: a finite cap, or the explicit choice not
/// to enforce that axis. `Unlimited` is a caller's decision, not an absent value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RetentionCap<T> {
    /// Keep at most this much.
    Limited(T),
    /// Do not bound this axis.
    Unlimited,
}

/// Whole-period retention bounds. Both axes are explicit: the caller chooses a
/// finite cap or [`RetentionCap::Unlimited`], and at least one axis must be
/// limited for the archive to have a bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RetentionLimits {
    /// Closed periods kept.
    pub periods: RetentionCap<NonZeroUsize>,
    /// Total bytes across the media files.
    pub bytes: RetentionCap<NonZeroU64>,
}

impl RetentionLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            periods: RetentionCap::Limited(profile.select(
                RETENTION_PERIODS_EMBEDDED,
                RETENTION_PERIODS_DEVICE,
                RETENTION_PERIODS_SERVER,
                RETENTION_PERIODS_HEADEND,
            )),
            bytes: RetentionCap::Limited(profile.select(
                RETENTION_BYTES_EMBEDDED,
                RETENTION_BYTES_DEVICE,
                RETENTION_BYTES_SERVER,
                RETENTION_BYTES_HEADEND,
            )),
        }
    }

    /// Bounds with both axes unlimited: add one with [`Self::with_periods`] or [`Self::with_bytes`].
    #[must_use]
    pub const fn unlimited() -> Self {
        Self {
            periods: RetentionCap::Unlimited,
            bytes: RetentionCap::Unlimited,
        }
    }

    /// Keep at most `periods` closed periods.
    #[must_use]
    pub const fn with_periods(mut self, periods: NonZeroUsize) -> Self {
        self.periods = RetentionCap::Limited(periods);
        self
    }

    /// Keep at most `bytes` bytes across the media files.
    #[must_use]
    pub const fn with_bytes(mut self, bytes: NonZeroU64) -> Self {
        self.bytes = RetentionCap::Limited(bytes);
        self
    }

    /// Whether either axis is limited.
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self.periods, RetentionCap::Limited(_))
            || matches!(self.bytes, RetentionCap::Limited(_))
    }

    /// The most bytes one period's media file may hold: `bytes / (periods +
    /// 1)`, at least one. The `+ 1` reserves room for the open period, so
    /// `periods` closed periods plus the one being written fit inside the
    /// cap; with `periods` unlimited this is the whole cap.
    #[must_use]
    pub fn per_period_byte_budget(&self) -> Option<NonZeroU64> {
        let RetentionCap::Limited(bytes) = self.bytes else {
            return None;
        };
        let periods = match self.periods {
            RetentionCap::Limited(n) => n.get(),
            RetentionCap::Unlimited => 0,
        };
        let divisor = u64::try_from(periods).unwrap_or(u64::MAX).saturating_add(1);
        let budget = (bytes.get() / divisor.max(1)).max(1);
        NonZeroU64::new(budget)
    }
}

/// The service whose EIT present/following event marks programme boundaries,
/// and the bounds of the section demux and resynchroniser that follow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProgrammeService {
    /// The service's `service_id`.
    pub service_id: u16,
    /// Programme changes held for the caller before the oldest is dropped.
    pub change_queue_cap: NonZeroUsize,
    /// Distinct section-gate keys the EIT demux keeps.
    pub section_gate_capacity: NonZeroUsize,
    /// How the raw TS fed to the tracker is resynchronised.
    pub resync: mpeg_ts::resync::ResyncConfig,
}

impl ProgrammeService {
    /// Track `service_id` with the caller's queue, gate and resync bounds.
    #[must_use]
    pub const fn new(
        service_id: u16,
        change_queue_cap: NonZeroUsize,
        section_gate_capacity: NonZeroUsize,
        resync: mpeg_ts::resync::ResyncConfig,
    ) -> Self {
        Self {
            service_id,
            change_queue_cap,
            section_gate_capacity,
            resync,
        }
    }
}

/// Per-archive configuration: what the writer needs to know about the route's
/// container, segmenter and retention policy.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArchiveConfig {
    /// The period media file's container.
    pub container: ArchiveContainer,
    /// The route segmenter's target duration, which becomes the playlist's
    /// (rounded-up) `EXT-X-TARGETDURATION`.
    pub target_duration: Duration,
    /// Roll the period once it has been open this long; `None` never rolls on
    /// time.
    pub period_duration: Option<Duration>,
    /// Whole-period retention.
    pub retention: RetentionLimits,
    /// What the pinning cursor does when the live ring wants to evict a
    /// segment it has not consumed yet.
    #[cfg(feature = "fs")]
    pub overrun: media_plane::trunk::ArchiveOverrun,
    /// Added to a segment's Trunk sequence number to get its archive sequence
    /// number. A restarted run must set it so its numbers exceed the archive's
    /// highest (`FsArchive::seq_floor`), or its segments collide with archived
    /// ones and are hidden from the scan as `SeqConflict`s.
    pub seq_offset: u64,
    /// How many segments flagged discontinuous the archive already holds,
    /// evicted periods included (`FsArchive::discontinuity_total`). A restarted
    /// run sets it so the count each new period's marker records, and so the
    /// catch-up playlist's Discontinuity Sequence Number, keeps increasing.
    pub discontinuity_base: u64,
    /// The service whose EIT present/following event marks programme
    /// boundaries. When set, the host must supply wall time with every
    /// segment (an `EXT-X-DATERANGE` requires a
    /// `EXT-X-PROGRAM-DATE-TIME`).
    pub programme_service: Option<ProgrammeService>,
    /// How many times the `fs` recorder retries one segment whose store
    /// failed before it drops it as a counted gap.
    pub store_retries: u8,
    /// How many fMP4 init generations the recorder's feed keeps queued while
    /// the recorder is not polling; the oldest beyond it are dropped and
    /// reported as [`WriterEvent::InitsDropped`].
    pub max_queued_inits: NonZeroUsize,
    /// The most bytes one period's playlist may reach: the writer rolls the
    /// period before an appended record would pass it, and a reader refuses a
    /// longer file.
    pub max_playlist_bytes: usize,
}

/// Every profile: a failed segment store is retried 3 times before it is
/// dropped as a counted gap; a retry count costs no memory.
const ARCHIVE_STORE_RETRIES: u8 = 3;
/// Every profile: 64 fMP4 init generations queued while the recorder is not
/// polling; an init generation is a few kilobytes.
const ARCHIVE_MAX_QUEUED_INITS: NonZeroUsize = match NonZeroUsize::new(64) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Every profile: a period's playlist stops at 4 MiB, the size the reader
/// accepts on every deployment.
const ARCHIVE_MAX_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;

impl ArchiveConfig {
    /// The [`broadcast_core::Profile`] preset for an archive of `container`
    /// segments with `target_duration`: the profile's [`RetentionLimits`],
    /// `None` period duration, no programme tracking, and the documented
    /// constants of this module for the store retries, the init queue and the
    /// playlist size. Each is replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(
        profile: broadcast_core::Profile,
        container: ArchiveContainer,
        target_duration: Duration,
    ) -> Self {
        Self::new(
            container,
            target_duration,
            RetentionLimits::for_profile(profile),
            ARCHIVE_STORE_RETRIES,
            ARCHIVE_MAX_QUEUED_INITS,
            ARCHIVE_MAX_PLAYLIST_BYTES,
        )
    }

    /// Set [`Self::retention`].
    #[must_use]
    pub fn with_retention(mut self, retention: RetentionLimits) -> Self {
        self.retention = retention;
        self
    }

    /// Set [`Self::store_retries`].
    #[must_use]
    pub fn with_store_retries(mut self, store_retries: u8) -> Self {
        self.store_retries = store_retries;
        self
    }

    /// Set [`Self::max_queued_inits`].
    #[must_use]
    pub fn with_max_queued_inits(mut self, max_queued_inits: NonZeroUsize) -> Self {
        self.max_queued_inits = max_queued_inits;
        self
    }

    /// Set [`Self::max_playlist_bytes`].
    #[must_use]
    pub fn with_max_playlist_bytes(mut self, max_playlist_bytes: usize) -> Self {
        self.max_playlist_bytes = max_playlist_bytes;
        self
    }

    /// A configuration with `None` period duration and no programme tracking,
    /// retrying a failed segment store `store_retries` times and keeping at
    /// most `max_queued_inits` init generations queued, rolling a period
    /// before its playlist passes `max_playlist_bytes`.
    #[must_use]
    pub(crate) fn new(
        container: ArchiveContainer,
        target_duration: Duration,
        retention: RetentionLimits,
        store_retries: u8,
        max_queued_inits: NonZeroUsize,
        max_playlist_bytes: usize,
    ) -> Self {
        Self {
            container,
            target_duration,
            period_duration: None,
            retention,
            #[cfg(feature = "fs")]
            overrun: media_plane::trunk::ArchiveOverrun::Gap,
            seq_offset: 0,
            discontinuity_base: 0,
            programme_service: None,
            store_retries,
            max_queued_inits,
            max_playlist_bytes,
        }
    }

    /// Set [`Self::period_duration`].
    #[must_use]
    pub fn with_period_duration(mut self, duration: Option<Duration>) -> Self {
        self.period_duration = duration;
        self
    }

    /// Set [`Self::overrun`].
    #[cfg(feature = "fs")]
    #[must_use]
    pub fn with_overrun(mut self, overrun: media_plane::trunk::ArchiveOverrun) -> Self {
        self.overrun = overrun;
        self
    }

    /// Set [`Self::seq_offset`].
    #[must_use]
    pub fn with_seq_offset(mut self, offset: u64) -> Self {
        self.seq_offset = offset;
        self
    }

    /// Set [`Self::discontinuity_base`].
    #[must_use]
    pub fn with_discontinuity_base(mut self, base: u64) -> Self {
        self.discontinuity_base = base;
        self
    }

    /// Opt into programme alignment for `service`.
    #[must_use]
    pub fn with_programme_service(mut self, service: ProgrammeService) -> Self {
        self.programme_service = Some(service);
        self
    }

    /// Validate the config.
    ///
    /// # Errors
    ///
    /// [`ConfigError::NoRetention`] with neither retention axis,
    /// [`ConfigError::UnboundedPeriod`] when nothing can ever roll the
    /// period or bound it, [`ConfigError::ZeroTargetDuration`] for a zero
    /// target duration, [`ConfigError::ZeroMaxPlaylistBytes`] for a zero playlist bound.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.retention.is_active() {
            return Err(ConfigError::NoRetention);
        }
        if self.target_duration.is_zero() {
            return Err(ConfigError::ZeroTargetDuration);
        }
        if self.max_playlist_bytes == 0 {
            return Err(ConfigError::ZeroMaxPlaylistBytes);
        }
        if self.period_duration.is_none()
            && self.programme_service.is_none()
            && matches!(self.retention.bytes, RetentionCap::Unlimited)
        {
            return Err(ConfigError::UnboundedPeriod);
        }
        Ok(())
    }
}

/// A configuration value the chosen policy cannot accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// The archive name is empty.
    #[error("archive name must not be empty")]
    EmptyName,
    /// The archive name is `.`, `..` or contains a `..` component.
    #[error("archive name is a path-traversal component")]
    TraversalName,
    /// The archive name is longer than [`MAX_ARCHIVE_NAME_LEN`].
    #[error("archive name is {len} bytes, over the {max} limit")]
    #[non_exhaustive]
    NameTooLong {
        /// The name's byte length.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The archive name contains a path separator or a NUL byte.
    #[error("archive name contains a path separator or NUL byte")]
    SeparatorInName,
    /// Neither retention axis is set.
    #[error("at least one retention limit must be set (unbounded growth would fill the disk)")]
    NoRetention,
    /// Nothing can ever roll or bound the period.
    #[error(
        "period_duration is unset, no programme boundary can roll, and retention_bytes is unset (the open period would grow without bound)"
    )]
    UnboundedPeriod,
    /// The target duration is zero.
    #[error("target_duration must be greater than zero")]
    ZeroTargetDuration,
    /// The playlist byte bound is zero: no record fits, so every segment would open a new period.
    #[error("max_playlist_bytes must be greater than zero")]
    ZeroMaxPlaylistBytes,
}

/// A write or seed failure the writer itself detected.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum ArchiveError {
    /// The configuration is invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// A plan is still outstanding; finish it with
    /// [`ArchiveWriter::complete`] first.
    #[error("a plan is still outstanding")]
    PlanPending,
    /// The plan id was not the outstanding plan's.
    #[cfg(feature = "fs")]
    #[error("unknown plan {id}")]
    #[non_exhaustive]
    UnknownPlan {
        /// The id the host reported.
        id: PlanId,
    },
    /// A segment's archive sequence number does not fit the `u32` range.
    #[error("segment {trunk_seq} + offset {offset} overflows the archive's u32 sequence range")]
    #[non_exhaustive]
    SeqOverflow {
        /// The Trunk's own sequence number.
        trunk_seq: SegmentSeq,
        /// The configured offset.
        offset: u64,
    },
    /// A segment's duration does not fit `u64` ticks at the playlist's
    /// timescale.
    #[error("segment {seq}'s duration does not fit u64 ticks")]
    #[non_exhaustive]
    DurationOverflow {
        /// The Trunk's sequence number.
        seq: SegmentSeq,
    },
    /// The archive's period numbers are exhausted (`u32::MAX` is taken).
    #[error("archive period numbers are exhausted")]
    PeriodNumbersExhausted,
    /// A segment with no bytes cannot be referenced by an `EXT-X-BYTERANGE`.
    #[error("segment {seq} carries no bytes")]
    #[non_exhaustive]
    EmptySegment {
        /// The Trunk's sequence number.
        seq: SegmentSeq,
    },
    /// The configuration tracks programmes but the caller supplied no wall
    /// time for this segment.
    #[error("programme tracking requires a wall-clock time for every segment")]
    WallClockRequired,
    /// `broadcast-hls` rejected a rendered line.
    #[error(transparent)]
    Render(#[from] broadcast_hls::Error),
}

#[cfg(test)]
mod retention_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let server = RetentionLimits::for_profile(Profile::Server);
        assert_eq!(
            server.periods,
            RetentionCap::Limited(std::num::NonZeroUsize::new(64).expect("nonzero"))
        );
        assert_eq!(
            server.bytes,
            RetentionCap::Limited(
                std::num::NonZeroU64::new(64 * 1024 * 1024 * 1024).expect("nonzero")
            )
        );
        let headend = RetentionLimits::for_profile(Profile::Headend);
        assert_eq!(
            headend.periods,
            RetentionCap::Limited(std::num::NonZeroUsize::new(256).expect("nonzero"))
        );
        assert_eq!(
            headend.bytes,
            RetentionCap::Limited(
                std::num::NonZeroU64::new(512 * 1024 * 1024 * 1024).expect("nonzero")
            )
        );
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let l = RetentionLimits::for_profile(p);
            let RetentionCap::Limited(periods) = l.periods else {
                panic!("preset must not be unlimited");
            };
            let RetentionCap::Limited(bytes) = l.bytes else {
                panic!("preset must not be unlimited");
            };
            (periods.get(), bytes.get())
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1)
        );
    }
}
