//! fMP4 / CMAF structural conformance validator — the fMP4 analogue of a
//! TR 101 290 monitor.
//!
//! Walks the ISOBMFF box tree of an initialization and/or media segment and
//! reports structural conformance issues ([`ConformanceIssue`], graded by
//! [`Severity`]) against ISO/IEC 14496-12:2026 (ISOBMFF) and the DASH-IF
//! structural conventions it holds. The text of ISO/IEC 23000-19 (CMAF) is not
//! held, so no check cites a clause of it: a CMAF rule is kept as an `Error` or
//! `Warning` only where a held document states it (DASH-IF IOP 4.3, CTA-5001-E) or
//! GPAC, FFmpeg and Bento4 all write it, and what only some writers do is an
//! `Info` worded as the validator's reading. Every rule, its class and its
//! evidence is the table in `private/specs-verified/de-facto/isobmff/cmaf.md`. It never
//! decodes media — it only inspects box structure, presence, ordering, and
//! the sample-size / `data_offset` arithmetic.
//!
//! Parsing is done with the crate's own box walker ([`isobmff::BoxIter`] /
//! [`isobmff::parse_box`]) and the `movie_fragment` field parsers, so malformed
//! input yields issues rather than panics: every fallible read is matched, and
//! nothing is `unwrap`ped on parsed lengths.
//!
//! # Checks
//!
//! ## Initialization segment ([`validate_init_segment`], ISO/IEC 14496-12:2026)
//! - **`init.ftyp.missing`** (ERROR) — `ftyp` must be the first box (§5.2).
//! - **`init.ftyp.not-first`** (ERROR) — a box precedes `ftyp` (§5.2, §7.3.4).
//! - **`init.moov.missing`** (ERROR) — a `moov` box is required (§8.2.1).
//! - **`init.mvhd.missing`** (ERROR) — `moov` must contain `mvhd` (§8.2.2).
//! - **`init.trak.missing`** (ERROR) — `moov` must contain ≥1 `trak` (§8.3.1).
//! - **`init.trak.incomplete`** (ERROR) — each `trak` needs `tkhd` (§8.3.2) +
//!   `mdia`(`mdhd` §8.4.2, `hdlr` §8.4.3, `minf`(`stbl`(`stsd` §8.5.2))).
//! - **`init.mvex.missing`** (WARNING) — a fragmented movie's `moov` should
//!   carry `mvex`/`trex` (§8.8.1/§8.8.3); its absence means the init segment
//!   is not marked fragmented.
//!
//! ## `cmf2` (what GPAC's `cmf2` writer does; each an `Info`)
//! - **`init.cmf2.edit-list`** — a `cmf2` CMAF header (no fragments in the same
//!   bytes) whose video track carries an `edts`.
//! - **`media.cmf2.trun-version`** — a `cmf2` video track's `trun` is version 0.
//! - **`media.cmf2.sample-duration`** / **`media.cmf2.sample-size`** /
//!   **`media.cmf2.sample-flags`** — a `cmf2` fragment leaves a sample's
//!   duration, size or flags to the `trex` defaults instead of its own
//!   `tfhd`/`trun`.
//!
//! `cmf2` is in force when the init segment's `ftyp` or the segment's `styp`
//! declares it.
//!
//! ## Media segment ([`validate_media_segment`], ISO/IEC 14496-12:2026 + CMAF)
//! - **`media.styp.missing`** (INFO) — no `styp`; GPAC and FFmpeg write one,
//!   Bento4's `mp4dash` does not, and CTA-5001-E 3.2 lists it as optional.
//! - **`media.styp.brand`** (WARNING) — the `styp` brand set should include a
//!   segment brand: `msdh`/`msix`, a CMAF structural brand or a CMAF
//!   addressable-media-object brand (`cmfs`/`cmfl`/`cmff`/`cmfr`), as the MP4
//!   registry lists them.
//! - **`media.moof.missing`** (ERROR) — a media segment carries a `moof`
//!   (§8.8.4).
//! - **`media.mfhd.missing`** (ERROR) — `moof` must contain `mfhd` with a
//!   `sequence_number` (§8.8.5).
//! - **`media.traf.missing`** (ERROR) — `moof` must contain ≥1 `traf` (§8.8.6).
//! - **`media.tfhd.missing`** (ERROR) — each `traf` needs a `tfhd` (§8.8.7).
//! - **`media.tfdt.missing`** (ERROR) — each `traf` needs a `tfdt`: all three
//!   writers tested write it and DASH-IF IOP 4.3 6.2.5.2 relies on it, though
//!   §8.8.12 makes it optional.
//! - **`media.tfhd.default-base-is-moof`** (ERROR) — `default-base-is-moof` set
//!   (DASH-IF IOP 4.3 3.2.1; all three writers).
//! - **`media.sample.non-sync-first`** (WARNING) — a fragment starts with a
//!   non-sync sample (DASH-IF IOP 4.3 3.2.1: segments begin with a SAP of
//!   type 1 or 2; an LL part need not).
//! - **`media.trun.missing`** (ERROR) — each `traf` needs ≥1 `trun` (§8.8.8), unless its `tfhd` states
//!   `duration-is-empty` (§8.8.7) and a duration.
//! - **`media.moof.multi-traf`** (INFO) — a fragment carries several tracks;
//!   GPAC and Bento4 write one, FFmpeg several.
//! - **`media.mdat.missing`** (ERROR) — a `moof` must be followed by `mdat`
//!   (§8.8.4 / §8.1.1).
//! - **`media.mdat.orphan`** (ERROR) — an `mdat` with no preceding `moof`.
//! - **`media.mdat.overrun`** (ERROR) — the resolved `trun.data_offset` plus
//!   the sum of `trun` sample sizes must land within the `mdat` payload
//!   (§8.8.8: sample data is addressed inside `mdat`).
//! - **`media.sample.zero-duration`** (ERROR) — a sample duration of 0 is a
//!   timing fault (§8.8.8, `sample_duration`). A sample whose timing states a
//!   zero-tick span (`SampleTiming::timed_with_duration(.., 0)`) states one,
//!   so it is judged here; a timed sample whose span is merely unknown
//!   (`duration: None`) is reported by `media.sample.timing` below, not
//!   conflated with a declared zero. A track no init segment types is not
//!   video, and its zero keeps this report.
//! - **`media.sample.timing`** (WARNING) — a segment read without an IR
//!   (`SegmentOrigin::External`) whose `trun` duration is 0: the span is
//!   unknown, not zero. A segment this crate wrote
//!   (`SegmentOrigin::FromIr`) reports it too: for a track the init segment
//!   types as video, and — with no init segment — for every `traf`, since a
//!   segment does not say which of its tracks are video.
//!
//! ## Cross-segment ([`validate_cmaf_track`])
//! - **`track.tfdt.discontinuity`** — across consecutive segments the `tfdt`
//!   baseMediaDecodeTime against `prev.tfdt + Σ(prev sample durations)`, the
//!   durations resolved from the `trun`, the `tfhd` default and the init
//!   segment's `trex` default (a span that cannot be resolved is not judged).
//!   Less than the sum is an `Error` (§8.8.12.1: it shall not be less); more is
//!   a `Warning` (§8.8.12.1 extends the last sample to meet it; CTA-5001-E 3.1
//!   describes CMAF fragments without gaps).
//! - **`track.mfhd.sequence`** (WARNING) — `mfhd.sequence_number` should be
//!   strictly increasing across segments (§8.8.5).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use isobmff::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, BoxItem, BoxIter};
use isobmff::cmaf_brands::{CmafBrandKind, CmafBrands};
use isobmff::init_segment::EDTS;
use isobmff::init_segment::{
    HDLR, MDHD, MDIA, MINF, MOOV, MVEX, MVHD, STBL, STSD, TKHD, TRAK, TREX,
};
use isobmff::movie_fragment::MFHD;
use isobmff::movie_fragment::{
    MovieFragmentBox, MovieFragmentHeaderBox, TFDT, TFHD, TFHD_DEFAULT_BASE_IS_MOOF,
    TFHD_DURATION_IS_EMPTY, TRAF, TRUN, TrackFragmentBaseMediaDecodeTimeBox,
    TrackFragmentHeaderBox, TrackFragmentRunBox,
};
use isobmff::registered::Brand;
use isobmff::segments::{FTYP, FileTypeBox, MDAT, MOOF, STYP, SegmentTypeBox};

