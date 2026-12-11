//! DASH-IF Live Media Ingest — sans-IO cores: Interface-1 (CMAF ingest, this
//! module and `session`) and Interface-2 (DASH and HLS ingest, [`interface2`]).
//!
//! Request classification ([`classify`]), MPD manifest grouping extraction
//! ([`ManifestGrouping::from_mpd`]), the §5.3 status mapping ([`IngestError::status`]),
//! and the per-track header/segment state machine ([`IngestState`]).
//!
//! No sockets, no tokio, no axum: inputs are plain Rust values. Cited against
//! `private/specs-md/dashif_live_media_ingest_v1.3.md` §5.2, §5.3, §6.2
//! (items 1, 11, 18, 16 a-h, 17 a-e, 19) and ISO/IEC 23009-1 §5.3.9.4.4
//! (template grammar) as implemented by [`broadcast_dash::template`].

use std::collections::{HashMap, HashSet};

use broadcast_core::ParseWith;
use broadcast_core::impl_spec_display;
use broadcast_dash::template::match_url;
use broadcast_dash::{Mpd, SegmentTemplate};
use http::StatusCode;

/// HTTP method of an ingest request (§5.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IngestMethod {
    /// A POST request carrying a manifest, init segment or segment body
    /// (§5.2.1).
    Post,
    /// A PUT request carrying an init segment or segment body (§5.2.1).
    Put,
}

impl IngestMethod {
    /// The uppercase HTTP method token used by the status and error text.
    pub fn name(&self) -> &'static str {
        match self {
            IngestMethod::Post => "POST",
            IngestMethod::Put => "PUT",
        }
    }
}

impl_spec_display!(IngestMethod);

/// Manifest flavour accepted on the ingest path (§6.2.2, §6.2.17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestFormat {
    /// A DASH MPD (`.mpd`, §6.2.2).
    Dash,
    /// An HLS media playlist (`.m3u8`, §6.2.17).
    Hls,
}

impl ManifestFormat {
    /// The lowercase format label used in logs and diagnostics.
    pub fn name(&self) -> &'static str {
        match self {
            ManifestFormat::Dash => "dash",
            ManifestFormat::Hls => "hls",
        }
    }
}

impl_spec_display!(ManifestFormat);

/// Addressing mode derived from the MPD's `SegmentTemplate@media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Addressing {
    /// The media template carries `$Number$`; segments are addressed by
    /// sequence number.
    Number,
    /// The media template carries `$Time$`; segments are addressed by the
    /// MPD's media timeline.
    Time,
}

impl Addressing {
    /// The lowercase `SegmentTemplate` identifier this mode was derived from.
    pub fn name(&self) -> &'static str {
        match self {
            Addressing::Number => "number",
            Addressing::Time => "time",
        }
    }
}

impl_spec_display!(Addressing);

/// Classified shape of one ingest request (DESIGN §2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObjectKind {
    /// An empty-body request probing liveness (§5.2.1).
    Probe,
    /// A manifest request; the payload names the playlist flavour.
    Manifest(ManifestFormat),
    /// An init segment request for one representation.
    Header {
        /// The `$RepresentationID$` matched from the URL.
        representation_id: String,
    },
    /// A media segment request for one representation.
    Segment {
        /// The `$RepresentationID$` matched from the URL.
        representation_id: String,
        /// The `$Number$` matched from the URL, if addressed by number.
        number: Option<u64>,
        /// The `$Time$` matched from the URL, if addressed by time.
        time: Option<u64>,
    },
}

impl ObjectKind {
    /// A short label for this request shape, used in diagnostics.
    pub fn name(&self) -> &'static str {
        match self {
            ObjectKind::Probe => "probe",
            ObjectKind::Manifest(_) => "manifest",
            ObjectKind::Header { .. } => "header",
            ObjectKind::Segment { .. } => "segment",
        }
    }
}

impl_spec_display!(ObjectKind);

