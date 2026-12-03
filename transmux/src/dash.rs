//! DASH `.mpd` Media Presentation Description generation — ISO/IEC 23009-1.
//!
//! The DASH sibling of [`crate::media::HlsPackager`]: [`DashPackager`] renders a
//! track set and its [`SegmentSummaryLog`] as an MPEG-DASH Media Presentation
//! Description (MPD) XML document, never seeing a sample. One CMAF segment set
//! therefore yields both an HLS media playlist and a DASH manifest describing
//! the same tracks.
//!
//! # Structure (ISO/IEC 23009-1:2026)
//!
//! - **MPD** (§5.3.1) — the root element; namespace
//!   `urn:mpeg:dash:schema:mpd:2011`, a `profiles` attribute (§5.3.1.2), and a
//!   `type` of `static` (VOD) or `dynamic` (live).
//! - **Period** (§5.3.2) — every contiguous run of segments until a timeline
//!   break; a break opens a new `Period` with its own
//!   `SegmentTemplate@presentationTimeOffset` (see "Timeline discontinuity").
//! - **`AdaptationSet`** (§5.3.3) — one per media kind (video / audio), carrying
//!   the common `mimeType` (`video/mp4` / `audio/mp4`).
//! - **`Representation`** (§5.3.5) — one per track, with
//!   `@id`, `@bandwidth`, RFC 6381 `@codecs`, and per-kind geometry / audio
//!   parameters.
//! - **`SegmentTemplate`** (§5.3.9.4) — two mutually-exclusive addressing modes
//!   ([`Addressing`], §5.3.9.4.4 Table 23): `$Number$` with a constant
//!   nominal `@duration`, or `$Time$` with an explicit child
//!   **`SegmentTimeline`** (§5.3.9.6) of `<S t= d= r=>` runs. Both carry
//!   `initialization` + `media` templates (`$RepresentationID$` plus the
//!   addressing identifier) and `timescale`.
//!
//! # Live (`dynamic`) presentations (§5.3.1.2 Table 3)
//!
//! [`DashPackager::dynamic`] switches `MPD@type` to `dynamic`; the live-only
//! attributes ([`DashPackager::availability_start_time`],
//! [`DashPackager::publish_time`], [`DashPackager::minimum_update_period`],
//! [`DashPackager::time_shift_buffer_depth`],
//! [`DashPackager::suggested_presentation_delay`]) are emitted verbatim
//! (caller-supplied ISO-8601 / xs:duration strings) when present, and omitted
//! otherwise, except `publishTime`, which Table 3 makes mandatory for a
//! dynamic MPD: rendering one without it fails with [`Error::InvalidField`]. `mediaPresentationDuration` (VOD-only, §5.3.1.2) is never emitted
//! for a dynamic MPD.
//!
//! # AdaptationSet content (§5.3.3)
//!
//! Every regular `AdaptationSet` carries a `Role` (§5.8.5.5,
//! `urn:mpeg:dash:role:2011`, value `main`) and, when every `Representation` in
//! the set agrees on one, an inherited `@lang` — for a TS-sourced audio track,
//! resolved from its `ISO_639_language_descriptor` (ETSI EN 300 468 §6.2.19) in
//! [`crate::pipeline::TrackSpec::es_info_descriptors`]. Two opt-in extension
//! points round out the manifest: [`DashPackager::content_protection`] emits a
//! `<ContentProtection>` identification element per system (§5.8.4.1,
//! optionally `cenc:default_KID` per ISO/IEC 23001-7, and optionally a
//! base64 `<cenc:pssh>` child built from a caller-supplied, fully-serialized
//! `pssh` box — see [`ContentProtectionSystem::pssh`]), and
//! [`DashPackager::inband_event_streams`] emits `<InbandEventStream>`
//! (§5.3.3 / §5.10.3.3) on the video `AdaptationSet` for an inband `emsg`
//! scheme the caller flags ([`isobmff::emsg::EmsgBox`] already carries the
//! wire box; this only advertises it).
//!
//! # Display geometry (ETSI TS 103 285 v1.4.1 §4.4)
//!
//! A video `AdaptationSet` carries `@par="w:h"` (picture aspect ratio) when
//! every `Representation` in the set agrees on one, and each video
//! `Representation` carries `@sar="w:h"` (sample aspect ratio) whenever the
//! track's `TrackSpec::display` supplies one (SPS VUI via the Phase 1a API).
//! Unknown/unspecified SAR yields no attribute. `@par` is derived arithmetic
//! (`(width*sar_w):(height*sar_h)`, gcd-reduced), exactly the relation
//! ISO/IEC 23009-1:2026 Table 6 requires between `@par`, `@width`, `@height`
//! and `@sar`; `@width`/`@height` remain the cropped sample counts (Table 16),
//! the pixel shape being carried by `@sar`. The clauses are transcribed in
//! `private/specs-verified/dash/23009-1-2026/05-3-3-adaptation-set.md` and `05-3-7-common.md`.
//!
//! # Timeline discontinuity
//!
//! A discontinuity is a new `Period` (ISO/IEC 23009-1 §5.3.2). The segments the
//! [`SegmentSummaryLog`] recorded split at every period boundary it holds
//! ([`SegmentSummaryLog::period_boundaries`], fed from each discontinuous
//! segment): the previous Period closes with a `@duration` and the next starts
//! where it closed, its `SegmentTemplate@presentationTimeOffset` mapping that
//! track's continuing media clock onto the presentation timeline (§5.3.9.4,
//! Table 18) and its `@startNumber` continuing where the last one stopped
//! (`private/specs-verified/dash/23009-1-2026/05-3-2-period.md`, `05-3-9-4-segment-template.md`).
//!
//! # CENC/CBCS signalling (issue #564)
//!
//! When any [`TrackProtection`](crate::TrackProtection) in an
//! `AdaptationSet` is `Some`, `package` automatically emits the "common"
//! generic-CENC identification element —
//! `<ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011"
//! value="cenc"|"cbcs" cenc:default_KID="...">` — derived from that track's
//! [`crate::TrackProtection::scheme`] and
//! [`isobmff::cenc::TrackEncryptionBox::default_kid`]; no caller wiring is
//! needed for this element. (Real-world packaging protects every
//! `Representation` in a set with the same scheme/KID; a set is assumed
//! homogeneous — the first encrypted `Representation`'s scheme/KID is used.)
//! Per-DRM-system elements (`schemeIdUri="urn:uuid:..."` carrying a
//! `<cenc:pssh>`) are **not** auto-derived — there is no DRM logic in this
//! crate — the caller supplies them via [`DashPackager::content_protection`]
//! (e.g. built with [`crate::drm`]'s pssh builders).
//!
//! The MPD is built as a [`broadcast_dash::Mpd`] model and rendered by its
//! `to_xml` (every attribute value and text node is escaped by quick-xml
//! there), so this module — like [`crate::smooth`] — needs the `std` feature.
//! Caller-supplied times (`availability_start_time`, `publish_time` and the
//! live durations) are parsed into the model and re-printed in its canonical
//! `xs:dateTime` / `xs:duration` form; an unparsable one is an
//! [`Error::InvalidField`]. Reading an MPD back is not this crate's job:
//! `dash-runtime` owns the one MPD reader (issue #2340).

use crate::units::ROUNDING_DIVISOR;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use crate::error::{Error, Result};
use crate::ir::TrackSpec;
use crate::pipeline::CodecConfig;
use crate::segment_log::{PeriodBoundary, SegmentSummaryLog, TrackSummary};
use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use broadcast_bitstream::codec_config_ext::EsdsBoxCodecInfo;
use broadcast_bitstream::codec_config_ext::{HevcRecordCodecInfo, VvcRecordCodecInfo};
use broadcast_bitstream::nalu_ext::AvcSpsCodecInfo;
use broadcast_bitstream::rfc6381::rfc6381_avc1;
use broadcast_core::error::InvalidField;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};
use broadcast_dash::{
    AdaptationSet, Descriptor, Mpd, Period, PresentationType, Representation, SegmentTemplate,
    SegmentTimeline, TimelineEntry,
};
use isobmff::box_types::KEY_ID_LEN;

/// DASH MPD namespace (ISO/IEC 23009-1 §5.3.1.2 — `urn:mpeg:dash:schema:mpd:2011`).
pub const MPD_NAMESPACE: &str = "urn:mpeg:dash:schema:mpd:2011";

/// Default DASH profile — ISO Base media file format live profile
/// (ISO/IEC 23009-1 §8.4).
pub const PROFILE_ISOFF_LIVE: &str = "urn:mpeg:dash:profile:isoff-live:2011";

/// `schemeIdUri` for the DASH audio-channel-configuration descriptor
/// (ISO/IEC 23009-1 §5.8.5.4 / 23001-8).
const AUDIO_CHANNEL_SCHEME: &str = "urn:mpeg:dash:23003:3:audio_channel_configuration:2011";

/// `schemeIdUri` for the DASH trick-mode `SupplementalProperty`
/// (DASH-IF IOP v4.3 §3.2.9).
///
/// A trick-mode `AdaptationSet` carries
/// `<SupplementalProperty schemeIdUri="http://dashif.org/guidelines/trickmode" value="<id>"/>`
/// to declare that it is a trick-play rendition referencing the main video
/// `AdaptationSet` identified by `value`.
pub const TRICKMODE_SCHEME: &str = "http://dashif.org/guidelines/trickmode";