/// The brands a `styp` is expected to carry: the DASH segment brands `msdh` and
/// `msix` and the CMAF structural and addressable-media-object brands, all as
/// the MP4 registry lists them.
fn is_segment_brand(b: &[u8; BOX_TYPE_SIZE]) -> bool {
    let brand = Brand::from_fourcc(*b);
    matches!(brand, Brand::Msdh | Brand::Msix)
        || brand.cmaf_kind().is_some_and(|kind| {
            kind == CmafBrandKind::Structural || kind.identifies_addressable_media_object()
        })
}

/// The parsed `ftyp` of an init segment, if it has one that parses.
fn init_file_type(init: &[u8]) -> Option<FileTypeBox> {
    children(init)
        .iter()
        .find(|(t, _)| t == &FTYP)
        .and_then(|(_, bx)| styp_whole(init, bx))
        .and_then(|whole| FileTypeBox::parse_box(whole).ok())
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Severity of a [`ConformanceIssue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Severity {
    /// A structural violation that makes the segment non-conformant.
    Error,
    /// A deviation from a SHOULD-level convention; the segment may still play.
    Warning,
    /// An observation, not a defect: a shape the validator's authors read as
    /// a convention that real writers do not all follow, worded as the
    /// validator's reading and never as a requirement of a standard.
    Info,
}

impl Severity {
    /// Spec/label token for the severity, per the #204 label convention.
    pub fn name(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

broadcast_core::impl_spec_display!(Severity);

/// A single conformance finding: a severity, a stable machine-readable `code`,
/// and a human-readable `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ConformanceIssue {
    /// How serious the finding is.
    pub severity: Severity,
    /// Stable dotted identifier for the check (e.g. `media.tfdt.missing`).
    pub code: &'static str,
    /// Human-readable explanation, with the offending values.
    pub message: String,
}

impl ConformanceIssue {
    fn error(code: &'static str, message: String) -> Self {
        Self {
            severity: Severity::Error,
            code,
            message,
        }
    }
    fn warning(code: &'static str, message: String) -> Self {
        Self {
            severity: Severity::Warning,
            code,
            message,
        }
    }
    fn info(code: &'static str, message: String) -> Self {
        Self {
            severity: Severity::Info,
            code,
            message,
        }
    }
}

// ---------------------------------------------------------------------------
// Generic box-tree helpers (never panic on malformed input)
// ---------------------------------------------------------------------------

/// Walk the direct children of a container `body`, collecting `(fourcc, BoxItem)`
/// pairs. Stops cleanly at the first malformed child (so a truncated tail does
/// not panic and does not abort the whole walk with an error).
fn children(body: &[u8]) -> Vec<([u8; BOX_TYPE_SIZE], BoxItem<'_>)> {
    BoxIter::new(body)
        .map_while(|step| step.ok())
        .map(|bx| (bx.header.box_type.get(), bx))
        .collect()
}

/// Whether a container `body` has a direct child of the given four-CC.
fn has_child(body: &[u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    children(body).iter().any(|(t, _)| t == fourcc)
}

/// Return the body of the first direct child with the given four-CC.
fn child_body<'a>(body: &'a [u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<&'a [u8]> {
    children(body)
        .into_iter()
        .find(|(t, _)| t == fourcc)
        .map(|(_, bx)| bx.body)
}

// ---------------------------------------------------------------------------
// Init-segment validation
// ---------------------------------------------------------------------------

/// Validate a fMP4/CMAF **initialization segment** against ISO/IEC 14496-12:2026.
///
/// Returns every structural [`ConformanceIssue`] found (empty ⇒ conformant).
/// Malformed input is reported as issues, never a panic.
pub fn validate_init_segment(bytes: &[u8]) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    let top = children(bytes);

    // ftyp present and first (§5.2, §7.3.4).
    match top.iter().position(|(t, _)| t == &FTYP) {
        None => issues.push(ConformanceIssue::error(
            "init.ftyp.missing",
            "no ftyp box: an initialization segment must begin with ftyp (ISO/IEC 14496-12:2026 §5.2)"
                .to_string(),
        )),
        Some(0) => {}
        Some(pos) => issues.push(ConformanceIssue::error(
            "init.ftyp.not-first",
            format!(
                "ftyp is box #{} but must be the first box (ISO/IEC 14496-12:2026 §5.2, §7.3.4)",
                pos + 1
            ),
        )),
    }

    // moov present (§8.2.1).
    let Some(moov) = child_body(bytes, &MOOV) else {
        issues.push(ConformanceIssue::error(
            "init.moov.missing",
            "no moov box: an initialization segment requires a movie box (ISO/IEC 14496-12:2026 §8.2.1)"
                .to_string(),
        ));
        return issues;
    };

    validate_moov(moov, &mut issues);

    if let Some(ftyp) = init_file_type(bytes) {
        let brands = CmafBrands::from_file_type(&ftyp);
        let track_file = top.iter().any(|(t, _)| t == &MOOF);
        if brands.has(Brand::Cmf2) && !track_file {
            for id in init_video_tracks_with_edits(bytes) {
                issues.push(ConformanceIssue::info(
                    "init.cmf2.edit-list",
                    format!(
                        "cmf2 CMAF header: video track {id} carries an edts. GPAC's cmf2 writer omits it and DASH-IF IOP 4.3 6.2.5.2 keeps edit lists out of the video of bitstream-switching sets; no held document states a cmf2 rule (the validator's reading)"
                    ),
                ));
            }
        }
    }
    issues
}

fn validate_moov(moov: &[u8], issues: &mut Vec<ConformanceIssue>) {
    // mvhd (§8.2.2).
    if !has_child(moov, &MVHD) {
        issues.push(ConformanceIssue::error(
            "init.mvhd.missing",
            "moov has no mvhd (ISO/IEC 14496-12:2026 §8.2.2)".to_string(),
        ));
    }

    // ≥1 trak (§8.3.1).
    let traks: Vec<_> = children(moov)
        .into_iter()
        .filter(|(t, _)| t == &TRAK)
        .collect();
    if traks.is_empty() {
        issues.push(ConformanceIssue::error(
            "init.trak.missing",
            "moov has no trak: at least one track is required (ISO/IEC 14496-12:2026 §8.3.1)"
                .to_string(),
        ));
    }
    for (idx, (_, trak)) in traks.iter().enumerate() {
        validate_trak(trak.body, idx + 1, issues);
    }

    // mvex/trex — fragmented-movie marker (§8.8.1/§8.8.3).
    match child_body(moov, &MVEX) {
        None => issues.push(ConformanceIssue::warning(
            "init.mvex.missing",
            "moov has no mvex: the init segment is not marked as a fragmented movie (ISO/IEC 14496-12:2026 §8.8.1) — required for a fragmented (CMAF/DASH) workflow"
                .to_string(),
        )),
        Some(mvex) => {
            if !has_child(mvex, &TREX) {
                issues.push(ConformanceIssue::warning(
                    "init.mvex.missing",
                    "mvex has no trex: fragmented tracks need per-track defaults (ISO/IEC 14496-12:2026 §8.8.3)"
                        .to_string(),
                ));
            }
        }
    }
}

fn validate_trak(trak: &[u8], track_no: usize, issues: &mut Vec<ConformanceIssue>) {
    let mut missing: Vec<&str> = Vec::new();

    if !has_child(trak, &TKHD) {
        missing.push("tkhd");
    }
    match child_body(trak, &MDIA) {
        None => missing.push("mdia"),
        Some(mdia) => {
            if !has_child(mdia, &MDHD) {
                missing.push("mdia>mdhd");
            }
            if !has_child(mdia, &HDLR) {
                missing.push("mdia>hdlr");
            }
            match child_body(mdia, &MINF) {
                None => missing.push("mdia>minf"),
                Some(minf) => match child_body(minf, &STBL) {
                    None => missing.push("mdia>minf>stbl"),
                    Some(stbl) => {
                        if !has_child(stbl, &STSD) {
                            missing.push("mdia>minf>stbl>stsd");
                        }
                    }
                },
            }
        }
    }

    if !missing.is_empty() {
        issues.push(ConformanceIssue::error(
            "init.trak.incomplete",
            format!(
                "trak #{track_no} is missing required box(es): {} (ISO/IEC 14496-12:2026 §8.3.2/§8.4)",
                missing.join(", ")
            ),
        ));
    }
}

// ---------------------------------------------------------------------------
// Media-segment validation
// ---------------------------------------------------------------------------

/// A per-`traf` decode of the fields the validator needs downstream.
struct TrafInfo {
    /// `tfhd.track_id` (§8.8.7) — the key the cross-segment validator pairs
    /// trafs by, so a segment whose tracks are sparse or reordered is compared
    /// against the right predecessor (audit r05-W30b: pairing by traf *index*
    /// mis-paired them).
    track_id: Option<TrackId>,
    tfdt: Option<u64>,
    /// Sum of the `trun` sample durations across all `trun` of this `traf`.
    total_duration: u64,
    /// Whether every sample's duration was stated by its `trun`, the `tfhd`
    /// default or the init segment's `trex` default; without that the sum is
    /// not the fragment's span and a continuity check cannot use it.
    span_known: bool,
}

/// Decode of a media segment's fragment(s) (used by both the per-segment and
/// cross-segment validators).
///
/// Aggregated over **every** `moof` in the segment, not just the first (audit
/// r05-W30b): returning only the first fragment's info made
/// [`validate_cmaf_track`] compare a multi-fragment segment's *first* `tfdt`
/// against the next segment's, reporting a false
/// `track.tfdt.discontinuity`. Each track's durations are summed and its
/// decode-time span tracked, so the cross-segment check uses the segment's
/// real end.
struct MediaInfo {
    /// `mfhd.sequence_number` of the segment's **first** fragment (the value a
    /// playlist orders by).
    sequence_number: Option<u32>,
    /// Per-track aggregate, keyed by `tfhd.track_id`, in first-seen order.
    tracks: Vec<TrackFragmentInfo>,
}

/// One media segment's aggregate for a single track (across all its `moof`s).
struct TrackFragmentInfo {
    track_id: TrackId,
    /// Lowest `tfdt` seen for the track in this segment.
    first_tfdt: Option<u64>,
    /// Highest `tfdt + Σ durations` seen for the track in this segment.
    last_decode_end: Option<u64>,
    /// Total sample duration across the track's fragments in this segment.
    total_duration: u64,
    /// Whether every fragment's sample durations were resolvable.
    span_known: bool,
}

/// Where a media segment's timing came from: whether its sample spans are the
/// IR's own (`from_ir`) or were read without one.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentOrigin {
    /// Bytes this crate's fragment writer produced: every `trun` duration is
    /// the IR sample's span verbatim, so a zero states a declared zero span
    /// (`SampleTiming::Timed { duration: Some(0) }`) — the
    /// `media.sample.zero-duration` case.
    FromIr,
    /// Bytes from elsewhere: an IR never stated these spans, so a zero only
    /// says the span is unknown and is reported as `media.sample.timing`.
    External,
}

/// Validate a fMP4/CMAF **media segment** against ISO/IEC 14496-12:2026 + CMAF.
///
/// `origin` says whether the segment's sample spans are the IR's own (see
/// [`SegmentOrigin`]), which decides whether a zero duration is a declared
/// zero span or an unstated one.
///
/// A zero `trun` duration on a track this crate wrote is reported as
/// `media.sample.timing` whether or not the caller passed an initialization
/// segment: the segment does not type its tracks, so every `traf` is treated
/// as potentially video rather than judged as a declared zero-length sample.
///
/// Returns every structural [`ConformanceIssue`] found (empty ⇒ conformant).
/// Malformed input is reported as issues, never a panic.
pub fn validate_media_segment(
    bytes: &[u8],
    origin: SegmentOrigin,
    limits: &isobmff::Limits,
) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    validate_media_inner(bytes, origin, &[], None, &[], limits, &mut issues);
    issues
}