/// Disposition of an accepted segment (§6.2.10/11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SegmentDisposition {
    /// A new segment, safe to emit downstream.
    Accepted,
    /// A segment whose number or time equals the previous one; its bytes
    /// are swallowed by the session rather than emitted twice.
    Duplicate,
    /// A segment whose number or time is lower than the previous one;
    /// reported as damage and then emitted.
    Regression,
}

impl SegmentDisposition {
    /// The lowercase label of this disposition.
    pub fn name(&self) -> &'static str {
        match self {
            SegmentDisposition::Accepted => "accepted",
            SegmentDisposition::Duplicate => "duplicate",
            SegmentDisposition::Regression => "regression",
        }
    }
}

impl_spec_display!(SegmentDisposition);

/// Metadata extracted from one ingest HTTP request.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct RequestMeta<'a> {
    /// The HTTP method, which decides whether an empty body is a probe.
    pub method: IngestMethod,
    /// The request target path, matched against the MPD templates.
    pub path: &'a str,
    /// The declared `Content-Length` in bytes, if any.
    pub content_length: Option<u64>,
    /// Whether the request uses chunked transfer encoding.
    pub chunked: bool,
    /// Whether the request arrived with no body; this makes it a probe.
    pub body_empty: bool,
    /// Whether the body is a CMAF header (it starts with a `ftyp` or a
    /// `moov`): before any manifest, such a request is the session's first
    /// one (§6.2 item 1) and is taken as a probe.
    pub body_header: bool,
}

impl<'a> RequestMeta<'a> {
    /// Build the request metadata from its required method and path; the
    /// `content_length`/`chunked`/`body_empty` flags default to their absent
    /// values.
    #[must_use]
    pub fn new(method: IngestMethod, path: &'a str) -> Self {
        Self {
            method,
            path,
            content_length: None,
            chunked: false,
            body_empty: false,
            body_header: false,
        }
    }

    /// Attach the `Content-Length`, if the request declared one.
    #[must_use]
    pub fn with_content_length(mut self, content_length: u64) -> Self {
        self.content_length = Some(content_length);
        self
    }

    /// Say what the body starts with: a CMAF header makes a request before
    /// any manifest the session's first one (§6.2 item 1).
    #[must_use]
    pub fn with_body(mut self, body: &[u8]) -> Self {
        self.body_header = isobmff::BoxIter::new(body)
            .next()
            .and_then(Result::ok)
            .is_some_and(|first| {
                first.header.box_type.is(&isobmff::segments::FTYP)
                    || first.header.box_type.is(&isobmff::init_segment::MOOV)
            });
        self
    }

    /// Mark the request as chunked.
    #[must_use]
    pub fn with_chunked(mut self, chunked: bool) -> Self {
        self.chunked = chunked;
        self
    }

    /// Mark the request body as empty.
    #[must_use]
    pub fn with_body_empty(mut self, body_empty: bool) -> Self {
        self.body_empty = body_empty;
        self
    }
}

/// Grouping extracted from a DASH MPD per §6.2.16.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestGrouping {
    /// The common `SegmentTemplate@media` initialisation template, with one
    /// `$RepresentationID$` identifier.
    pub init_template: String,
    /// The common `SegmentTemplate@media` media template, with one
    /// `$RepresentationID$` and exactly one `$Number$` or `$Time$`.
    pub media_template: String,
    /// Which segment identifier the media template uses.
    pub addressing: Addressing,
    /// One list of representation ids per `AdaptationSet`, in MPD order.
    pub switching_sets: Vec<Vec<String>>,
    /// §6.2.16e SHOULD: raw `MPD@availabilityStartTime`.
    pub availability_start_time: Option<String>,
    /// §6.2.16e SHOULD: `Period@start`.
    pub period_start: Option<std::time::Duration>,
}

