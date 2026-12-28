//! The consume-only MPD model (ISO/IEC 23009-1 clause 5.3, Annex B schema).
//!
//! Every field is typed; nothing keeps source text for a later passthrough.
//! Wall-clock instants are [`jiff::Timestamp`]; spans are [`Duration`]. Elements
//! the core does not act on (`EventStream`, `Preselection`, ...) are still
//! modelled so [`Mpd::to_xml`] writes back what [`Mpd::parse_with`](broadcast_core::ParseWith::parse_with) read.
//!
//! Grounded on ISO/IEC 23009-1:2026 (sixth edition, published 2026-07-14):
//! `private/specs-verified/dash/23009-1-2026/`. The fifth-edition transcription
//! stays beside it in `private/specs-verified/dash/23009-1/`.

use std::collections::BTreeSet;
use std::time::Duration;

use broadcast_core::impl_spec_display;
use broadcast_core::timescale::Timescale;

use crate::error::Unsupported;
use crate::utc_timing::UtcScheme;

/// `MPD@type` (Table 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PresentationType {
    /// `static` (the default): the whole presentation is available.
    #[default]
    Static,
    /// `dynamic`: segments become available over wall-clock time.
    Dynamic,
    /// `list` (ISO/IEC 23009-1:2026 5.3.1.4): the presentation is an ordered list of
    /// Periods, each naming an imported MPD.
    List,
}

impl PresentationType {
    /// Stable label (the attribute token).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Dynamic => "dynamic",
            Self::List => "list",
        }
    }
}
impl_spec_display!(PresentationType);

/// `@xlink:actuate` (5.5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Actuate {
    /// Resolve when the MPD is processed.
    OnLoad,
    /// Resolve when needed (the default).
    #[default]
    OnRequest,
}

impl Actuate {
    /// Stable label (the attribute token).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::OnLoad => "onLoad",
            Self::OnRequest => "onRequest",
        }
    }
}
impl_spec_display!(Actuate);

/// An `xlink` reference on a Period, AdaptationSet or SegmentList.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Xlink {
    /// `@xlink:href`.
    pub href: String,
    /// `@xlink:actuate`.
    pub actuate: Actuate,
}

/// A single byte range `first-last` (RFC 7233 2.1), inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ByteRangeSpec {
    /// First byte.
    pub first: u64,
    /// Last byte; `None` for the open-ended form `first-`.
    pub last: Option<u64>,
}

impl core::fmt::Display for ByteRangeSpec {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.last {
            Some(last) => write!(f, "{}-{}", self.first, last),
            None => write!(f, "{}-", self.first),
        }
    }
}

impl ByteRangeSpec {
    /// A closed range.
    #[must_use]
    pub fn new(first: u64, last: u64) -> Self {
        Self {
            first,
            last: Some(last),
        }
    }

    /// Number of bytes; `None` when open-ended or `last < first`.
    #[must_use]
    pub fn len(&self) -> Option<u64> {
        let last = self.last?;
        last.checked_sub(self.first)?.checked_add(1)
    }

    /// Whether the range is empty or open-ended (no byte count).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len().is_none()
    }

    /// The closed `(offset, length)` form, or the typed unsupported error for
    /// an open-ended range.
    ///
    /// # Errors
    /// [`Unsupported::OpenEndedRange`].
    pub fn offset_len(&self) -> Result<(u64, u64), Unsupported> {
        self.len()
            .map(|n| (self.first, n))
            .ok_or(Unsupported::OpenEndedRange)
    }
}

/// `URLType` (Table 20): an `Initialization`/`RepresentationIndex` address.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct UrlType {
    /// `@sourceURL`; absent means the BaseURL itself.
    pub source_url: Option<String>,
    /// `@range`.
    pub range: Option<ByteRangeSpec>,
}

/// A `BaseURL` (Table 35) with the DVB extension attributes.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct BaseUrl {
    /// Element text.
    pub url: String,
    /// `@serviceLocation`.
    pub service_location: Option<String>,
    /// `@dvb:priority` (ETSI TS 103 285 10.8.2.1).
    pub priority: Option<u32>,
    /// `@dvb:weight`; parsed, never used (the core is deterministic).
    pub weight: Option<u32>,
    /// `@availabilityTimeOffset`, seconds.
    pub availability_time_offset: Option<f64>,
    /// `@availabilityTimeComplete`.
    pub availability_time_complete: Option<bool>,
    /// `@timeShiftBufferDepth`.
    pub time_shift_buffer_depth: Option<Duration>,
    /// `@byteRange` (5.6.2, Annex E.2): the byte-range construction rule, kept as written.
    pub byte_range: Option<String>,
    /// `@rangeAccess` (5.6.2); the schema default is false.
    pub range_access: Option<bool>,
}

/// A generic descriptor (5.8.2): `Role`, `Accessibility`,
/// `EssentialProperty`, `SupplementalProperty`, `ContentProtection`, ...
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Descriptor {
    /// `@schemeIdUri`.
    pub scheme_id_uri: String,
    /// `@value`.
    pub value: Option<String>,
    /// `@id`.
    pub id: Option<String>,
    /// `@cenc:default_KID` on `ContentProtection`.
    pub default_kid: Option<String>,
    /// `cenc:pssh` child text on `ContentProtection`.
    pub pssh: Option<String>,
    /// The `UrlQueryInfo` child of an `urn:mpeg:dash:urlparam:2014` property.
    pub url_query: Option<UrlQueryInfo>,
    /// `up:ExtUrlQueryInfo` / `up:ExtHttpHeaderInfo` children of an
    /// `urn:mpeg:dash:urlparam:2016` property (Annex I.3).
    pub request_params: Vec<RequestParam>,
    /// The `SupVideoInfo` child of a supplementary video descriptor
    /// (5.8.5.16).
    pub sup_video_info: Option<SupVideoInfo>,
    /// `@timescale` on an `InbandEventStream` (5.10.3, `EventStreamType`):
    /// ticks per second of its Events. `None` when absent.
    pub timescale: Option<Timescale>,
    /// `@presentationTimeOffset` on an `InbandEventStream` (5.10.3,
    /// `EventStreamType`), in the timescale. `None` when absent.
    pub presentation_time_offset: Option<u64>,
}