/// Core media-segment walk. Returns the decoded [`MediaInfo`] (for the first
/// `moof`) so the cross-segment validator can reuse it without re-walking.
/// `cmf2_video` is `Some` when the init segment declares `cmf2`, holding the
/// tracks its handlers type as video.
fn validate_media_inner(
    bytes: &[u8],
    origin: SegmentOrigin,
    video_tracks: &[TrackId],
    cmf2_video: Option<&[TrackId]>,
    trex_defaults: &[TrexDefaults],
    limits: &isobmff::Limits,
    issues: &mut Vec<ConformanceIssue>,
) -> Option<MediaInfo> {
    let top = children(bytes);
    let mut cmf2_video = cmf2_video;

    // styp (§8.14.2); GPAC and FFmpeg write one.
    match top.iter().find(|(t, _)| t == &STYP) {
        None => issues.push(ConformanceIssue::info(
            "media.styp.missing",
            "no styp box: GPAC and FFmpeg begin their segments with styp, Bento4's mp4dash does not, CTA-5001-E 3.2 lists styp among the boxes that may be prepended, and Apple's mediastreamvalidator does not require it (the validator's reading)"
                .to_string(),
        )),
        Some((_, bx)) => {
            // Re-parse the whole styp box (header + body) for its brands.
            let whole = styp_whole(bytes, bx);
            match whole.and_then(|w| SegmentTypeBox::parse_box(w).ok()) {
                Some(styp) => {
                    let brands = CmafBrands::from_segment_type(&styp);
                            if cmf2_video.is_none() && brands.has(Brand::Cmf2) {
                        cmf2_video = Some(&[]);
                    }
                    let ok = is_segment_brand(&styp.major_brand)
                        || styp.compatible_brands.iter().any(is_segment_brand);
                    if !ok {
                        issues.push(ConformanceIssue::warning(
                            "media.styp.brand",
                            "styp carries no segment brand (msdh, msix, or a CMAF brand the MP4 registry lists)"
                                .to_string(),
                        ));
                    }
                }
                None => issues.push(ConformanceIssue::warning(
                    "media.styp.brand",
                    "styp box could not be parsed for its brand list".to_string(),
                )),
            }
        }
    }

    // moof (§8.8.4) + moof↔mdat pairing (§8.1.1).
    let moof_positions: Vec<usize> = top
        .iter()
        .enumerate()
        .filter(|(_, (t, _))| t == &MOOF)
        .map(|(i, _)| i)
        .collect();
    let mdat_positions: Vec<usize> = top
        .iter()
        .enumerate()
        .filter(|(_, (t, _))| t == &MDAT)
        .map(|(i, _)| i)
        .collect();

    if moof_positions.is_empty() {
        issues.push(ConformanceIssue::error(
            "media.moof.missing",
            "no moof box: a media segment requires a movie fragment (ISO/IEC 14496-12:2026 §8.8.4)"
                .to_string(),
        ));
    }

    // mdat with no immediately-preceding moof → orphan.
    for &mp in &mdat_positions {
        if mp == 0 || top[mp - 1].0 != MOOF {
            issues.push(ConformanceIssue::error(
                "media.mdat.orphan",
                format!(
                    "mdat (box #{}) is not immediately preceded by a moof (ISO/IEC 14496-12:2026 §8.1.1/§8.8.4)",
                    mp + 1
                ),
            ));
        }
    }

    let mut aggregated = MediaInfo {
        sequence_number: None,
        tracks: Vec::new(),
    };

    // One whole-file `mdat` scan shared by every moof's resolver call.
    let mdat_extents = isobmff::frag_offsets::mdat_ranges(bytes);
    for &mp in &moof_positions {
        let (_, moof_bx) = &top[mp];
        let (seq_no, info) = validate_moof(
            moof_bx.body,
            mp + 1,
            origin,
            &|id: TrackId| video_tracks.contains(&id),
            video_tracks,
            cmf2_video,
            trex_defaults,
            limits,
            issues,
        );
        // The parsed `moof`, for the shared §8.8.7 offset resolver below.
        let moof_parsed = MovieFragmentBox::parse_body_budgeted(moof_bx.body, &mut {
            limits.max_zero_width_trun_samples
        })
        .ok();
        // Byte offset of this `moof` in `bytes`, for the §8.8.7 resolver (which
        // needs file coordinates, not the box index).
        let base = bytes.as_ptr() as usize;
        let body_ptr = moof_bx.body.as_ptr() as usize;
        let moof_byte_off = (body_ptr >= base)
            .then(|| body_ptr - base)
            .and_then(|body_off| body_off.checked_sub(moof_bx.header.header_size()));
        if aggregated.sequence_number.is_none() {
            aggregated.sequence_number = seq_no;
        }

        // moof must be followed by mdat (§8.8.4). The resolver below validates
        // that the sample ranges land *inside* an mdat, so only the pairing is
        // checked here.
        let has_mdat_after = match top.get(mp + 1) {
            Some((t, _)) if t == &MDAT => true,
            _ => {
                issues.push(ConformanceIssue::error(
                    "media.mdat.missing",
                    format!(
                        "moof (box #{}) is not followed by an mdat box (ISO/IEC 14496-12:2026 §8.8.4)",
                        mp + 1
                    ),
                ));
                false
            }
        };
        let _ = has_mdat_after;

        // Every `trun`'s resolved sample ranges must land inside the `mdat`
        // payload (§8.8.7 / §8.8.8). The ranges come from the crate's single
        // §8.8.7 resolver, `frag_offsets::sample_ranges_in`, so this validator and
        // the demuxers cannot disagree about where a fragment's bytes live
        // (audit r05-W30a: the previous arithmetic resolved each `trun` against
        // the previous one's end and ignored `tfhd.base_data_offset`, the
        // `default-base-is-moof` flag, and the "a later traf continues from
        // here" rule §8.8.7 defines for a second `traf` in one `moof`).
        let mut checked: Vec<(i64, i64)> = Vec::new();
        for (ti, traf) in info.iter().enumerate() {
            let (Some(track_id), Some(moof_box), Some(moof_off)) =
                (traf.track_id, moof_parsed.as_ref(), moof_byte_off)
            else {
                continue;
            };
            let Some(moof_off) = u64::try_from(moof_off).ok() else {
                continue;
            };
            let ranges = match isobmff::frag_offsets::sample_ranges_in(
                moof_off,
                moof_box,
                track_id,
                &mdat_extents,
                isobmff::frag_offsets::sample_bytes_budget(bytes.len() as u64),
            ) {
                Ok(r) => r,
                Err(_) => {
                    issues.push(ConformanceIssue::error(
                            "media.mdat.overrun",
                            format!(
                                "moof #{}, traf #{}: sample data offsets do not resolve to a                                  range inside an mdat (ISO/IEC 14496-12:2026 §8.8.7)",
                                mp + 1,
                                ti + 1
                            ),
                        ));
                    continue;
                }
            };
            // The run's overall span (first sample start .. last sample end), so
            // the message names a run and overlaps between runs are detectable.
            if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
                checked.push((
                    i64::try_from(first.start).unwrap_or(i64::MAX),
                    i64::try_from(last.end).unwrap_or(i64::MAX),
                ));
            }
        }

        // Two runs must not claim the same bytes: overlapping ranges would read
        // one sample's data twice and leave another's unreachable.
        checked.sort_unstable();
        for w in checked.windows(2) {
            let ((a_lo, a_hi), (b_lo, b_hi)) = (w[0], w[1]);
            if a_hi > b_lo && b_hi > a_lo {
                issues.push(ConformanceIssue::error(
                    "media.mdat.overlap",
                    format!(
                        "moof #{}: trun data ranges {}..{} and {}..{} overlap                          (ISO/IEC 14496-12:2026 §8.8.8)",
                        mp + 1,
                        a_lo,
                        a_hi,
                        b_lo,
                        b_hi
                    ),
                ));
            }
        }

        for traf in info {
            if let Some(track_id) = traf.track_id {
                match aggregated
                    .tracks
                    .iter_mut()
                    .find(|t| t.track_id == track_id)
                {
                    Some(t) => {
                        t.total_duration += traf.total_duration;
                        t.span_known &= traf.span_known;
                        if let Some(tfdt) = traf.tfdt {
                            t.first_tfdt = Some(t.first_tfdt.map_or(tfdt, |f| f.min(tfdt)));
                            let end = tfdt.saturating_add(traf.total_duration);
                            t.last_decode_end = Some(t.last_decode_end.map_or(end, |e| e.max(end)));
                        }
                    }
                    None => {
                        let end = traf
                            .tfdt
                            .map(|tfdt| tfdt.saturating_add(traf.total_duration));
                        aggregated.tracks.push(TrackFragmentInfo {
                            track_id,
                            first_tfdt: traf.tfdt,
                            last_decode_end: end,
                            total_duration: traf.total_duration,
                            span_known: traf.span_known,
                        });
                    }
                }
            }
        }
    }

    Some(aggregated)
}