/// Errors raised by the ingest core.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum IngestError {
    /// Returned when a segment arrives before an init segment for its
    /// representation (§5.3.5c).
    #[error("segment without a usable header (§5.3.5c)")]
    SegmentWithoutHeader,

    /// Returned for a receiver-side fault unrelated to the request
    /// (§5.3.5d).
    #[error("receiver-side fault (§5.3.5d)")]
    Internal,

    /// Returned when a request's path or body cannot be interpreted
    /// (§5.3.5e).
    #[error("malformed request (§5.3.5e)")]
    BadRequest,

    /// Returned when a non-manifest request arrives before any MPD.
    #[error("no manifest received yet")]
    NoManifest,

    /// Returned when the MPD has more than one `Period` (§6.2.16h).
    #[error("MPD has multiple Period elements (§6.2.16h)")]
    MpdMultiplePeriods,

    /// Returned when representations disagree on a template attribute or the
    /// attribute has the wrong identifiers (§6.2.16a/b/c).
    #[error("MPD SegmentTemplate {attr} template mismatch (§6.2.16a/b/c)")]
    #[non_exhaustive]
    MpdTemplateMismatch {
        /// The offending template attribute, `initialization` or `media`.
        attr: &'static str,
    },

    /// Returned when the MPD carries a `BaseURL` (§6.2.16d).
    #[error("MPD contains a BaseURL element (§6.2.16d)")]
    MpdBaseUrlPresent,

    /// Returned when an `AdaptationSet` or `Representation` has no usable
    /// `SegmentTemplate` (§6.2.16 intro).
    #[error("MPD AdaptationSet/Representation lacks a SegmentTemplate (§6.2.16 intro)")]
    MpdMissingSegmentTemplate,

    /// Returned when an init segment changes after it was first accepted
    /// (§6.2.19).
    #[error("header changed mid-session (§6.2.19)")]
    HeaderChanged,

    /// Returned when a second segment opens for a representation before the
    /// first is finished.
    #[error("segment already in progress for this representation (§5.3 catch-all)")]
    SegmentInProgress,
}

impl IngestError {
    /// Builds [`Self::MpdTemplateMismatch`].
    #[must_use]
    pub fn mpd_template_mismatch(attr: &'static str) -> Self {
        Self::MpdTemplateMismatch { attr }
    }

