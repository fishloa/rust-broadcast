//! Per-route DVR configuration. The archive itself (its on-disk format, the
//! writer's roll and retention decisions, and catch-up read planning) is
//! [`dvr_runtime`]'s; this module only turns an operator's [`DvrConfig`] into
//! a [`dvr_runtime::ArchiveConfig`] and names the archive of a route.
//!
//! # On-disk layout
//!
//! Every program of a route records into its own archive, and each archive
//! holds exactly one service, chosen by service, never by the program's
//! position in the stream. The default archive `<archive_root>/<route_name>/`
//! holds:
//!
//! - on a non-TS source (no `program_number`), its single program;
//! - on a TS input with `dvb_service_id` set, only the program whose
//!   `program_number` is that service id, wherever it sits in the PAT;
//! - on a TS input without `dvb_service_id`, its program only while the
//!   input carries exactly one program. Once the route has announced more
//!   than one (or found per-program archives on disk at start), every
//!   numbered program records into its own archive, the one that was in
//!   the default archive included (its earlier recording stays there),
//!   from its next archive poll. Set `dvb_service_id` on an MPTS input to
//!   choose the service the default catch-up URL (no `program` parameter)
//!   serves.
//!
//! Every other program records into the sibling
//! `<archive_root>/<route_name>@<program_number>/`, its MPEG-2
//! `program_number` (the DVB `service_id`) in canonical decimal
//! (`news@1538`). A non-default program with no `program_number` is not
//! recorded. A route name never contains `@`
//! (`crate::config::Route::validate_standalone`), so a program archive can
//! never be another route's archive, and a route with DVR enabled is at most
//! [`MAX_DVR_ROUTE_NAME_LEN`] bytes so every program's archive name is a
//! valid [`ArchiveName`]. Each program archive has its own lock, its own
//! sequence floor and its own retention: the route's `retention_periods` and
//! `retention_bytes` apply to each program archive separately, so a route's
//! disk use is bounded by its number of programs times `retention_bytes`.
//!
//! An archive directory holds one media file (`pN.m4s` or `pN.ts`)
//! and one HLS media playlist (`pN.m3u8`) per period: the playlist indexes the
//! media file with `EXT-X-BYTERANGE`, carries the exact Trunk timing of each
//! segment in a vendor tag, and marks programme boundaries with
//! `EXT-X-DATERANGE`. See the `dvr-runtime` crate documentation for the
//! format. Archives written by multimux 0.20 and earlier (`pN.idx` JSON
//! sidecars) are not readable.
//!
//! # Period lifecycle
//!
//! A new period starts when recording starts, when the open period has been
//! open for `period_duration_secs`, when the fMP4 init changes, when the
//! tracked service's EIT present event changes (`dvb_service_id`; see
//! [`DvrConfig::dvb_service_id`] for which service each program tracks), when the
//! byte budget of `retention_bytes` would be exceeded, and on a sequence gap.
//! The time-based period stays the hard cap even with `dvb_service_id` set,
//! so an EPG that never signals a transition cannot produce an unbounded
//! recording.
//!
//! # Retention
//!
//! Whole periods: `retention_periods` keeps at most that many closed
//! periods, `retention_bytes` at most that many bytes across every period
//! (the open one included). The playlist of an evicted period is removed
//! before its media file.
//!
//! # An archive that cannot be read
//!
//! A route numbers its segments above everything its archives hold, so it
//! reads them when it starts. When one cannot be read (a disk fault, wrong
//! permissions, a damaged newest playlist whose last number cannot be
//! rebuilt, a newer format) the program it belongs to is served live and
//! **not recorded**; the route's other programs are recorded, and no other
//! route is affected. When the archive root cannot be listed, no program of
//! the route is recorded. The archive is left as it is: not pruned, not
//! restarted from zero. The state is logged as an error, and shown by
//! `multimux_dvr_archive_unreadable{route}`, by `recording_error` in the admin
//! API's route status (which names each archive, `<route>@<program_number>`)
//! and by the body of `/readyz` (whose status follows live serving alone). An
//! archive of a program the input no longer carries is reported too. The
//! archives are read again between `lock_retry_first_ms` and
//! `lock_retry_max_ms` apart; once one that a program waits for can be, the
//! source is opened again (viewers of the whole route see one discontinuity)
//! and the recording starts above it. Meanwhile catch-up serves what can be
//! read of the archive, without the live tail.
//!
//! A recorder that cannot be created while the route runs (a directory that
//! cannot be created, locked or listed) is the same state for its program:
//! shown by `multimux_dvr_recorder_uncreatable{route}`, `recording_error` and
//! `/readyz`, tried again at the same pace, and recorded above what the
//! archive holds by then.
//!
//! # `ArchiveOverrun` in operator terms
//!
//! The per-route `overrun` field (default: `"gap"`) surfaces the three-way
//! trade from [`media_plane::trunk::ArchiveOverrun`]:
//!
//! - **`"gap"`** (default): when the live ring evicts a segment the recorder
//!   has not yet consumed, the recording gets a hole (the next segment opens
//!   a new period). The archive is incomplete but live ingest is unaffected.
//! - **`"stall"`**: the recorder applies back-pressure: segment publication
//!   blocks until the recorder consumes far enough. The archive is lossless,
//!   but a slow disk can stall live output for every viewer. A pin
//!   force-expired by the safety valve re-arms at the live edge and the
//!   segments produced meanwhile are lost (`multimux_dvr_pin_rearmed_total`).
//! - **`"terminate"`**: drop the recorder's pin when the live ring overruns;
//!   recording stops and the files already written are kept.
//!
//! # Recording does not perturb live serving
//!
//! The recorder drains its own pinning `SegmentCursor`, reading the same
//! `SegmentEntry` values every other cursor reads, and runs on the blocking
//! pool, never under a lock the live path needs.

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

use dvr_runtime::fs::FamilyError;
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveName, ConfigError, RetentionLimits};
use media_plane::trunk::ArchiveOverrun;
use serde::Deserialize;
use transmux::Container;

use crate::error::{ConfigField, MultimuxError};