/// Re-slice the whole styp box (header + body) from the segment bytes so it can
/// be parsed by [`SegmentTypeBox::parse_box`], which expects the full box.
fn styp_whole<'a>(bytes: &'a [u8], bx: &BoxItem<'a>) -> Option<&'a [u8]> {
    let hdr = bx.header.header_size();
    // The body slice is a sub-slice of `bytes`; compute its offset.
    let base = bytes.as_ptr() as usize;
    let body_ptr = bx.body.as_ptr() as usize;
    if body_ptr < base {
        return None;
    }
    let body_off = body_ptr - base;
    let start = body_off.checked_sub(hdr)?;
    let end = body_off.checked_add(bx.body.len())?;
    bytes.get(start..end)
}

/// `origin` decides how a zero `trun` duration is judged (see
/// [`SegmentOrigin`]).
fn validate_moof(
    moof: &[u8],
    moof_no: usize,
    origin: SegmentOrigin,
    video_track: &dyn Fn(TrackId) -> bool,
    video_tracks: &[TrackId],
    cmf2_video: Option<&[TrackId]>,
    trex_defaults: &[TrexDefaults],
    limits: &isobmff::Limits,
    issues: &mut Vec<ConformanceIssue>,
) -> (Option<u32>, Vec<TrafInfo>) {
    let mut sequence_number = None;

    // mfhd (§8.8.5).
    match child_body(moof, &MFHD) {
        None => issues.push(ConformanceIssue::error(
            "media.mfhd.missing",
            format!("moof #{moof_no} has no mfhd (ISO/IEC 14496-12:2026 §8.8.5)"),
        )),
        Some(mfhd) => match MovieFragmentHeaderBox::parse_body(mfhd) {
            Ok(h) => sequence_number = Some(h.sequence_number),
            Err(_) => issues.push(ConformanceIssue::error(
                "media.mfhd.missing",
                format!("moof #{moof_no} mfhd could not be parsed (ISO/IEC 14496-12:2026 §8.8.5)"),
            )),
        },
    }

    // ≥1 traf (§8.8.6).
    let trafs: Vec<_> = children(moof)
        .into_iter()
        .filter(|(t, _)| t == &TRAF)
        .collect();
    if trafs.is_empty() {
        issues.push(ConformanceIssue::error(
            "media.traf.missing",
            format!("moof #{moof_no} has no traf (ISO/IEC 14496-12:2026 §8.8.6)"),
        ));
    }
    // Writers differ on a multi-track fragment (private/specs-verified/de-facto/isobmff/cmaf.md).
    if trafs.len() > 1 {
        issues.push(ConformanceIssue::info(
            "media.moof.multi-traf",
            format!(
                "moof #{moof_no} carries {} traf boxes: GPAC's CMAF modes and Bento4 write one track per fragment, FFmpeg's HLS and DASH muxers write several, and Apple's mediastreamvalidator accepts both (the validator's reading)",
                trafs.len()
            ),
        ));
    }

    let mut traf_infos = Vec::with_capacity(trafs.len());
    for (idx, (_, traf)) in trafs.iter().enumerate() {
        // The traf's own track id, from its tfhd (§8.8.7), decides whether a
        // zero span can be stated at all. Called without an init segment no
        // track id is typed as video: the segment does not say, so the traf
        // stays untyped and its zero span is reported as unstated.
        let traf_track: Option<TrackId> = child_body(traf.body, &TFHD)
            .and_then(|b| TrackFragmentHeaderBox::parse_body(b).ok())
            .map(|h| h.track_id);
        let cmf2_is_video =
            cmf2_video.map(|video| traf_track.is_some_and(|id| video.contains(&id)));
        let is_video: Option<bool> = traf_track.map(video_track);
        let is_video: Option<bool> = if video_tracks.is_empty() && origin == SegmentOrigin::FromIr {
            None
        } else {
            is_video
        };
        traf_infos.push(validate_traf(
            traf.body,
            moof_no,
            idx + 1,
            origin,
            is_video,
            cmf2_is_video,
            traf_track.and_then(|id| trex_defaults.iter().find(|t| t.track_id == id).copied()),
            limits,
            issues,
        ));
    }

    (sequence_number, traf_infos)
}