    /// The HTTP status an origin should return for this error (§5.3):
    /// 412 for a missing header, 500 for an internal fault, 409 for a
    /// segment already in progress, 400 for the remaining request errors.
    pub fn status(&self) -> StatusCode {
        match self {
            IngestError::SegmentWithoutHeader => StatusCode::PRECONDITION_FAILED,
            IngestError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            IngestError::SegmentInProgress => StatusCode::CONFLICT,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

impl ManifestGrouping {
    /// Parse an MPD under `limits` and extract the shared segment templates
    /// and switching sets (§6.2.16). Refuses multi-Period MPDs, `BaseURL`s,
    /// missing templates, and templates whose identifiers disagree.
    pub fn from_mpd(
        bytes: &[u8],
        limits: &broadcast_dash::limits::Limits,
    ) -> Result<Self, IngestError> {
        let mpd = Mpd::parse_with(bytes, limits).map_err(|_| IngestError::BadRequest)?;

        if mpd.periods.len() != 1 {
            return Err(IngestError::MpdMultiplePeriods);
        }
        let period = &mpd.periods[0];

        // BaseURL absent anywhere (§6.2.16d).
        if !mpd.base_urls.is_empty()
            || !period.base_urls.is_empty()
            || mpd
                .periods
                .iter()
                .flat_map(|p| &p.adaptation_sets)
                .any(|a| {
                    !a.base_urls.is_empty()
                        || a.representations.iter().any(|r| !r.base_urls.is_empty())
                })
        {
            return Err(IngestError::MpdBaseUrlPresent);
        }

        // An AdaptationSet may carry the template on itself (inherited by reps).
        let mut templates: Vec<(String, &SegmentTemplate)> = Vec::new();
        let mut switching_sets: Vec<Vec<String>> = Vec::new();
        for aset in &period.adaptation_sets {
            let mut set_ids: Vec<String> = Vec::new();
            for rep in &aset.representations {
                let tmpl = rep
                    .segment
                    .template
                    .as_ref()
                    .or(aset.segment.template.as_ref());
                let tmpl = match tmpl {
                    Some(t) => t,
                    None => return Err(IngestError::MpdMissingSegmentTemplate),
                };
                templates.push((rep.id.clone(), tmpl));
                set_ids.push(rep.id.clone());
            }
            if !set_ids.is_empty() {
                switching_sets.push(set_ids);
            }
            // AdaptationSet with no reps but its own template: nothing to group.
        }

        if templates.is_empty() {
            return Err(IngestError::MpdMissingSegmentTemplate);
        }

        // Cross-template identity (§6.2.16b/c), up to the CMAF file
        // extension: see `cmaf_stem`.
        let first_init = templates[0].1.initialization.clone();
        let first_media = templates[0].1.media.clone();
        let same = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => {
                a == b || (cmaf_stem(a).is_some() && cmaf_stem(a) == cmaf_stem(b))
            }
            (a, b) => a == b,
        };
        for (_, t) in &templates {
            if !same(&t.initialization, &first_init) {
                return Err(IngestError::MpdTemplateMismatch {
                    attr: "initialization",
                });
            }
            if !same(&t.media, &first_media) {
                return Err(IngestError::MpdTemplateMismatch { attr: "media" });
            }
        }

        let init_template = first_init.unwrap_or_default();
        let media_template = first_media.unwrap_or_default();

        // §6.2.16a: init contains $RepresentationID$ exactly once.
        if init_template.matches("$RepresentationID$").count() != 1 {
            return Err(IngestError::MpdTemplateMismatch {
                attr: "initialization",
            });
        }
        // media contains $RepresentationID$ exactly once.
        if media_template.matches("$RepresentationID$").count() != 1 {
            return Err(IngestError::MpdTemplateMismatch { attr: "media" });
        }
        // media contains exactly one of $Number$/$Time$.
        let number_count = count_ident(&media_template, "Number");
        let time_count = count_ident(&media_template, "Time");
        let has_number = number_count > 0;
        let has_time = time_count > 0;
        if !(has_number ^ has_time) {
            return Err(IngestError::MpdTemplateMismatch { attr: "media" });
        }
        if has_number && number_count != 1 {
            return Err(IngestError::MpdTemplateMismatch { attr: "media" });
        }
        if has_time && time_count != 1 {
            return Err(IngestError::MpdTemplateMismatch { attr: "media" });
        }

        let addressing = if has_number {
            Addressing::Number
        } else {
            Addressing::Time
        };

        Ok(ManifestGrouping {
            init_template,
            media_template,
            addressing,
            switching_sets,
            availability_start_time: mpd.availability_start_time.map(|t| t.to_string()),
            period_start: period.start,
        })
    }
}

/// The CMAF file extensions a per-media template may end in.
const CMAF_EXTENSIONS: &[interface2::object::Extension] = &[
    interface2::object::Extension::Cmfv,
    interface2::object::Extension::Cmfa,
    interface2::object::Extension::Cmft,
    interface2::object::Extension::Cmfm,
];

/// `template` without the CMAF file extension it ends in (the `.` stays),
/// or `None` when it ends in none.
///
/// §6.2 items 16b and 16c want one template for the whole manifest. The
/// DASH-IF reference receiver and source (livesim2) name every object
/// `<track>/<segment>.cmf?` and their own manifests give each AdaptationSet
/// the template with its media's extension, so templates that differ in
/// that extension alone are taken as the one template they are otherwise.
fn cmaf_stem(template: &str) -> Option<&str> {
    CMAF_EXTENSIONS.iter().find_map(|ext| {
        let stem = template.strip_suffix(ext.name())?;
        stem.ends_with('.').then_some(stem)
    })
}

/// `template`, and when it ends in a CMAF file extension the same template
/// under each of the others.
fn cmaf_variants(template: &str) -> Vec<String> {
    match cmaf_stem(template) {
        Some(stem) => CMAF_EXTENSIONS
            .iter()
            .map(|ext| format!("{stem}{}", ext.name()))
            .collect(),
        None => vec![template.to_owned()],
    }
}

fn count_ident(template: &str, name: &str) -> usize {
    // Count `$Name$` and `$Name%...d$` occurrences.
    let mut count = 0;
    let mut rest = template;
    while let Some(start) = rest.find('$') {
        let tail = &rest[start + 1..];
        if let Some(end) = tail.find('$') {
            let ident = &tail[..end];
            let id_name = ident.split('%').next().unwrap_or(ident);
            if id_name == name {
                count += 1;
            }
            rest = &tail[end + 1..];
        } else {
            break;
        }
    }
    count
}

/// Classify one ingest request as a probe, manifest, init segment or
/// media segment. Paths are matched against `grouping`'s templates; before
/// an MPD a CMAF header is the session's first request (§6.2 item 1), a
/// probe like the empty one, and anything else that is not a manifest is
/// [`IngestError::NoManifest`].
pub fn classify(
    req: &RequestMeta<'_>,
    grouping: Option<&ManifestGrouping>,
) -> Result<ObjectKind, IngestError> {
    if req.body_empty {
        return Ok(ObjectKind::Probe);
    }
    let lower = req.path.to_ascii_lowercase();
    if lower.ends_with(".mpd") {
        return Ok(ObjectKind::Manifest(ManifestFormat::Dash));
    }
    if lower.ends_with(".m3u8") {
        return Ok(ObjectKind::Manifest(ManifestFormat::Hls));
    }

    let Some(g) = grouping else {
        return if req.body_header {
            Ok(ObjectKind::Probe)
        } else {
            Err(IngestError::NoManifest)
        };
    };

    let known: Vec<&str> = g
        .switching_sets
        .iter()
        .flatten()
        .map(|s| s.as_str())
        .collect();

    for template in cmaf_variants(&g.init_template) {
        if let Some(m) = match_url(&template, req.path, &known) {
            return Ok(ObjectKind::Header {
                representation_id: m.representation_id,
            });
        }
    }
    for template in cmaf_variants(&g.media_template) {
        if let Some(m) = match_url(&template, req.path, &known) {
            return Ok(ObjectKind::Segment {
                representation_id: m.representation_id,
                number: m.number,
                time: m.time,
            });
        }
    }

    Err(IngestError::BadRequest)
}

/// Per-track header/segment state machine.
#[derive(Debug, Default)]
pub struct IngestState {
    headers: HashSet<String>,
    last_number: HashMap<String, u64>,
    last_time: HashMap<String, u64>,
    last_segments: HashSet<String>,
}

impl IngestState {
    /// Create an empty per-track ingest state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an init segment for `id` and clear its segment ordering state,
    /// as required when a track restarts (§6.2.19).
    pub fn on_header(&mut self, id: &str) {
        self.headers.insert(id.to_string());
        // Restart the track (§6.2.19): clear monotonic state.
        self.last_number.remove(id);
        self.last_time.remove(id);
        self.last_segments.remove(id);
    }

    /// Whether an init segment has been accepted for `id`.
    pub fn has_header(&self, id: &str) -> bool {
        self.headers.contains(id)
    }

    /// Classify an incoming segment's `number`/`time` against the previous
    /// values for `id`, update those values, and return whether the segment
    /// is new, duplicate or regressed. Returns
    /// [`IngestError::SegmentWithoutHeader`] before an init segment.
    pub fn on_segment(
        &mut self,
        id: &str,
        number: Option<u64>,
        time: Option<u64>,
    ) -> Result<SegmentDisposition, IngestError> {
        if !self.headers.contains(id) {
            return Err(IngestError::SegmentWithoutHeader);
        }

        let mut regression = false;
        let mut duplicate = true;
        let mut has_comparable = false;
        let mut any = false;

        if let Some(n) = number {
            any = true;
            if let Some(ln) = self.last_number.get(id) {
                has_comparable = true;
                if n < *ln {
                    regression = true;
                }
                if n != *ln {
                    duplicate = false;
                }
            } else {
                duplicate = false;
            }
        }
        if let Some(t) = time {
            any = true;
            if let Some(lt) = self.last_time.get(id) {
                has_comparable = true;
                if t < *lt {
                    regression = true;
                }
                if t != *lt {
                    duplicate = false;
                }
            } else {
                duplicate = false;
            }
        }
        if !any {
            duplicate = false;
        }

        let disposition = if regression {
            SegmentDisposition::Regression
        } else if has_comparable && duplicate {
            SegmentDisposition::Duplicate
        } else {
            SegmentDisposition::Accepted
        };

        if let Some(n) = number {
            self.last_number.insert(id.to_string(), n);
        }
        if let Some(t) = time {
            self.last_time.insert(id.to_string(), t);
        }

        Ok(disposition)
    }

    /// Mark `id` as the most recently seen segment in a switching set
    /// (§6.2.18).
    pub fn mark_last(&mut self, id: &str) {
        self.last_segments.insert(id.to_string());
    }

    /// Whether `id` was marked as the last segment of its switching set.
    pub fn is_last(&self, id: &str) -> bool {
        self.last_segments.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_ident_counts_every_occurrence() {
        assert_eq!(count_ident("$Number$", "Number"), 1);
        assert_eq!(count_ident("$Number%03d$", "Number"), 1);
        assert_eq!(count_ident("$Number$-$Number$", "Number"), 2);
        assert_eq!(count_ident("$Time$-$Number$", "Number"), 1);
        assert_eq!(count_ident("$Time$-$Number$", "Time"), 1);
        assert_eq!(count_ident("$RepresentationID$/$Number$", "Number"), 1);
        assert_eq!(count_ident("plain.m4s", "Number"), 0);
        assert_eq!(count_ident("$Time$$Number$", "Number"), 1);
    }

    #[test]
    fn status_mapping_exhaustive() {
        // Exhaustive match (no wildcard): adding a variant breaks compile.
        fn expected(e: &IngestError) -> u16 {
            match e {
                IngestError::SegmentWithoutHeader => 412,
                IngestError::Internal => 500,
                IngestError::BadRequest => 400,
                IngestError::NoManifest => 400,
                IngestError::MpdMultiplePeriods => 400,
                IngestError::MpdTemplateMismatch { .. } => 400,
                IngestError::MpdBaseUrlPresent => 400,
                IngestError::MpdMissingSegmentTemplate => 400,
                IngestError::HeaderChanged => 400,
                IngestError::SegmentInProgress => 409,
            }
        }
        let variants = [
            IngestError::SegmentWithoutHeader,
            IngestError::Internal,
            IngestError::BadRequest,
            IngestError::NoManifest,
            IngestError::MpdMultiplePeriods,
            IngestError::MpdTemplateMismatch { attr: "media" },
            IngestError::MpdBaseUrlPresent,
            IngestError::MpdMissingSegmentTemplate,
            IngestError::HeaderChanged,
            IngestError::SegmentInProgress,
        ];
        for v in &variants {
            assert_eq!(v.status().as_u16(), expected(v));
        }
    }
}

pub mod cmaf_sender;
pub mod cmaf_source;
pub mod interface2;

#[cfg(feature = "server")]
pub mod session;
#[cfg(feature = "server")]
pub use session::{
    DashifIngestConfig, DashifIngestLimits, DashifIngestSession, IngestObject, SegmentHandle,
    SessionError,
};