/// `up:UrlQueryInfo` (Annex I.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct UrlQueryInfo {
    /// `@useMPDUrlQuery`.
    pub use_mpd_url_query: bool,
    /// `@queryString`, literal.
    pub query_string: Option<String>,
    /// `@queryTemplate`; present means placeholders this core does not
    /// understand.
    pub query_template: Option<String>,
}

/// A `UTCTiming` element (5.8.4.11).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct UtcTiming {
    /// Classified `@schemeIdUri`.
    pub scheme: UtcScheme,
    /// `@schemeIdUri`.
    pub scheme_id_uri: String,
    /// `@value`: the time itself for `direct`, else whitespace-separated URLs.
    pub value: String,
    /// `@id`.
    pub id: Option<String>,
}

impl UtcTiming {
    /// The whitespace-separated entries of `@value`.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.value.split_ascii_whitespace()
    }
}

/// Which constructs the MPD contained that the core reports rather than
/// models element by element.
///
/// Every flag is derived from content the writer emits, so it survives a parse
/// -> [`Mpd::to_xml`] -> parse round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct MpdFeatures {
    /// An `InbandEventStream` (5.10.3) the model keeps: one on an
    /// AdaptationSet, Representation or Preselection.
    pub inband_event_stream: bool,
    /// `ServiceDescription` (Annex K).
    pub service_description: bool,
    /// An `availabilityTimeOffset`, or `availabilityTimeComplete="false"`,
    /// anywhere: a low-latency presentation.
    pub low_latency: bool,
    /// An xlink the model keeps whose href is
    /// `urn:mpeg:dash:resolve-to-zero:2013` (5.5.3 rule 4). A Period or
    /// AdaptationSet with that href is removed instead, so it raises no flag.
    pub xlink_resolve_to_zero: bool,
}

/// The `RepresentationBase` attributes (5.3.7.2) that AdaptationSet and
/// Representation both carry and Representation inherits.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct CommonAttributes {
    /// `@profiles`.
    pub profiles: Option<String>,
    /// `@width`.
    pub width: Option<u32>,
    /// `@height`.
    pub height: Option<u32>,
    /// `@sar`.
    pub sar: Option<String>,
    /// `@frameRate` (`n` or `n/d`).
    pub frame_rate: Option<String>,
    /// `@audioSamplingRate` (`n` or `n n`).
    pub audio_sampling_rate: Option<String>,
    /// `@mimeType`.
    pub mime_type: Option<String>,
    /// `@codecs`.
    pub codecs: Option<String>,
    /// `@maxPlayoutRate`.
    pub max_playout_rate: Option<f64>,
    /// `@codingDependency`.
    pub coding_dependency: Option<bool>,
}

/// `SegmentBase` / the Segment Base Information fields (Table 18).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct BaseInfo {
    /// `@timescale`.
    pub timescale: Option<Timescale>,
    /// `@presentationTimeOffset`.
    pub presentation_time_offset: Option<u64>,
    /// `@eptDelta`.
    pub ept_delta: Option<i64>,
    /// `@pdDelta`.
    pub pd_delta: Option<i64>,
    /// `@presentationDuration`.
    pub presentation_duration: Option<u64>,
    /// `@timeShiftBufferDepth`.
    pub time_shift_buffer_depth: Option<Duration>,
    /// `@indexRange`.
    pub index_range: Option<ByteRangeSpec>,
    /// `@indexRangeExact`.
    pub index_range_exact: Option<bool>,
    /// `@availabilityTimeOffset`, seconds (may be `INF`).
    pub availability_time_offset: Option<f64>,
    /// `@availabilityTimeComplete`.
    pub availability_time_complete: Option<bool>,
    /// `Initialization`.
    pub initialization: Option<UrlType>,
    /// `RepresentationIndex`.
    pub representation_index: Option<UrlType>,
}

impl BaseInfo {
    /// `@timescale` with its absent default applied (ISO/IEC 23009-1 5.3.9.2.2).
    #[must_use]
    pub fn effective_timescale(&self) -> Timescale {
        self.timescale.unwrap_or(crate::inherit::DEFAULT_TIMESCALE)
    }
}

/// `SegmentBase` element.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SegmentBase {
    /// The Table 18 fields.
    pub info: BaseInfo,
}

/// One `S` of a `SegmentTimeline` (Table 24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimelineEntry {
    /// `@t`.
    pub t: Option<u64>,
    /// `@n`.
    pub n: Option<u64>,
    /// `@d`; absent when the entry names a duration pattern (`@p`) or a
    /// segment-sequence pattern (`@ssp`).
    pub d: Option<u64>,
    /// `@r` (negative: until the next `S@t` or the Period end).
    pub r: i64,
    /// `@k`.
    pub k: Option<u64>,
    /// `@p`: the `Pattern@id` giving this entry's durations (5.3.9.6.5).
    pub p: Option<u64>,
    /// `@pE`, the zero-based pattern entry point (default 0).
    pub p_e: Option<u64>,
    /// `@ssp`: the `Pattern@id` defining a Segment Sequence (5.3.9.7).
    pub ssp: Option<u64>,
}