fn validate_traf(
    traf: &[u8],
    moof_no: usize,
    traf_no: usize,
    origin: SegmentOrigin,
    video_track: Option<bool>,
    cmf2_is_video: Option<bool>,
    trex: Option<TrexDefaults>,
    limits: &isobmff::Limits,
    issues: &mut Vec<ConformanceIssue>,
) -> TrafInfo {
    // tfhd (§8.8.7) — parse for default_sample_duration/size, tolerate absence.
    let tfhd = child_body(traf, &TFHD);
    if tfhd.is_none() {
        issues.push(ConformanceIssue::error(
            "media.tfhd.missing",
            format!("moof #{moof_no}, traf #{traf_no} has no tfhd (ISO/IEC 14496-12:2026 §8.8.7)"),
        ));
    }
    let tfhd = tfhd.and_then(|b| TrackFragmentHeaderBox::parse_body(b).ok());
    let track_id = tfhd.as_ref().map(|h| h.track_id);
    let default_duration = tfhd
        .as_ref()
        .and_then(|h| h.default_sample_duration)
        .or(trex.map(|t| t.duration));

    // DASH-IF IOP 4.3 3.2.1: `default-base-is-moof` is set and `data_offset` is
    // used, never `base-data-offset-present`; GPAC, FFmpeg and Bento4 all write it.
    if let Some(h) = &tfhd
        && h.flags & TFHD_DEFAULT_BASE_IS_MOOF == 0
    {
        issues.push(ConformanceIssue::error(
            "media.tfhd.default-base-is-moof",
            format!(
                "moof #{moof_no}, traf #{traf_no}: tfhd does not set default-base-is-moof (DASH-IF IOP 4.3 3.2.1)"
            ),
        ));
    }

    // tfdt (§8.8.12): GPAC, FFmpeg and Bento4 all write it.
    let tfdt = match child_body(traf, &TFDT) {
        None => {
            issues.push(ConformanceIssue::error(
                "media.tfdt.missing",
                format!(
                    "moof #{moof_no}, traf #{traf_no} has no tfdt: GPAC, FFmpeg and Bento4 all write the baseMediaDecodeTime and DASH-IF IOP 4.3 6.2.5.2 relies on it (ISO/IEC 14496-12:2026 §8.8.12 makes it optional)"
                ),
            ));
            None
        }
        Some(b) => match TrackFragmentBaseMediaDecodeTimeBox::parse_body(b) {
            Ok(t) => Some(t.base_media_decode_time()),
            Err(_) => {
                issues.push(ConformanceIssue::error(
                    "media.tfdt.missing",
                    format!("moof #{moof_no}, traf #{traf_no} tfdt could not be parsed"),
                ));
                None
            }
        },
    };

    // trun (§8.8.8) — need ≥1; accumulate sizes/durations + min data_offset.
    let truns: Vec<_> = children(traf)
        .into_iter()
        .filter(|(t, _)| t == &TRUN)
        .collect();
    let empty_for = tfhd
        .as_ref()
        .filter(|h| h.flags & TFHD_DURATION_IS_EMPTY != 0)
        .and_then(|h| h.default_sample_duration);
    if truns.is_empty() && empty_for.is_none() {
        issues.push(ConformanceIssue::error(
            "media.trun.missing",
            format!("moof #{moof_no}, traf #{traf_no} has no trun (ISO/IEC 14496-12:2026 §8.8.8)"),
        ));
    }

    let mut total_duration = empty_for.map_or(0, u64::from);
    let mut span_known = true;
    // A single `media.sample.zero-duration` per traf, not one per bad sample
    // (audit r05-W30d): a fragment with a broken sample table produced
    // thousands of identical issues, drowning every other finding.
    let mut zero_duration_samples: u64 = 0;
    // The fragment writer states the IR's own span verbatim. For a video IR
    // sample a zero span is an impossibility (a video frame has no zero
    // length), so it can only be a span the IR never stated; for any other
    // track a zero states a deliberately zero-length sample (a style cue, a
    // timestamp-less section). The two are not the same finding.
    let mut unstated_duration_samples: u64 = 0;
    let mut untyped_zero_duration_samples: Option<u64> = None;
    for (_, trun_bx) in &truns {
        let Ok(run) = TrackFragmentRunBox::parse_body_budgeted(trun_bx.body, &mut {
            limits.max_zero_width_trun_samples
        }) else {
            continue;
        };
        for s in &run.samples {
            let Some(dur) = s.sample_duration.or(default_duration) else {
                span_known = false;
                continue;
            };
            total_duration += u64::from(dur);
            if dur == 0 {
                match (origin, video_track) {
                    (SegmentOrigin::FromIr, Some(true)) => unstated_duration_samples += 1,
                    (SegmentOrigin::FromIr, None) => {
                        *untyped_zero_duration_samples.get_or_insert(0) += 1;
                    }
                    _ => zero_duration_samples += 1,
                }
            }
        }
    }
    if zero_duration_samples > 0 {
        issues.push(ConformanceIssue::error(
            "media.sample.zero-duration",
            format!(
                "moof #{moof_no}, traf #{traf_no}: {zero_duration_samples} sample(s) have zero duration (ISO/IEC 14496-12:2026 §8.8.8)"
            ),
        ));
    }
    if unstated_duration_samples > 0 {
        issues.push(ConformanceIssue::warning(
            "media.sample.timing",
            format!(
                "moof #{moof_no}, traf #{traf_no}: {unstated_duration_samples} sample(s) carry no stated span, written as a zero duration (ISO/IEC 14496-12:2026 §8.8.8)"
            ),
        ));
    }
    if let Some(untyped) = untyped_zero_duration_samples {
        issues.push(ConformanceIssue::warning(
            "media.sample.timing",
            format!(
                "moof #{moof_no}, traf #{traf_no}: {untyped} sample(s) carry no stated span, written as a zero duration by this crate's fragment writer (ISO/IEC 14496-12:2026 §8.8.8); without an initialization segment the track cannot be typed, so a video track's unstated span and a declared zero-length sample are indistinguishable here, and `validate_cmaf_track` with the init segment resolves it"
            ),
        ));
    }

    // DASH-IF IOP 4.3 3.2.1: a segment begins with a SAP of type 1 or 2, so the first sample of a fragment must be a sync sample
    // — a segment opening mid-GOP publishes a random-access point that is not
    // actually random-accessible, and a player seeking to it decodes garbage.
    if let Some(first_run) = truns.first().and_then(|(_, bx)| {
        TrackFragmentRunBox::parse_body_budgeted(bx.body, &mut {
            limits.max_zero_width_trun_samples
        })
        .ok()
    }) {
        // §8.8.8.1's precedence for a sample's flags: `trun.first_sample_flags`
        // (sample 0 of the run), else the sample's own `trun.sample_flags`, else
        // the fragment-wide `tfhd.default_sample_flags`. Missing the last link
        // let a fragment with a per-fragment non-sync default pass this check
        // (audit fix wave 2, item 8).
        let sync = first_run
            .first_sample_flags
            .map(|f| f & SAMPLE_FLAGS_IS_NON_SYNC == 0)
            .or_else(|| {
                first_run
                    .samples
                    .first()
                    .and_then(|s| s.sample_flags)
                    .map(|f| f & SAMPLE_FLAGS_IS_NON_SYNC == 0)
            })
            .or_else(|| {
                tfhd.as_ref()
                    .and_then(|h| h.default_sample_flags)
                    .or(trex.map(|t| t.flags))
                    .map(|f| f & SAMPLE_FLAGS_IS_NON_SYNC == 0)
            });
        if sync == Some(false) {
            // WARNING, not ERROR: the same walker validates an LL-HLS part or an
            // LL-DASH chunk, where starting mid-GOP is legal and expected
            // (`#EXT-X-PART:INDEPENDENT=NO`). A *segment* whose first sample is
            // not a sync sample publishes random access the content does not
            // have (DASH-IF IOP 4.3 3.2.1); a caller that knows the fragment is a segment
            // boundary can escalate this to an error.
            issues.push(ConformanceIssue::warning(
                "media.sample.non-sync-first",
                format!(
                    "moof #{moof_no}, traf #{traf_no}: the fragment's first sample is not a sync sample; a segment begins at a random-access point (DASH-IF IOP 4.3 3.2.1), an LL part/chunk need not"
                ),
            ));
        }
    }

    if let Some(is_video) = cmf2_is_video {
        let runs: Vec<TrackFragmentRunBox> = truns
            .iter()
            .filter_map(|(_, bx)| {
                TrackFragmentRunBox::parse_body_budgeted(bx.body, &mut {
                    limits.max_zero_width_trun_samples
                })
                .ok()
            })
            .collect();
        cmf2_traf_issues(tfhd.as_ref(), &runs, is_video, moof_no, traf_no, issues);
    }

    TrafInfo {
        track_id,
        tfdt,
        total_duration,
        span_known,
    }
}

