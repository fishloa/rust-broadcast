//! DASH-IF Live Media Ingest (Interface-1) — sans-IO ingest session (increment P2a).
//!
//! Mirrors multimux's DASH pull ingest session for per-Representation
//! init bytes + the `local_to_global` track-id remap in fixed MPD order, but
//! driven by pushed objects (`IngestObject`) instead of a pull plan. One
//! `Manifest` announces the presentation; `Header`s register tracks; `Segment`s
//! demux through one streaming MP4 stage per Representation (the init fed once)
//! and emit `SessionEvent::Sample`s.
//!
//! Cited against `private/specs-md/dashif_live_media_ingest_v1.3.md`
//! §6.2 items 1-3, 10, 11, 18, 19 and §5.3 items 2-3.
//!
//! ## Buffering rule (segments arriving before `NewProgram`)
//!
//! A segment whose Representation already has a header but whose presentation
//! has not yet announced `NewProgram` (some other Representation is still
//! missing its header) is **not** dropped and **not** emitted: its samples are
//! buffered per-Representation (bounded at 64 samples per Representation; an
//! overflow is an error) and flushed in MPD order immediately after
//! `NewProgram` is queued. A segment for a Representation with no header at
//! all returns `IngestError::SegmentWithoutHeader` (412) regardless of the
//! presentation state. Nothing is buffered when the presentation is already
//! live.
//!
//! ## What this session reports
//!
//! Each skip is a [`broadcast_core::damage::Damage`] on [`SessionEvent::Damage`]:
//! an HLS manifest (`MetadataSkipped`); a segment that arrives out of order,
//! delivered (`MediaUnitDamaged`); a segment or aborted segment body that ends
//! inside a box group (`InputTruncated`); a track the init cannot set up or
//! that is encrypted (`TrackDropped`); a track a segment carries that its init
//! never declared (`MediaUnitDropped`, from the segment reader); and every
//! report the segment reader publishes. Left unreported on purpose: an identical
//! header or segment repeat and a re-sent manifest (DASH-IF §6.2.19 restarts,
//! nothing lost). A malformed object is refused with its §5.3 status, not
//! reported.

use std::collections::{HashMap, HashSet, VecDeque};

use broadcast_core::damage::{Damage, DamageError, DamageKind, DamagePolicy, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::impl_spec_display;
use broadcast_core::stage::{Demand, Instant, Stage};
use media_plane::ingress::{IngestSession, ProgramId, SessionEvent};
use media_plane::trunk::RetentionClass;
use transmux::SkippedTrack;
use transmux::pipeline::TrackSpec;

use super::{IngestError, IngestState, ManifestGrouping, ObjectKind};
use crate::client::demux::{self, SegmentStage, Staged};

use tracing::{debug, warn};

/// `styp` body offset of the first compatible brand: major brand plus minor
/// version (ISO/IEC 14496-12:2026 §8.16.2).
const STYP_BRANDS_OFFSET: usize = 8;

/// Width of a brand Four-CC.
const BRAND_LEN: usize = 4;

/// One pushed ingest object: its classified kind (from [`crate::ingest::classify`])
/// plus the raw body bytes. The session never re-parses paths.
#[derive(Debug)]
pub struct IngestObject<'a> {
    /// Classified object kind.
    pub kind: ObjectKind,
    /// Raw body bytes.
    pub bytes: &'a [u8],
}

/// Error returned by [`DashifIngestSession`]'s [`Stage`] implementation.
///
/// Exposes the underlying [`IngestError`] (with its §5.3 HTTP status) and the
/// [`transmux::Error`] from a failed CMAF demux, never a formatted message.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
#[non_exhaustive]
pub enum SessionError {
    /// An ingest-protocol error carrying its §5.3 status.
    #[error("ingest: {0}")]
    Ingest(#[from] IngestError),
    /// A CMAF demux failure (init or segment).
    #[error("demux: {0}")]
    Demux(#[from] transmux::Error),
    /// The caller's [`DamagePolicy`] failed a report; the error carries it.
    #[error("damage: {0}")]
    Damage(#[from] DamageError),
}

#[derive(Default)]
struct RepData {
    header_bytes: Option<Vec<u8>>,
    local_tracks: Option<Vec<TrackSpec>>,
    init_bytes: Option<Vec<u8>>,
    local_to_global: Option<HashMap<TrackId, TrackId>>,
    buffered: Vec<(TrackId, transmux::ir::Sample)>,
    demux: Option<SegmentStage>,
    position: TrackPosition,
}

/// Handle for a streaming (chunked) segment being fed via
/// [`DashifIngestSession::begin_segment`] / `push_segment_bytes` /
/// `finish_segment`.
#[derive(Debug, Clone)]
pub struct SegmentHandle {
    rep_id: String,
    skip: bool,
    buf: Vec<u8>,
    scanned: usize,
    media: SegmentMedia,
    timeline: Option<Timeline>,
}

impl SegmentHandle {
    /// The media demuxed from this upload so far. Nothing for a duplicate
    /// segment, which is not demuxed.
    #[must_use]
    pub fn media(&self) -> SegmentMedia {
        self.media
    }

    /// How the upload's first fragment follows the track's media so far; `None`
    /// until it is demuxed.
    #[must_use]
    pub fn timeline(&self) -> Option<Timeline> {
        self.timeline
    }
}

/// How a segment follows the media its track has had so far, by its decode
/// time (`tfdt`, DASH-IF Live Media Ingest v1.3 §6.2 item 10). The sequence
/// number (`mfhd`) says nothing: a source may share one counter among its
/// tracks or start it again in every segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Timeline {
    /// It starts where the last one ended, give or take a sample, or is one of
    /// the last segments again, or the track's first.
    Continues,
    /// It starts anywhere else.
    Jumps,
}

impl Timeline {
    /// The lowercase label of this relation.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Timeline::Continues => "continues",
            Timeline::Jumps => "jumps",
        }
    }
}

impl_spec_display!(Timeline);

/// The start of a segment, kept until its first `moof` is whole, for a host
/// that must know the [`Timeline`] before it begins the segment
/// ([`Takeover::is_open_question`](super::takeover::Takeover::is_open_question)).
#[derive(Debug, Default)]
pub struct SegmentStart {
    buf: Vec<u8>,
    scanned: usize,
}