/// `schemeIdUri` of the DASH-IF HDR dynamic-metadata `SupplementalProperty`
/// (`private/specs-verified/dash/dashif-iop-4.3/ch10-uhd-extensions.md` 10.3.2.4).
pub const HDR_METADATA_SCHEME: &str = "http://dashif.org/metadata/hdr";
/// `@value` of [`HDR_METADATA_SCHEME`] for SMPTE ST 2094-40 (HDR10+).
pub const HDR_METADATA_SMPTE2094_40: &str = "SMPTE2094-40";
/// `schemeIdUri` of the DVB-DASH HDR dynamic-mapping `SupplementalProperty`
/// (ETSI TS 103 285, `private/specs-verified/dash/etsi-ts-103-285/ch05-video.md`).
pub const DVB_HDR_DMI_SCHEME: &str = "urn:dvb:dash:hdr-dmi";
/// `@value` of [`DVB_HDR_DMI_SCHEME`] for ST 2094-40 (TS 101 154 L.3.3.10.4.4).
pub const DVB_HDR_DMI_ST2094_40: &str = "ST2094-40";
/// Common prefix of the DVB-DASH profile URNs (`...:2014`, `...:2017`).
pub const DVB_DASH_PROFILE_PREFIX: &str = "urn:dvb:dash:profile:dvb-dash:";

/// MIME type carried on a video `AdaptationSet` (`video/mp4`).
const MIME_VIDEO: &str = "video/mp4";
/// MIME type carried on an audio `AdaptationSet` (`audio/mp4`).
const MIME_AUDIO: &str = "audio/mp4";
/// MIME type carried on a subtitle (`text`) `AdaptationSet`: `application/mp4`,
/// ETSI TS 103 285 §7.1.1 Table 18 (EBU-TT-D / TTML in ISO BMFF) and the same
/// for `wvtt` in ISO BMFF (ISO/IEC 14496-30).
const MIME_TEXT: &str = "application/mp4";
/// `codecs` for a TTML/IMSC (`stpp`) subtitle track. TS 103 285 §7.1.1: the
/// attribute "shall begin with 'stpp'" and *should* name the W3C TTML profile
/// (`stpp.ttml.etd1`, `stpp.ttml.im1t`, ...); "If 'stpp' alone is used, with no
/// profile specified, 'stpp.ttml.etd1' shall be assumed". The `stpp` sample
/// entry carries a namespace and schema location but no profile designator, so
/// this packager does not invent one: it emits the bare `stpp`.
const CODECS_STPP: &str = "stpp";
/// `codecs` for a WebVTT (`wvtt`) subtitle track (RFC 6381 sample-entry fourcc;
/// ISO/IEC 14496-30 §6).
const CODECS_WVTT: &str = "wvtt";

/// RFC 6381 `codecs` string for Vorbis (WebM codec registration).
const CODECS_VORBIS: &str = "vorbis";

/// `schemeIdUri` for the DASH `Role` element (ISO/IEC 23009-1 §5.8.5.5, Table 39
/// — the `urn:mpeg:dash:role:2011` scheme).
const ROLE_SCHEME: &str = "urn:mpeg:dash:role:2011";
/// `Role@value` this packager emits on every regular `AdaptationSet`
/// (ISO/IEC 23009-1 §5.8.5.5 Table 39) — the IR has no alternate-audio /
/// commentary / dub track-role modelling yet, so every rendition is "main".
const ROLE_MAIN: &str = "main";

/// `Period@id` of the single Period this packager emits.
const PERIOD_ID: &str = "0";

/// Ends of the RFC 9562 §4 UUID text groups in hex digits (8-4-4-4-12).
const UUID_GROUP_1_END: usize = 8;
const UUID_GROUP_2_END: usize = 12;
const UUID_GROUP_3_END: usize = 16;
const UUID_GROUP_4_END: usize = 20;
/// Hex digits in a 16-byte key ID.
const KEY_ID_HEX_LEN: usize = KEY_ID_LEN * 2;

/// `AdaptationSet@startWithSAP` (ISO/IEC 23009-1 §5.3.3.2): every segment starts
/// with a stream access point of type 1.
const START_WITH_SAP: u8 = 1;

/// `schemeIdUri` for the generic CENC/CBCS "common" protection identification
/// element (ISO/IEC 23009-1 §5.8.4.2, ISO/IEC 23001-7) — the element
/// auto-derived from [`crate::TrackSpec::protection`] (issue #564).
pub const MP4_PROTECTION_SCHEME_URI: &str = "urn:mpeg:dash:mp4protection:2011";

/// Segment addressing mode for `SegmentTemplate` (ISO/IEC 23009-1 §5.3.9.4.4
/// Table 23 / §5.3.9.6) — the two modes are mutually exclusive on one template
/// (§5.3.9.4.4 Table 23, `$Time$`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Addressing {
    /// `$Number$` substitution with a constant nominal `SegmentTemplate@duration`
    /// (§5.3.9.4.4): start of segment N = `(N - startNumber) * @duration`; only
    /// the last segment may have a different actual duration (L1688).
    #[default]
    Number,
    /// `$Time$` substitution with an explicit child `<SegmentTimeline>`
    /// (§5.3.9.6): each `<S t= d= r=>` gives the exact start time and duration
    /// of a run of segments, so segment durations need not be constant.
    Timeline,
}

impl Addressing {
    /// The spec-token label for this addressing mode.
    pub fn name(&self) -> &'static str {
        match self {
            Addressing::Number => "number",
            Addressing::Timeline => "timeline",
        }
    }
}

broadcast_core::impl_spec_display!(Addressing);

/// Per-`Representation` segment durations for `$Time$`/`SegmentTimeline`
/// addressing — supplied by the caller from its own segmentation: one duration
/// per emitted media segment, **in the representation's own media `@timescale`
/// ticks** (`TrackSpec::timescale`), in segment order.
///
/// Only the `SegmentTimeline` (and the `$Time$` substitution it implies) comes
/// from this list: a representation's `@bandwidth` and the Period's
/// `mediaPresentationDuration` come from the [`SegmentSummaryLog`]'s totals,
/// which are what the muxer actually produced.
#[derive(Debug, Clone)]
pub struct TrackSegments {
    /// The [`TrackSpec::track_id`] these durations belong to.
    pub track_id: TrackId,
    /// Segment durations, in decode/segment order, in this track's timescale.
    pub durations: Vec<u64>,
}

/// A `ContentProtection` element to attach to every regular `AdaptationSet`
/// (ISO/IEC 23009-1 §5.8.4.1) — caller-supplied identification for a
/// **DRM system** (`schemeIdUri="urn:uuid:..."`), typically carrying a
/// [`Self::pssh`] child. There is no DRM logic in this crate: the caller
/// builds the `pssh` box bytes itself (e.g. with [`crate::drm`]'s builders)
/// and supplies them verbatim. The "common" generic-CENC element
/// (`schemeIdUri="urn:mpeg:dash:mp4protection:2011"`) does **not** need an
/// entry here — it is auto-derived from
/// [`crate::TrackSpec::protection`] (issue #564); see the module docs.
#[derive(Debug, Clone)]
pub struct ContentProtectionSystem {
    /// `ContentProtection@schemeIdUri` (ISO/IEC 23009-1 §5.8.4.1) — e.g. a DRM
    /// system ID URN (`urn:uuid:...`) or `urn:mpeg:dash:mp4protection:2011`
    /// for the generic CENC scheme signalling element.
    pub scheme_id_uri: String,
    /// Optional `ContentProtection@value` (scheme-defined, e.g. `"cenc"`).
    pub value: Option<String>,
    /// Optional default key ID (ISO/IEC 23001-7 `cenc:default_KID`), rendered
    /// as the canonical dashed hex UUID form.
    pub default_kid: Option<[u8; KEY_ID_LEN]>,
    /// Optional `cenc:pssh` child (ISO/IEC 23001-7 §12.1) — base64 of a
    /// caller-supplied, fully-serialized `pssh` box (e.g.
    /// [`isobmff::cenc::ProtectionSystemSpecificHeaderBox::to_vec`], or one of
    /// the [`crate::drm`] builders' output run through it). `None` renders a
    /// bare identification element with no `<cenc:pssh>` child. No DRM logic
    /// lives here — the box bytes are carried verbatim.
    pub pssh: Option<Vec<u8>>,
}

/// An `InbandEventStream` element (ISO/IEC 23009-1 §5.3.3 / §5.10.3.3) —
/// announces a `emsg` scheme/value the client should process inband. Emitted
/// on the video `AdaptationSet` (the common real-world placement for
/// SCTE-35/ID3 event boxes riding the video track's fragments; the IR has no
/// separate event-track modelling).
#[derive(Debug, Clone)]
pub struct InbandEventStream {
    /// `InbandEventStream@schemeIdUri` — must match the `emsg.scheme_id_uri`
    /// of the boxes it announces (DASH-IF IOP; ISO/IEC 23009-1 §5.10.3.3.4).
    pub scheme_id_uri: String,
    /// Optional `InbandEventStream@value`.
    pub value: Option<String>,
}

/// The media kind of a track's `AdaptationSet`.
///
/// Determines the `mimeType` and which geometry / audio attributes a
/// `Representation` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaKind {
    /// Video track — `video/mp4`, carries `@width`/`@height`/`@frameRate`.
    Video,
    /// Audio track — `audio/mp4`, carries `@audioSamplingRate` + channels.
    Audio,
    /// Subtitle track (`stpp` TTML/IMSC or `wvtt` WebVTT in ISO BMFF) —
    /// `contentType="text"`, `application/mp4`, no geometry or audio
    /// attributes (ETSI TS 103 285 §7.1.1).
    Text,
}

impl MediaKind {
    /// The DASH spec token for this kind (`"video"` / `"audio"` / `"text"`).
    pub fn name(&self) -> &'static str {
        match self {
            MediaKind::Video => "video",
            MediaKind::Audio => "audio",
            MediaKind::Text => "text",
        }
    }

    /// The `mimeType` value for an `AdaptationSet` of this kind.
    fn mime_type(&self) -> &'static str {
        match self {
            MediaKind::Video => MIME_VIDEO,
            MediaKind::Audio => MIME_AUDIO,
            MediaKind::Text => MIME_TEXT,
        }
    }

    fn of(config: &CodecConfig) -> Self {
        if is_audio(config) {
            MediaKind::Audio
        } else if matches!(config, CodecConfig::Subtitle { .. }) {
            MediaKind::Text
        } else {
            MediaKind::Video
        }
    }
}

broadcast_core::impl_spec_display!(MediaKind);