/// What GPAC's `cmf2` writer does with one `traf`: a video `trun` is version 1
/// (DASH-IF IOP 4.3 6.2.5.2 asks for version 1 with negative composition
/// offsets in bitstream-switching sets), and every sample's duration, size and flags are stated by the
/// fragment's own `tfhd` or `trun`, never left to the `trex` defaults. No held
/// document states these as `cmf2` rules, so each is an `Info`.
fn cmf2_traf_issues(
    tfhd: Option<&TrackFragmentHeaderBox>,
    runs: &[TrackFragmentRunBox],
    is_video: bool,
    moof_no: usize,
    traf_no: usize,
    issues: &mut Vec<ConformanceIssue>,
) {
    if is_video && runs.iter().any(|run| run.version == 0) {
        issues.push(ConformanceIssue::info(
            "media.cmf2.trun-version",
            format!(
                "moof #{moof_no}, traf #{traf_no}: a cmf2 video track's trun is version 0; GPAC's cmf2 writer writes version 1 (the validator's reading)"
            ),
        ));
    }
    let samples = || runs.iter().flat_map(|run| run.samples.iter());
    if tfhd.and_then(|h| h.default_sample_duration).is_none()
        && samples().any(|s| s.sample_duration.is_none())
    {
        issues.push(ConformanceIssue::info(
            "media.cmf2.sample-duration",
            format!(
                "moof #{moof_no}, traf #{traf_no}: neither tfhd nor trun states the sample duration; GPAC's cmf2 writer does not leave it to trex (the validator's reading)"
            ),
        ));
    }
    if tfhd.and_then(|h| h.default_sample_size).is_none()
        && samples().any(|s| s.sample_size.is_none())
    {
        issues.push(ConformanceIssue::info(
            "media.cmf2.sample-size",
            format!(
                "moof #{moof_no}, traf #{traf_no}: neither tfhd nor trun states the sample size; GPAC's cmf2 writer does not leave it to trex (the validator's reading)"
            ),
        ));
    }
    let flags_unstated = runs.iter().any(|run| {
        run.samples.iter().enumerate().any(|(index, sample)| {
            sample.sample_flags.is_none() && !(index == 0 && run.first_sample_flags.is_some())
        })
    });
    if tfhd.and_then(|h| h.default_sample_flags).is_none() && flags_unstated {
        issues.push(ConformanceIssue::info(
            "media.cmf2.sample-flags",
            format!(
                "moof #{moof_no}, traf #{traf_no}: neither tfhd nor trun states every sample's flags; GPAC's cmf2 writer does not leave them to trex (the validator's reading)"
            ),
        ));
    }
}