impl SegmentStart {
    /// Add the next bytes of the body; whether the first `moof` is whole.
    pub fn push(&mut self, bytes: &[u8]) -> bool {
        self.buf.extend_from_slice(bytes);
        next_box_end(&self.buf, &mut self.scanned, isobmff::segments::MOOF).is_some()
    }

    /// The bytes so far.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
}

/// How many of a track's last segments are known again when they are repeated:
/// the one a redundant source is behind by, and the one a source resends after
/// an error (§6.2 item 5).
const KNOWN_SEGMENTS: usize = 2;

/// Where a track's media stands.
#[derive(Debug, Default)]
struct TrackPosition {
    end: Option<u64>,
    /// The length of its last sample.
    sample: u64,
    /// Where its last segments started, the first of the session left out:
    /// a source that starts again may start there too.
    starts: VecDeque<u64>,
}

/// How much media one upload carried.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentMedia {
    /// All of it.
    pub duration: std::time::Duration,
    /// The longest `moof`+`mdat` group in it.
    pub longest_fragment: std::time::Duration,
}

impl SegmentMedia {
    /// `duration` of media whose longest fragment is `longest_fragment`.
    #[must_use]
    pub const fn new(duration: std::time::Duration, longest_fragment: std::time::Duration) -> Self {
        Self {
            duration,
            longest_fragment,
        }
    }

    fn add(&mut self, fragment: std::time::Duration) {
        self.duration = self.duration.saturating_add(fragment);
        self.longest_fragment = self.longest_fragment.max(fragment);
    }
}

/// The limits a DASH-IF ingest host enforces on what a publisher sends. The
/// session carries them so the host reads one policy from one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DashifIngestConfig {
    /// Hard cap on one ingested object's body.
    pub max_object_bytes: usize,
    /// Cap on one buffered (non-segment) object: manifests and init segments,
    /// held in memory until consumed. The effective cap is the smaller of this
    /// and `max_object_bytes`.
    pub max_buffered_object_bytes: usize,
    /// Bytes of non-segment objects held buffered at once, summed over
    /// concurrent requests; a request that would exceed it is refused.
    pub buffered_budget_bytes: usize,
    /// Samples queued against one representation before ingest errors.
    pub max_buffered_samples: usize,
    /// Bytes the session asks for in one read.
    pub max_read_bytes: usize,
    /// The ISO BMFF reader's hostile-input caps for every init and segment.
    pub isobmff_limits: isobmff::Limits,
    /// The MPD parser's hostile-input caps for a published Manifest.
    pub mpd_limits: broadcast_dash::limits::Limits,
}

/// Every profile: the old Headend buffered-object ceiling, 256 MiB (#4809).
const INGEST_MAX_BUFFERED_OBJECT_BYTES: usize = 256 << 20;

/// Embedded: the total buffered object bytes for this deployment class. Provisional until measured (#4834): a DASH ingest session would exercise it.
const INGEST_BUFFERED_BUDGET_BYTES_EMBEDDED: usize = 16 << 20;
/// Device: the total buffered object bytes for this deployment class.
const INGEST_BUFFERED_BUDGET_BYTES_DEVICE: usize = 64 << 20;
/// Server: the total buffered object bytes for this deployment class.
const INGEST_BUFFERED_BUDGET_BYTES_SERVER: usize = 256 << 20;
/// Headend: the total buffered object bytes for this deployment class.
const INGEST_BUFFERED_BUDGET_BYTES_HEADEND: usize = 512 << 20;

/// Embedded: the buffered samples per object for this deployment class. Provisional until measured (#4834): a DASH ingest session would exercise it.
const INGEST_MAX_BUFFERED_SAMPLES_EMBEDDED: usize = 256;
/// Device: the buffered samples per object for this deployment class.
const INGEST_MAX_BUFFERED_SAMPLES_DEVICE: usize = 1024;
/// Server: the buffered samples per object for this deployment class.
const INGEST_MAX_BUFFERED_SAMPLES_SERVER: usize = 4096;
/// Headend: the buffered samples per object for this deployment class.
const INGEST_MAX_BUFFERED_SAMPLES_HEADEND: usize = 16 << 10;

/// Embedded: the one read chunk for this deployment class. Provisional until measured (#4834): a DASH ingest session would exercise it.
const INGEST_MAX_READ_BYTES_EMBEDDED: usize = 1 << 20;
/// Device: the one read chunk for this deployment class.
const INGEST_MAX_READ_BYTES_DEVICE: usize = 4 << 20;
/// Server: the one read chunk for this deployment class.
const INGEST_MAX_READ_BYTES_SERVER: usize = 16 << 20;
/// Headend: the one read chunk for this deployment class.
const INGEST_MAX_READ_BYTES_HEADEND: usize = 64 << 20;
/// The byte caps of a [`DashifIngestConfig`], all the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DashifIngestLimits {
    /// See [`DashifIngestConfig::max_object_bytes`].
    pub max_object_bytes: usize,
    /// See [`DashifIngestConfig::max_buffered_object_bytes`].
    pub max_buffered_object_bytes: usize,
    /// See [`DashifIngestConfig::buffered_budget_bytes`].
    pub buffered_budget_bytes: usize,
    /// See [`DashifIngestConfig::max_buffered_samples`].
    pub max_buffered_samples: usize,
    /// See [`DashifIngestConfig::max_read_bytes`].
    pub max_read_bytes: usize,
}