/// True if `config` is an audio codec (mirrors `CodecConfig::is_audio`, which is
/// private to the pipeline module).
fn is_audio(config: &CodecConfig) -> bool {
    matches!(
        config,
        CodecConfig::Aac { .. }
            | CodecConfig::Ac3 { .. }
            | CodecConfig::Eac3 { .. }
            | CodecConfig::Opus { .. }
            | CodecConfig::Flac { .. }
            | CodecConfig::Ac4 { .. }
            | CodecConfig::MpegH { .. }
            | CodecConfig::Dts { .. }
            | CodecConfig::MpegAudio { .. }
            | CodecConfig::Vorbis { .. }
    )
}

/// A DASH trick-mode `AdaptationSet` descriptor — ISO/IEC 23009-1 §5.8.5.8.
///
/// A trick-mode adaptation set is a sparse, I-frame-only video rendition
/// intended for timeline scrubbing. It references the main video
/// `AdaptationSet` via a `SupplementalProperty`:
///
/// ```xml
/// <SupplementalProperty
///     schemeIdUri="http://dashif.org/guidelines/trickmode"
///     value="<main_adaptation_set_id>"/>
/// ```
///
/// It also carries `maxPlayoutRate` and `codingDependency="false"` on the
/// `AdaptationSet` element (DASH-IF IOP §3.3.5).
///
/// To render a trick-mode set, pass one [`TrickModeAdaptationSet`] value in
/// [`DashPackager::trick_mode`].
#[derive(Debug, Clone)]
pub struct TrickModeAdaptationSet {
    /// The `@id` attribute of this trick-mode `AdaptationSet` (must be unique
    /// in the Period).
    pub id: u32,
    /// The `@id` of the main video `AdaptationSet` this rendition references
    /// (the `value` attribute of `SupplementalProperty`).
    pub main_adaptation_set_id: u32,
    /// The `maxPlayoutRate` attribute on the `AdaptationSet` (e.g. `8` for 8×
    /// fast-forward). Typically 2–16.
    pub max_playout_rate: u32,
    /// The trick-mode `Representation` — one track's parameters (codecs,
    /// bandwidth, resolution) as resolved by the caller.
    pub repr: TrickModeRepr,
}

/// Presentation parameters for a trick-mode `Representation`.
#[derive(Debug, Clone)]
pub struct TrickModeRepr {
    /// Representation `@id`.
    pub id: String,
    /// RFC 6381 codec string (e.g. `"avc1.64001e"`).
    pub codecs: String,
    /// Bandwidth in bits per second.
    pub bandwidth: u64,
    /// Coded width in pixels (`None` to omit).
    pub width: Option<u32>,
    /// Coded height in pixels (`None` to omit).
    pub height: Option<u32>,
    /// `SegmentTemplate@timescale`.
    pub timescale: Timescale,
    /// `SegmentTemplate@duration` (total sample-duration sum in timescale units).
    pub total_duration: u64,
}

/// Render an MPEG-DASH MPD (ISO/IEC 23009-1) describing a track set.
///
/// Groups the tracks into one video and one audio
/// `AdaptationSet` (only kinds that have tracks are emitted) and emits a
/// `Representation` per track with a number-based
/// `SegmentTemplate`.
///
/// VOD (`type="static"`) is the default; set [`DashPackager::dynamic`] for a
/// live (`type="dynamic"`) manifest, optionally supplying
/// [`availability_start_time`](DashPackager::availability_start_time) and
/// [`minimum_update_period`](DashPackager::minimum_update_period) (both are
/// emitted verbatim as ISO-8601 / xs:duration strings when present, and omitted
/// otherwise — kept deliberately simple).
///
/// # Trick-mode signalling
///
/// Set [`DashPackager::trick_mode`] to emit an additional trick-mode
/// `AdaptationSet` alongside the regular video set. The trick-mode set carries
/// `<SupplementalProperty schemeIdUri="http://dashif.org/guidelines/trickmode"
/// value="<id>"/>` (ISO/IEC 23009-1 §5.8.5.8) and `codingDependency="false"`.
#[derive(Debug, Clone)]
pub struct DashPackager {
    /// `MPD@minBufferTime` (ISO/IEC 23009-1 §5.3.1.2 Table 3): the buffering a
    /// client needs to play the stream at the declared bandwidth. The caller's
    /// number; the packager supplies none.
    pub min_buffer_time: Duration,
    /// The MPD `profiles` attribute (ISO/IEC 23009-1 §5.3.1.2).
    pub profiles: String,
    /// If `true`, emit `type="dynamic"` (live); otherwise `type="static"` (VOD).
    pub dynamic: bool,
    /// Segment addressing mode (ISO/IEC 23009-1 §5.3.9.4.4 / §5.3.9.6). Default
    /// [`Addressing::Number`] — one nominal duration per representation.
    /// [`Addressing::Timeline`] requires the [`SegmentSummaryLog`] to hold at
    /// least one segment for every track.
    pub addressing: Addressing,
    /// Per-track segment durations for [`Addressing::Timeline`] (see
    /// [`TrackSegments`]). Required — and used only — for the timeline; the
    /// totals a bandwidth and a presentation duration need come from the
    /// summaries.
    pub segments: Vec<TrackSegments>,
    /// `SegmentTemplate@startNumber` (1-based, ISO/IEC 23009-1 §5.3.9.4.4).
    pub start_number: u64,
    /// `initialization` template (contains `$RepresentationID$`).
    pub init_template: String,
    /// `media` template for [`Addressing::Number`] (contains
    /// `$RepresentationID$` and `$Number$`).
    pub media_template: String,
    /// `media` template for [`Addressing::Timeline`] (contains
    /// `$RepresentationID$` and `$Time$`).
    pub media_template_time: String,
    /// Optional `MPD@availabilityStartTime` (ISO-8601 UTC), live only
    /// (ISO/IEC 23009-1 §5.3.1.2 Table 3).
    pub availability_start_time: Option<String>,
    /// `MPD@publishTime` (ISO-8601 UTC): required when `dynamic` is set, ignored for
    /// static (§5.3.1.2 Table 3).
    pub publish_time: Option<String>,
    /// Optional `MPD@minimumUpdatePeriod` (xs:duration), live only
    /// (§5.3.1.2 Table 3).
    pub minimum_update_period: Option<String>,
    /// Optional `MPD@timeShiftBufferDepth` (xs:duration), live only — the
    /// depth of the live-edge time-shift buffer (§5.3.1.2 Table 3).
    pub time_shift_buffer_depth: Option<String>,
    /// Optional `MPD@suggestedPresentationDelay` (xs:duration), live only —
    /// the client's recommended distance behind the live edge (§5.3.1.2
    /// Table 3).
    pub suggested_presentation_delay: Option<String>,
    /// `ContentProtection` hooks (§5.8.4.1) emitted on every regular
    /// `AdaptationSet`. Empty by default (no protection signalled).
    pub content_protection: Vec<ContentProtectionSystem>,
    /// `InbandEventStream` elements (§5.3.3 / §5.10.3.3) emitted on the video
    /// `AdaptationSet`. Empty by default (no inband events signalled).
    pub inband_event_streams: Vec<InbandEventStream>,
    /// Optional trick-mode adaptation set (ISO/IEC 23009-1 §5.8.5.8).
    ///
    /// When `Some`, `package` emits an additional `AdaptationSet` after the
    /// regular video/audio sets, carrying the trick-mode descriptor.
    pub trick_mode: Option<TrickModeAdaptationSet>,
}

impl DashPackager {
    /// A packager declaring `MPD@minBufferTime` as `min_buffer_time`, with the
    /// live profile, one nominal duration per representation and the
    /// conventional segment name templates; every other field is the
    /// caller's to set.
    #[must_use]
    pub fn new(min_buffer_time: Duration) -> Self {
        Self {
            min_buffer_time,
            profiles: PROFILE_ISOFF_LIVE.to_string(),
            dynamic: false,
            addressing: Addressing::Number,
            segments: Vec::new(),
            start_number: 1,
            init_template: String::from("init-stream$RepresentationID$.m4s"),
            media_template: String::from("chunk-stream$RepresentationID$-$Number$.m4s"),
            media_template_time: String::from("chunk-stream$RepresentationID$-$Time$.m4s"),
            availability_start_time: None,
            publish_time: None,
            minimum_update_period: None,
            time_shift_buffer_depth: None,
            suggested_presentation_delay: None,
            content_protection: Vec::new(),
            inband_event_streams: Vec::new(),
            trick_mode: None,
        }
    }
}

/// Derived per-track presentation parameters resolved from a [`TrackSpec`] and
/// its [`TrackSummary`].
#[derive(Clone)]
struct ReprInfo<'a> {
    id: String,
    kind: MediaKind,
    codecs: String,
    bandwidth: u64,
    timescale: Timescale,
    /// The track's summed segment durations, in its timescale
    /// (SegmentTemplate@duration).
    total_duration: u64,
    /// This track's segments, oldest first, when the log holds any.
    segments: Option<TrackSummary<'a>>,
    /// Per-segment durations for `$Time$` addressing, from the caller's
    /// [`TrackSegments`] entry (or, in a multi-period MPD, from this period's
    /// segments).
    segment_durations: Option<Vec<u64>>,
    /// `SegmentTemplate@presentationTimeOffset` for a multi-period MPD: the
    /// media time this period starts at, so it maps onto the continuing
    /// presentation timeline. `None` for the single-period path.
    presentation_time_offset: Option<u64>,
    /// `SegmentTemplate@startNumber` for a period that does not open the
    /// presentation. `None` keeps [`DashPackager::start_number`].
    segment_start_number: Option<u64>,
    /// The first `SegmentTimeline` entry's `@t`: the period's media start
    /// (`0` for the single-period path, whose goldens state `t=0`).
    timeline_start: u64,
    /// `@lang` resolved from the track's `ISO_639_language_descriptor`
    /// (audio only — see [`lang_from_es_info`]).
    lang: Option<String>,
    /// The track's [`crate::TrackProtection::scheme`], if protected
    /// (issue #564) — drives the auto-derived "common" `ContentProtection`.
    encryption_scheme: Option<broadcast_core::cenc::CencScheme>,
    /// The track's [`isobmff::cenc::TrackEncryptionBox::default_kid`], if
    /// protected (issue #564).
    encryption_kid: Option<[u8; KEY_ID_LEN]>,
    // Video geometry.
    width: Option<u32>,
    height: Option<u32>,
    /// Sample (pixel) aspect ratio `w:h` from the track's display geometry,
    /// reduced. `None` when unknown (no VUI / unspecified idc) — no `@sar`.
    sar: Option<(u32, u32)>,
    frame_rate: Option<String>,
    /// The HEVC track carries HDR10+ (ST 2094-40) dynamic metadata.
    hdr10plus: bool,
    /// `dvh1.PP.LL` of a backward-compatible single-layer Dolby Vision HEVC
    /// track (profile 8.x), announced in a companion `AdaptationSet`.
    dolby_vision_codecs: Option<String>,
    // Audio parameters.
    audio_sampling_rate: Option<u32>,
    audio_channels: Option<u16>,
}