/// Programme changes held per route before the oldest is dropped: this
/// server's bound, the value the library used to impose.
const PROGRAMME_CHANGE_QUEUE_CAP: NonZeroUsize = match NonZeroUsize::new(16) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// Distinct section-gate keys the programme-tracking EIT demux keeps: this
/// server's bound, the value the library used to impose.
const PROGRAMME_GATE_CAPACITY: NonZeroUsize = match NonZeroUsize::new(65_536) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// How the programme-tracking feed locks onto a raw TS stream: five sync
/// bytes at a 188-, 192- or 204-byte stride.
const PROGRAMME_RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

/// The archive name of a route, or of one of its programs (see
/// [the module docs](self#on-disk-layout)): `dvr_runtime::layout`'s
/// [`ProgramArchive`], the one owner of the on-disk naming.
pub(crate) use dvr_runtime::layout::ProgramArchive;

/// The longest name of a route with DVR enabled: every program archive name
/// (`<route>@<program_number>`) must still be a valid [`ArchiveName`].
pub const MAX_DVR_ROUTE_NAME_LEN: usize = dvr_runtime::layout::MAX_ROUTE_NAME_LEN;

/// Which archive of its route a program records into, chosen by service and
/// never by the program's position in the stream:
///
/// - no `program_number` (a non-TS source): the default archive for the
///   route's single program, none (not recorded) for any other;
/// - `dvb_service_id` set: the default archive only for the program whose
///   `program_number` it is, `<route>@<program_number>` for every other;
/// - otherwise the default archive while the input carries one program
///   (`multi_program` false), `<route>@<program_number>` once it has
///   announced more than one.
///
/// See [the module docs](self#on-disk-layout).
pub(crate) fn program_archive(
    program: media_plane::ProgramId,
    program_number: Option<u16>,
    dvb_service_id: Option<u16>,
    multi_program: bool,
) -> Option<ProgramArchive> {
    let Some(program_number) = program_number else {
        return (program == crate::route::SPTS_PROGRAM_ID).then_some(ProgramArchive::Default);
    };
    Some(ProgramArchive::select(
        program_number,
        dvb_service_id,
        multi_program,
    ))
}

/// The archived sequence floor of each program archive of a route; a program
/// without an archive is absent.
pub(crate) type ArchiveFloors = BTreeMap<ProgramArchive, u32>;

/// `a` raised, per program, to `b`.
pub(crate) fn merge_floors(mut a: ArchiveFloors, b: &ArchiveFloors) -> ArchiveFloors {
    for (program, floor) in b {
        let entry = a.entry(*program).or_default();
        *entry = (*entry).max(*floor);
    }
    a
}

/// Default period duration in seconds: **3 hours** (10800 s).
///
/// Covers a feature film in a single period. Retention quantises to the
/// period and a truncation costs up to one period; an operator can choose
/// otherwise via `period_duration_secs`.
const DEFAULT_PERIOD_DURATION_SECS: u64 = 10800;

/// Default [`DvrConfig::store_retries`]: a segment whose store failed is
/// retried three times before it is dropped as a counted gap.
pub const DEFAULT_STORE_RETRIES: u8 = 3;

/// Default [`DvrConfig::index_cache_entries`].
pub const DEFAULT_INDEX_CACHE_ENTRIES: usize = 4096;

/// Default [`DvrConfig::index_cache_segments`].
pub const DEFAULT_INDEX_CACHE_SEGMENTS: usize = 65_536;

/// The most segments an archived period playlist may list when read back.
const DEFAULT_MAX_PLAYLIST_SEGMENTS: usize = 1_000_000;

/// Default [`DvrConfig::max_playlist_bytes`]: 4 MiB.
pub const DEFAULT_MAX_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;

/// Default [`DvrConfig::lock_retry_first_ms`]: 250 ms.
pub const DEFAULT_LOCK_RETRY_FIRST_MS: u64 = 250;

/// Default [`DvrConfig::lock_retry_max_ms`]: 30 s.
pub const DEFAULT_LOCK_RETRY_MAX_MS: u64 = 30_000;

/// Default [`DvrConfig::final_poll_attempts`].
pub const DEFAULT_FINAL_POLL_ATTEMPTS: u8 = 2;

/// Default [`DvrConfig::catchup_concurrent_scans`]: sized well below the
/// blocking pool's own ceiling so the recorder's polls always find a thread.
pub const DEFAULT_CATCHUP_CONCURRENT_SCANS: usize = 4;

/// Default [`DvrConfig::max_queued_inits`].
pub const DEFAULT_MAX_QUEUED_INITS: NonZeroUsize = match NonZeroUsize::new(64) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// The factor each further refusal of an archive's lock multiplies the
/// recorder's wait by.
const LOCK_RETRY_GROWTH: u32 = 2;