impl DashifIngestLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_object_bytes: broadcast_core::units::UNIT_BYTES_4K,
            max_buffered_object_bytes: INGEST_MAX_BUFFERED_OBJECT_BYTES,
            buffered_budget_bytes: profile.select(
                INGEST_BUFFERED_BUDGET_BYTES_EMBEDDED,
                INGEST_BUFFERED_BUDGET_BYTES_DEVICE,
                INGEST_BUFFERED_BUDGET_BYTES_SERVER,
                INGEST_BUFFERED_BUDGET_BYTES_HEADEND,
            ),
            max_buffered_samples: profile.select(
                INGEST_MAX_BUFFERED_SAMPLES_EMBEDDED,
                INGEST_MAX_BUFFERED_SAMPLES_DEVICE,
                INGEST_MAX_BUFFERED_SAMPLES_SERVER,
                INGEST_MAX_BUFFERED_SAMPLES_HEADEND,
            ),
            max_read_bytes: profile.select(
                INGEST_MAX_READ_BYTES_EMBEDDED,
                INGEST_MAX_READ_BYTES_DEVICE,
                INGEST_MAX_READ_BYTES_SERVER,
                INGEST_MAX_READ_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_object_bytes`].
    #[must_use]
    pub const fn with_max_object_bytes(mut self, max_object_bytes: usize) -> Self {
        self.max_object_bytes = max_object_bytes;
        self
    }

    /// Replace [`Self::max_buffered_object_bytes`].
    #[must_use]
    pub const fn with_max_buffered_object_bytes(
        mut self,
        max_buffered_object_bytes: usize,
    ) -> Self {
        self.max_buffered_object_bytes = max_buffered_object_bytes;
        self
    }

    /// Replace [`Self::buffered_budget_bytes`].
    #[must_use]
    pub const fn with_buffered_budget_bytes(mut self, buffered_budget_bytes: usize) -> Self {
        self.buffered_budget_bytes = buffered_budget_bytes;
        self
    }

    /// Replace [`Self::max_buffered_samples`].
    #[must_use]
    pub const fn with_max_buffered_samples(mut self, max_buffered_samples: usize) -> Self {
        self.max_buffered_samples = max_buffered_samples;
        self
    }

    /// Replace [`Self::max_read_bytes`].
    #[must_use]
    pub const fn with_max_read_bytes(mut self, max_read_bytes: usize) -> Self {
        self.max_read_bytes = max_read_bytes;
        self
    }
}

impl DashifIngestConfig {
    /// A configuration enforcing the caller's `limits`, reading ISO BMFF under
    /// `isobmff_limits` and a Manifest under `mpd_limits`.
    #[must_use]
    pub fn new(
        limits: DashifIngestLimits,
        isobmff_limits: isobmff::Limits,
        mpd_limits: broadcast_dash::limits::Limits,
    ) -> Self {
        Self {
            max_object_bytes: limits.max_object_bytes,
            max_buffered_object_bytes: limits.max_buffered_object_bytes,
            buffered_budget_bytes: limits.buffered_budget_bytes,
            max_buffered_samples: limits.max_buffered_samples,
            max_read_bytes: limits.max_read_bytes,
            isobmff_limits,
            mpd_limits,
        }
    }

    /// Replace [`DashifIngestConfig::max_object_bytes`].
    #[must_use]
    pub fn with_max_object_bytes(mut self, max_object_bytes: usize) -> Self {
        self.max_object_bytes = max_object_bytes;
        self
    }

    /// Replace [`DashifIngestConfig::max_buffered_object_bytes`].
    #[must_use]
    pub fn with_max_buffered_object_bytes(mut self, max_buffered_object_bytes: usize) -> Self {
        self.max_buffered_object_bytes = max_buffered_object_bytes;
        self
    }

    /// Replace [`DashifIngestConfig::buffered_budget_bytes`].
    #[must_use]
    pub fn with_buffered_budget_bytes(mut self, buffered_budget_bytes: usize) -> Self {
        self.buffered_budget_bytes = buffered_budget_bytes;
        self
    }
}

/// Sans-IO ingest session for one DASH-IF Interface-1 publishing point.
pub struct DashifIngestSession {
    config: DashifIngestConfig,
    damage_policy: DamagePolicy,
    grouping: Option<ManifestGrouping>,
    rep_order: Vec<String>,
    reps: HashMap<String, RepData>,
    ingest_state: IngestState,
    established_emitted: bool,
    new_program_emitted: bool,
    pending_events: VecDeque<SessionEvent>,
    active_segments: HashSet<String>,
}

impl DashifIngestSession {
    /// The manifest grouping learned from a successful Manifest, if any.
    pub fn grouping(&self) -> Option<ManifestGrouping> {
        self.grouping.clone()
    }

    /// The limits this session was configured with.
    pub fn config(&self) -> DashifIngestConfig {
        self.config
    }

    /// Replace the caller's [`DamagePolicy`]. The default reports everything;
    /// a `Fail` disposition stops the request with [`SessionError::Damage`].
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    fn report(&mut self, damage: Damage) -> Result<(), SessionError> {
        let damage = self
            .damage_policy
            .admit(damage)
            .map_err(SessionError::Damage)?;
        let program = self.new_program_emitted.then_some(ProgramId::new(0));
        self.pending_events
            .push_back(SessionEvent::damage(program, damage));
        Ok(())
    }

    fn report_staged(&mut self, staged: &Staged) -> Result<(), SessionError> {
        for damage in &staged.damage {
            self.report(damage.clone())?;
        }
        for skipped in &staged.skipped {
            self.report(skipped_track(skipped))?;
        }
        Ok(())
    }

    /// Construct an empty session with `config`. No manifest has been
    /// received yet.
    pub fn new(config: DashifIngestConfig) -> Self {
        Self {
            config,
            damage_policy: DamagePolicy::default(),
            grouping: None,
            rep_order: Vec::new(),
            reps: HashMap::new(),
            ingest_state: IngestState::new(),
            established_emitted: false,
            new_program_emitted: false,
            pending_events: VecDeque::new(),
            active_segments: HashSet::new(),
        }
    }

    fn on_header(&mut self, rep_id: &str, bytes: &[u8]) -> Result<(), SessionError> {
        if self.grouping.is_none() {
            return Err(SessionError::Ingest(IngestError::NoManifest));
        }
        if !self.reps.contains_key(rep_id) {
            return Err(SessionError::Ingest(IngestError::BadRequest));
        }

        // A repeat header describing the same tracks: idempotent restart
        // (§6.2.19), whatever time stamps it carries.
        let info = demux::init_info(bytes, self.config.isobmff_limits);
        let is_identical = self.reps.get(rep_id).is_some_and(|rep| {
            rep.header_bytes.as_deref() == Some(bytes)
                || (rep.local_tracks.is_some()
                    && rep.local_tracks.as_deref() == info.as_ref().ok().map(|i| &*i.specs))
        });
        if is_identical {
            debug!("dashif-ingest: identical header repeat ignored for {rep_id}");
            self.ingest_state.on_header(rep_id);
            return Ok(());
        }

        // Different header for an already-live Representation is a new generation.
        if self.new_program_emitted
            && self
                .reps
                .get(rep_id)
                .is_some_and(|r| r.header_bytes.is_some())
        {
            return Err(SessionError::Ingest(IngestError::HeaderChanged));
        }

        // Demux init: must carry at least one track.
        let info = info.map_err(SessionError::Demux)?;
        if info.specs.is_empty() {
            return Err(SessionError::Ingest(IngestError::BadRequest));
        }
        let mut stage =
            SegmentStage::new(bytes, self.config.isobmff_limits).map_err(SessionError::Demux)?;
        let init_events = stage.take_init_events();

        let rep = self
            .reps
            .get_mut(rep_id)
            .ok_or(SessionError::Ingest(IngestError::Internal))?;
        rep.header_bytes = Some(bytes.to_vec());
        rep.init_bytes = Some(bytes.to_vec());
        rep.local_tracks = Some(info.specs);
        rep.demux = Some(stage);

        self.report_staged(&init_events)?;
        self.ingest_state.on_header(rep_id);

        // Once every Representation has a header, announce the program.
        if !self.new_program_emitted
            && self.rep_order.iter().all(|id| {
                self.reps
                    .get(id)
                    .map(|r| r.header_bytes.is_some())
                    .unwrap_or(false)
            })
        {
            self.emit_new_program()?;
            self.flush_buffered();
        }

        Ok(())
    }

    fn emit_new_program(&mut self) -> Result<(), SessionError> {
        let mut next_track_id = Some(TrackId::new(1));
        let mut ids_exhausted = false;
        let mut specs = Vec::new();
        for rep_id in self.rep_order.clone() {
            let Some(rep) = self.reps.get_mut(&rep_id) else {
                continue;
            };
            let local_tracks = rep.local_tracks.clone().unwrap_or_default();
            let mut l2g = HashMap::new();
            for spec in &local_tracks {
                let Some(global_id) = next_track_id else {
                    ids_exhausted = true;
                    continue;
                };
                next_track_id = global_id.checked_next();
                l2g.insert(spec.track_id, global_id);
                let mut remapped = spec.clone();
                remapped.track_id = global_id;
                specs.push(remapped);
            }
            rep.local_to_global = Some(l2g);
        }
        self.pending_events.push_back(SessionEvent::NewProgram {
            program: ProgramId::new(0),
            tracks: specs,
        });
        self.new_program_emitted = true;
        if ids_exhausted {
            self.report(Damage::new(
                DamageKind::TrackDropped,
                Severity::Degraded,
                "track past the largest track id",
            ))?;
        }
        Ok(())
    }

    fn flush_buffered(&mut self) {
        for rep_id in self.rep_order.clone() {
            let Some(rep) = self.reps.get_mut(&rep_id) else {
                continue;
            };
            let l2g = match &rep.local_to_global {
                Some(m) => m.clone(),
                None => continue,
            };
            let buffered = std::mem::take(&mut rep.buffered);
            for (local_id, sample) in buffered {
                if let Some(&global_id) = l2g.get(&local_id) {
                    self.pending_events.push_back(SessionEvent::Sample {
                        program: ProgramId::new(0),
                        track_id: global_id,
                        retention: RetentionClass::Timed,
                        sample,
                    });
                }
            }
        }
    }

    /// Demux one `styp`..`mdat` group through the Representation's long-lived
    /// stage, creating the stage from the header on first use. A stage the
    /// reader refuses is dropped, so the next segment starts from a fresh one.
    fn demux_group(&mut self, rep_id: &str, group: &[u8]) -> Result<demux::Staged, SessionError> {
        let init = self
            .reps
            .get(rep_id)
            .and_then(|r| r.init_bytes.clone())
            .ok_or(SessionError::Ingest(IngestError::SegmentWithoutHeader))?;
        let rep = self
            .reps
            .get_mut(rep_id)
            .ok_or(SessionError::Ingest(IngestError::Internal))?;
        let mut reinit = None;
        if rep.demux.is_none() {
            let mut stage = SegmentStage::new(&init, self.config.isobmff_limits)
                .map_err(SessionError::Demux)?;
            reinit = Some(stage.take_init_events());
            rep.demux = Some(stage);
        }
        let result = match rep.demux.as_mut() {
            Some(stage) => stage.demux(group),
            None => Err(transmux::Error::InvalidInput("MP4 demux stage missing")),
        };
        if result.is_err() {
            rep.demux = None;
        }
        if let Some(init_events) = reinit {
            self.report_staged(&init_events)?;
        }
        result.map_err(SessionError::Demux)
    }

    fn on_segment(
        &mut self,
        rep_id: &str,
        number: Option<u64>,
        time: Option<u64>,
        bytes: &[u8],
    ) -> Result<(), SessionError> {
        let mut handle = self.begin_segment(rep_id, number, time)?;
        if let Err(e) = self.push_segment_bytes(&mut handle, bytes) {
            self.active_segments.remove(rep_id);
            // drop handle
            let _ = handle;
            return Err(e);
        }
        self.finish_segment(handle)
    }

    /// Open one segment for `rep` with its `number`/`time` from the URL.
    /// Returns [`IngestError::SegmentInProgress`] if a segment is already
    /// open, or the header/manifest errors when prerequisites are absent.
    /// Duplicate segments are marked to be swallowed when bytes arrive.
    pub fn begin_segment(
        &mut self,
        rep: impl AsRef<str>,
        number: Option<u64>,
        time: Option<u64>,
    ) -> Result<SegmentHandle, SessionError> {
        let rep_id = rep.as_ref();
        if self.grouping.is_none() {
            return Err(SessionError::Ingest(IngestError::NoManifest));
        }
        if !self.reps.contains_key(rep_id) {
            return Err(SessionError::Ingest(IngestError::BadRequest));
        }
        if !self.ingest_state.has_header(rep_id) {
            return Err(SessionError::Ingest(IngestError::SegmentWithoutHeader));
        }
        if self.active_segments.contains(rep_id) {
            return Err(SessionError::Ingest(IngestError::SegmentInProgress));
        }
        let disp = self
            .ingest_state
            .on_segment(rep_id, number, time)
            .map_err(SessionError::Ingest)?;

        if disp == super::SegmentDisposition::Regression {
            warn!("dashif-ingest: segment regression for {rep_id}");
            self.report(Damage::new(
                DamageKind::MediaUnitDamaged,
                Severity::Informational,
                "segment (out of order)",
            ))?;
        }

        self.active_segments.insert(rep_id.to_string());

        Ok(SegmentHandle {
            rep_id: rep_id.to_string(),
            skip: disp == super::SegmentDisposition::Duplicate,
            buf: Vec::new(),
            scanned: 0,
            media: SegmentMedia::default(),
            timeline: None,
        })
    }

    /// Go on with an upload another session began, whose Representation has
    /// the same header here ([`Successor`](super::takeover::Successor)).
    pub fn resume_segment(&mut self, handle: &SegmentHandle) -> Result<(), SessionError> {
        if !self.ingest_state.has_header(&handle.rep_id) {
            return Err(SessionError::Ingest(IngestError::SegmentWithoutHeader));
        }
        if !self.active_segments.insert(handle.rep_id.clone()) {
            return Err(SessionError::Ingest(IngestError::SegmentInProgress));
        }
        Ok(())
    }

    /// How the segment that starts with `bytes` follows the media of `rep` so
    /// far; `None` while its first `moof` is not whole.
    #[must_use]
    pub fn timeline(&self, rep: &str, bytes: &[u8]) -> Option<Timeline> {
        let start = super::cmaf_sender::first_decode_time(bytes)?;
        let position = self.reps.get(rep).map(|r| &r.position);
        let Some((position, end)) = position.and_then(|p| Some((p, p.end?))) else {
            return Some(Timeline::Continues);
        };
        let apart = start.max(end) - start.min(end);
        let known = apart <= position.sample || position.starts.contains(&start);
        Some(if known {
            Timeline::Continues
        } else {
            Timeline::Jumps
        })
    }

    fn note_segment(&mut self, rep_id: &str, group: &[u8]) {
        if let Some(start) = super::cmaf_sender::first_decode_time(group)
            && let Some(rep) = self.reps.get_mut(rep_id)
            && rep.position.end.is_some()
        {
            rep.position.starts.truncate(KNOWN_SEGMENTS - 1);
            rep.position.starts.push_front(start);
        }
    }

    /// Record one demuxed fragment and return the duration of its longest
    /// track.
    fn note_fragment(
        &mut self,
        rep_id: &str,
        group: &[u8],
        staged: &Staged,
    ) -> std::time::Duration {
        let Some(rep) = self.reps.get_mut(rep_id) else {
            return std::time::Duration::ZERO;
        };
        let specs = rep.local_tracks.as_deref().unwrap_or_default();
        let ticks = |sample: &transmux::ir::Sample| {
            u64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0))
        };
        let longest = staged
            .tracks
            .iter()
            .filter_map(|(local, samples)| {
                let spec = specs.iter().find(|s| s.track_id.value() == *local)?;
                let length: u64 = samples.iter().map(ticks).sum();
                let duration = super::cmaf_source::ticks_to_duration(length, spec.timescale.get());
                Some((duration, length, samples.last().map_or(0, ticks)))
            })
            .max();
        let (duration, length, sample) = longest.unwrap_or_default();
        if let Some(start) = super::cmaf_sender::first_decode_time(group) {
            rep.position.end = Some(start.saturating_add(length));
            rep.position.sample = sample;
        }
        duration
    }

    /// Supply the next bytes of an open segment. Complete `styp`/`moof`/`mdat`
    /// box groups are demuxed and emitted as soon as their `mdat` ends; the
    /// remainder stays buffered in the handle. Duplicate segments are
    /// consumed without emission.
    pub fn push_segment_bytes(
        &mut self,
        handle: &mut SegmentHandle,
        bytes: &[u8],
    ) -> Result<(), SessionError> {
        handle.buf.extend_from_slice(bytes);

        if handle.skip {
            // Swallow complete box groups (detect lmsg on a leading styp) but
            // emit nothing.
            while let Some(e) = next_group_end(handle) {
                self.detect_styp_lmsg(&handle.rep_id, &handle.buf[..e]);
                handle.buf.drain(..e);
                handle.scanned = 0;
            }
            return Ok(());
        }

        while let Some(e) = next_group_end(handle) {
            let group = handle.buf[..e].to_vec();
            self.detect_styp_lmsg(&handle.rep_id, &group);

            if handle.timeline.is_none() {
                handle.timeline = self.timeline(&handle.rep_id, &group);
                self.note_segment(&handle.rep_id, &group);
            }
            let staged = self.demux_group(&handle.rep_id, &group)?;
            self.report_staged(&staged)?;
            handle
                .media
                .add(self.note_fragment(&handle.rep_id, &group, &staged));

            if self.new_program_emitted {
                let l2g = self
                    .reps
                    .get(&handle.rep_id)
                    .and_then(|r| r.local_to_global.clone())
                    .unwrap_or_default();
                for (local, samples) in staged.tracks {
                    if let Some(&global_id) = l2g.get(&TrackId::new(local)) {
                        for sample in samples {
                            self.pending_events.push_back(SessionEvent::Sample {
                                program: ProgramId::new(0),
                                track_id: global_id,
                                retention: RetentionClass::Timed,
                                sample,
                            });
                        }
                    }
                }
            } else {
                let new_count: usize = staged.tracks.iter().map(|(_, t)| t.len()).sum();
                let rep = self
                    .reps
                    .get_mut(&handle.rep_id)
                    .ok_or(SessionError::Ingest(IngestError::Internal))?;
                if rep.buffered.len() + new_count > self.config.max_buffered_samples {
                    return Err(SessionError::Ingest(IngestError::Internal));
                }
                for (local, samples) in staged.tracks {
                    let track_id = TrackId::new(local);
                    for sample in samples {
                        rep.buffered.push((track_id, sample));
                    }
                }
            }

            handle.buf.drain(..e);
            handle.scanned = 0;
        }

        Ok(())
    }

    /// Close an open segment, flushing any complete box group and reporting
    /// an incomplete remainder as damaged (§5.3.5e).
    pub fn finish_segment(&mut self, mut handle: SegmentHandle) -> Result<(), SessionError> {
        let push_res = self.push_segment_bytes(&mut handle, &[]);
        let rep_id = handle.rep_id.clone();
        if let Err(e) = push_res {
            self.active_segments.remove(&rep_id);
            return Err(e);
        }

        if handle.skip {
            self.active_segments.remove(&rep_id);
            return Ok(());
        }

        if !handle.buf.is_empty() {
            self.active_segments.remove(&rep_id);
            self.report(truncated_segment("segment (incomplete box group)"))?;
            return Err(SessionError::Ingest(IngestError::BadRequest));
        }
        self.active_segments.remove(&rep_id);
        Ok(())
    }

    /// Discard a partially-streamed segment (P3b): drop any buffered remainder
    /// without emitting it. Chunks already published stay published.
    pub fn abort_segment(&mut self, handle: SegmentHandle) -> Result<(), SessionError> {
        self.active_segments.remove(&handle.rep_id);
        if handle.skip || handle.buf.is_empty() {
            return Ok(());
        }
        self.report(truncated_segment("segment (aborted)"))
    }

    fn detect_styp_lmsg(&mut self, rep_id: &str, bytes: &[u8]) {
        if let Ok((boxref, _)) = isobmff::parse_box(bytes)
            && boxref.header.box_type.is(&isobmff::segments::STYP)
        {
            let body = boxref.body;
            if body.len() >= STYP_BRANDS_OFFSET {
                let mut i = STYP_BRANDS_OFFSET;
                let mut slat_count = 0usize;
                while i + BRAND_LEN <= body.len() {
                    let brand = &body[i..i + BRAND_LEN];
                    if brand == b"lmsg" {
                        self.ingest_state.mark_last(rep_id);
                    } else if brand == b"slat" {
                        slat_count += 1;
                    }
                    i += BRAND_LEN;
                }
                if slat_count > 0 {
                    debug!("dashif-ingest: slat brand count {slat_count} for {rep_id}");
                }
            }
        }
    }
}

fn truncated_segment(what: &'static str) -> Damage {
    Damage::new(DamageKind::InputTruncated, Severity::Degraded, what)
}

/// The end of the next complete `mdat` group in the handle's buffer.
fn next_group_end(handle: &mut SegmentHandle) -> Option<usize> {
    next_box_end(&handle.buf, &mut handle.scanned, isobmff::segments::MDAT)
}

/// The end of the next whole box of type `wanted` in `buf`, resuming where the
/// last call stopped. Another box that runs to the end of the buffer (`size` 0)
/// is never passed, as it never ends.
fn next_box_end(
    buf: &[u8],
    resume_at: &mut usize,
    wanted: [u8; isobmff::box_types::BOX_TYPE_SIZE],
) -> Option<usize> {
    let base = *resume_at;
    let mut scanned = base;
    let mut end = None;
    for step in isobmff::BoxIter::new(&buf[base..]) {
        let Ok(bx) = step else { break };
        if bx.header.box_type.is(&wanted) {
            end = Some(base + bx.end);
            break;
        }
        if bx.header.size == 0 {
            break;
        }
        scanned = base + bx.end;
    }
    *resume_at = scanned;
    end
}

fn skipped_track(skipped: &SkippedTrack) -> Damage {
    let damage = Damage::new(DamageKind::TrackDropped, Severity::Degraded, "track");
    match skipped.track_id {
        Some(track) => damage.with_track(track),
        None => damage,
    }
}

impl Stage for DashifIngestSession {
    type In<'a> = IngestObject<'a>;
    type Out = SessionEvent;
    type Error = SessionError;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<(), Self::Error> {
        match input.kind {
            ObjectKind::Probe => Ok(()),
            ObjectKind::Manifest(super::ManifestFormat::Dash) => {
                if self.grouping.is_some() {
                    debug!("dashif-ingest: re-sent manifest ignored");
                    return Ok(());
                }
                let g = ManifestGrouping::from_mpd(input.bytes, &self.config.mpd_limits)
                    .map_err(SessionError::Ingest)?;
                self.rep_order = g.switching_sets.iter().flatten().cloned().collect();
                for id in &self.rep_order {
                    self.reps.entry(id.clone()).or_default();
                }
                self.grouping = Some(g);
                if !self.established_emitted {
                    self.pending_events.push_back(SessionEvent::Established);
                    self.established_emitted = true;
                }
                Ok(())
            }
            ObjectKind::Manifest(super::ManifestFormat::Hls) => {
                debug!("dashif-ingest: HLS manifest ignored (§6.2.17e)");
                self.report(Damage::new(
                    DamageKind::MetadataSkipped,
                    Severity::Informational,
                    "manifest (HLS)",
                ))
            }
            ObjectKind::Header { representation_id } => {
                self.on_header(&representation_id, input.bytes)
            }
            ObjectKind::Segment {
                representation_id,
                number,
                time,
            } => self.on_segment(&representation_id, number, time, input.bytes),
        }
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.pending_events.pop_front()
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: self.config.max_read_bytes,
        }
    }
}

impl IngestSession for DashifIngestSession {
    type Request = std::convert::Infallible;

    fn poll_transmit(&mut self) -> Option<Self::Request> {
        None
    }
}

// end of file

#[cfg(test)]
mod tests {
    use super::{DashifIngestConfig, DashifIngestSession, IngestObject, ObjectKind};
    use broadcast_core::damage::{DamageKind, Severity};
    use broadcast_core::stage::{Demand, Instant, Stage};
    use transmux::FragmentTrackData;
    use transmux::dash::DashPackager;
    use transmux::pipeline::{build_init_segment, build_media_segment};

    pub(super) fn ingest_config() -> DashifIngestConfig {
        DashifIngestConfig::new(
            super::DashifIngestLimits {
                max_object_bytes: 64 << 20,
                max_buffered_object_bytes: 8 << 20,
                buffered_budget_bytes: 64 << 20,
                max_buffered_samples: 64,
                max_read_bytes: 65_536,
            },
            crate::client::test_support::pull_limits().isobmff_limits,
            crate::client::test_support::pull_limits().limits,
        )
    }

    fn styp(brands: &[&[u8; 4]]) -> Vec<u8> {
        let size = 8 + 8 + brands.len() * 4;
        let mut v = u32::try_from(size).unwrap().to_be_bytes().to_vec();
        v.extend_from_slice(b"styp");
        v.extend_from_slice(b"msdh");
        v.extend_from_slice(&[0, 0, 0, 0]);
        for b in brands {
            v.extend_from_slice(*b);
        }
        v
    }

    use super::{SegmentHandle, next_group_end};

    const FREE_BOX: [u8; 8] = [0, 0, 0, 8, b'f', b'r', b'e', b'e'];
    const FRAME: usize = 16 * 1024;

    fn handle() -> SegmentHandle {
        SegmentHandle {
            rep_id: "1".to_string(),
            skip: false,
            buf: Vec::new(),
            scanned: 0,
            media: super::SegmentMedia::default(),
            timeline: None,
        }
    }

    /// Each frame is walked from where the last one stopped: after every
    /// frame the scanned mark sits at the end of the last whole box.
    #[test]
    fn a_frame_is_scanned_from_where_the_last_one_stopped() {
        const FRAMES: usize = 64;
        const CUT: usize = 3;
        let mut h = handle();
        let boxes: Vec<u8> = FREE_BOX
            .iter()
            .copied()
            .cycle()
            .take(FRAME * FRAMES + CUT)
            .collect();
        let mut at = 0;
        while at < boxes.len() {
            let end = (at + FRAME).min(boxes.len());
            h.buf.extend_from_slice(&boxes[at..end]);
            at = end;
            assert!(next_group_end(&mut h).is_none());
            assert_eq!(h.scanned, h.buf.len() / FREE_BOX.len() * FREE_BOX.len());
        }
        let mut mdat = vec![0, 0, 0, 8, b'm', b'd', b'a', b't'];
        h.buf.extend_from_slice(&FREE_BOX[CUT..]);
        h.buf.append(&mut mdat);
        assert_eq!(next_group_end(&mut h), Some(h.buf.len()));
    }

    #[test]
    fn a_box_that_never_ends_is_not_passed() {
        let mut h = handle();
        h.buf.extend_from_slice(&FREE_BOX);
        h.buf
            .extend_from_slice(&[0, 0, 0, 0, b'f', b'r', b'e', b'e', 1, 2, 3]);
        assert!(next_group_end(&mut h).is_none());
        assert_eq!(h.scanned, FREE_BOX.len());
    }

    #[test]
    fn the_lmsg_brand_marks_the_end_of_a_representation() {
        let mut s = DashifIngestSession::new(ingest_config());
        s.detect_styp_lmsg("V", &styp(&[b"msdh", b"msix", b"lmsg"]));
        assert!(s.ingest_state.is_last("V"));
        assert!(!s.ingest_state.is_last("A"));
    }

    #[test]
    fn a_styp_without_lmsg_does_not_mark_the_end() {
        let mut s = DashifIngestSession::new(ingest_config());
        s.detect_styp_lmsg("V", &styp(&[b"msdh", b"msix", b"slat"]));
        assert!(!s.ingest_state.is_last("V"));
    }

    #[test]
    fn a_styp_body_shorter_than_two_brand_words_marks_nothing() {
        let mut s = DashifIngestSession::new(ingest_config());
        let mut boxed = 12u32.to_be_bytes().to_vec();
        boxed.extend_from_slice(b"styp");
        boxed.extend_from_slice(b"lmsg");
        s.detect_styp_lmsg("V", &boxed);
        assert!(!s.ingest_state.is_last("V"));
    }

    #[test]
    fn a_duplicate_segment_still_marks_the_end_of_the_representation() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 1);
        s.on_segment("1", Some(1), None, &seg).expect("accepted");
        let mut last = styp(&[b"msdh", b"msix", b"lmsg"]);
        last.extend_from_slice(&seg);
        s.on_segment("1", Some(1), None, &last)
            .expect("a duplicate is swallowed");
        assert!(
            s.ingest_state.is_last("1"),
            "the lmsg brand of a duplicate segment still marks the end"
        );
    }

    #[test]
    fn the_demand_is_the_read_buffer() {
        let s = DashifIngestSession::new(ingest_config());
        let d = s.demand();
        assert_eq!(d, Demand::Next { hint: 65_536 });
        assert!(!matches!(d, broadcast_core::stage::Demand::Saturated));
        assert_ne!(d, Demand::default());
    }

    fn media_and_mpd() -> (Vec<u8>, test_harness::collect::Collected) {
        let ts = test_fixtures::read("ts/h264-aac.ts");

        let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
        let specs: Vec<_> = media.tracks.iter().map(|t| t.spec.clone()).collect();
        let mpd = DashPackager::new(core::time::Duration::from_secs(2))
            .render(&specs, &test_harness::collect::segment_log(&media))
            .expect("package");
        (mpd.into_bytes(), media)
    }

    fn init_of(media: &test_harness::collect::Collected, track: usize) -> Vec<u8> {
        build_init_segment(
            std::slice::from_ref(&media.tracks[track].spec),
            media.movie_timescale,
        )
        .expect("init")
    }

    fn segment_of(media: &test_harness::collect::Collected, track: usize, count: usize) -> Vec<u8> {
        let t = &media.tracks[track];
        let mut many = Vec::new();
        for i in 0..count {
            many.push(t.samples[i % t.samples.len()].clone());
        }
        let ftd = FragmentTrackData::new(t.spec.track_id, t.start_decode_time, &many);
        build_media_segment(1, &[ftd]).expect("seg")
    }

    fn session_with_one_header() -> (DashifIngestSession, test_harness::collect::Collected) {
        let (mpd, media) = media_and_mpd();
        let mut s = DashifIngestSession::new(ingest_config());
        let now = Instant::from_nanos(0);
        s.feed(
            IngestObject {
                kind: ObjectKind::Manifest(super::super::ManifestFormat::Dash),
                bytes: &mpd,
            },
            now,
        )
        .unwrap();
        s.feed(
            IngestObject {
                kind: ObjectKind::Header {
                    representation_id: "1".into(),
                },
                bytes: &init_of(&media, 0),
            },
            now,
        )
        .unwrap();
        assert!(
            !s.new_program_emitted,
            "the second Representation still has no header"
        );
        (s, media)
    }

    #[test]
    fn buffering_accepts_exactly_sixty_four_samples() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 64);
        s.on_segment("1", Some(1), None, &seg).expect("64 buffered");
    }

    #[test]
    fn buffering_refuses_the_sixty_fifth_sample() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 64);
        s.on_segment("1", Some(1), None, &seg).expect("64 buffered");
        let one = segment_of(&media, 0, 1);
        let r = s.on_segment("1", Some(2), None, &one);
        assert!(
            matches!(
                r,
                Err(super::SessionError::Ingest(super::IngestError::Internal))
            ),
            "{r:?}"
        );
    }

    fn reports(s: &mut DashifIngestSession) -> Vec<broadcast_core::damage::Damage> {
        std::iter::from_fn(|| s.poll())
            .filter_map(|event| match event {
                media_plane::ingress::SessionEvent::Damage { damage, .. } => Some(damage),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_clean_upload_reports_nothing() {
        let (mut s, media) = session_with_one_header();
        s.on_segment("1", Some(1), None, &segment_of(&media, 0, 1))
            .expect("accepted");
        assert!(reports(&mut s).is_empty());
    }

    #[test]
    fn an_idempotent_restart_reports_nothing() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 1);
        s.on_segment("1", Some(1), None, &seg).expect("accepted");
        reports(&mut s);
        s.feed(
            IngestObject {
                kind: ObjectKind::Header {
                    representation_id: "1".into(),
                },
                bytes: &init_of(&media, 0),
            },
            Instant::from_nanos(0),
        )
        .expect("identical repeat accepted");
        s.on_segment("1", Some(1), None, &seg)
            .expect("duplicate swallowed");
        assert!(reports(&mut s).is_empty());
    }

    #[test]
    fn an_hls_manifest_is_reported_as_metadata_skipped() {
        let mut s = DashifIngestSession::new(ingest_config());
        s.feed(
            IngestObject {
                kind: ObjectKind::Manifest(super::super::ManifestFormat::Hls),
                bytes: b"#EXTM3U\n",
            },
            Instant::from_nanos(0),
        )
        .expect("ignored, not refused");
        let got = reports(&mut s);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind(), DamageKind::MetadataSkipped);
        assert_eq!(got[0].severity(), Severity::Informational);
    }

    #[test]
    fn an_out_of_order_segment_is_reported_as_damaged() {
        let (mut s, media) = session_with_one_header();
        s.on_segment("1", Some(2), None, &segment_of(&media, 0, 1))
            .expect("accepted");
        reports(&mut s);
        s.on_segment("1", Some(1), None, &segment_of(&media, 0, 1))
            .expect("delivered");
        let got = reports(&mut s);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind(), DamageKind::MediaUnitDamaged);
        assert_eq!(got[0].what(), "segment (out of order)");
    }

    #[test]
    fn samples_of_an_undeclared_track_are_one_report_per_segment() {
        let (mut s, media) = session_with_one_header();
        s.on_segment("1", Some(1), None, &segment_of(&media, 1, 3))
            .expect("accepted");
        let got = reports(&mut s);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind(), DamageKind::MediaUnitDropped);
        assert_eq!(got[0].severity(), Severity::Degraded);
    }

    #[test]
    fn a_truncated_segment_is_reported_and_refused() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 1);
        let mut handle = s.begin_segment("1", Some(1), None).expect("begun");
        s.push_segment_bytes(&mut handle, &seg[..seg.len() - 1])
            .expect("pushed");
        assert!(s.finish_segment(handle).is_err(), "refused as before");
        let got = reports(&mut s);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind(), DamageKind::InputTruncated);
    }

    #[test]
    fn an_aborted_partial_segment_is_reported() {
        let (mut s, media) = session_with_one_header();
        let seg = segment_of(&media, 0, 1);
        let mut handle = s.begin_segment("1", Some(1), None).expect("begun");
        s.push_segment_bytes(&mut handle, &seg[..seg.len() - 1])
            .expect("pushed");
        s.abort_segment(handle).expect("aborted");
        let got = reports(&mut s);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind(), DamageKind::InputTruncated);
        assert_eq!(got[0].what(), "segment (aborted)");
    }

    #[test]
    fn a_fail_policy_stops_the_request_with_the_report() {
        let mut s = DashifIngestSession::new(ingest_config()).with_damage_policy(
            broadcast_core::damage::DamagePolicy::default().fail_on(Severity::Informational),
        );
        match s.feed(
            IngestObject {
                kind: ObjectKind::Manifest(super::super::ManifestFormat::Hls),
                bytes: b"#EXTM3U\n",
            },
            Instant::from_nanos(0),
        ) {
            Err(super::SessionError::Damage(error)) => {
                assert_eq!(error.damage().kind(), DamageKind::MetadataSkipped);
            }
            other => panic!("expected the damage stop, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod ingest_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn ingest_object_cap_is_equal_on_every_profile() {
        for profile in Profile::ALL {
            assert_eq!(
                DashifIngestLimits::for_profile(profile).max_object_bytes,
                64 * 1024 * 1024
            );
        }
    }

    #[test]
    fn ingest_presets_pin_every_server_field_as_a_literal() {
        let l = DashifIngestLimits::for_profile(Profile::Server);
        assert_eq!(l.max_object_bytes, 64 * 1024 * 1024);
        assert_eq!(l.max_buffered_object_bytes, 256 * 1024 * 1024);
        assert_eq!(l.buffered_budget_bytes, 256 * 1024 * 1024);
        assert_eq!(l.max_buffered_samples, 4096);
        assert_eq!(l.max_read_bytes, 16 * 1024 * 1024);
    }

    #[test]
    fn ingest_presets_pin_every_headend_field_as_a_literal() {
        let l = DashifIngestLimits::for_profile(Profile::Headend);
        assert_eq!(l.max_object_bytes, 64 * 1024 * 1024);
        assert_eq!(l.max_buffered_object_bytes, 256 * 1024 * 1024);
        assert_eq!(l.buffered_budget_bytes, 512 * 1024 * 1024);
        assert_eq!(l.max_buffered_samples, 16 * 1024);
        assert_eq!(l.max_read_bytes, 64 * 1024 * 1024);
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let l = DashifIngestLimits::for_profile(p);
            [
                l.max_buffered_object_bytes,
                l.buffered_budget_bytes,
                l.max_buffered_samples,
                l.max_read_bytes,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