impl TimelineEntry {
    /// An entry with only `d` set (`t`, `n`, `k`, `p`, `pE`, `ssp` absent, `r` 0).
    #[must_use]
    pub fn new(d: u64) -> Self {
        Self {
            t: None,
            n: None,
            d: Some(d),
            r: 0,
            k: None,
            p: None,
            p_e: None,
            ssp: None,
        }
    }
}

/// One `P` of a [`Pattern`] (`RunLengthType`, 5.3.9.6.5.2 Table 25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PatternRun {
    /// `@d`.
    pub d: Option<u64>,
    /// `@r`: the number of repeats after the first (default 0).
    pub r: u64,
    /// `@k`.
    pub k: Option<u64>,
    /// `@ssp`.
    pub ssp: Option<u64>,
}

/// A `SegmentTimeline.Pattern` duration pattern (5.3.9.6.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Pattern {
    /// `@id`.
    pub id: u64,
    /// The `P` children in document order.
    pub runs: Vec<PatternRun>,
}

/// A `SegmentSequenceProperties` element (5.3.5.7, Table 14).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentSequenceProperties {
    /// `@cadence`, at least 1 (default 1).
    pub cadence: u32,
    /// `@sapType`, 0 to 7 (default 0: unknown).
    pub sap_type: u8,
    /// `@event` (default true).
    pub event: bool,
    /// `@alignment`: Representation ids.
    pub alignment: Vec<String>,
}

impl Default for SegmentSequenceProperties {
    fn default() -> Self {
        Self {
            cadence: 1,
            sap_type: 0,
            event: true,
            alignment: Vec::new(),
        }
    }
}

/// `SegmentTimeline` (5.3.9.6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SegmentTimeline {
    /// The `Pattern` children in document order.
    pub patterns: Vec<Pattern>,
    /// The `S` entries in document order.
    pub entries: Vec<TimelineEntry>,
    /// Set when the timeline uses Segment Sequences (`S@k` above 1, `S@ssp`
    /// or a pattern with `P@k`/`P@ssp`); addressing then fails with that typed error.
    pub unsupported: Option<Unsupported>,
}

/// The Multiple Segment Base Information fields (Table 19) over [`BaseInfo`].
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct MultiInfo {
    /// The Table 18 fields.
    pub base: BaseInfo,
    /// `@duration`.
    pub duration: Option<u64>,
    /// `@startNumber`.
    pub start_number: Option<u64>,
    /// `@endNumber`.
    pub end_number: Option<u64>,
    /// `@k`, the number of Partial Segments of a Segment Sequence (default 1).
    pub k: Option<u64>,
    /// `@endSubNumber`.
    pub end_sub_number: Option<u64>,
    /// `@tolerance`, a percentage 0 to 50 (default 50).
    pub tolerance: Option<f32>,
    /// `SegmentTimeline`.
    pub timeline: Option<SegmentTimeline>,
    /// `BitstreamSwitching`.
    pub bitstream_switching: Option<UrlType>,
}

/// `SegmentTemplate` (5.3.9.4).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SegmentTemplate {
    /// Table 18/19 fields.
    pub multi: MultiInfo,
    /// `@media` template.
    pub media: Option<String>,
    /// `@index` template.
    pub index: Option<String>,
    /// `@initialization` template.
    pub initialization: Option<String>,
    /// `@bitstreamSwitching` template.
    pub bitstream_switching: Option<String>,
}

/// One `SegmentURL` (Table 21).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SegmentUrl {
    /// `@media`.
    pub media: Option<String>,
    /// `@mediaRange`.
    pub media_range: Option<ByteRangeSpec>,
    /// `@index`.
    pub index: Option<String>,
    /// `@indexRange`.
    pub index_range: Option<ByteRangeSpec>,
}

/// `SegmentList` (5.3.9.3).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SegmentList {
    /// Table 18/19 fields.
    pub multi: MultiInfo,
    /// `@xlink:href`.
    pub xlink: Option<Xlink>,
    /// The `SegmentURL` entries.
    pub urls: Vec<SegmentUrl>,
}

/// The Segment information declared at one hierarchy level: at most one of
/// the three kinds (5.3.9.1).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SegmentLayer {
    /// `SegmentBase`.
    pub base: Option<SegmentBase>,
    /// `SegmentList`.
    pub list: Option<SegmentList>,
    /// `SegmentTemplate`.
    pub template: Option<SegmentTemplate>,
}

/// `Event@status` (ISO/IEC 23009-1 Annex B `EventStatusType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EventStatus {
    /// `none`.
    None,
    /// `update`.
    Update,
    /// `repeat` (the schema default).
    #[default]
    Repeat,
}

impl EventStatus {
    /// Stable label (the attribute token).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Update => "update",
            Self::Repeat => "repeat",
        }
    }
}
impl_spec_display!(EventStatus);

/// One `Event` of an `EventStream` (ISO/IEC 23009-1 clause 5.10.2, Table 44;
/// Annex B `EventType`).
///
/// The DASH-defined XML bodies (`SelectionInfo`, `InsertPresentation`,
/// `ReplacePresentation`) are typed in [`StreamEvent::payload`]. An Event
/// with a foreign-namespace element (e.g. an SCTE 35 `Signal`) is parsed with
/// [`StreamEvent::unsupported`] set and that element dropped; [`Mpd::to_xml`]
/// then refuses to write the MPD with [`Unsupported::EventXmlPayload`]
/// instead of silently losing it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StreamEvent {
    /// `@presentationTime`, in the EventStream timescale (default 0).
    pub presentation_time: u64,
    /// `@duration`, in the EventStream timescale.
    pub duration: Option<u64>,
    /// `@id`.
    pub id: Option<u64>,
    /// `@status`; `None` when absent (the schema default is `repeat`).
    pub status: Option<EventStatus>,
    /// `@messageData` (deprecated as of the 6th edition, 5.10.2 Table 44, and prohibited by its schema).
    pub message_data: Option<String>,
    /// The element's character data, trimmed: a text or base64 message body.
    pub text: String,
    /// `SupplementalProperty` children.
    pub supplemental_properties: Vec<Descriptor>,
    /// `EssentialProperty` children.
    pub essential_properties: Vec<Descriptor>,
    /// `ServiceDescription` children (ISO/IEC 23009-1:2026 K.6 service-description events).
    pub service_descriptions: Vec<ServiceDescription>,
    /// The DASH-defined XML payload: `SelectionInfo` (Annex L),
    /// `InsertPresentation` (5.16.3) or `ReplacePresentation` (5.16.4).
    pub payload: Option<EventPayload>,
    /// Set when the Event carries an XML payload this model cannot hold.
    pub unsupported: Option<Unsupported>,
}