/// Per-route DVR configuration.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct DvrConfig {
    /// Enable DVR recording for this route. `false` by default: recording
    /// must be explicitly opted in.
    #[serde(default)]
    pub enabled: bool,
    /// Filesystem path under which each route's archive directory is
    /// created. Required when `enabled` is `true`.
    #[serde(default)]
    pub archive_root: String,
    /// Period duration in seconds. Default: **10800** (3 hours). `0` means
    /// "never roll over by duration", accepted only when `dvb_service_id` or
    /// `retention_bytes` bounds the period instead.
    #[serde(default = "default_period_duration_secs")]
    pub period_duration_secs: u64,
    /// Keep at most this many closed periods; `0` disables count-based
    /// retention.
    #[serde(default)]
    pub retention_periods: usize,
    /// Keep at most this many total bytes across every period; `0` disables
    /// byte-based retention.
    #[serde(default)]
    pub retention_bytes: u64,
    /// The [`ArchiveOverrun`] policy of the recorder's pinning cursor; see
    /// [the module docs](self#archiveoverrun-in-operator-terms).
    #[serde(default)]
    pub overrun: ArchiveOverrunSerde,
    /// The `service_id` whose EIT present/following *actual* section
    /// (ETSI EN 300 468 §5.2.4, `table_id` `0x4E`) marks programme
    /// boundaries: a new present event rolls the period and is recorded as
    /// an `EXT-X-DATERANGE`. `None` (default) disables programme-aligned
    /// rolling.
    ///
    /// On a multi-program (MPTS) input this also selects which service the
    /// default archive (`<route>/`) records: the program whose
    /// `program_number` is this `service_id` (ETSI EN 300 468 §5.2.3: a
    /// service's `service_id` is its MPEG-2 `program_number`), and every
    /// other program, recording into `<route>@<program_number>/`, tracks its
    /// own service. See [the module docs](self#on-disk-layout).
    #[serde(default)]
    pub dvb_service_id: Option<u16>,
    /// How many times a segment whose store failed is retried before it is
    /// dropped as a counted gap (`multimux_dvr_gap_segments_total`). Default
    /// [`DEFAULT_STORE_RETRIES`].
    #[serde(default = "default_store_retries")]
    pub store_retries: u8,
    /// Most period playlists one catch-up archive reader keeps parsed.
    /// Default [`DEFAULT_INDEX_CACHE_ENTRIES`].
    #[serde(default = "default_index_cache_entries")]
    pub index_cache_entries: usize,
    /// Most segments the parsed playlists of one catch-up archive reader
    /// hold in total. Default [`DEFAULT_INDEX_CACHE_SEGMENTS`].
    #[serde(default = "default_index_cache_segments")]
    pub index_cache_segments: usize,
    /// How long a recorder whose archive directory another recorder holds
    /// waits before it tries again, in milliseconds; doubled per refusal up
    /// to `lock_retry_max_ms`. Default [`DEFAULT_LOCK_RETRY_FIRST_MS`].
    #[serde(default = "default_lock_retry_first_ms")]
    pub lock_retry_first_ms: u64,
    /// The longest such wait, in milliseconds. Default
    /// [`DEFAULT_LOCK_RETRY_MAX_MS`].
    #[serde(default = "default_lock_retry_max_ms")]
    pub lock_retry_max_ms: u64,
    /// How many final polls a recorder gets when its program ends (a
    /// reconnect, a removed route, shutdown) before what it could not archive
    /// is counted as lost. `0` archives nothing more. Default
    /// [`DEFAULT_FINAL_POLL_ATTEMPTS`].
    #[serde(default = "default_final_poll_attempts")]
    pub final_poll_attempts: u8,
    /// How many catch-up archive reads of this route run on the blocking pool
    /// at once; at least `1`. Default [`DEFAULT_CATCHUP_CONCURRENT_SCANS`].
    #[serde(default = "default_catchup_concurrent_scans")]
    pub catchup_concurrent_scans: usize,
    /// How many fMP4 init generations a recorder keeps queued while it is not
    /// polling (a stalled disk); the oldest beyond it are dropped and counted
    /// as `InitsDropped` writer events. At least `1`. Default
    /// [`DEFAULT_MAX_QUEUED_INITS`].
    #[serde(default = "default_max_queued_inits")]
    pub max_queued_inits: NonZeroUsize,
    /// The most bytes one period's playlist may reach: the recorder rolls the
    /// period before it would pass it, and the catch-up reader refuses a longer
    /// file. Default [`DEFAULT_MAX_PLAYLIST_BYTES`].
    #[serde(default = "default_max_playlist_bytes")]
    pub max_playlist_bytes: usize,
}

impl Default for DvrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            archive_root: String::new(),
            period_duration_secs: DEFAULT_PERIOD_DURATION_SECS,
            retention_periods: 0,
            retention_bytes: 0,
            overrun: ArchiveOverrunSerde::Gap,
            dvb_service_id: None,
            store_retries: DEFAULT_STORE_RETRIES,
            index_cache_entries: DEFAULT_INDEX_CACHE_ENTRIES,
            index_cache_segments: DEFAULT_INDEX_CACHE_SEGMENTS,
            lock_retry_first_ms: DEFAULT_LOCK_RETRY_FIRST_MS,
            lock_retry_max_ms: DEFAULT_LOCK_RETRY_MAX_MS,
            final_poll_attempts: DEFAULT_FINAL_POLL_ATTEMPTS,
            catchup_concurrent_scans: DEFAULT_CATCHUP_CONCURRENT_SCANS,
            max_queued_inits: DEFAULT_MAX_QUEUED_INITS,
            max_playlist_bytes: DEFAULT_MAX_PLAYLIST_BYTES,
        }
    }
}

fn default_period_duration_secs() -> u64 {
    DEFAULT_PERIOD_DURATION_SECS
}

fn default_store_retries() -> u8 {
    DEFAULT_STORE_RETRIES
}

fn default_index_cache_entries() -> usize {
    DEFAULT_INDEX_CACHE_ENTRIES
}

fn default_index_cache_segments() -> usize {
    DEFAULT_INDEX_CACHE_SEGMENTS
}

fn default_max_playlist_bytes() -> usize {
    DEFAULT_MAX_PLAYLIST_BYTES
}

fn default_lock_retry_first_ms() -> u64 {
    DEFAULT_LOCK_RETRY_FIRST_MS
}

fn default_lock_retry_max_ms() -> u64 {
    DEFAULT_LOCK_RETRY_MAX_MS
}

fn default_final_poll_attempts() -> u8 {
    DEFAULT_FINAL_POLL_ATTEMPTS
}

fn default_max_queued_inits() -> NonZeroUsize {
    DEFAULT_MAX_QUEUED_INITS
}

fn default_catchup_concurrent_scans() -> usize {
    DEFAULT_CATCHUP_CONCURRENT_SCANS
}

/// Serde-friendly [`ArchiveOverrun`]: lowercase string tokens matching the
/// operator-facing names in the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "lowercase")]
pub enum ArchiveOverrunSerde {
    /// [`ArchiveOverrun::Gap`].
    #[default]
    Gap,
    /// [`ArchiveOverrun::StallIngest`].
    Stall,
    /// [`ArchiveOverrun::Terminate`].
    Terminate,
}

impl ArchiveOverrunSerde {
    /// The configuration token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            ArchiveOverrunSerde::Gap => "gap",
            ArchiveOverrunSerde::Stall => "stall",
            ArchiveOverrunSerde::Terminate => "terminate",
        }
    }
}

broadcast_core::impl_spec_display!(ArchiveOverrunSerde);

impl From<ArchiveOverrunSerde> for ArchiveOverrun {
    fn from(v: ArchiveOverrunSerde) -> Self {
        match v {
            ArchiveOverrunSerde::Gap => ArchiveOverrun::Gap,
            ArchiveOverrunSerde::Stall => ArchiveOverrun::StallIngest,
            ArchiveOverrunSerde::Terminate => ArchiveOverrun::Terminate,
        }
    }
}