impl ReprInfo<'_> {
    fn segment_count(&self) -> Option<u64> {
        match &self.segment_durations {
            Some(durations) if !durations.is_empty() => u64::try_from(durations.len()).ok(),
            _ => self.segments.map(|s| s.segments),
        }
    }
}

/// The RFC 6381 codec string (`avc1.64001F`, `mp4a.40.2`, ...) for a track's
/// codec configuration — the same value [`DashPackager`] writes into
/// `Representation@codecs`, exposed so an HLS origin can fill
/// `#EXT-X-STREAM-INF`'s `CODECS` (RFC 8216 §4.3.4.2) from the very builders
/// the DASH path uses.
///
/// # Errors
/// [`Error::UnsupportedCodec`] for an opaque `Data` track or a `Subtitle` track
/// with no ISOBMFF sample entry, neither of which has a codec string (a
/// `Subtitle` track with an `stpp` / `wvtt` entry yields `stpp` / `wvtt`); a
/// malformed AAC `esds` is also an error.
pub fn rfc6381_codec_string(config: &CodecConfig) -> Result<String> {
    DashPackager::codec_string(config)
}

/// The `dvh1.PP.LL` value of the companion Dolby Vision `AdaptationSet` of a
/// backward-compatible single-layer HEVC track: the Dolby DASH specification
/// (`private/specs-verified/dolby/vision/dolby-vision-streams-in-mpeg-dash-v2.0-2018-11.md`
/// 4.2.3 and example 4.3.1) lists the base-layer codec in one `AdaptationSet`
/// and the Dolby Vision codec of the same media in a separate one.
fn dolby_vision_companion_codecs(spec: &TrackSpec) -> Option<String> {
    let dv = spec.dovi.as_ref()?;
    if !matches!(spec.config, CodecConfig::Hevc { .. })
        || !dv.is_single_layer()
        || !dv.is_hevc_profile()
        || !dv.is_base_layer_compatible()
    {
        return None;
    }
    dv.codec_string()
}

/// The RFC 6381 codec string of a whole track: [`rfc6381_codec_string`], except
/// that an HEVC track written with the `dvh1` Dolby Vision sample entry
/// (single layer, non-cross-compatible base layer, i.e. profile 5) yields
/// `dvh1.PP.LL`, as the Dolby DASH specification requires
/// (`private/specs-verified/dolby/vision/dolby-vision-streams-in-mpeg-dash-v2.0-2018-11.md`
/// 4.3.2: sample entry `dvh1` -> `codecs="dvh1.05.LL"`) — the very value
/// [`DashPackager`] / `LlDashPackager` write into `Representation@codecs`.
///
/// Cross-compatible Dolby Vision (profile 8.x) keeps an `hvc1` sample entry and
/// its plain HEVC string here; the DASH packagers announce its `dvh1.PP.LL`
/// codec in a companion `AdaptationSet` over the same Representation.
///
/// # Errors
/// As [`rfc6381_codec_string`].
pub fn rfc6381_track_codec_string(spec: &TrackSpec) -> Result<String> {
    if matches!(spec.config, CodecConfig::Hevc { .. })
        && let Some(dv) = spec.dovi.as_ref().filter(|d| d.uses_dolby_hevc_entry())
        && let Some(codec) = dv.codec_string()
    {
        return Ok(codec);
    }
    DashPackager::codec_string(&spec.config)
}

impl DashPackager {
    /// Resolve the RFC 6381 codec string for a track (via the crate's own
    /// builders — never a hardcoded literal).
    fn codec_string(config: &CodecConfig) -> Result<String> {
        match config {
            CodecConfig::Avc { config, .. } => Ok(rfc6381_avc1(
                config.config.profile_indication,
                config.config.profile_compatibility,
                config.config.level_indication,
            )),
            CodecConfig::Hevc { config, .. } => Ok(config.config.rfc6381()),
            CodecConfig::Vvc { config, .. } => Ok(config.config.rfc6381()),
            CodecConfig::Aac { esds, .. } => {
                let asc = esds.audio_specific_config()?;
                Ok(asc.rfc6381())
            }
            CodecConfig::Ac3 { config, .. } => Ok(config.rfc6381().to_string()),
            CodecConfig::Eac3 { config, .. } => Ok(config.rfc6381().to_string()),
            CodecConfig::Opus { config, .. } => Ok(config.rfc6381().to_string()),
            CodecConfig::Flac { config, .. } => Ok(config.rfc6381().to_string()),
            CodecConfig::Ac4 { config, .. } => Ok(config.rfc6381().to_string()),
            CodecConfig::Av1 { config, .. } => Ok(config.rfc6381()),
            CodecConfig::Vp9 { config, .. } => Ok(config.rfc6381()),
            CodecConfig::MpegH { config, .. } => Ok(config.rfc6381()),
            CodecConfig::Dts { codec_fourcc, .. } => {
                Ok(isobmff::dts::DtsSpecificBox::rfc6381(codec_fourcc).to_string())
            }
            // RFC 6381 §3.3: MP4 registration uses the sample-entry FourCC plus
            // the ObjectTypeIndication (e.g. `mp4v.61`, `mp4a.6B`).
            CodecConfig::Mpeg2Video { esds, .. } => Ok(format!("mp4v.{:02X}", oti_of(esds))),
            CodecConfig::MpegAudio { esds, .. } => Ok(format!("mp4a.{:02X}", oti_of(esds))),
            // VP Codec ISO Media File Format Binding `vp08.PP.LL.DD`; Vorbis has
            // only the WebM codec registration's bare name.
            CodecConfig::Vp8 { config, .. } => Ok(config.rfc6381_for(isobmff::vp_codec::VP08)),
            CodecConfig::Vorbis { .. } => Ok(CODECS_VORBIS.to_string()),
            // Opaque PES data track: no RFC 6381 codec string can be derived
            // without decoding the payload (mirrors the fMP4 mux rejection).
            CodecConfig::Data { .. } => Err(Error::UnsupportedCodec { codec: "Data" }),
            // Subtitle track re-muxed from an ISOBMFF `stpp` / `wvtt` sample entry
            // (issue #1186): the sample-entry fourcc is its RFC 6381 codec.
            CodecConfig::Subtitle {
                sample_entry: Some(crate::pipeline::SubtitleSampleEntry::Ttml(_)),
                ..
            } => Ok(CODECS_STPP.to_string()),
            CodecConfig::Subtitle {
                sample_entry: Some(crate::pipeline::SubtitleSampleEntry::WebVtt(_)),
                ..
            } => Ok(CODECS_WVTT.to_string()),
            // A subtitle track with no ISOBMFF origin (TS DVB / Teletext) has no
            // sample entry to mux, hence no RFC 6381 string either.
            CodecConfig::Subtitle { .. } => Err(Error::UnsupportedCodec { codec: "Subtitle" }),
        }
    }