/// The DASH-defined XML body of an `Event` (Annex B `EventType`, the
/// `xs:choice` beside `ServiceDescription`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventPayload {
    /// `SelectionInfo` of a non-linear playback event (Annex L.3.4.2).
    SelectionInfo(SelectionInfo),
    /// `InsertPresentation` of an Alternative MPD Insertion event (5.16.3,
    /// Table 60).
    InsertPresentation(AlternativeMpd),
    /// `ReplacePresentation` of an Alternative MPD Replacement event (5.16.4,
    /// Table 62).
    ReplacePresentation(ReplacePresentation),
}

impl EventPayload {
    /// The element name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::SelectionInfo(_) => "SelectionInfo",
            Self::InsertPresentation(_) => "InsertPresentation",
            Self::ReplacePresentation(_) => "ReplacePresentation",
        }
    }
}
impl_spec_display!(EventPayload);

/// The attribute an `AlternativeMPDEventType` carried its MPD reference in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum UriAttribute {
    /// `@uri`, the attribute of the schema and Table 63.
    #[default]
    Uri,
    /// `@url`, written by some players and test assets (Shaka Player's
    /// `dash-mpd-alternate`) where the schema has `@uri`; kept so the writer
    /// reproduces the document, and reported by the client.
    Url,
}

impl UriAttribute {
    /// The attribute name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Uri => "uri",
            Self::Url => "url",
        }
    }
}
impl_spec_display!(UriAttribute);

/// `AlternativeMPDEventType` (ISO/IEC 23009-1:2026 5.16.5, Table 63; 5.16.6
/// schema): the properties common to `InsertPresentation` and
/// `ReplacePresentation`. Times are in units of the `EventStream@timescale`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct AlternativeMpd {
    /// `@uri`: the MPD of the alternative Media Presentation, possibly with
    /// MPD anchors (C.4).
    pub uri: String,
    /// The attribute `uri` was read from.
    pub uri_attribute: UriAttribute,
    /// `@earliestResolutionTimeOffset`; absent means 60 seconds in units of
    /// the timescale.
    pub earliest_resolution_time_offset: Option<u64>,
    /// `@serviceDescriptionId`.
    pub service_description_id: Option<u32>,
    /// `@maxDuration` (ISO/IEC 23009-1:2026 §5.16.5 Table 63); absent means
    /// infinity.
    pub max_duration: Option<u64>,
    /// `@executeOnce` (default false).
    pub execute_once: Option<bool>,
    /// `@noJump` (default 0): 1 executes every skipped event, 2 only the
    /// latest.
    pub no_jump: Option<i64>,
    /// `@skipAfter` (default `PT0S`).
    pub skip_after: Option<Duration>,
    /// `SupplementalProperty` children.
    pub supplemental_properties: Vec<Descriptor>,
}

/// `ReplacePresentation` (`AlternativeMPDReplaceEventType`, 5.16.4 Table 62).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ReplacePresentation {
    /// The common properties.
    pub alternative: AlternativeMpd,
    /// `@returnOffset`: the resumption offset from `Event@presentationTime`.
    pub return_offset: Option<u64>,
    /// `@clip` (default true).
    pub clip: Option<bool>,
    /// `@startWithOffset` (default false).
    pub start_with_offset: Option<bool>,
}

/// `@dataEncoding` (Annex B `ContentEncodingType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContentEncoding {
    /// `base64`, IETF RFC 4648 clause 4.
    Base64,
}

impl ContentEncoding {
    /// The attribute token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Base64 => "base64",
        }
    }
}
impl_spec_display!(ContentEncoding);

/// `Selection` (Annex L.3.4.3, Table L.2): one available Period of a
/// non-linear storyline node.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Selection {
    /// `@dataEncoding`.
    pub data_encoding: Option<ContentEncoding>,
    /// `@parameter`: the value the client reports for this choice.
    pub parameter: String,
    /// `@data`: interactive data for the application.
    pub data: Option<String>,
}

/// `SelectionInfo` (Annex L.3.4.2, Table L.1; Annex B `SelectionInfoType`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SelectionInfo {
    /// `@selectionInfo`: information common to every choice.
    pub selection_info: Option<String>,
    /// `@contactURL`: where the client reports the choice.
    pub contact_url: String,
    /// `Selection` children (one or more).
    pub selections: Vec<Selection>,
}

/// `SupVideoInfo` (5.8.5.16.2, Table 37; 5.8.5.16.3 `SupVideoInfoType`): the
/// child of a supplementary video descriptor (`urn:mpeg:dash:supv:2022`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SupVideoInfo {
    /// `@processingInfo`.
    pub processing_info: Option<String>,
}