impl DvrConfig {
    /// Enable DVR recording for this route.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set the archive root directory.
    #[must_use]
    pub fn with_archive_root(mut self, archive_root: String) -> Self {
        self.archive_root = archive_root;
        self
    }

    /// Set the period duration (seconds).
    #[must_use]
    pub fn with_period_duration_secs(mut self, period_duration_secs: u64) -> Self {
        self.period_duration_secs = period_duration_secs;
        self
    }

    /// Set count-based retention.
    #[must_use]
    pub fn with_retention_periods(mut self, retention_periods: usize) -> Self {
        self.retention_periods = retention_periods;
        self
    }

    /// Set byte-based retention.
    #[must_use]
    pub fn with_retention_bytes(mut self, retention_bytes: u64) -> Self {
        self.retention_bytes = retention_bytes;
        self
    }

    /// Set the archive-overrun policy.
    #[must_use]
    pub fn with_overrun(mut self, overrun: ArchiveOverrunSerde) -> Self {
        self.overrun = overrun;
        self
    }

    /// Set the DVB service id for programme-aligned rolling.
    #[must_use]
    pub fn with_dvb_service_id(mut self, dvb_service_id: u16) -> Self {
        self.dvb_service_id = Some(dvb_service_id);
        self
    }

    /// Validate this config. A disabled config is always valid.
    ///
    /// # Errors
    ///
    /// [`MultimuxError::ConfigInvalid`] naming [`ConfigField::ArchiveRoot`]
    /// for an empty `archive_root`, [`ConfigField::Retention`] when neither
    /// retention axis is set, [`ConfigField::PeriodDurationSecs`] when
    /// nothing can ever roll or bound the open period, and
    /// [`ConfigField::Dvr`] for a zero `catchup_concurrent_scans` or a
    /// `lock_retry_max_ms` below `lock_retry_first_ms`.
    pub fn validate(&self) -> Result<(), MultimuxError> {
        if !self.enabled {
            return Ok(());
        }
        if self.archive_root.is_empty() {
            return Err(crate::config::invalid(
                ConfigField::ArchiveRoot,
                "archive_root must be set when DVR is enabled".to_string(),
            ));
        }
        if self.catchup_concurrent_scans == 0 {
            return Err(crate::config::invalid(
                ConfigField::Dvr,
                "catchup_concurrent_scans must be at least 1".to_string(),
            ));
        }
        if self.lock_retry_max_ms < self.lock_retry_first_ms {
            return Err(crate::config::invalid(
                ConfigField::Dvr,
                "lock_retry_max_ms must not be below lock_retry_first_ms".to_string(),
            ));
        }
        self.archive_config(ArchiveContainer::Ts, Duration::from_secs(1), 0)
            .validate()
            .map_err(config_error)
    }

    /// Whether configured retention can evict leading segments from the
    /// archive. A served playlist may claim `EXT-X-PLAYLIST-TYPE:EVENT` only
    /// when it cannot (RFC 8216 §6.2.2).
    #[must_use]
    pub fn retention_active(&self) -> bool {
        self.retention().is_active()
    }

    /// The [`ArchiveConfig`] for a route with this container and segmenter
    /// target duration, numbering its segments `seq_offset` above the
    /// Trunk's.
    ///
    /// # Errors
    ///
    /// As [`Self::validate`], plus [`ConfigField::Dvr`] for a zero target
    /// duration.
    pub fn to_archive_config(
        &self,
        container: Container,
        target_duration: Duration,
        seq_offset: u64,
    ) -> Result<ArchiveConfig, MultimuxError> {
        let config = self.archive_config(archive_container(container), target_duration, seq_offset);
        config.validate().map_err(config_error)?;
        Ok(config)
    }

    /// This config as it applies to `archive`: the tracked service of a
    /// non-default program is its own (see [`Self::dvb_service_id`]).
    #[must_use]
    pub(crate) fn for_program(&self, archive: ProgramArchive) -> DvrConfig {
        let mut config = self.clone();
        if let ProgramArchive::Program(program_number) = archive {
            config.dvb_service_id = self.dvb_service_id.map(|_| program_number);
        }
        config
    }

    /// How a recorder of this route backs off an archive directory another
    /// recorder holds.
    pub(crate) fn lock_retry(&self) -> dvr_runtime::fs::LockRetry {
        dvr_runtime::fs::LockRetry::new(
            Duration::from_millis(self.lock_retry_first_ms),
            Duration::from_millis(self.lock_retry_max_ms),
            LOCK_RETRY_GROWTH,
        )
    }

    /// The bounds of one catch-up archive reader's parsed-playlist cache.
    pub(crate) fn cache_limits(&self) -> dvr_runtime::fs::CacheLimits {
        dvr_runtime::fs::CacheLimits::for_profile(broadcast_core::Profile::Server)
            .with_entries(self.index_cache_entries)
            .with_segments(self.index_cache_segments)
            .with_playlist(self.playlist_limits())
    }

    fn playlist_limits(&self) -> broadcast_hls::limits::Limits {
        broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_playlist_bytes(self.max_playlist_bytes)
            .with_max_segments(DEFAULT_MAX_PLAYLIST_SEGMENTS)
            .with_max_segment_bytes(
                broadcast_client::Config::for_profile(
                    broadcast_core::Profile::Server,
                    broadcast_client::SourceKind::Auto,
                )
                .max_segment_bytes,
            )
    }

    fn retention(&self) -> RetentionLimits {
        let mut retention = RetentionLimits::unlimited();
        if let Some(periods) = NonZeroUsize::new(self.retention_periods) {
            retention = retention.with_periods(periods);
        }
        if let Some(bytes) = NonZeroU64::new(self.retention_bytes) {
            retention = retention.with_bytes(bytes);
        }
        retention
    }