/// `sample_is_non_sync_sample` in the 32-bit sample-flags word
/// (ISO/IEC 14496-12:2026 §8.8.3.1): bit 16, set when the sample is NOT a sync point.
const SAMPLE_FLAGS_IS_NON_SYNC: u32 = 1 << 16;

// ---------------------------------------------------------------------------
// Cross-segment validation
// ---------------------------------------------------------------------------

/// Re-slice a direct child of `parent_body` as its whole box (header + body).
///
/// `child_body` yields only the body, which is right for the `*Box::parse_body`
/// parsers but not for a type whose [`Parse`](broadcast_core::Parse) impl
/// takes the whole box (e.g. [`TrackHeaderBox`]).
fn child_whole<'a>(
    owner: &'a [u8],
    parent_body: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
) -> Option<&'a [u8]> {
    let bx_body = child_body(parent_body, fourcc)?;
    let base = owner.as_ptr() as usize;
    let body_ptr = bx_body.as_ptr() as usize;
    if body_ptr < base {
        return None;
    }
    let body_off = body_ptr - base;
    // The box header is 8 bytes, or 16 for a largesize box; a `tkhd` inside a
    // `moov` is never largesize, and `parse` revalidates the size itself.
    let start = body_off.checked_sub(BOX_HEADER_MIN_SIZE)?;
    let end = body_off.checked_add(bx_body.len())?;
    owner.get(start..end)
}

/// The `track_id`s an init segment types as video, from every
/// `moov > trak > tkhd` whose `mdia > hdlr` handler is `vide`
/// (ISO/IEC 14496-12:2026 §8.4.3). Empty when the init segment cannot be walked.
fn init_video_track_ids(init: &[u8]) -> Vec<TrackId> {
    use broadcast_core::Parse;
    use isobmff::init_segment::HandlerBox;

    let Some(moov) = child_body(init, &MOOV) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for (t, trak) in children(moov) {
        if t != TRAK {
            continue;
        }
        let Some(track_id) = trak_track_id(moov, trak.body) else {
            continue;
        };
        let is_video = child_body(trak.body, &MDIA)
            .and_then(|mdia| child_whole(moov, mdia, &HDLR))
            .and_then(|hd| HandlerBox::parse(hd).ok())
            .is_some_and(|h| h.handler_type == isobmff::registered::HandlerType::Vide.fourcc());
        if is_video {
            ids.push(track_id);
        }
    }
    ids
}

/// The `track_id`s of the video tracks of an init segment that carry an `edts`
/// (ISO/IEC 14496-12:2026 §8.6.5).
fn init_video_tracks_with_edits(init: &[u8]) -> Vec<TrackId> {
    let video = init_video_track_ids(init);
    let Some(moov) = child_body(init, &MOOV) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for (t, trak) in children(moov) {
        if t != TRAK || !has_child(trak.body, &EDTS) {
            continue;
        }
        if let Some(id) = trak_track_id(moov, trak.body)
            && video.contains(&id)
        {
            ids.push(id);
        }
    }
    ids
}

/// One `trak`'s `tkhd.track_id` (§8.3.2).
fn trak_track_id(moov: &[u8], trak: &[u8]) -> Option<TrackId> {
    use broadcast_core::Parse;
    use isobmff::init_segment::TrackHeaderBox;
    let bytes = child_whole(moov, trak, &TKHD)?;
    TrackHeaderBox::parse(bytes).ok().map(|h| h.track_id)
}

/// The `track_id`s an init segment declares, from every `moov > trak > tkhd`
/// (ISO/IEC 14496-12:2026 §8.3.2). Empty when no `moov`/`tkhd` can be parsed.
fn init_track_ids(init: &[u8]) -> Vec<TrackId> {
    let Some(moov) = child_body(init, &MOOV) else {
        return Vec::new();
    };
    children(moov)
        .into_iter()
        .filter(|(t, _)| t == &TRAK)
        .filter_map(|(_, trak)| trak_track_id(moov, trak.body))
        .collect()
}

/// The sample defaults one `moov > mvex > trex` states (§8.8.3).
#[derive(Clone, Copy)]
struct TrexDefaults {
    track_id: TrackId,
    duration: u32,
    flags: u32,
}

/// The sample defaults each `moov > mvex > trex` states (§8.8.3).
fn init_trex_defaults(init: &[u8]) -> Vec<TrexDefaults> {
    use broadcast_core::Parse;
    use isobmff::init_segment::TrackExtendsBox;
    let Some(mvex) = child_body(init, &MOOV).and_then(|moov| child_body(moov, &MVEX)) else {
        return Vec::new();
    };
    children(mvex)
        .into_iter()
        .filter(|(t, _)| t == &TREX)
        .filter_map(|(_, trex)| {
            let whole = styp_whole(mvex, &trex)?;
            TrackExtendsBox::parse(whole).ok()
        })
        .map(|trex| TrexDefaults {
            track_id: trex.track_id,
            duration: trex.default_sample_duration,
            flags: trex.default_sample_flags,
        })
        .collect()
}