/// An `EventStream` (ISO/IEC 23009-1 clause 5.10.2, Table 43; Annex B
/// `EventStreamType`) of a Period.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct EventStream {
    /// `xlink` reference; the stream is then unresolved.
    pub xlink: Option<Xlink>,
    /// `@schemeIdUri`.
    pub scheme_id_uri: String,
    /// `@value`.
    pub value: Option<String>,
    /// `@timescale`, ticks per second.
    pub timescale: Option<Timescale>,
    /// `@presentationTimeOffset`, in the timescale.
    pub presentation_time_offset: Option<u64>,
    /// The `Event` children in document order.
    pub events: Vec<StreamEvent>,
    /// `BaseURL` alternates.
    pub base_urls: Vec<BaseUrl>,
    /// `RequestParam` children (`up:ExtendedUrlInfoType`).
    pub request_params: Vec<RequestParam>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
}

/// `RequestParam` (`up:ExtendedUrlInfoType`, ISO/IEC 23009-1 Annex I).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RequestParam {
    /// The `UrlQueryInfoType` attributes.
    pub query: UrlQueryInfo,
    /// `xlink` reference.
    pub xlink: Option<Xlink>,
    /// `@includeInRequests`; `None` when absent (the schema default is `segment`).
    pub include_in_requests: Option<String>,
    /// `@headerParamSource`; `None` when absent (the schema default is `segment`).
    pub header_param_source: Option<String>,
    /// `@sameOriginOnly`; `None` when absent (the schema default is false).
    pub same_origin_only: Option<bool>,
    /// `@header`.
    pub header: Option<String>,
}

/// `ProducerReferenceTime@type` (ISO/IEC 23009-1 clause 5.12, Table 51).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ProducerReferenceKind {
    /// `encoder` (the default): the time the encoder produced the sample.
    #[default]
    Encoder,
    /// `captured`: the capture time of the content.
    Captured,
    /// `application`: defined by `@applicationScheme`.
    Application,
}

impl ProducerReferenceKind {
    /// Stable label (the attribute token).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Encoder => "encoder",
            Self::Captured => "captured",
            Self::Application => "application",
        }
    }
}
impl_spec_display!(ProducerReferenceKind);

/// A `ProducerReferenceTime` (ISO/IEC 23009-1 clause 5.12, Table 51) of an
/// AdaptationSet or Representation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ProducerReferenceTime {
    /// `@id`.
    pub id: u32,
    /// `@inband` (default false).
    pub inband: bool,
    /// `@type`.
    pub kind: ProducerReferenceKind,
    /// `@applicationScheme`.
    pub application_scheme: Option<String>,
    /// `@wallClockTime`, the lexical form (NTP-style date-time).
    pub wall_clock_time: String,
    /// `@presentationTime`, in the Representation timescale.
    pub presentation_time: u64,
    /// The `UTCTiming` child naming the wall-clock source.
    pub utc_timing: Option<UtcTiming>,
}

/// A `Location` (ISO/IEC 23009-1 clause 5.3.1, Table 3; Annex B `LocationType`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Location {
    /// The URL (the element text).
    pub url: String,
    /// `@serviceLocation`, the Service Location label (5.6.6).
    pub service_location: Option<String>,
}

impl Location {
    /// A `Location` with no `@serviceLocation`.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            service_location: None,
        }
    }
}

/// A `PatchLocation` (ISO/IEC 23009-1 clause 5.15, Table 54): where an MPD
/// patch is fetched.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PatchLocation {
    /// The element text (the patch URL).
    pub url: String,
    /// `@serviceLocation`.
    pub service_location: Option<String>,
    /// `@ttl`, seconds the patch location stays valid.
    pub ttl: Option<f64>,
}

/// A `Label` or `GroupLabel` (`LabelType`): its text with `@id` (default 0)
/// and `@lang`.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Label {
    /// `@id`; `0` is the schema default and is omitted on write, so an explicit
    /// `id="0"` parses equal but is not written back.
    pub id: u32,
    /// `@lang`.
    pub lang: Option<String>,
    /// Element text.
    pub text: String,
}

/// A `Resync` (ISO/IEC 23009-1 clause 5.3.13, Table 33) resynchronisation
/// point of an AdaptationSet or Representation.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Resync {
    /// `@type`, the SAP type 0 to 6 (default 0).
    pub kind: u8,
    /// `@dT`, the maximum time offset.
    pub dt: Option<u32>,
    /// `@dImax`, the maximum Resync interval.
    pub d_imax: Option<f64>,
    /// `@dImin`, the minimum Resync interval.
    pub d_imin: Option<f64>,
    /// `@marker`.
    pub marker: bool,
}

/// `Preselection@order` (ISO/IEC 23009-1 clause 5.3.11, Table 29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PreselectionOrder {
    /// `undefined` (the default).
    #[default]
    Undefined,
    /// `time-ordered`.
    TimeOrdered,
    /// `fully-ordered`.
    FullyOrdered,
}

impl PreselectionOrder {
    /// Stable label (the attribute token).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::TimeOrdered => "time-ordered",
            Self::FullyOrdered => "fully-ordered",
        }
    }
}
impl_spec_display!(PreselectionOrder);