    fn archive_config(
        &self,
        container: ArchiveContainer,
        target_duration: Duration,
        seq_offset: u64,
    ) -> ArchiveConfig {
        let period =
            (self.period_duration_secs > 0).then(|| Duration::from_secs(self.period_duration_secs));
        let config = ArchiveConfig::for_profile(
            broadcast_core::Profile::Headend,
            container,
            target_duration,
        )
        .with_retention(self.retention())
        .with_store_retries(self.store_retries)
        .with_max_queued_inits(self.max_queued_inits)
        .with_max_playlist_bytes(self.max_playlist_bytes)
        .with_period_duration(period)
        .with_overrun(self.overrun.into())
        .with_seq_offset(seq_offset);
        match self.dvb_service_id {
            Some(service) => config.with_programme_service(dvr_runtime::ProgrammeService::new(
                service,
                PROGRAMME_CHANGE_QUEUE_CAP,
                PROGRAMME_GATE_CAPACITY,
                PROGRAMME_RESYNC,
            )),
            None => config,
        }
    }
}

/// The archive container recording a route with `container` produces.
#[must_use]
pub(crate) fn archive_container(container: Container) -> ArchiveContainer {
    match container {
        Container::MpegTs => ArchiveContainer::Ts,
        _ => ArchiveContainer::Fmp4,
    }
}

/// The archive name of a route.
///
/// # Errors
///
/// [`MultimuxError::ConfigInvalid`] naming [`ConfigField::RouteName`] when
/// the route name is not a safe single directory component.
pub(crate) fn archive_name(route_name: &str) -> Result<ArchiveName, MultimuxError> {
    archive_name_of(ProgramArchive::Default, route_name)
}

fn archive_name_of(
    archive: ProgramArchive,
    route_name: &str,
) -> Result<ArchiveName, MultimuxError> {
    archive.dir_name(route_name).map_err(config_error)
}

/// The name of `archive` of route `route_name` (see
/// [the module docs](self#on-disk-layout)).
///
/// # Errors
///
/// As [`archive_name`].
pub(crate) fn program_archive_name(
    route_name: &str,
    archive: ProgramArchive,
) -> Result<ArchiveName, MultimuxError> {
    archive_name_of(archive, route_name)
}

fn config_error(error: ConfigError) -> MultimuxError {
    let field = match error {
        ConfigError::EmptyName
        | ConfigError::TraversalName
        | ConfigError::NameTooLong { .. }
        | ConfigError::SeparatorInName => ConfigField::RouteName,
        ConfigError::NoRetention => ConfigField::Retention,
        ConfigError::UnboundedPeriod => ConfigField::PeriodDurationSecs,
        _ => ConfigField::Dvr,
    };
    MultimuxError::ConfigInvalid {
        field,
        reason: error.to_string(),
    }
}

/// What a route finds of its archives: the highest sequence number of each,
/// or why it cannot be told.
///
/// A program is recorded only into an archive whose last number is known: a
/// recording from a guess could reuse numbers the archive holds. The others
/// are served and not recorded, each by itself: the directory name says which
/// program an archive belongs to, whatever state its contents are in.
#[derive(Debug, Default)]
pub(crate) struct ArchiveStart {
    /// The highest sequence number of each archive that could be read (`0`
    /// for an empty or missing one).
    pub(crate) floors: ArchiveFloors,
    /// Why the archives could not be listed: no program is recorded.
    pub(crate) root_fault: Option<MultimuxError>,
    /// Why these archives could not be read.
    pub(crate) faults: BTreeMap<ProgramArchive, MultimuxError>,
    /// Why no recorder can be created for these archives.
    pub(crate) uncreatable: BTreeMap<ProgramArchive, String>,
}

/// The archives to try again, of a route that runs.
#[derive(Debug, Default)]
pub(crate) struct ArchiveRetry {
    /// Those that could not be read.
    pub(crate) unreadable: BTreeSet<ProgramArchive>,
    /// Those no recorder could be created for.
    pub(crate) uncreatable: BTreeSet<ProgramArchive>,
    /// Those numbers were seen of, or that a recorder writes.
    pub(crate) known: BTreeSet<ProgramArchive>,
}

/// Why no recorder can be created for the archive `name`.
pub(crate) fn creation_fault(name: &ArchiveName, error: &dvr_runtime::fs::FsError) -> String {
    format!("archive {name}: a recorder cannot be created: {error}")
}

/// Read every archive of route `route_name` (the default program's always
/// among them), so a restarted route numbers each program's segments above
/// everything already in that program's archive and [`FsArchive::scan`] never
/// sees two periods claim one sequence number. Each archive is opened under
/// the route's own spelling of its name. Scanned on the blocking pool. The
/// archives that could be read and no recorder holds are then brought within
/// the route's retention limits ([`prune_family`]).
///
/// [`FsArchive::scan`]: dvr_runtime::fs::FsArchive::scan
///
/// # Errors
///
/// [`MultimuxError::ConfigInvalid`] for an unsafe route name. A fault of the
/// archives on the disk is part of the answer.
pub(crate) async fn read_archives(
    config: &DvrConfig,
    route_name: &str,
    container: Container,
) -> Result<ArchiveStart, MultimuxError> {
    let default = archive_name(route_name)?;
    let route = route_name.to_owned();
    let config = config.clone();
    let scanned = floor_from_scan(move || {
        let members = match dvr_runtime::fs::family(config.archive_root.as_ref(), &route) {
            Ok(members) => members,
            Err(error) => {
                return Ok(ArchiveStart {
                    root_fault: Some(family_error(error)),
                    ..ArchiveStart::default()
                });
            }
        };
        let start = read_members(
            &config,
            &route,
            container,
            std::iter::once(ProgramArchive::Default).chain(members),
        )?;
        prune_family(&config, &route, container, &|archive| {
            start.faults.contains_key(&archive)
        });
        Ok(start)
    })
    .await;
    scanned.unwrap_or_else(|fault| {
        tracing::error!(archive = %default, error = %fault, "DVR archive scan did not finish");
        Ok(ArchiveStart {
            root_fault: Some(fault),
            ..ArchiveStart::default()
        })
    })
}