    /// Resolve every presentation parameter for one track: its identity from
    /// `spec`, its durations and bytes from the segment summaries the log
    /// holds for it.
    fn repr_info<'a>(
        &self,
        spec: &TrackSpec,
        segments: Option<TrackSummary<'a>>,
    ) -> Result<ReprInfo<'a>> {
        let config = &spec.config;
        let timescale = spec.timescale;
        let total_duration = segments.map_or(0, |s| s.duration);
        let total_bytes = segments.map_or(0, |s| s.bytes);

        // bandwidth = total coded bits / duration in seconds, ISO/IEC 23009-1
        // §5.3.5.2 (@bandwidth). Computed with integer round-to-nearest so no
        // std-only float intrinsic is needed in `no_std`:
        // round(total_bytes * 8 * timescale / total_duration). Guaranteed >= 1
        // so the MPD is always valid.
        let bandwidth = if total_duration > 0 {
            let bits_times_ts = total_bytes
                .saturating_mul(u8::BITS as u64)
                .saturating_mul(u64::from(timescale));
            div_round(bits_times_ts, total_duration)
        } else {
            0
        }
        .max(1);

        let kind = MediaKind::of(config);
        let codecs = rfc6381_track_codec_string(spec)?;

        // `@lang` (ISO/IEC 23009-1 §5.3.3.2 inherited attribute) — resolved from
        // the TS PMT ES_info descriptor loop (issue #582) for audio tracks only;
        // `transmux` does not otherwise decode SI descriptors.
        let lang = if kind == MediaKind::Audio {
            lang_from_es_info(&spec.es_info_descriptors)
        } else {
            None
        };

        let (encryption_scheme, encryption_kid) = match &spec.protection {
            Some(enc) => (Some(enc.scheme), Some(enc.tenc.default_kid)),
            None => (None, None),
        };

        let mut info = ReprInfo {
            id: spec.track_id.to_string(),
            kind,
            codecs,
            bandwidth,
            timescale,
            total_duration,
            segments,
            segment_durations: self
                .segments
                .iter()
                .find(|s| s.track_id == spec.track_id)
                .map(|s| s.durations.clone()),
            presentation_time_offset: None,
            segment_start_number: None,
            timeline_start: 0,
            lang,
            encryption_scheme,
            encryption_kid,
            width: None,
            height: None,
            sar: None,
            frame_rate: None,
            hdr10plus: spec.hdr10plus && matches!(config, CodecConfig::Hevc { .. }),
            dolby_vision_codecs: dolby_vision_companion_codecs(spec),
            audio_sampling_rate: None,
            audio_channels: None,
        };

        // Sample (pixel) aspect ratio from the track's display geometry (Phase 4c).
        // `DisplayGeometry::sample_aspect_ratio()` derives it from the avcC/hvcC
        // SPS VUI (Phase 1a); unknown / unspecified stays `None` => no `@sar`.
        info.sar = spec
            .display
            .as_ref()
            .and_then(|d| d.typed_sample_aspect_ratio())
            .map(|s| {
                let r = s.reduced();
                (u32::from(r.width()), u32::from(r.height()))
            });

        match config {
            CodecConfig::Avc {
                config: avc,
                width,
                height,
            } => {
                // Prefer the SPS-decoded dimensions (the authoritative coded
                // geometry); fall back to the sample-entry values.
                let (w, h) = avc
                    .config
                    .sps
                    .first()
                    .and_then(|sps| sps.decode().ok())
                    .map(|i| (i.width(), i.height()))
                    .unwrap_or((*width as u32, *height as u32));
                info.width = Some(w);
                info.height = Some(h);
                info.frame_rate = frame_rate_from_segments(segments, info.timescale);
            }
            CodecConfig::Hevc { width, height, .. }
            | CodecConfig::Vvc { width, height, .. }
            | CodecConfig::Av1 { width, height, .. }
            | CodecConfig::Vp9 { width, height, .. }
            | CodecConfig::Vp8 { width, height, .. }
            | CodecConfig::Mpeg2Video { width, height, .. } => {
                info.width = Some(*width as u32);
                info.height = Some(*height as u32);
                info.frame_rate = frame_rate_from_segments(segments, info.timescale);
            }
            CodecConfig::Aac {
                sample_rate,
                channel_count,
                esds,
                ..
            } => {
                // Prefer the ASC-decoded sampling rate; fall back to the entry.
                let asc = esds.audio_specific_config().ok();
                info.audio_sampling_rate = Some(
                    asc.as_ref()
                        .and_then(AudioSpecificConfig::effective_sampling_frequency)
                        .unwrap_or(*sample_rate),
                );
                info.audio_channels = Some(*channel_count);
            }
            CodecConfig::Ac3 {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::Eac3 {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::Opus {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::Flac {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::Ac4 {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::MpegH {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::Dts {
                sample_rate,
                channel_count,
                ..
            }
            | CodecConfig::MpegAudio {
                sample_rate,
                channel_count,
                ..
            } => {
                info.audio_sampling_rate = Some(*sample_rate);
                info.audio_channels = Some(*channel_count);
            }
            CodecConfig::Vorbis {
                sample_rate,
                channels,
                ..
            } => {
                info.audio_sampling_rate = Some(*sample_rate);
                info.audio_channels = Some(*channels);
            }
            // Opaque PES data track: no video/audio presentation parameters to
            // resolve (unreachable in practice — `codec_string` above already
            // errors for `Data`, short-circuiting this function via `?`).
            CodecConfig::Data { .. } => {}
            // Subtitle track: same short-circuit via `codec_string` above.
            CodecConfig::Subtitle { .. } => {}
        }

        Ok(info)
    }

    /// Build the MPD model for the resolved representations.
    fn render_mpd(&self, periods: &[PeriodReprs<'_>]) -> Result<Mpd> {
        if self.dynamic && self.publish_time.is_none() {
            return Err(Error::InvalidField(InvalidField::new(
                "MPD@publishTime",
                "shall be present for MPD@type='dynamic' (ISO/IEC 23009-1 §5.3.1.2 Table 3)",
            )));
        }

        let mut mpd = Mpd::default();
        mpd.profiles = self.profiles.split(',').map(String::from).collect();
        mpd.kind = if self.dynamic {
            PresentationType::Dynamic
        } else {
            PresentationType::Static
        };
        mpd.min_buffer_time = Some(self.min_buffer_time);
        if self.dynamic {
            mpd.availability_start_time = self
                .availability_start_time
                .as_deref()
                .map(|v| parse_instant("MPD@availabilityStartTime", v))
                .transpose()?;
            mpd.publish_time = self
                .publish_time
                .as_deref()
                .map(|v| parse_instant("MPD@publishTime", v))
                .transpose()?;
            mpd.minimum_update_period = self
                .minimum_update_period
                .as_deref()
                .map(|v| parse_span("MPD@minimumUpdatePeriod", v))
                .transpose()?;
            mpd.time_shift_buffer_depth = self
                .time_shift_buffer_depth
                .as_deref()
                .map(|v| parse_span("MPD@timeShiftBufferDepth", v))
                .transpose()?;
            mpd.suggested_presentation_delay = self
                .suggested_presentation_delay
                .as_deref()
                .map(|v| parse_span("MPD@suggestedPresentationDelay", v))
                .transpose()?;
        } else if periods.len() == 1 && periods[0].2.is_none() {
            let millis = |ticks: u64| ticks.saturating_mul(broadcast_core::units::MILLIS_PER_SEC);
            let latest_end = periods[0]
                .0
                .iter()
                .map(|r| {
                    millis(r.timeline_start.saturating_add(r.total_duration))
                        .div_ceil(u64::from(r.timescale))
                })
                .max()
                .unwrap_or(0);
            let earliest_start = periods[0]
                .0
                .iter()
                .map(|r| millis(r.timeline_start) / u64::from(r.timescale))
                .min()
                .unwrap_or(0);
            mpd.media_presentation_duration = Some(Duration::from_millis(
                latest_end.saturating_sub(earliest_start),
            ));
        } else {
            let total = periods
                .iter()
                .filter_map(|(_, _, duration)| *duration)
                .fold(Duration::ZERO, |total, duration| {
                    total.saturating_add(duration)
                });
            let millis = total
                .as_nanos()
                .div_ceil(u128::from(broadcast_core::units::NANOS_PER_MILLI));
            mpd.media_presentation_duration = Some(Duration::from_millis(
                u64::try_from(millis).unwrap_or(u64::MAX),
            ));
        }

        for (index, (reprs, start, duration)) in periods.iter().enumerate() {
            mpd.periods
                .push(self.render_period(index, reprs, *start, *duration)?);
        }
        if !self.dynamic && self.addressing == Addressing::Number {
            let stated = mpd.media_presentation_duration;
            for (period, (reprs, _, _)) in mpd.periods.iter_mut().zip(periods) {
                let Some(length) = period.duration.or(stated) else {
                    continue;
                };
                for repr in reprs {
                    state_end_number(period, repr, length);
                }
            }
        }
        Ok(mpd)
    }

    /// One `Period` (ISO/IEC 23009-1 §5.3.2) over `reprs`, starting at
    /// `start` on the presentation timeline and lasting `duration`.
    fn render_period(
        &self,
        index: usize,
        reprs: &[ReprInfo<'_>],
        start: Duration,
        duration: Option<Duration>,
    ) -> Result<Period> {
        let mut period = Period::default();
        period.id = Some(if index == 0 {
            PERIOD_ID.to_string()
        } else {
            format!("{index}")
        });
        period.start = Some(start);
        period.duration = duration;

        // One AdaptationSet per (kind, @lang, codec family) — ISO/IEC 23009-1
        // §5.3.3: the Representations inside one AdaptationSet are seamlessly
        // switchable encodings of the *same* content (audit r05-W28).
        // `AdaptationSet@id` must be an unsigned integer unique within the
        // Period (ISO/IEC 23009-1:2026 Table 6). The trick-mode
        // set's id is caller-supplied and referenced by its
        // `SupplementalProperty`, so the regular sets take the next free ids
        // around it (`0`, `1`, …).
        let mut next_id = 0u32;
        let mut regular_ids: Vec<u32> = Vec::new();
        for kind in [MediaKind::Video, MediaKind::Audio, MediaKind::Text] {
            for group in adaption_set_groups(reprs, kind) {
                let id = self.next_free_id(&mut next_id);
                regular_ids.push(id);
                period
                    .adaptation_sets
                    .push(self.adaptation_set(kind, &group, id));
                let dolby: Vec<ReprInfo<'_>> = group
                    .iter()
                    .filter_map(|r| {
                        r.dolby_vision_codecs.as_ref().map(|codecs| ReprInfo {
                            codecs: codecs.clone(),
                            ..(*r).clone()
                        })
                    })
                    .collect();
                if !dolby.is_empty() {
                    let dolby_id = self.next_free_id(&mut next_id);
                    regular_ids.push(dolby_id);
                    let refs: Vec<&ReprInfo> = dolby.iter().collect();
                    period
                        .adaptation_sets
                        .push(self.adaptation_set(kind, &refs, dolby_id));
                }
            }
        }

        // Trick-mode AdaptationSet — ISO/IEC 23009-1 §5.8.5.8 / DASH-IF IOP §3.3.5.
        if let Some(tm) = &self.trick_mode {
            // The SupplementalProperty@value names an AdaptationSet@id that
            // must exist in this Period (ISO/IEC 23009-1:2026 Table 6).
            if !regular_ids.contains(&tm.main_adaptation_set_id) {
                return Err(Error::TrickModeMainAdaptationSetNotFound {
                    main_adaptation_set_id: tm.main_adaptation_set_id,
                    trick_adaptation_set_id: tm.id,
                });
            }
            period.adaptation_sets.push(self.trick_adaptation_set(tm));
        }

        Ok(period)
    }

    fn next_free_id(&self, next_id: &mut u32) -> u32 {
        loop {
            let candidate = *next_id;
            *next_id += 1;
            if self.trick_mode.as_ref().is_none_or(|tm| tm.id != candidate) {
                return candidate;
            }
        }
    }

    fn adaptation_set(&self, kind: MediaKind, set: &[&ReprInfo<'_>], id: u32) -> AdaptationSet {
        let mut a = AdaptationSet::default();
        a.id = Some(u64::from(id));
        a.content_type = Some(kind.name().to_string());
        a.common.mime_type = Some(kind.mime_type().to_string());
        a.segment_alignment = true;
        a.start_with_sap = Some(START_WITH_SAP);
        // `@lang` (ISO/IEC 23009-1 §5.3.3.2, an inherited xml:lang-style
        // attribute) — only when every Representation in the set agrees.
        a.lang = common_lang(set);
        // `@par` (picture aspect ratio) — DVB-DASH: ETSI TS 103 285 §4.4.
        // Derived as `(width*sar_w):(height*sar_h)` reduced, only when every
        // Representation in the set yields the same value; otherwise omitted.
        if kind == MediaKind::Video
            && let Some(par) = common_par(set)
        {
            a.par = Some(format!("{}:{}", par.0, par.1));
        }

        // Auto-derived "common" ContentProtection (ISO/IEC 23001-7 generic
        // CENC signalling element) from the IR's `TrackSpec::protection` — issue
        // #564. Uses the first encrypted Representation's scheme/KID in this
        // set (real-world packaging protects every Representation in a set
        // identically; see the module docs).
        if let Some((scheme, kid)) = set
            .iter()
            .find_map(|r| r.encryption_scheme.zip(r.encryption_kid))
        {
            a.content_protections
                .push(content_protection(&ContentProtectionSystem {
                    scheme_id_uri: MP4_PROTECTION_SCHEME_URI.to_string(),
                    value: Some(scheme.name().to_string()),
                    default_kid: Some(kid),
                    pssh: None,
                }));
        }
        a.content_protections
            .extend(self.content_protection.iter().map(content_protection));

        // InbandEventStream (§5.3.3 / §5.10.3.3) — advertised on the video
        // AdaptationSet only (see module docs for the placement rationale).
        if kind == MediaKind::Video {
            a.inband_event_streams.extend(
                self.inband_event_streams
                    .iter()
                    .map(|ies| descriptor(&ies.scheme_id_uri, ies.value.as_deref())),
            );
        }

        // HDR10+ (ST 2094-40): DVB-DASH requires the dynamic metadata in all
        // frames of all Representations of a set that signals it
        // (ETSI TS 103 285 clause 5), so it is announced only when every
        // Representation carries it.
        if kind == MediaKind::Video && !set.is_empty() && set.iter().all(|r| r.hdr10plus) {
            a.supplemental_properties.push(descriptor(
                HDR_METADATA_SCHEME,
                Some(HDR_METADATA_SMPTE2094_40),
            ));
            if self
                .profiles
                .split(',')
                .any(|p| p.trim().starts_with(DVB_DASH_PROFILE_PREFIX))
            {
                a.supplemental_properties
                    .push(descriptor(DVB_HDR_DMI_SCHEME, Some(DVB_HDR_DMI_ST2094_40)));
            }
        }

        // Role (ISO/IEC 23009-1 §5.8.5.5, Table 39) — every rendition here is
        // "main" (no alternate/commentary modelling in the IR).
        a.roles.push(descriptor(ROLE_SCHEME, Some(ROLE_MAIN)));

        a.representations = set.iter().map(|r| self.representation(kind, r)).collect();
        a
    }

    fn representation(&self, kind: MediaKind, r: &ReprInfo<'_>) -> Representation {
        let mut rep = Representation::default();
        rep.id = r.id.clone();
        rep.bandwidth = r.bandwidth;
        rep.common.mime_type = Some(kind.mime_type().to_string());
        rep.common.codecs = Some(r.codecs.clone());
        if let (Some(wd), Some(ht)) = (r.width, r.height) {
            rep.common.width = Some(wd);
            rep.common.height = Some(ht);
        }
        rep.common.frame_rate = r.frame_rate.clone();
        rep.common.sar = r.sar.map(|(w, h)| format!("{w}:{h}"));
        rep.common.audio_sampling_rate = r.audio_sampling_rate.map(|sr| sr.to_string());
        if kind == MediaKind::Audio
            && let Some(ch) = r.audio_channels
        {
            rep.audio_channel_configurations
                .push(descriptor(AUDIO_CHANNEL_SCHEME, Some(&ch.to_string())));
        }
        rep.segment.template = Some(self.segment_template(r));
        rep
    }

    /// One Representation's `SegmentTemplate` (ISO/IEC 23009-1
    /// §5.3.9.4.4), dispatching on [`Self::addressing`]:
    ///
    /// - [`Addressing::Number`] — `$Number$`, carrying a single nominal
    ///   `@duration` (the first entry of [`ReprInfo::segment_durations`] when
    ///   supplied, else the whole-track total — the packager's original
    ///   single-segment behaviour).
    /// - [`Addressing::Timeline`] — `$Time$`, with a child `SegmentTimeline`
    ///   (§5.3.9.6) built from [`ReprInfo::segment_durations`] (required; see
    ///   [`DashPackager::render`] validation).
    ///   A multi-segment Representation carries `@duration` XOR
    ///   `SegmentTimeline`, never both (§5.3.9.2.2 L1381), so `@duration` is
    ///   omitted here.
    fn segment_template(&self, r: &ReprInfo<'_>) -> SegmentTemplate {
        let mut st = match self.addressing {
            Addressing::Number => {
                // The caller's own segmentation wins when it supplied one
                // (the nominal `@duration` must match the files it wrote);
                // otherwise the log's first segment stands in, and a track
                // with no summary falls back to its whole-span total.
                let duration = match &r.segment_durations {
                    Some(durations) if !durations.is_empty() => durations[0],
                    _ => r
                        .segments
                        .and_then(|s| s.runs().next().map(|run| run.duration))
                        .unwrap_or(r.total_duration),
                };
                self.number_template(r.timescale, duration)
            }
            Addressing::Timeline => {
                let mut st = self.base_template(r.timescale, &self.media_template_time);
                st.multi.timeline = Some(segment_timeline(
                    r.segment_durations.as_deref().unwrap_or_default(),
                    r.timeline_start,
                ));
                st
            }
        };
        if let Some(offset) = r.presentation_time_offset {
            st.multi.base.presentation_time_offset = Some(offset);
        }
        if let Some(number) = r.segment_start_number {
            st.multi.start_number = Some(number);
        }
        st
    }

    fn number_template(&self, timescale: Timescale, duration: u64) -> SegmentTemplate {
        let mut st = self.base_template(timescale, &self.media_template);
        st.multi.duration = Some(duration);
        st
    }

    fn base_template(&self, timescale: Timescale, media: &str) -> SegmentTemplate {
        let mut st = SegmentTemplate::default();
        st.multi.base.timescale = Some(timescale);
        st.multi.start_number = Some(self.start_number);
        st.initialization = Some(self.init_template.clone());
        st.media = Some(media.to_string());
        st
    }

    /// A trick-mode `AdaptationSet` — ISO/IEC 23009-1 §5.8.5.8: the
    /// `SupplementalProperty` (`schemeIdUri` = [`TRICKMODE_SCHEME`], `value` =
    /// the `@id` of the main video `AdaptationSet`) declares the relationship.
    fn trick_adaptation_set(&self, tm: &TrickModeAdaptationSet) -> AdaptationSet {
        let mut a = AdaptationSet::default();
        a.id = Some(u64::from(tm.id));
        a.content_type = Some(MediaKind::Video.name().to_string());
        a.common.mime_type = Some(MIME_VIDEO.to_string());
        a.common.max_playout_rate = Some(f64::from(tm.max_playout_rate));
        a.common.coding_dependency = Some(false);
        a.segment_alignment = true;
        a.supplemental_properties.push(descriptor(
            TRICKMODE_SCHEME,
            Some(&tm.main_adaptation_set_id.to_string()),
        ));

        let r = &tm.repr;
        let mut rep = Representation::default();
        rep.id = r.id.clone();
        rep.bandwidth = r.bandwidth;
        rep.common.mime_type = Some(MIME_VIDEO.to_string());
        rep.common.codecs = Some(r.codecs.clone());
        if let (Some(w_px), Some(h_px)) = (r.width, r.height) {
            rep.common.width = Some(w_px);
            rep.common.height = Some(h_px);
        }
        rep.segment.template = Some(self.number_template(r.timescale, r.total_duration));
        a.representations.push(rep);
        a
    }
}

/// A reader derives a Representation's segment count from the Period's
/// duration (ISO/IEC 23009-1:2026 5.3.9.5.3,
/// `private/specs-verified/dash/23009-1-2026/05-3-9-5-segment-information-derivation.md`);
/// a track shorter than the Period then derives a number that was never
/// written. `@endNumber` names the last segment actually written, so a number
/// above it is not valid.
fn state_end_number(period: &mut Period, repr: &ReprInfo<'_>, length: Duration) {
    let Some(written) = repr.segment_count().filter(|count| *count > 0) else {
        return;
    };
    for set in &mut period.adaptation_sets {
        for rep in set
            .representations
            .iter_mut()
            .filter(|rep| rep.id == repr.id)
        {
            let Some(template) = rep.segment.template.as_mut() else {
                continue;
            };
            let multi = &mut template.multi;
            let (Some(duration), Some(timescale)) = (multi.duration, multi.base.timescale) else {
                continue;
            };
            let nominal = (length.as_nanos() * u128::from(timescale.get()))
                .div_ceil(u128::from(duration) * u128::from(broadcast_core::units::NANOS_PER_SEC));
            if u128::from(written) < nominal {
                let first = multi.start_number.unwrap_or(1);
                multi.end_number = Some(first.saturating_add(written - 1));
            }
        }
    }
}

impl DashPackager {
    /// Render the MPD for `tracks` from the segments `log` recorded.
    ///
    /// The manifest never sees a sample: every duration, byte count and frame
    /// rate comes from the summaries. `tracks` is the track set the segments
    /// were muxed for, in presentation order.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when `tracks` is empty, when a dynamic MPD has
    /// no `publish_time`, or when [`Addressing::Timeline`] is selected and a
    /// track has no segment in the log; [`Error::TrickModeMainAdaptationSetNotFound`]
    /// for a trick-mode set naming an absent main set.
    pub fn render(&self, tracks: &[TrackSpec], log: &SegmentSummaryLog) -> Result<String> {
        self.build_mpd(tracks, log)?
            .to_xml()
            .map_err(|_| Error::InvalidInput("MPD serialisation failed"))
    }

    /// Resolve `tracks` and `log` into the MPD model [`Self::render`]
    /// serialises; [`crate::LlDashPackager`] adds its low-latency fields to it
    /// before serialising.
    pub(crate) fn build_mpd(&self, tracks: &[TrackSpec], log: &SegmentSummaryLog) -> Result<Mpd> {
        if tracks.is_empty() {
            return Err(Error::InvalidInput("cannot render an MPD with no tracks"));
        }
        let mut reprs = Vec::with_capacity(tracks.len());
        for spec in tracks {
            reprs.push(self.repr_info(spec, log.track(spec.track_id))?);
        }
        match self.period_reprs(tracks, &reprs, log) {
            Some(periods) => self.render_mpd(periods.as_slice()),
            None => self.render_single(reprs),
        }
    }

    /// The single-period MPD the packager has always written (and whose
    /// output the goldens pin): one `Period` starting at zero.
    fn render_single(&self, mut reprs: Vec<ReprInfo<'_>>) -> Result<Mpd> {
        // Addressing::Timeline needs an explicit, non-empty duration list per
        // track (ISO/IEC 23009-1 §5.3.9.6) — there is no whole-track fallback
        // for $Time$/SegmentTimeline the way there is for $Number$.
        if self.addressing == Addressing::Timeline {
            for r in &reprs {
                if r.segment_durations.as_ref().is_none_or(Vec::is_empty) {
                    return Err(Error::InvalidInput(
                        "Addressing::Timeline requires a non-empty TrackSegments entry in \
                         DashPackager::segments for every track",
                    ));
                }
            }
        }
        self.state_own_starts(&mut reprs);
        self.render_mpd(&[(reprs, Duration::ZERO, None)])
    }

    /// Each Representation's timeline states the media time its own first
    /// segment starts at (`S@t` equals the earliest presentation time of the
    /// segment, ISO/IEC 23009-1:2026 §5.3.9.6,
    /// `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`),
    /// and the earliest of those is the media time the Period starts at
    /// (`@presentationTimeOffset` maps media time to the Period timeline,
    /// §5.3.9.4.4): a track that starts after the first one starts later on the
    /// Period's timeline instead of at its start.
    fn state_own_starts(&self, reprs: &mut [ReprInfo<'_>]) {
        let first_start = |r: &ReprInfo<'_>| {
            r.segments
                .and_then(|s| s.runs().next().map(|run| run.start))
        };
        let earliest = reprs
            .iter()
            .filter_map(|r| first_start(r).map(|start| (start, r.timescale)))
            .min_by_key(|(start, timescale)| duration_from_ticks(*start, *timescale));
        for r in reprs.iter_mut() {
            let Some(start) = first_start(r) else {
                continue;
            };
            r.timeline_start = start;
            if let Some((ticks, timescale)) = earliest
                && ticks > 0
            {
                r.presentation_time_offset = Some(
                    rescale_i64(
                        i64::try_from(ticks).unwrap_or(i64::MAX),
                        timescale,
                        r.timescale,
                        Rounding::Floor,
                    )
                    .max(0) as u64,
                );
            }
        }
    }

    /// Slice the log into presentation periods at every recorded boundary
    /// (ISO/IEC 23009-1 §5.3.2). `None` when the boundaries do not split the
    /// presentation into two or more non-empty periods (a break at the very
    /// first segment has nothing before it to close).
    fn period_reprs<'a>(
        &self,
        tracks: &[TrackSpec],
        reprs: &[ReprInfo<'a>],
        log: &SegmentSummaryLog,
    ) -> Option<Vec<PeriodReprs<'a>>> {
        let mut slices: Vec<Vec<SegmentSlice>> = Vec::with_capacity(tracks.len());
        for spec in tracks {
            slices.push(track_slices(&log.track(spec.track_id)?));
        }
        let mut cuts: Vec<(u64, Vec<PeriodBoundary>)> = Vec::new();
        for boundary in log.period_boundaries() {
            match cuts.last_mut() {
                Some((sequence, group)) if *sequence == boundary.sequence => {
                    group.push(*boundary);
                }
                _ => cuts.push((boundary.sequence, alloc::vec![*boundary])),
            }
        }
        if cuts.is_empty() {
            return None;
        }
        let mut cut_indices: Vec<Vec<usize>> = Vec::with_capacity(tracks.len());
        for (t, spec) in tracks.iter().enumerate() {
            let mut indices = Vec::with_capacity(cuts.len());
            for (_, group) in &cuts {
                let reference = group[0];
                let start = group
                    .iter()
                    .find(|boundary| boundary.track == spec.track_id)
                    .map_or_else(
                        || {
                            Timescale::try_new(reference.timescale).map_or(
                                reference.start,
                                |from| {
                                    rescale_i64(
                                        i64::try_from(reference.start).unwrap_or(i64::MAX),
                                        from,
                                        spec.timescale,
                                        Rounding::Floor,
                                    )
                                    .max(0) as u64
                                },
                            )
                        },
                        |boundary| boundary.start,
                    );
                indices.push(slices[t].partition_point(|s| s.start < start));
            }
            if indices.first().copied() == Some(0) {
                indices.fill(slices[t].len());
            }
            cut_indices.push(indices);
        }
        let mut periods = Vec::new();
        let mut presentation = Duration::ZERO;
        for k in 0..=cuts.len() {
            let mut period_reprs = Vec::new();
            let mut spans: Vec<(Duration, Duration)> = Vec::new();
            for (t, spec) in tracks.iter().enumerate() {
                let lo = if k == 0 { 0 } else { cut_indices[t][k - 1] };
                let hi = if k == cuts.len() {
                    slices[t].len()
                } else {
                    cut_indices[t][k]
                };
                if lo >= hi {
                    continue;
                }
                let slice = &slices[t][lo..hi];
                let mut r = reprs[t].clone();
                r.segment_durations = Some(slice.iter().map(|s| s.duration).collect());
                r.timeline_start = slice[0].start;
                r.segment_start_number = Some(
                    self.start_number
                        .saturating_add(u64::try_from(lo).unwrap_or(u64::MAX)),
                );
                r.total_duration = slice.iter().map(|s| s.duration).sum();
                let end = slice
                    .last()
                    .map(|s| s.start.saturating_add(s.duration))
                    .unwrap_or(0);
                spans.push((
                    duration_from_ticks(slice[0].start, spec.timescale),
                    duration_from_ticks(end, spec.timescale),
                ));
                period_reprs.push(r);
            }
            if period_reprs.is_empty() {
                continue;
            }
            let begin = spans
                .iter()
                .map(|span| span.0)
                .min()
                .unwrap_or(Duration::ZERO);
            let duration = spans
                .iter()
                .map(|span| span.1)
                .max()
                .unwrap_or(Duration::ZERO)
                .saturating_sub(begin);
            for r in &mut period_reprs {
                let ticks = begin
                    .as_nanos()
                    .saturating_mul(u128::from(r.timescale.get()))
                    / broadcast_core::units::NANOS_PER_SEC as u128;
                r.presentation_time_offset = Some(u64::try_from(ticks).unwrap_or(u64::MAX));
            }
            periods.push((period_reprs, presentation, Some(duration)));
            presentation = presentation.saturating_add(duration);
        }
        (periods.len() > 1).then_some(periods)
    }
}

/// One presentation period: the representations it describes, where it starts
/// on the presentation timeline, and how long it lasts.
type PeriodReprs<'a> = (Vec<ReprInfo<'a>>, Duration, Option<Duration>);

/// One retained segment's media span, as a period slice needs it.
#[derive(Debug, Clone, Copy)]
struct SegmentSlice {
    start: u64,
    duration: u64,
}

/// Expand a track's run-length-coded segments into one entry per segment.
fn track_slices(summary: &TrackSummary<'_>) -> Vec<SegmentSlice> {
    let mut out = Vec::new();
    for run in summary.runs() {
        let count = usize::try_from(run.segments).unwrap_or(usize::MAX);
        for index in 0..count {
            out.push(SegmentSlice {
                start: run
                    .start
                    .saturating_add(run.duration.saturating_mul(index as u64)),
                duration: run.duration,
            });
        }
    }
    out
}

/// `ticks` in `timescale` as a [`Duration`], rounded down.
fn duration_from_ticks(ticks: u64, timescale: Timescale) -> Duration {
    let nanos = u128::from(ticks).saturating_mul(broadcast_core::units::NANOS_PER_SEC as u128)
        / u128::from(u64::from(timescale));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The `objectTypeIndication` carried in an `esds` (0 if the DecoderConfig is
/// absent) — used to build the RFC 6381 `mp4v.<OTI>` / `mp4a.<OTI>` codec string.
fn oti_of(esds: &isobmff::mp4esds::EsdsBox) -> u8 {
    esds.es_descriptor
        .decoder_config
        .as_ref()
        .map_or(0, |dc| dc.object_type_indication.get())
}

/// Derive a DASH `@frameRate` (`num/den`) from what the segment summaries
/// record about a track.
///
/// Uses the (integer) average sample duration in the media timescale; returns
/// `timescale/avg_duration` reduced by the GCD. `None` when the log holds no
/// sample count ([`SegmentSummaryLog::push`] counts bytes, not samples) or no
/// timing to compute a rate from.
fn frame_rate_from_segments(
    segments: Option<TrackSummary<'_>>,
    timescale: Timescale,
) -> Option<String> {
    let summary = segments?;
    if summary.samples == 0 || summary.duration == 0 {
        return None;
    }
    let avg = summary.duration / summary.samples;
    if avg == 0 {
        return None;
    }
    let num = u64::from(timescale);
    let den = avg;
    let g = broadcast_core::units::gcd(num, den);
    Some(format!("{}/{}", num / g, den / g))
}

/// Divide `num / den` rounding to the nearest integer (ties up). `den` is
/// assumed non-zero by the caller.
fn div_round(num: u64, den: u64) -> u64 {
    (num + den / ROUNDING_DIVISOR) / den
}

/// First `ISO_639_language_code` of a track's PMT ES_info loop (carried
/// verbatim on [`crate::pipeline::TrackSpec::es_info_descriptors`], issue
/// #582), decoded by [`crate::ir::AudioMetadata`] (which reuses `dvb-si`'s
/// `ISO_639_language_descriptor` parser — ETSI EN 300 468 §6.2.19). `None` for
/// a non-TS source or when no alphabetic code is present.
fn lang_from_es_info(descriptors: &[u8]) -> Option<String> {
    let raw = crate::ir::AudioMetadata::from_es_info(descriptors)
        .languages
        .into_iter()
        .map(|l| l.language)
        .find(|l| l.bytes().all(|b| b.is_ascii_alphabetic()))?;
    broadcast_common::bcp47_language(&raw)
}

/// Partition `reprs`' entries of `kind` into AdaptationSets, one per
/// `(@lang, codec family)` — the grouping ISO/IEC 23009-1 §5.3.3 requires (a
/// client may switch between the Representations of one AdaptationSet at any
/// time, so they must be the same content in the same language and codec).
///
/// Order is deterministic: video before audio (the caller's outer loop), then
/// by first appearance within `reprs`, so an MPD is stable across runs and a
/// single-audio-codec stream yields exactly the one set it did before.
fn adaption_set_groups<'a, 's>(
    reprs: &'a [ReprInfo<'s>],
    kind: MediaKind,
) -> Vec<Vec<&'a ReprInfo<'s>>> {
    let mut groups: Vec<(Option<String>, String, Vec<&'a ReprInfo>)> = Vec::new();
    for r in reprs.iter().filter(|r| r.kind == kind) {
        let family = codec_family(&r.codecs).to_string();
        match groups.iter_mut().find(|(lang, fam, _)| {
            *fam == family && language_key(lang.as_deref()) == language_key(r.lang.as_deref())
        }) {
            Some((_, _, set)) => set.push(r),
            None => groups.push((r.lang.clone(), family, alloc::vec![r])),
        }
    }
    groups.into_iter().map(|(_, _, set)| set).collect()
}

/// The RFC 6381 `codecs` value's family: everything before the first dot
/// (`avc1.4D401E` → `avc1`, `mp4a.40.2` → `mp4a`, `ac-3` → `ac-3`), with any
/// parameter list (`;`) dropped. Two Representations with different families
/// (`avc1` vs `hvc1`, `mp4a` vs `ac-3`) are not switchable.
fn codec_family(codecs: &str) -> &str {
    let base = codecs.split(';').next().unwrap_or(codecs).trim();
    base.split('.').next().unwrap_or(base)
}

/// The language an AdaptationSet is grouped by: `None` and `"und"`
/// (ISO/IEC 13818-1 §2.6.18's "undetermined") are the same bucket, so an
/// untagged track and an explicitly-`und` one share a set rather than producing
/// two identical-content sets.
fn language_key(lang: Option<&str>) -> Option<&str> {
    match lang {
        None | Some("und") => None,
        Some(l) => Some(l),
    }
}

/// The `@lang` shared by every Representation in `set`, or `None` if they
/// disagree (mixed-language grouping) or none carry one.
fn common_lang(set: &[&ReprInfo]) -> Option<String> {
    let first = set.first()?.lang.clone()?;
    if set
        .iter()
        .all(|r| r.lang.as_deref() == Some(first.as_str()))
    {
        Some(first)
    } else {
        None
    }
}

/// Common picture aspect ratio across a set of Representations, or `None`
/// when they disagree or any is missing the needed geometry/SAR.
fn common_par(set: &[&ReprInfo]) -> Option<(u32, u32)> {
    let pars: Vec<Option<(u32, u32)>> = set
        .iter()
        .map(|r| par_of(r.width?, r.height?, r.sar?))
        .collect();
    agreed(&pars)
}

/// The one value every entry holds, or `None` when the slice is empty, any
/// entry is `None`, or two entries differ.
fn agreed(values: &[Option<(u32, u32)>]) -> Option<(u32, u32)> {
    let first = (*values.first()?)?;
    values.iter().all(|v| *v == Some(first)).then_some(first)
}

/// Picture aspect ratio `(width*sar_w):(height*sar_h)`, gcd-reduced.
fn par_of(width: u32, height: u32, sar: (u32, u32)) -> Option<(u32, u32)> {
    let num = u64::from(width) * u64::from(sar.0);
    let den = u64::from(height) * u64::from(sar.1);
    let g = broadcast_core::units::gcd(num, den);
    Some((u32::try_from(num / g).ok()?, u32::try_from(den / g).ok()?))
}

/// A bare descriptor element: `schemeIdUri` and an optional `value`.
fn descriptor(scheme_id_uri: &str, value: Option<&str>) -> Descriptor {
    let mut d = Descriptor::default();
    d.scheme_id_uri = scheme_id_uri.to_string();
    d.value = value.map(String::from);
    d
}

/// One `ContentProtection` element (ISO/IEC 23009-1 §5.8.4.1), including its
/// optional `cenc:pssh` child (ISO/IEC 23001-7 §12.1) when
/// [`ContentProtectionSystem::pssh`] is set.
fn content_protection(cp: &ContentProtectionSystem) -> Descriptor {
    let mut d = descriptor(&cp.scheme_id_uri, cp.value.as_deref());
    d.default_kid = cp.default_kid.as_ref().map(format_kid);
    d.pssh = cp
        .pssh
        .as_deref()
        .map(broadcast_common::base64::base64_encode);
    d
}

/// Parse a caller-supplied `xs:dateTime` into the model's instant.
fn parse_instant(field: &'static str, value: &str) -> Result<jiff::Timestamp> {
    broadcast_dash::xs_datetime::parse_xs_datetime(value)
        .map(|t| t.unix)
        .map_err(|_| Error::InvalidField(InvalidField::new(field, "not a valid xs:dateTime")))
}

/// Parse a caller-supplied `xs:duration` into the model's [`Duration`].
fn parse_span(field: &'static str, value: &str) -> Result<Duration> {
    broadcast_dash::duration::parse_iso8601_duration(value)
        .map_err(|_| Error::InvalidField(InvalidField::new(field, "not a valid xs:duration")))
}

/// Format a 16-byte key ID as the canonical dashed-hex UUID form
/// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`, ISO/IEC 23001-7 `cenc:default_KID`).
fn format_kid(kid: &[u8; KEY_ID_LEN]) -> String {
    let hex = broadcast_common::hex::hex_encode(kid);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..UUID_GROUP_1_END],
        &hex[UUID_GROUP_1_END..UUID_GROUP_2_END],
        &hex[UUID_GROUP_2_END..UUID_GROUP_3_END],
        &hex[UUID_GROUP_3_END..UUID_GROUP_4_END],
        &hex[UUID_GROUP_4_END..KEY_ID_HEX_LEN]
    )
}

/// A `SegmentTimeline` (ISO/IEC 23009-1 §5.3.9.6) from a flat list of
/// per-segment durations (in the representation's own `@timescale`), in
/// segment order, starting at `t=0` (the packager's decode timelines all
/// start at zero — see [`crate::segment_log`]).
///
/// Consecutive equal durations are run-length-encoded into a single `S`
/// with `@r` = repeat count minus one (§5.3.9.6 L1746: "`S` = a run of
/// contiguous equal-duration segments"). `@t` is set only on the first
/// `S` — every later run's start time is the spec-default derivation
/// (`prev S@t + prev@d * (prev@r+1)`, L1791), which this list satisfies by
/// construction (no gaps/discontinuities are modelled here).
fn segment_timeline(durations: &[u64], start: u64) -> SegmentTimeline {
    let mut timeline = SegmentTimeline::default();
    let mut idx = 0usize;
    while idx < durations.len() {
        let d = durations[idx];
        let mut run = 1usize;
        while idx + run < durations.len() && durations[idx + run] == d {
            run += 1;
        }
        let mut entry = TimelineEntry::new(d);
        if idx == 0 {
            entry.t = Some(start);
        }
        entry.r = i64::try_from(run - 1).unwrap_or(i64::MAX);
        timeline.entries.push(entry);
        idx += run;
    }
    timeline
}

#[cfg(test)]
mod par_tests {
    use super::format_kid;
    use super::{agreed, par_of};

    #[test]
    fn format_kid_is_lowercase_dashed_uuid() {
        let kid = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        assert_eq!(format_kid(&kid), "00112233-4455-6677-8899-aabbccddeeff");
    }

    #[test]
    fn par_is_width_sar_over_height_sar_reduced() {
        // 720x576 SAR 64:45 -> 46080:25920 -> 16:9.
        assert_eq!(par_of(720, 576, (64, 45)), Some((16, 9)));
        // 720x576 SAR 16:11 -> 11520:6336 -> 20:11.
        assert_eq!(par_of(720, 576, (16, 11)), Some((20, 11)));
    }

    #[test]
    fn swapped_inputs_give_a_different_result() {
        assert_ne!(par_of(720, 576, (64, 45)), par_of(720, 576, (45, 64)));
        assert_ne!(par_of(720, 576, (64, 45)), par_of(576, 720, (64, 45)));
    }

    #[test]
    fn par_needs_every_representation_to_agree() {
        assert_eq!(agreed(&[Some((16, 9)), Some((16, 9))]), Some((16, 9)));
        assert_eq!(agreed(&[Some((16, 9)), Some((4, 3))]), None);
        assert_eq!(agreed(&[Some((16, 9)), None]), None);
        assert_eq!(agreed(&[]), None);
    }
}