/// A `Preselection` (ISO/IEC 23009-1 clause 5.3.11, Table 29) of a Period.
///
/// Carries the `RepresentationBase` attributes and children the model has a
/// type for; `Switching`, `RandomAccess` and `ContentPopularityRate` set
/// `unsupported` instead of being dropped.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Preselection {
    /// `@id`; `None` when absent (the schema default is `1`).
    pub id: Option<String>,
    /// `@preselectionComponents`, whitespace-separated AdaptationSet ids.
    pub preselection_components: Vec<String>,
    /// `@lang`.
    pub lang: Option<String>,
    /// `@order`; `None` when absent (the schema default is `undefined`).
    pub order: Option<PreselectionOrder>,
    /// The `RepresentationBase` attributes.
    pub common: CommonAttributes,
    /// `AudioChannelConfiguration`.
    pub audio_channel_configurations: Vec<Descriptor>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
    /// `Accessibility` descriptors.
    pub accessibilities: Vec<Descriptor>,
    /// `Role` descriptors.
    pub roles: Vec<Descriptor>,
    /// `Rating` descriptors.
    pub ratings: Vec<Descriptor>,
    /// `Viewpoint` descriptors.
    pub viewpoints: Vec<Descriptor>,
    /// `@tag`.
    pub tag: Option<String>,
    /// `@selectionPriority`; `None` when absent (the schema default is `1`).
    pub selection_priority: Option<u32>,
    /// `@startWithSAP`.
    pub start_with_sap: Option<u8>,
    /// `@scanType`.
    pub scan_type: Option<String>,
    /// `@segmentProfiles`.
    pub segment_profiles: Option<String>,
    /// `@containerProfiles`.
    pub container_profiles: Option<String>,
    /// `@maximumSAPPeriod`, seconds.
    pub maximum_sap_period: Option<f64>,
    /// `FramePacking`.
    pub frame_packings: Vec<Descriptor>,
    /// `ContentProtection`.
    pub content_protections: Vec<Descriptor>,
    /// `OutputProtection`.
    pub output_protection: Option<Descriptor>,
    /// `InbandEventStream`.
    pub inband_event_streams: Vec<Descriptor>,
    /// `GroupLabel` elements.
    pub group_labels: Vec<Label>,
    /// `Label` elements.
    pub labels: Vec<Label>,
    /// `ProducerReferenceTime`.
    pub producer_reference_times: Vec<ProducerReferenceTime>,
    /// `Resync`.
    pub resyncs: Vec<Resync>,
    /// `SegmentSequenceProperties`.
    pub segment_sequence_properties: Vec<SegmentSequenceProperties>,
    /// Set when a child the model cannot carry was present.
    pub unsupported: Option<Unsupported>,
}

/// A `ContentSteering` (ISO/IEC 23009-1:2026 clause 5.3.1, Table 3; K.3.6,
/// Table K.6; Annex B `ContentSteeringType`) of the MPD.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ContentSteering {
    /// The element text (the steering server URL).
    pub url: String,
    /// `@defaultServiceLocation`.
    pub default_service_location: Option<String>,
    /// `@queryBeforeStart` (default false).
    pub query_before_start: bool,
    /// `@clientRequirement`; `None` when absent (the schema default is true).
    pub client_requirement: Option<bool>,
}

/// A `Representation` (5.3.5).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Representation {
    /// `@id`.
    pub id: String,
    /// `@bandwidth`, bits per second.
    pub bandwidth: u64,
    /// `@qualityRanking`.
    pub quality_ranking: Option<u32>,
    /// `@dependencyId` (whitespace-separated Representation ids).
    pub dependency_ids: Vec<String>,
    /// Common attributes (not yet merged with the AdaptationSet's).
    pub common: CommonAttributes,
    /// `BaseURL` alternates.
    pub base_urls: Vec<BaseUrl>,
    /// Segment information declared here.
    pub segment: SegmentLayer,
    /// `RequestParam` (Annex I.3).
    pub request_params: Vec<RequestParam>,
    /// `ContentProtection`.
    pub content_protections: Vec<Descriptor>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
    /// `AudioChannelConfiguration`.
    pub audio_channel_configurations: Vec<Descriptor>,
    /// `InbandEventStream`.
    pub inband_event_streams: Vec<Descriptor>,
    /// `ProducerReferenceTime`.
    pub producer_reference_times: Vec<ProducerReferenceTime>,
    /// `Resync`.
    pub resyncs: Vec<Resync>,
    /// `SegmentSequenceProperties`.
    pub segment_sequence_properties: Vec<SegmentSequenceProperties>,
}

/// An `AdaptationSet` (5.3.3).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct AdaptationSet {
    /// `@id`.
    pub id: Option<u64>,
    /// `@group`.
    pub group: Option<u64>,
    /// `@lang`.
    pub lang: Option<String>,
    /// `@contentType`.
    pub content_type: Option<String>,
    /// `@par`.
    pub par: Option<String>,
    /// `@minBandwidth` (5.3.3.2 Table 6).
    pub min_bandwidth: Option<u32>,
    /// `@maxBandwidth` (5.3.3.2 Table 6).
    pub max_bandwidth: Option<u32>,
    /// `@minWidth` (5.3.3.2 Table 6).
    pub min_width: Option<u32>,
    /// `@maxWidth` (5.3.3.2 Table 6).
    pub max_width: Option<u32>,
    /// `@minHeight` (5.3.3.2 Table 6).
    pub min_height: Option<u32>,
    /// `@maxHeight` (5.3.3.2 Table 6).
    pub max_height: Option<u32>,
    /// `@minFrameRate` (5.3.3.2 Table 6), the `FrameRateType` text.
    pub min_frame_rate: Option<String>,
    /// `@maxFrameRate` (5.3.3.2 Table 6), the `FrameRateType` text.
    pub max_frame_rate: Option<String>,
    /// `@segmentAlignment` (`true` or a non-zero count).
    pub segment_alignment: bool,
    /// `@subsegmentAlignment` (5.3.3.2 Table 6; `true` or a non-zero count).
    pub subsegment_alignment: bool,
    /// `@subsegmentStartsWithSAP` (5.3.3.2 Table 6).
    pub subsegment_starts_with_sap: Option<u8>,
    /// `@startWithSAP`.
    pub start_with_sap: Option<u8>,
    /// `@selectionPriority` (5.3.7.2); `None` when absent (the schema default
    /// is `1`, a higher number is preferred).
    pub selection_priority: Option<u32>,
    /// `@bitstreamSwitching`.
    pub bitstream_switching: Option<bool>,
    /// Common attributes.
    pub common: CommonAttributes,
    /// `xlink` reference; the element is then unresolved.
    pub xlink: Option<Xlink>,
    /// `Role` descriptors.
    pub roles: Vec<Descriptor>,
    /// `Accessibility` descriptors.
    pub accessibilities: Vec<Descriptor>,
    /// `Label` elements.
    pub labels: Vec<Label>,
    /// `BaseURL` alternates.
    pub base_urls: Vec<BaseUrl>,
    /// Segment information declared here.
    pub segment: SegmentLayer,
    /// `RequestParam` (Annex I.3).
    pub request_params: Vec<RequestParam>,
    /// `ContentProtection`.
    pub content_protections: Vec<Descriptor>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
    /// `AudioChannelConfiguration`.
    pub audio_channel_configurations: Vec<Descriptor>,
    /// `InbandEventStream`.
    pub inband_event_streams: Vec<Descriptor>,
    /// `ProducerReferenceTime`.
    pub producer_reference_times: Vec<ProducerReferenceTime>,
    /// `Resync`.
    pub resyncs: Vec<Resync>,
    /// `SegmentSequenceProperties`.
    pub segment_sequence_properties: Vec<SegmentSequenceProperties>,
    /// The Representations.
    pub representations: Vec<Representation>,
}