/// Try the archives `retry` names again, on the blocking pool. A directory
/// that can be used only now (a disk that was mounted late) may hold numbers
/// its route never saw, so an archive a recorder can be created for is read
/// before one is, and so is every other archive of the route found there.
///
/// # Errors
///
/// As [`read_archives`], [`MultimuxError::ArchiveList`] when the archive root
/// cannot be listed, and [`MultimuxError::ArchiveScan`] when the scan did
/// not run to completion.
pub(crate) async fn read_archives_again(
    config: &DvrConfig,
    route_name: &str,
    container: Container,
    retry: ArchiveRetry,
) -> Result<ArchiveStart, MultimuxError> {
    let route = route_name.to_owned();
    let config = config.clone();
    floor_from_scan(move || {
        let mut members = retry.unreadable;
        let mut uncreatable = BTreeMap::new();
        let mut creatable = false;
        for archive in retry.uncreatable {
            let name = program_archive_name(&route, archive)?;
            match try_recorder(&config, name.clone(), archive, container)? {
                Ok(()) => {
                    creatable = true;
                    members.insert(archive);
                }
                Err(error) => {
                    uncreatable.insert(archive, creation_fault(&name, &error));
                }
            }
        }
        if creatable {
            let found = dvr_runtime::fs::family(config.archive_root.as_ref(), &route)
                .map_err(family_error)?;
            members.extend(
                std::iter::once(ProgramArchive::Default)
                    .chain(found)
                    .filter(|archive| {
                        !retry.known.contains(archive) && !uncreatable.contains_key(archive)
                    }),
            );
        }
        let start = read_members(&config, &route, container, members)?;
        Ok(ArchiveStart {
            uncreatable,
            ..start
        })
    })
    .await?
}

/// Create a recorder for the archive `name` as a program would, and drop it
/// before it records anything. A directory another recorder holds can be
/// used: a recorder waits for it.
fn try_recorder(
    config: &DvrConfig,
    name: ArchiveName,
    archive: ProgramArchive,
    container: Container,
) -> Result<Result<(), dvr_runtime::fs::FsError>, MultimuxError> {
    use dvr_runtime::fs::{FsError, FsRecorder};
    let archive_config =
        config
            .for_program(archive)
            .to_archive_config(container, UNUSED_TARGET_DURATION, 0)?;
    let trunk = media_plane::Trunk::new(crate::source::live_trunk_config(NonZeroUsize::MIN));
    Ok(
        match FsRecorder::new(config.archive_root.as_ref(), name, archive_config, &trunk) {
            Ok(_) | Err(FsError::Locked { .. }) => Ok(()),
            Err(error) => Err(error),
        },
    )
}

fn read_members(
    config: &DvrConfig,
    route_name: &str,
    container: Container,
    members: impl IntoIterator<Item = ProgramArchive>,
) -> Result<ArchiveStart, MultimuxError> {
    let mut start = ArchiveStart::default();
    for archive in members {
        let name = program_archive_name(route_name, archive)?;
        let floor = dvr_runtime::fs::FsArchive::open(
            config.archive_root.as_ref(),
            &name,
            archive_container(container),
            config.cache_limits(),
        )
        .seq_floor();
        match floor {
            Ok(floor) => {
                if let Some(repair) = floor.repair {
                    crate::route::log_lifecycle_event(
                        route_name,
                        &dvr_runtime::lifecycle::LifecycleEvent::FloorRepaired {
                            archive: name,
                            repair,
                        },
                    );
                }
                let floor = floor.floor.map_or(0, |seq| seq.value());
                start.floors.insert(archive, floor);
            }
            Err(source) => {
                start.faults.insert(
                    archive,
                    MultimuxError::ArchiveRead {
                        archive: name.as_str().to_owned(),
                        source,
                    },
                );
            }
        }
    }
    Ok(start)
}

/// Bring every archive of route `route_name` that no recorder holds, except
/// those `left_alone`, within the route's retention limits: an archive a removed program, a removed
/// route or an MPTS move left behind is never written again, so its own
/// writer never prunes it. An archive a recorder holds is skipped (its
/// recorder prunes it). Blocking; failures are logged, never fatal.
pub(crate) fn prune_family(
    config: &DvrConfig,
    route_name: &str,
    container: Container,
    left_alone: &dyn Fn(ProgramArchive) -> bool,
) {
    let root = std::path::Path::new(&config.archive_root);
    let members = match dvr_runtime::fs::family(root, route_name) {
        Ok(members) => members,
        Err(e) => {
            tracing::warn!(route = %route_name, error = %e, "DVR could not list the route's archives to prune them");
            return;
        }
    };
    for archive in std::iter::once(ProgramArchive::Default)
        .chain(members)
        .filter(|archive| !left_alone(*archive))
    {
        let described = program_archive_name(route_name, archive).and_then(|name| {
            Ok((
                name,
                config.for_program(archive).to_archive_config(
                    container,
                    UNUSED_TARGET_DURATION,
                    0,
                )?,
            ))
        });
        let (name, archive_config) = match described {
            Ok(described) => described,
            Err(e) => {
                tracing::warn!(route = %route_name, ?archive, error = %e, "DVR cannot describe an archive to prune it");
                continue;
            }
        };
        match dvr_runtime::lifecycle::prune_unrecorded(root, &name, archive_config) {
            Some(dvr_runtime::lifecycle::LifecycleEvent::Retired { evicted, .. })
                if evicted > 0 =>
            {
                tracing::info!(
                    route = %route_name,
                    %name,
                    evicted,
                    "DVR retention pruned an archive no program records"
                );
            }
            Some(dvr_runtime::lifecycle::LifecycleEvent::RetireFailed { error, .. }) => {
                tracing::warn!(
                    route = %route_name,
                    %name,
                    error = %error,
                    "DVR retention could not prune an archive no program records"
                );
            }
            _ => {}
        }
    }
}

/// The target duration an archive is described with to prune or to try it: it
/// shapes only new playlists, and neither writes one.
const UNUSED_TARGET_DURATION: Duration = Duration::from_secs(1);

fn family_error(error: FamilyError) -> MultimuxError {
    match error {
        FamilyError::Name(error) => config_error(error),
        FamilyError::List { root, source, .. } => MultimuxError::ArchiveList {
            root: root.to_string_lossy().into_owned(),
            source,
        },
        _ => crate::config::invalid(ConfigField::Dvr, error.to_string()),
    }
}