/// Validate a whole CMAF **track**: an initialization segment plus its media
/// segments in presentation order.
///
/// Runs [`validate_init_segment`] on `init`, [`validate_media_segment`] on each
/// element of `segments`, and adds the cross-segment continuity checks:
///
/// - `track.tfdt.discontinuity` (ERROR): `next.tfdt` must equal
///   `prev.tfdt + Σ(prev sample durations)` (contiguous decode timeline).
/// - `track.mfhd.sequence` (WARNING): `mfhd.sequence_number` must strictly
///   increase.
///
/// `origin` is forwarded to [`validate_media_segment`] for every segment.
pub fn validate_cmaf_track(
    init: &[u8],
    segments: &[&[u8]],
    origin: SegmentOrigin,
    limits: &isobmff::Limits,
) -> Vec<ConformanceIssue> {
    let mut issues = validate_init_segment(init);

    // The track ids the init segment declares (`moov.trak.tkhd.track_id`,
    // §8.3.2): a media segment's `tfhd.track_id` must name one of them
    // (audit r05-W30c). A fragment for an undeclared track cannot be decoded —
    // there is no `stsd` for it — and a client silently drops it.
    let declared = init_track_ids(init);
    // A zero span on a video sample cannot be stated (a frame has no zero
    // length), so the tracks the init segment types as video are the ones
    // whose zero durations mean "span unknown" rather than "zero-length".
    let video_tracks = init_video_track_ids(init);
    let cmf2_video: Option<Vec<TrackId>> = init_file_type(init)
        .is_some_and(|ftyp| CmafBrands::from_file_type(&ftyp).has(Brand::Cmf2))
        .then(|| video_tracks.clone());

    let trex_defaults = init_trex_defaults(init);
    let mut infos: Vec<MediaInfo> = Vec::with_capacity(segments.len());
    // Any zero span on a video track is the "span unknown" case, even where
    // the init segment cannot be walked to type its tracks.
    let video_tracks: Vec<TrackId> = if video_tracks.is_empty() {
        declared.clone()
    } else {
        video_tracks
    };
    for seg in segments {
        if let Some(info) = validate_media_inner(
            seg,
            origin,
            &video_tracks,
            cmf2_video.as_deref(),
            &trex_defaults,
            limits,
            &mut issues,
        ) {
            for track in &info.tracks {
                if !declared.is_empty() && !declared.contains(&track.track_id) {
                    issues.push(ConformanceIssue::error(
                        "track.tfhd.unknown-track",
                        format!(
                            "media segment names track_id {} which the init segment's moov does not declare (ISO/IEC 14496-12:2026 §8.8.7)",
                            track.track_id
                        ),
                    ));
                }
            }
            infos.push(info);
        }
    }

    for pair in infos.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);

        // mfhd sequence_number strictly increasing (§8.8.5).
        if let (Some(a), Some(b)) = (prev.sequence_number, next.sequence_number)
            && b <= a
        {
            issues.push(ConformanceIssue::warning(
                "track.mfhd.sequence",
                format!(
                    "mfhd sequence_number not strictly increasing: {a} then {b} (ISO/IEC 14496-12:2026 §8.8.5)"
                ),
            ));
        }

        // tfdt continuity, keyed by `tfhd.track_id` (§8.8.12.1).
        // Matching by traf *index* mis-paired a segment whose tracks are sparse
        // or reordered (audit r05-W30b); the track id is the identity the spec
        // defines. The check uses the track's aggregate for the segment: this
        // segment's first `tfdt` must equal the previous segment's decode end.
        for cur in &next.tracks {
            let Some(prev_track) = prev.tracks.iter().find(|t| t.track_id == cur.track_id) else {
                continue;
            };
            if !prev_track.span_known {
                continue;
            }
            let (Some(prev_first), Some(prev_end), Some(cur_first)) = (
                prev_track.first_tfdt,
                prev_track.last_decode_end,
                cur.first_tfdt,
            ) else {
                continue;
            };
            if cur_first < prev_end {
                issues.push(ConformanceIssue::error(
                    "track.tfdt.discontinuity",
                    format!(
                        "track {}: tfdt baseMediaDecodeTime overlaps the previous fragment - got {} but the previous first tfdt {} + sum durations is {} (ISO/IEC 14496-12:2026 §8.8.12.1: it shall not be less)",
                        cur.track_id, cur_first, prev_first, prev_end
                    ),
                ));
            } else if cur_first > prev_end {
                issues.push(ConformanceIssue::warning(
                    "track.tfdt.discontinuity",
                    format!(
                        "track {}: tfdt baseMediaDecodeTime leaves a gap - got {} but the previous first tfdt {} + sum durations is {} (ISO/IEC 14496-12:2026 §8.8.12.1 extends the last sample to meet it; CTA-5001-E 3.1 describes CMAF fragments without gaps)",
                        cur.track_id, cur_first, prev_first, prev_end
                    ),
                ));
            }
        }
    }

    issues
}

#[cfg(test)]
mod aggregate_tests {
    use super::*;
    use crate::pipeline::build_media_segment;
    use crate::{FragmentTrackData, Sample};
    use broadcast_core::ids::TrackId;
    use core::num::NonZeroU32;

    fn segment(sequence_number: u32, base_decode_time: u64, durations: &[u32]) -> Vec<u8> {
        let mut dts = 0i64;
        let samples: Vec<Sample> = durations
            .iter()
            .map(|&duration| {
                let sample =
                    Sample::timed(alloc::vec![0u8; 4], dts, dts, NonZeroU32::new(duration));
                dts += i64::from(duration);
                sample
            })
            .collect();
        build_media_segment(
            sequence_number,
            &[FragmentTrackData::new(
                TrackId::new(1),
                base_decode_time,
                &samples,
            )],
        )
        .expect("media segment")
    }

    /// A track's aggregate `total_duration` across several `moof`s is the sum
    /// of the fragments' durations, not a product: durations 2+3 then 3+4 must
    /// read 12, where multiplying would read 35.
    #[test]
    fn per_track_total_duration_sums_the_fragments() {
        let first = segment(1, 0, &[2, 3]);
        let second = segment(2, 5, &[3, 4]);
        let mut multi = first;
        multi.extend_from_slice(&second);

        let mut issues = Vec::new();
        let info = validate_media_inner(
            &multi,
            SegmentOrigin::FromIr,
            &[],
            None,
            &[],
            &test_harness::isobmff_limits(),
            &mut issues,
        )
        .expect("the concatenation carries two moofs");
        assert_eq!(info.tracks.len(), 1, "one track across both fragments");
        assert_eq!(info.tracks[0].track_id, TrackId::new(1));
        assert_eq!(info.tracks[0].total_duration, 12);
        assert_eq!(info.tracks[0].first_tfdt, Some(0));
        assert_eq!(info.tracks[0].last_decode_end, Some(12));
    }
}