/// `ImportedMPD` (ISO/IEC 23009-1:2026 5.3.2.6, Table 5): an `xs:anyURI`
/// element text plus `@earliestResolutionTimeOffset`.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ImportedMpd {
    /// The imported MPD's location (the element text).
    pub url: String,
    /// `@earliestResolutionTimeOffset`, seconds; the schema default is 60.0.
    pub earliest_resolution_time_offset: Option<f64>,
}

/// A `Period` (5.3.2).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Period {
    /// `@id`.
    pub id: Option<String>,
    /// `@start`.
    pub start: Option<Duration>,
    /// `@duration`.
    pub duration: Option<Duration>,
    /// `@minBufferTime` (5.3.2.2 Table 4): overrides `MPD@minBufferTime` for this Period.
    pub min_buffer_time: Option<Duration>,
    /// `@bitstreamSwitching`.
    pub bitstream_switching: bool,
    /// `xlink` reference.
    pub xlink: Option<Xlink>,
    /// `BaseURL` alternates.
    pub base_urls: Vec<BaseUrl>,
    /// Segment information declared here.
    pub segment: SegmentLayer,
    /// `RequestParam` (Annex I.3).
    pub request_params: Vec<RequestParam>,
    /// `AssetIdentifier`.
    pub asset_identifier: Option<Descriptor>,
    /// `EventStream`.
    pub event_streams: Vec<EventStream>,
    /// `ImportedMPD` (ISO/IEC 23009-1:2026 5.3.2.2 Table 4, 5.3.2.6): the MPD a
    /// `@type="list"` Period presents.
    pub imported_mpd: Option<ImportedMpd>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
    /// The AdaptationSets.
    pub adaptation_sets: Vec<AdaptationSet>,
    /// `Preselection`.
    pub preselections: Vec<Preselection>,
    /// `ServiceDescription`.
    pub service_descriptions: Vec<ServiceDescription>,
}

/// `QualityLatency` child of `Latency` (Annex K.4.3.2, `UIntPairsWithIDType`):
/// latency and quality pairs as one whitespace-separated list of unsigned
/// integers (Table K.2, `Entry`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct QualityLatency {
    /// The list: latency (milliseconds) then quality (0 to 100), repeated.
    pub values: Vec<u32>,
    /// `@type`, the `QualityType` URI; absent means a linear scale.
    pub kind: Option<String>,
}

/// `Latency` child of `ServiceDescription` (Annex K.3.2, Table K.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Latency {
    /// `@target`, milliseconds.
    pub target: Option<u64>,
    /// `@min`, milliseconds.
    pub min: Option<u64>,
    /// `@max`, milliseconds.
    pub max: Option<u64>,
    /// `@referenceId`.
    pub reference_id: Option<u32>,
    /// `QualityLatency`.
    pub quality_latencies: Vec<QualityLatency>,
}

/// `PlaybackRate` child of `ServiceDescription` (Annex K.3.3, Table K.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PlaybackRate {
    /// `@min`, lexical form.
    pub min: Option<String>,
    /// `@max`, lexical form.
    pub max: Option<String>,
}

/// `OperatingQuality` child of `ServiceDescription` (Annex K.3.4, Table K.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct OperatingQuality {
    /// `@mediaType`: `video`, `audio` or `any` (the default when absent).
    pub media_type: Option<String>,
    /// `@min`, the smallest desired `@qualityRanking`.
    pub min: Option<u32>,
    /// `@max`, the largest desired `@qualityRanking`.
    pub max: Option<u32>,
    /// `@target`, the target `@qualityRanking`.
    pub target: Option<u32>,
    /// `@type`, the interpretation of `@qualityRanking`; absent means a linear
    /// scale.
    pub kind: Option<String>,
    /// `@maxDifference` (Table K.13): the recommended largest difference between the `@qualityRanking` of Representations played together.
    pub max_difference: Option<u32>,
}

/// `OperatingBandwidth` child of `ServiceDescription` (Annex K.3.5, Table K.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct OperatingBandwidth {
    /// `@mediaType`: `video`, `audio`, `any` or `all` (the default when
    /// absent).
    pub media_type: Option<String>,
    /// `@min`, the smallest desired aggregated `@bandwidth`.
    pub min: Option<u32>,
    /// `@max`, the largest desired aggregated `@bandwidth`.
    pub max: Option<u32>,
    /// `@target`, the target aggregated `@bandwidth`.
    pub target: Option<u32>,
}