async fn floor_from_scan<F, T>(scan: F) -> Result<T, MultimuxError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(scan)
        .await
        .map_err(|e| MultimuxError::ArchiveScan {
            reason: e.to_string(),
        })
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use media_plane::ids::SegmentSeq;

    fn enabled() -> DvrConfig {
        DvrConfig::default()
            .with_enabled(true)
            .with_archive_root("/var/archive".to_string())
            .with_retention_periods(4)
    }

    fn field_of(result: Result<(), MultimuxError>) -> Option<ConfigField> {
        match result {
            Err(MultimuxError::ConfigInvalid { field, .. }) => Some(field),
            _ => None,
        }
    }

    /// A scan that cannot run must fail the floor rather than read as sequence
    /// `0`: a route restarted over an existing archive would otherwise
    /// renumber from `0` and collide with archived segments.
    #[tokio::test]
    async fn a_failed_scan_is_an_error_not_a_zero_floor() {
        let result = floor_from_scan(|| -> SegmentSeq { panic!("scan failed") }).await;
        assert!(matches!(result, Err(MultimuxError::ArchiveScan { .. })));
    }

    #[test]
    fn the_default_period_is_three_hours() {
        assert_eq!(DvrConfig::default().period_duration_secs, 10800);
        assert_eq!(default_period_duration_secs(), 10800);
        let parsed: DvrConfig = serde_json::from_str("{}").expect("parse");
        assert_eq!(parsed.period_duration_secs, 10800);
        assert!(!parsed.enabled);
    }

    /// A config without the recorder policy fields keeps the values the
    /// library used before they were configurable; each field parses.
    #[test]
    fn the_recorder_policy_fields_default_to_the_former_values() {
        let parsed: DvrConfig = serde_json::from_str("{}").expect("parse");
        assert_eq!(parsed.store_retries, 3);
        assert_eq!(parsed.index_cache_entries, 4096);
        assert_eq!(parsed.index_cache_segments, 65_536);
        assert_eq!(parsed.lock_retry_first_ms, 250);
        assert_eq!(parsed.lock_retry_max_ms, 30_000);
        assert_eq!(parsed.final_poll_attempts, 2);
        assert_eq!(parsed.catchup_concurrent_scans, 4);
        assert_eq!(parsed.max_queued_inits.get(), 64);
        assert_eq!(parsed, DvrConfig::default());
        let set: DvrConfig = serde_json::from_str(
            r#"{"store_retries": 0, "index_cache_entries": 8, "index_cache_segments": 64,
                "lock_retry_first_ms": 10, "lock_retry_max_ms": 20,
                "final_poll_attempts": 1, "catchup_concurrent_scans": 2}"#,
        )
        .expect("parse");
        assert_eq!(set.store_retries, 0);
        assert_eq!(
            set.cache_limits(),
            dvr_runtime::fs::CacheLimits::for_profile(broadcast_core::Profile::Headend)
                .with_entries(8)
                .with_segments(64)
                .with_playlist(set.playlist_limits())
        );
        assert_eq!(
            set.lock_retry(),
            dvr_runtime::fs::LockRetry::new(
                Duration::from_millis(10),
                Duration::from_millis(20),
                LOCK_RETRY_GROWTH
            )
        );
        assert_eq!(set.final_poll_attempts, 1);
        assert_eq!(set.catchup_concurrent_scans, 2);
        let archive = enabled()
            .with_period_duration_secs(60)
            .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
            .expect("archive config");
        assert_eq!(archive.store_retries, 3);
    }

    #[test]
    fn validate_rejects_a_zero_scan_pool_and_an_inverted_lock_retry() {
        let mut zero_scans = enabled();
        zero_scans.catchup_concurrent_scans = 0;
        assert_eq!(field_of(zero_scans.validate()), Some(ConfigField::Dvr));
        let mut inverted = enabled();
        inverted.lock_retry_first_ms = 2;
        inverted.lock_retry_max_ms = 1;
        assert_eq!(field_of(inverted.validate()), Some(ConfigField::Dvr));
    }

    #[test]
    fn validate_names_each_failing_field() {
        assert_eq!(field_of(DvrConfig::default().validate()), None);
        assert!(
            DvrConfig::default()
                .with_archive_root(String::new())
                .validate()
                .is_ok(),
            "a disabled config is valid whatever it holds"
        );
        assert_eq!(field_of(enabled().validate()), None);
        assert!(enabled().validate().is_ok());
        assert_eq!(
            field_of(enabled().with_archive_root(String::new()).validate()),
            Some(ConfigField::ArchiveRoot)
        );
        assert_eq!(
            field_of(enabled().with_retention_periods(0).validate()),
            Some(ConfigField::Retention)
        );
        assert_eq!(
            field_of(enabled().with_period_duration_secs(0).validate()),
            Some(ConfigField::PeriodDurationSecs)
        );
        assert!(
            enabled()
                .with_period_duration_secs(0)
                .with_retention_bytes(1 << 20)
                .validate()
                .is_ok()
        );
        assert!(
            enabled()
                .with_period_duration_secs(0)
                .with_dvb_service_id(7)
                .validate()
                .is_ok()
        );
        assert!(
            enabled()
                .with_retention_periods(0)
                .with_retention_bytes(1)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn retention_is_active_on_either_axis() {
        assert!(enabled().retention_active());
        assert!(
            enabled()
                .with_retention_periods(0)
                .with_retention_bytes(1)
                .retention_active()
        );
        assert!(!enabled().with_retention_periods(0).retention_active());
    }

    #[test]
    fn builders_set_their_field() {
        assert_eq!(
            DvrConfig::default().with_dvb_service_id(7).dvb_service_id,
            Some(7)
        );
        assert_eq!(
            DvrConfig::default()
                .with_overrun(ArchiveOverrunSerde::Terminate)
                .overrun,
            ArchiveOverrunSerde::Terminate
        );
        assert_eq!(
            DvrConfig::default()
                .with_period_duration_secs(5)
                .period_duration_secs,
            5
        );
        assert_eq!(
            DvrConfig::default().with_retention_bytes(9).retention_bytes,
            9
        );
    }

    #[test]
    fn overrun_tokens_and_policies() {
        let cases = [
            (ArchiveOverrunSerde::Gap, "gap", ArchiveOverrun::Gap),
            (
                ArchiveOverrunSerde::Stall,
                "stall",
                ArchiveOverrun::StallIngest,
            ),
            (
                ArchiveOverrunSerde::Terminate,
                "terminate",
                ArchiveOverrun::Terminate,
            ),
        ];
        for (serde, token, policy) in cases {
            assert_eq!(serde.name(), token);
            assert_eq!(serde.to_string(), token);
            assert_eq!(ArchiveOverrun::from(serde), policy);
            let parsed: ArchiveOverrunSerde =
                serde_json::from_str(&format!("\"{token}\"")).expect("token");
            assert_eq!(parsed, serde);
            let config = enabled()
                .with_overrun(serde)
                .to_archive_config(Container::Fmp4, Duration::from_secs(2), 0)
                .expect("valid");
            assert_eq!(config.overrun, policy);
        }
    }

    #[test]
    fn the_archive_config_carries_every_setting() {
        let config = enabled()
            .with_period_duration_secs(60)
            .with_retention_bytes(4096)
            .with_dvb_service_id(0x0601)
            .to_archive_config(Container::MpegTs, Duration::from_secs(2), 41)
            .expect("valid");
        assert_eq!(config.container, ArchiveContainer::Ts);
        assert_eq!(config.target_duration, Duration::from_secs(2));
        assert_eq!(config.period_duration, Some(Duration::from_secs(60)));
        assert_eq!(
            config.retention.periods,
            dvr_runtime::RetentionCap::Limited(NonZeroUsize::new(4).expect("nonzero"))
        );
        assert_eq!(
            config.retention.bytes,
            dvr_runtime::RetentionCap::Limited(NonZeroU64::new(4096).expect("nonzero"))
        );
        assert_eq!(config.seq_offset, 41);
        assert_eq!(config.programme_service.map(|p| p.service_id), Some(0x0601));

        let untimed = enabled()
            .with_period_duration_secs(0)
            .with_retention_bytes(1)
            .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
            .expect("valid");
        assert_eq!(untimed.container, ArchiveContainer::Fmp4);
        assert_eq!(untimed.period_duration, None);
        assert_eq!(untimed.programme_service, None);

        assert!(matches!(
            enabled().to_archive_config(Container::Fmp4, Duration::ZERO, 0),
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::Dvr,
                ..
            })
        ));
    }

    #[test]
    fn the_route_name_cap_is_the_archive_layouts() {
        assert_eq!(
            MAX_DVR_ROUTE_NAME_LEN,
            dvr_runtime::layout::MAX_ROUTE_NAME_LEN
        );
    }

    #[test]
    fn the_default_archive_is_chosen_by_service_never_by_position() {
        use crate::route::SPTS_PROGRAM_ID;
        use ProgramArchive::{Default, Program};
        use media_plane::ProgramId;
        let cases = [
            (SPTS_PROGRAM_ID, None, None, false, Some(Default)),
            (ProgramId::new(1), None, None, true, None),
            (
                SPTS_PROGRAM_ID,
                Some(0x0601),
                Some(0x0602),
                true,
                Some(Program(0x0601)),
            ),
            (
                ProgramId::new(1),
                Some(0x0602),
                Some(0x0602),
                true,
                Some(Default),
            ),
            (
                ProgramId::new(2),
                Some(0x0602),
                Some(0x0602),
                false,
                Some(Default),
            ),
            (SPTS_PROGRAM_ID, Some(0x0601), None, false, Some(Default)),
            (
                SPTS_PROGRAM_ID,
                Some(0x0601),
                None,
                true,
                Some(Program(0x0601)),
            ),
            (
                ProgramId::new(1),
                Some(0x0602),
                None,
                true,
                Some(Program(0x0602)),
            ),
        ];
        for (program, program_number, service, multi, expected) in cases {
            assert_eq!(
                program_archive(program, program_number, service, multi),
                expected,
                "{program:?} {program_number:?} {service:?} {multi}"
            );
        }
    }

    #[test]
    fn a_non_default_program_tracks_its_own_service() {
        let config = enabled().with_dvb_service_id(0x0601);
        assert_eq!(
            config.for_program(ProgramArchive::Default).dvb_service_id,
            Some(0x0601)
        );
        assert_eq!(
            config
                .for_program(ProgramArchive::Program(0x0602))
                .dvb_service_id,
            Some(0x0602)
        );
        assert_eq!(
            enabled()
                .for_program(ProgramArchive::Program(0x0602))
                .dvb_service_id,
            None
        );
    }

    /// An archive root that exists but cannot be listed fails the floor scan
    /// instead of reading as no program archives (floor `0`).
    #[tokio::test]
    async fn an_unlistable_archive_root_is_an_error_not_zero_floors() {
        let scratch = test_fixtures::process::scratch_dir("multimux-dvr-unlistable");
        let root = scratch.join("archive-root");
        std::fs::write(&root, b"not a directory").expect("file");
        let config = enabled().with_archive_root(root.to_string_lossy().into_owned());
        let start = read_archives(&config, "cam", Container::Fmp4)
            .await
            .expect("a fault of the disk is part of the answer");
        assert!(
            matches!(start.root_fault, Some(MultimuxError::ArchiveList { .. })),
            "{start:?}"
        );
        assert!(start.floors.is_empty(), "{start:?}");
        let _ = std::fs::remove_file(&root);
    }

    /// A program archive that exists but cannot be listed fails the floor
    /// scan instead of reading as an empty archive (floor `0`).
    #[tokio::test]
    async fn an_unreadable_program_archive_is_an_error_not_a_zero_floor() {
        let root = test_fixtures::process::scratch_dir("multimux-dvr-unreadable-archive");
        std::fs::write(root.join("cam"), b"not a directory").expect("file");
        let config = enabled().with_archive_root(root.to_string_lossy().into_owned());
        std::fs::create_dir(root.join("cam@2")).expect("empty archive");
        let start = read_archives(&config, "cam", Container::Fmp4)
            .await
            .expect("a fault of the disk is part of the answer");
        assert!(
            matches!(
                start.faults.get(&ProgramArchive::Default),
                Some(MultimuxError::ArchiveRead { archive, .. }) if archive == "cam"
            ),
            "{start:?}"
        );
        assert_eq!(
            start.floors,
            ArchiveFloors::from([(ProgramArchive::Program(2), 0)])
        );
        assert!(start.root_fault.is_none(), "{start:?}");
    }

    #[test]
    fn an_unsafe_route_name_is_a_route_name_error() {
        for name in ["", "..", "a/b", "a\0b"] {
            assert!(
                matches!(
                    archive_name(name),
                    Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RouteName,
                        ..
                    })
                ),
                "{name:?}"
            );
        }
        assert_eq!(archive_name("cam").expect("safe").as_str(), "cam");
    }
}