/// `CMCDParameters` child of `ClientDataReporting` (Annex K.4.2.7.2,
/// Table K.17).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct CmcdParameters {
    /// `@version` (default 1).
    pub version: Option<u32>,
    /// `@mode`: `query` (the default) or `header`.
    pub mode: Option<String>,
    /// `@includeInRequests` (default `segment`).
    pub include_in_requests: Option<Vec<String>>,
    /// `@keys` (required), the CMCD keys to report.
    pub keys: Vec<String>,
    /// `@contentID`.
    pub content_id: Option<String>,
    /// `@sessionID`.
    pub session_id: Option<String>,
}

/// `ClientDataReporting` child of `ServiceDescription` (Annex K.3.7,
/// Table K.7 and K.16).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ClientDataReporting {
    /// The `DescriptorType` attributes (`@schemeIdUri`, `@value`, `@id`).
    pub descriptor: Descriptor,
    /// `@serviceLocations`; absent applies to every Service Location.
    pub service_locations: Option<Vec<String>>,
    /// `@adaptationSets`; absent applies to every eligible Adaptation Set.
    pub adaptation_sets: Option<Vec<u32>>,
    /// `CMCDParameters`.
    pub cmcd_parameters: Vec<CmcdParameters>,
}

/// `PlaybackRestrictions` child of `ServiceDescription` (Annex K.3.8,
/// Table K.18).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PlaybackRestrictions {
    /// `@skipAfter` (default `PT0S`).
    pub skip_after: Option<Duration>,
}

/// `ServiceDescription` (Annex K.4.3.1, Table K.10): every child the schema
/// allows, each in document order within its kind. The `xs:any` of another
/// namespace is not modelled, as for every other element of the model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ServiceDescription {
    /// `@id`.
    pub id: Option<u64>,
    /// `Scope`: the clients this description targets; none means every
    /// client.
    pub scopes: Vec<Descriptor>,
    /// `Latency`.
    pub latencies: Vec<Latency>,
    /// `PlaybackRate`.
    pub playback_rates: Vec<PlaybackRate>,
    /// `OperatingQuality`.
    pub operating_qualities: Vec<OperatingQuality>,
    /// `OperatingBandwidth`.
    pub operating_bandwidths: Vec<OperatingBandwidth>,
    /// `ContentSteering`, the same element as at the `MPD` level (Annex K.3.6).
    pub content_steerings: Vec<ContentSteering>,
    /// `ClientDataReporting`.
    pub client_data_reportings: Vec<ClientDataReporting>,
    /// `PlaybackRestrictions`.
    pub playback_restrictions: Vec<PlaybackRestrictions>,
}

/// An `MPD` (5.3.1).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Mpd {
    /// `@id`.
    pub id: Option<String>,
    /// `@profiles`, split on `,`.
    pub profiles: Vec<String>,
    /// `@type`.
    pub kind: PresentationType,
    /// `@availabilityStartTime`.
    pub availability_start_time: Option<jiff::Timestamp>,
    /// `@availabilityEndTime`.
    pub availability_end_time: Option<jiff::Timestamp>,
    /// `@publishTime`.
    pub publish_time: Option<jiff::Timestamp>,
    /// `@mediaPresentationDuration`.
    pub media_presentation_duration: Option<Duration>,
    /// `@minimumUpdatePeriod`.
    pub minimum_update_period: Option<Duration>,
    /// `@minBufferTime`.
    pub min_buffer_time: Option<Duration>,
    /// `@timeShiftBufferDepth`.
    pub time_shift_buffer_depth: Option<Duration>,
    /// `@suggestedPresentationDelay`.
    pub suggested_presentation_delay: Option<Duration>,
    /// `@maxSegmentDuration`.
    pub max_segment_duration: Option<Duration>,
    /// `@maxSubsegmentDuration`.
    pub max_subsegment_duration: Option<Duration>,
    /// `BaseURL` alternates.
    pub base_urls: Vec<BaseUrl>,
    /// `Location` elements.
    pub locations: Vec<Location>,
    /// `RequestParam` (Annex I.3).
    pub request_params: Vec<RequestParam>,
    /// `PatchLocation`.
    pub patch_locations: Vec<PatchLocation>,
    /// `ServiceDescription`.
    pub service_descriptions: Vec<ServiceDescription>,
    /// `UTCTiming` elements in document order (alternatives, in preference
    /// order).
    pub utc_timings: Vec<UtcTiming>,
    /// `EssentialProperty`.
    pub essential_properties: Vec<Descriptor>,
    /// `SupplementalProperty`.
    pub supplemental_properties: Vec<Descriptor>,
    /// `ContentSteering`.
    pub content_steering: Option<ContentSteering>,
    /// The Periods.
    pub periods: Vec<Period>,
    /// Constructs seen but not acted on.
    pub features: MpdFeatures,
}

impl Mpd {
    /// Whether the MPD declares an `EventStream` in a Period or an
    /// `InbandEventStream` anywhere.
    #[must_use]
    pub fn has_event_streams(&self) -> bool {
        self.features.inband_event_stream
            || self.periods.iter().any(|p| !p.event_streams.is_empty())
    }

    /// Whether any Period declares a `Preselection`.
    #[must_use]
    pub fn has_preselections(&self) -> bool {
        self.periods.iter().any(|p| !p.preselections.is_empty())
    }

    /// Whether two Periods have the same `@id`, which Table 4 wants unique
    /// (5.3.2): only their place in time tells them apart.
    #[must_use]
    pub fn has_repeated_period_id(&self) -> bool {
        let mut ids = BTreeSet::new();
        self.periods
            .iter()
            .filter_map(|p| p.id.as_deref())
            .any(|id| !ids.insert(id))
    }

    /// Whether the MPD declares a `PatchLocation`.
    #[must_use]
    pub fn has_patch_location(&self) -> bool {
        !self.patch_locations.is_empty()
    }
}
