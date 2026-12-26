//! The DASH-IF Live Media Ingest Interface-1 (CMAF ingest) source: uploads
//! CMAF tracks to a receiving entity, one CMAF header and then one CMAF
//! segment per request body, per track, and answers each response as §5.3
//! and §6.2 direct (#4882).
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §6.2 item 1: the session starts with one request alone, the CMAF
//!   header of the first track that has one, at that track's own name (the
//!   form of item 1 every receiver takes: the DASH-IF reference receiver
//!   refuses the empty request to the publishing point). It tests the
//!   receiver: a failure is reported and the session goes on, the track's
//!   header then going up again as any header does (a challenge, a
//!   redirect and a `403` are handled as for any object). With
//!   [`CmafNaming::Manifest`] the header goes up again after the manifest
//!   in any case: a receiver that groups by the manifest can place no
//!   track before it has one.
//! - §6.2 item 2: with [`CmafNaming::Manifest`], a DASH manifest with a
//!   `.mpd` extension goes up to the publishing point next, once every
//!   track's first segment is known (or one segment duration after the
//!   first one), shaped as item 16 requires: one Period at `PT0S` (16e,
//!   16h), `availabilityStartTime` the Unix epoch (16e), no `BaseURL` (16d),
//!   one AdaptationSet per track (a switching set of one, 16f), and the same
//!   `SegmentTemplate@initialization` (`$RepresentationID$/init.mp4`) and
//!   `@media` (`$RepresentationID$/$Number$.m4s`) on every one (16a-c).
//!   `startNumber` is 1 and every segment is numbered from its own `tfdt`
//!   (`tfdt / @duration + 1`), so the numbers agree with the media times
//!   against that epoch. The tracks wait for the manifest's first answer
//!   only: a manifest the receiver refuses is tried again later while the
//!   tracks go on.
//!   With [`CmafNaming::Streams`] no manifest is sent and every object of a
//!   track goes to `Streams(<id>.<ext>)` with its CMAF file extension
//!   (`.cmfv`, `.cmfa`, `.cmft`, `.cmfm`), as items 2 and 9 require then.
//! - Items 16b and 16c allow one `@media` and one `@initialization` for the
//!   whole manifest, so the manifest names carry no per-media extension.
//!   The DASH-IF reference receiver (livesim2 `cmaf-ingest-receiver`
//!   v1.15.3) reads the media type from a `.cmf?` extension and refuses
//!   any other name: it does not take [`CmafNaming::Manifest`] for a
//!   session with video and audio; it takes [`CmafNaming::Streams`].
//! - §6.2 item 2: a track is initiated by its CMAF header: none of its
//!   segments goes up before its header has. A header the receiver refuses
//!   is reported ([`CmafSenderEvent::TrackFailed`]) and tried again with
//!   the track's next segment.
//! - §6.2 items 3, 9, 10: one CMAF segment per request body, named by its
//!   decode time.
//! - §6.2 item 6 and §5.3 item 2: after an error response or a transport
//!   failure on a track, its CMAF header goes up again before its next
//!   segment; a failed segment is resent until three segment durations have
//!   passed since its first attempt, then left behind.
//! - §5.2 items 6-8, §5.3 items 1 and 6: credentials, the `403` stop, the
//!   connect bound and redirects as the Interface-2 sender handles them
//!   ([`crate::ingest::interface2::sender`]).
//! - §5.2 item 20: the tracks go up in parallel, one request in flight per
//!   track (the host may give each its own connection).
//!
//! The sender passes the CMAF segments it is given unchanged: the `prft`
//! (§6.2 item 21), `lmsg` (item 19) and `slat` (item 18) signalling are the
//! producer's to write ([`crate::ingest::cmaf_source`] writes the last two).

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_auth::{Authenticator, Credentials, RequestContext};
use broadcast_core::impl_spec_display;
use broadcast_core::stage::Instant;
use broadcast_dash::{
    AdaptationSet, Mpd, Period, PresentationType, Representation, SegmentTemplate,
};
use bytes::Bytes;
use http::{Method, StatusCode};
use url::Url;

use super::interface2::sender::{
    OutboundRequest, RequestId, ResponseHead, SenderLimits, SenderTimings, TransportFailure,
    may_redirect_to, redirect_target,
};

/// §6.2 items 16a and 16c: the one initialization template.
const INIT_TEMPLATE: &str = "$RepresentationID$/init.mp4";
/// §6.2 items 16a and 16b: the one media template, `$Number$` addressed.
const MEDIA_TEMPLATE: &str = "$RepresentationID$/$Number$.m4s";
/// `SegmentTemplate@startNumber`: the segment whose media time starts at
/// the epoch (§6.2 item 16e).
const FIRST_SEGMENT_NUMBER: u64 = 1;
/// §5.3 item 2: a failed segment is resent while less than three segment
/// durations have passed.
const RESEND_SEGMENT_DURATIONS: u32 = 3;
/// The full profile (ISO/IEC 23009-1 §8.2).
const DASH_FULL_PROFILE: &str = "urn:mpeg:dash:profile:full:2011";
/// The MPD's Period id.
const PERIOD_ID: &str = "0";
/// §6.2 item 2: the manifest's name under the publishing point.
const MANIFEST_NAME: &str = "manifest.mpd";
/// §6.2 items 2 and 9: the keyword naming a track when no manifest does.
const STREAMS_KEYWORD: &str = "Streams";
/// Bits in a byte, for the measured `@bandwidth`.
const BITS_PER_BYTE: u64 = 8;

/// How objects are named under the publishing point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafNaming {
    /// A DASH manifest (`manifest.mpd`) names every object through the one
    /// pair of templates §6.2 item 16 requires.
    Manifest,
    /// No manifest: every object of a track goes to
    /// `Streams(<id>.<CMAF extension>)` (§6.2 items 2 and 9).
    Streams,
}

impl CmafNaming {
    /// The lowercase naming label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            CmafNaming::Manifest => "manifest",
            CmafNaming::Streams => "streams",
        }
    }
}

impl_spec_display!(CmafNaming);

/// What a CMAF track carries, for its MIME type and file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafMedia {
    /// Video (`video/mp4`, `.cmfv`).
    Video,
    /// Audio (`audio/mp4`, `.cmfa`).
    Audio,
    /// Timed text (`application/mp4`, `.cmft`).
    Text,
    /// Timed metadata (`application/mp4`, `.cmfm`).
    Metadata,
}

impl CmafMedia {
    /// The lowercase media label, also the DASH `@contentType`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            CmafMedia::Video => "video",
            CmafMedia::Audio => "audio",
            CmafMedia::Text => "text",
            CmafMedia::Metadata => "metadata",
        }
    }

    fn mime_type(self) -> &'static str {
        match self {
            CmafMedia::Video => super::interface2::object::MIME_VIDEO_MP4,
            CmafMedia::Audio => super::interface2::object::MIME_AUDIO_MP4,
            CmafMedia::Text | CmafMedia::Metadata => {
                super::interface2::object::MIME_APPLICATION_MP4
            }
        }
    }

    fn extension(self) -> super::interface2::object::Extension {
        use super::interface2::object::Extension;
        match self {
            CmafMedia::Video => Extension::Cmfv,
            CmafMedia::Audio => Extension::Cmfa,
            CmafMedia::Text => Extension::Cmft,
            CmafMedia::Metadata => Extension::Cmfm,
        }
    }
}

impl_spec_display!(CmafMedia);

/// One CMAF track to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CmafTrack {
    /// Its `Representation@id`, also its relative path.
    pub id: String,
    /// What it carries.
    pub media: CmafMedia,
    /// Its media timescale (the `mdhd` timescale).
    pub timescale: u32,
    /// Its nominal segment duration, for `SegmentTemplate@duration`.
    pub segment_duration: Duration,
    /// `Representation@bandwidth`, bits per second.
    pub bandwidth: u64,
    /// `Representation@codecs`, when known.
    pub codecs: Option<String>,
}

impl CmafTrack {
    /// A track `id` carrying `media` in `timescale`, segmented every
    /// `segment_duration`, at `bandwidth` bits per second.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        media: CmafMedia,
        timescale: u32,
        segment_duration: Duration,
        bandwidth: u64,
    ) -> Self {
        Self {
            id: id.into(),
            media,
            timescale,
            segment_duration,
            bandwidth,
            codecs: None,
        }
    }

    /// Set `Representation@codecs`.
    #[must_use]
    pub fn with_codecs(mut self, codecs: impl Into<String>) -> Self {
        self.codecs = Some(codecs.into());
        self
    }
}

/// Why a CMAF sender configuration was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CmafSenderConfigError {
    /// The publishing point is not an `http(s)` URL ending in `/`.
    #[error("publishing point must be an http(s) URL ending in '/'")]
    InvalidPublishingPoint,
}

/// A CMAF ingest source's configuration.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CmafSenderConfig {
    publishing_point: Url,
    naming: CmafNaming,
    credentials: Option<Credentials>,
    redirect_origins: Vec<url::Origin>,
    user_agent: String,
    timings: SenderTimings,
    limits: SenderLimits,
}

impl std::fmt::Debug for CmafSenderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CmafSenderConfig")
            .field("publishing_point", &self.publishing_point.as_str())
            .field("naming", &self.naming)
            .field("credentials", &self.credentials.as_ref().map(|_| "***"))
            .field("redirect_origins", &self.redirect_origins)
            .field("user_agent", &self.user_agent)
            .field("timings", &self.timings)
            .field("limits", &self.limits)
            .finish()
    }
}

impl CmafSenderConfig {
    /// Upload to `publishing_point` (a directory URL, `POST_URL` of §6.2),
    /// naming objects as `naming` says, every request carrying `user_agent`
    /// (§5.1). Userinfo in the URL becomes the credentials.
    ///
    /// # Errors
    /// [`CmafSenderConfigError::InvalidPublishingPoint`].
    pub fn new(
        publishing_point: Url,
        naming: CmafNaming,
        user_agent: &str,
        timings: SenderTimings,
        limits: SenderLimits,
    ) -> Result<Self, CmafSenderConfigError> {
        let http = matches!(publishing_point.scheme(), "http" | "https");
        if !http || !publishing_point.path().ends_with('/') || publishing_point.cannot_be_a_base() {
            return Err(CmafSenderConfigError::InvalidPublishingPoint);
        }
        let credentials = broadcast_auth::credentials_from_url(&publishing_point)
            .map_err(|_| CmafSenderConfigError::InvalidPublishingPoint)?;
        let publishing_point = broadcast_auth::strip_userinfo(&publishing_point)
            .map_err(|_| CmafSenderConfigError::InvalidPublishingPoint)?;
        Ok(Self {
            publishing_point,
            naming,
            credentials,
            redirect_origins: Vec::new(),
            user_agent: user_agent.to_owned(),
            timings,
            limits,
        })
    }

    /// Answer the receiver's challenges with `credentials`.
    #[must_use]
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Follow a redirect to `origin` as well as to the publishing point's.
    #[must_use]
    pub fn with_redirect_origin(mut self, origin: url::Origin) -> Self {
        self.redirect_origins.push(origin);
        self
    }

    /// The publishing point, without userinfo.
    #[must_use]
    pub fn publishing_point(&self) -> &Url {
        &self.publishing_point
    }

    /// The limits, for the producer's own bookkeeping.
    #[must_use]
    pub fn limits(&self) -> &SenderLimits {
        &self.limits
    }

    /// The timings, for the host's connection setup.
    #[must_use]
    pub fn timings(&self) -> &SenderTimings {
        &self.timings
    }
}

/// What the CMAF sender reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafSenderEvent {
    /// An object was uploaded.
    Uploaded {
        /// Its track, `None` for the probe and the manifest.
        track: Option<String>,
        /// Where it went.
        url: Url,
    },
    /// An object was left behind: a segment after its resend window, a
    /// refused object, or one the queue had no room for.
    GaveUp {
        /// Its track, `None` for the probe and the manifest.
        track: Option<String>,
        /// Where it was going.
        url: Url,
        /// The last status, `None` after a transport failure or expiry.
        status: Option<StatusCode>,
    },
    /// A track whose id is not one path segment was left out of the session.
    TrackRefused {
        /// Its id.
        track: String,
    },
    /// The manifest could not be written; nothing was uploaded for it.
    ManifestUnrenderable,
    /// The receiver refused a track's CMAF header: none of its segments can
    /// go up. The header is tried again with each later segment; the event
    /// is not repeated until one has been accepted.
    TrackFailed {
        /// Its id.
        track: String,
        /// The last status, `None` after a transport failure.
        status: Option<StatusCode>,
    },
    /// The session stopped on an authentication failure (§5.2 item 8,
    /// §5.3 item 4).
    Stopped {
        /// The last status.
        status: StatusCode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Probe,
    Manifest,
    Header,
    Segment,
}

#[derive(Debug, Clone)]
struct Pending {
    kind: Kind,
    url: Url,
    body: Bytes,
    content_type: Option<&'static str>,
    not_before: Instant,
    queued_at: Instant,
    give_up_at: Option<Instant>,
    duration: Duration,
    client_errors: u32,
    redirects: u32,
    challenged: bool,
}

impl Pending {
    fn new(
        kind: Kind,
        url: Url,
        body: Bytes,
        content_type: Option<&'static str>,
        now: Instant,
    ) -> Self {
        Self {
            kind,
            url,
            body,
            content_type,
            not_before: now,
            queued_at: now,
            give_up_at: None,
            duration: Duration::ZERO,
            client_errors: 0,
            redirects: 0,
            challenged: false,
        }
    }
}

#[derive(Debug)]
struct TrackState {
    track: CmafTrack,
    header: Option<Bytes>,
    header_sent: bool,
    header_ever_sent: bool,
    header_retry: Option<Pending>,
    header_failed: bool,
    closing: bool,
    last_number: Option<u64>,
    first_seen: Option<Instant>,
    measured_bandwidth: Option<u64>,
    queue: VecDeque<Pending>,
    in_flight: Option<(RequestId, Pending)>,
}

impl TrackState {
    fn new(track: CmafTrack) -> Self {
        Self {
            track,
            header: None,
            header_sent: false,
            header_ever_sent: false,
            header_retry: None,
            header_failed: false,
            closing: false,
            last_number: None,
            first_seen: None,
            measured_bandwidth: None,
            queue: VecDeque::new(),
            in_flight: None,
        }
    }

    /// Whether nothing of the track is waiting or in flight.
    fn is_idle(&self) -> bool {
        self.queue.is_empty() && self.in_flight.is_none() && self.header_retry.is_none()
    }
}

/// The CMAF ingest source of one live stream session.
#[derive(Debug)]
pub struct CmafSender {
    config: CmafSenderConfig,
    authenticator: Option<Authenticator>,
    session: VecDeque<Pending>,
    session_in_flight: Option<(RequestId, Pending)>,
    probed: bool,
    tracks: Vec<TrackState>,
    manifest_queued: bool,
    manifest_settled: bool,
    manifest_not_before: Option<Instant>,
    next_request: u64,
    stopped: bool,
    events: VecDeque<CmafSenderEvent>,
}

/// Whether `id` names exactly one path segment under the publishing point.
fn is_path_segment(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '?', '#'])
        && !id.chars().any(char::is_control)
}

/// Where `track`'s header (`number` `None`) or segment `number` goes: the
/// item-16 templates under [`CmafNaming::Manifest`], `Streams(<id>.<ext>)`
/// otherwise (§6.2 items 2 and 9), each name one or more path segments
/// appended to the publishing point.
fn object_url(config: &CmafSenderConfig, track: &CmafTrack, number: Option<u64>) -> Url {
    let name = match config.naming {
        CmafNaming::Manifest => {
            let template = if number.is_some() {
                MEDIA_TEMPLATE
            } else {
                INIT_TEMPLATE
            };
            broadcast_dash::template::substitute(template, &track.id, number, None, track.bandwidth)
                .unwrap_or_default()
        }
        CmafNaming::Streams => format!(
            "{STREAMS_KEYWORD}({}.{})",
            track.id,
            track.media.extension().name()
        ),
    };
    let mut url = config.publishing_point.clone();
    if let Ok(mut segments) = url.path_segments_mut() {
        segments.pop_if_empty().extend(name.split('/'));
    }
    url
}

/// The `baseMediaDecodeTime` of a CMAF segment's first track fragment
/// (ISO/IEC 14496-12:2026 §8.8.12).
pub(crate) fn first_decode_time(segment: &[u8]) -> Option<u64> {
    let moof = isobmff::BoxIter::new(segment)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::segments::MOOF))?;
    decode_time(moof.body)
}

/// The sequence number and `baseMediaDecodeTime` of a CMAF segment's first
/// fragment (ISO/IEC 14496-12:2026 §8.8.5 and §8.8.12).
#[cfg(feature = "server")]
pub(crate) fn fragment_start(segment: &[u8]) -> Option<(u32, u64)> {
    let moof = isobmff::BoxIter::new(segment)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::segments::MOOF))?;
    let mfhd = isobmff::BoxIter::new(moof.body)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::movie_fragment::MFHD))?;
    let mfhd = isobmff::movie_fragment::MovieFragmentHeaderBox::parse_body(mfhd.body).ok()?;
    Some((mfhd.sequence_number, decode_time(moof.body)?))
}

fn decode_time(moof: &[u8]) -> Option<u64> {
    let traf = isobmff::BoxIter::new(moof)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::movie_fragment::TRAF))?;
    let tfdt = isobmff::BoxIter::new(traf.body)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::movie_fragment::TFDT))?;
    isobmff::movie_fragment::TrackFragmentBaseMediaDecodeTimeBox::parse_body(tfdt.body)
        .ok()
        .map(|t| t.base_media_decode_time())
}

/// `track`'s nominal segment duration in its timescale.
fn duration_ticks(track: &CmafTrack) -> u64 {
    let ticks = track
        .segment_duration
        .as_nanos()
        .saturating_mul(u128::from(track.timescale))
        / Duration::from_secs(1).as_nanos();
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Bits per second of `bytes` over `duration`.
fn measured_bandwidth(bytes: usize, duration: Duration) -> Option<u64> {
    let nanos = duration.as_nanos();
    if nanos == 0 {
        return None;
    }
    let bits = (bytes as u128).saturating_mul(u128::from(BITS_PER_BYTE));
    u64::try_from(bits.saturating_mul(Duration::from_secs(1).as_nanos()) / nanos).ok()
}

impl CmafSender {
    /// A session for `tracks`: the first CMAF header given goes up alone
    /// first (§6.2 item 1) and,
    /// with [`CmafNaming::Manifest`], the manifest (item 2) follows once
    /// every track's first segment is known. A track whose id is not one
    /// path segment is refused ([`CmafSenderEvent::TrackRefused`]).
    #[must_use]
    pub fn new(config: CmafSenderConfig, tracks: Vec<CmafTrack>, _now: Instant) -> Self {
        let authenticator = match &config.credentials {
            Some(credentials @ Credentials::Bearer { .. }) => {
                Authenticator::from_challenge("", credentials.clone()).ok()
            }
            _ => None,
        };
        let mut events = VecDeque::new();
        let mut states = Vec::new();
        for track in tracks {
            if !is_path_segment(&track.id) {
                events.push_back(CmafSenderEvent::TrackRefused { track: track.id });
                continue;
            }
            states.push(TrackState::new(track));
        }
        let manifest_queued = config.naming != CmafNaming::Manifest;
        Self {
            config,
            authenticator,
            session: VecDeque::new(),
            probed: false,
            session_in_flight: None,
            tracks: states,
            manifest_queued,
            manifest_settled: manifest_queued,
            manifest_not_before: None,
            next_request: 0,
            stopped: false,
            events,
        }
    }

    /// Whether an authentication failure stopped the session.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Start again after [`CmafSenderEvent::Stopped`], for a receiver that
    /// may have lost its state: what waited or was in flight is forgotten,
    /// and the session begins as a new one with the tracks it has (the
    /// probe, every track's CMAF header, then the manifest once a track's
    /// next segment is known). Segment numbers keep counting from their
    /// media times. A session that has not stopped is left as it is.
    pub fn restart(&mut self) {
        if !self.stopped {
            return;
        }
        self.stopped = false;
        self.session.clear();
        self.session_in_flight = None;
        self.probed = false;
        self.manifest_queued = self.config.naming != CmafNaming::Manifest;
        self.manifest_settled = self.manifest_queued;
        self.manifest_not_before = None;
        for state in &mut self.tracks {
            state.queue.clear();
            state.in_flight = None;
            state.header_retry = None;
            state.header_sent = false;
            state.header_ever_sent = false;
            state.header_failed = false;
            state.first_seen = None;
        }
    }

    /// How long the probe and the manifest are retried, and a segment
    /// resent (§5.3 item 2): three of the longest segment durations.
    fn resend_window(&self) -> Duration {
        self.tracks
            .iter()
            .map(|t| t.track.segment_duration)
            .max()
            .unwrap_or(self.config.timings.connect_timeout)
            .saturating_mul(RESEND_SEGMENT_DURATIONS)
    }

    /// When the manifest goes up even though a track has no segment yet:
    /// one segment duration after the first track's first segment.
    fn manifest_due(&self) -> Option<Instant> {
        let due = if self.tracks.iter().all(|t| t.first_seen.is_some()) {
            self.tracks.iter().filter_map(|t| t.first_seen).min()
        } else {
            self.tracks
                .iter()
                .filter_map(|t| {
                    t.first_seen
                        .and_then(|at| at.checked_add(t.track.segment_duration))
                })
                .min()
        };
        match (due, self.manifest_not_before) {
            (Some(due), Some(after)) => Some(due.max(after)),
            (due, _) => due,
        }
    }

    fn queue_manifest(&mut self, now: Instant) {
        if self.manifest_queued {
            return;
        }
        let ready = if self.tracks.is_empty() {
            self.manifest_not_before.is_none_or(|at| at <= now)
        } else {
            self.manifest_due().is_some_and(|at| at <= now)
        };
        if !ready {
            return;
        }
        self.manifest_queued = true;
        self.manifest_not_before = None;
        let Some(text) = self.render_manifest() else {
            self.manifest_settled = true;
            self.events.push_back(CmafSenderEvent::ManifestUnrenderable);
            return;
        };
        let url = self
            .config
            .publishing_point
            .join(MANIFEST_NAME)
            .unwrap_or_else(|_| self.config.publishing_point.clone());
        let mut manifest = Pending::new(
            Kind::Manifest,
            url,
            Bytes::from(text.into_bytes()),
            Some(super::interface2::object::MIME_MPD),
            now,
        );
        manifest.give_up_at = now.checked_add(self.resend_window());
        self.session.push_back(manifest);
    }

    /// The DASH manifest of §6.2 item 16 over the tracks whose first
    /// segment is known: `$Number$` from `startNumber` 1, so that with
    /// `availabilityStartTime` at the epoch (16e) segment `n` covers media
    /// time from `(n - 1)` segment durations on, every segment being
    /// numbered from its `tfdt`; `@bandwidth` is the larger of the declared
    /// and the first segment's measured rate. `None` when it cannot be
    /// written.
    #[must_use]
    pub fn render_manifest(&self) -> Option<String> {
        let mut period = Period::default();
        period.id = Some(PERIOD_ID.to_owned());
        period.start = Some(Duration::ZERO);
        for state in self
            .tracks
            .iter()
            .filter(|t| t.first_seen.is_some() && !t.closing)
        {
            let track = &state.track;
            let mut template = SegmentTemplate::default();
            template.initialization = Some(INIT_TEMPLATE.to_owned());
            template.media = Some(MEDIA_TEMPLATE.to_owned());
            template.multi.start_number = Some(FIRST_SEGMENT_NUMBER);
            template.multi.base.timescale =
                broadcast_core::timescale::Timescale::new(track.timescale);
            template.multi.duration = Some(duration_ticks(track));
            let mut rep = Representation::default();
            rep.id = track.id.clone();
            rep.bandwidth = track
                .bandwidth
                .max(state.measured_bandwidth.unwrap_or_default());
            rep.common.codecs = track.codecs.clone();
            rep.segment.template = Some(template);
            let mut set = AdaptationSet::default();
            set.content_type = Some(track.media.name().to_owned());
            set.common.mime_type = Some(track.media.mime_type().to_owned());
            set.segment_alignment = true;
            set.representations.push(rep);
            period.adaptation_sets.push(set);
        }
        let mut mpd = Mpd::default();
        mpd.kind = PresentationType::Dynamic;
        mpd.profiles = vec![DASH_FULL_PROFILE.to_owned()];
        mpd.availability_start_time = jiff::Timestamp::from_second(0).ok();
        mpd.min_buffer_time = self.tracks.iter().map(|t| t.track.segment_duration).max();
        mpd.periods.push(period);
        mpd.to_xml().ok()
    }

    /// Track `id`'s CMAF header; it goes up before the track's next segment,
    /// and again after any error on the track (§6.2 items 2 and 6). A new
    /// header replaces one still waiting to be resent. A track declared
    /// without codecs takes them from its header.
    pub fn on_header(&mut self, id: &str, bytes: Bytes, _now: Instant) {
        let limits = self.config.limits.init;
        if let Some(state) = self.live_mut(id)
            && state.header.as_ref() != Some(&bytes)
        {
            if state.track.codecs.is_none() {
                state.track.codecs = super::interface2::sender::init_codecs(&bytes, limits);
            }
            state.header = Some(bytes);
            state.header_sent = false;
            state.header_retry = None;
            state.header_failed = false;
        }
    }

    /// One CMAF segment of track `id`, of `duration`. It is numbered from
    /// its own `tfdt` and the nominal duration (see
    /// [`Self::render_manifest`]), so a segment longer than the nominal
    /// duration, or a gap in the media, leaves numbers out instead of
    /// moving every later segment off its media time; a segment that
    /// starts in the same nominal interval as the one before it (a short
    /// one before lost media) takes the next number.
    pub fn on_segment(&mut self, id: &str, bytes: Bytes, duration: Duration, now: Instant) {
        if self.stopped {
            return;
        }
        let Some(index) = self
            .tracks
            .iter()
            .position(|t| t.track.id == id && !t.closing)
        else {
            return;
        };
        let state = &mut self.tracks[index];
        let ticks = duration_ticks(&state.track);
        let timed = first_decode_time(&bytes)
            .and_then(|t| t.checked_div(ticks))
            .and_then(|n| n.checked_add(FIRST_SEGMENT_NUMBER));
        let next = state.last_number.and_then(|n| n.checked_add(1));
        let number = match (timed, next) {
            (Some(timed), Some(next)) => timed.max(next),
            (Some(number), None) | (None, Some(number)) => number,
            (None, None) => FIRST_SEGMENT_NUMBER,
        };
        state.last_number = Some(number);
        let first = state.first_seen.is_none();
        if first {
            state.first_seen = Some(now);
            state.measured_bandwidth = measured_bandwidth(bytes.len(), duration);
        }
        let url = object_url(&self.config, &self.tracks[index].track, Some(number));
        let mime = self.tracks[index].track.media.mime_type();
        let mut pending = Pending::new(Kind::Segment, url, bytes, Some(mime), now);
        pending.duration = duration;
        pending.give_up_at = now.checked_add(duration.saturating_mul(RESEND_SEGMENT_DURATIONS));
        if first {
            self.resend_manifest(now);
        }
        let state = &mut self.tracks[index];
        state.queue.push_back(pending);
        while state.queue.len() > self.config.limits.max_queued {
            if let Some(dropped) = state.queue.pop_front() {
                self.events.push_back(CmafSenderEvent::GaveUp {
                    track: Some(id.to_owned()),
                    url: dropped.url,
                    status: None,
                });
            }
        }
    }

    /// The next request to perform: the probe and manifest first, then each
    /// track's header and segments, one in flight per track.
    pub fn poll(&mut self, now: Instant) -> Option<OutboundRequest> {
        if self.stopped {
            return None;
        }
        self.reap(now);
        self.queue_probe(now);
        self.queue_manifest(now);
        if self.session_in_flight.is_none()
            && self.session.front().is_some_and(|p| p.not_before <= now)
        {
            let pending = self.session.pop_front()?;
            let request = self.request(&pending, now);
            self.session_in_flight = Some((request.id, pending));
            return Some(request);
        }
        if self.session_blocks() {
            return None;
        }
        for index in 0..self.tracks.len() {
            if self.tracks[index].in_flight.is_some() {
                continue;
            }
            self.expire(index, now);
            let Some(pending) = self.next_for_track(index, now) else {
                continue;
            };
            let request = self.request(&pending, now);
            self.tracks[index].in_flight = Some((request.id, pending));
            return Some(request);
        }
        None
    }

    /// Whether the tracks wait for the session's own requests: the probe
    /// (§6.2 item 1) until it is answered, and the manifest until its first
    /// answer (item 2); a manifest tried again later does not hold them.
    fn session_blocks(&self) -> bool {
        let probe = |p: &Pending| p.kind == Kind::Probe;
        !self.probed
            || self.session.iter().any(probe)
            || self
                .session_in_flight
                .as_ref()
                .is_some_and(|(_, p)| probe(p))
            || !self.manifest_settled
    }

    /// §6.2 item 1: queue the session's first request once a track has a
    /// CMAF header: that header, at the track's own name.
    fn queue_probe(&mut self, now: Instant) {
        if self.probed {
            return;
        }
        let Some(state) = self
            .tracks
            .iter()
            .find(|t| !t.closing && t.header.is_some())
        else {
            return;
        };
        let Some(body) = state.header.clone() else {
            return;
        };
        let url = object_url(&self.config, &state.track, None);
        let mime = state.track.media.mime_type();
        self.probed = true;
        self.session
            .push_front(Pending::new(Kind::Probe, url, body, Some(mime), now));
    }

    /// Drop the removed tracks whose last objects have gone up or been
    /// left behind.
    fn reap(&mut self, now: Instant) {
        for index in 0..self.tracks.len() {
            if self.tracks[index].closing && self.tracks[index].in_flight.is_none() {
                self.expire(index, now);
            }
        }
        self.tracks.retain(|t| !(t.closing && t.is_idle()));
    }

    /// The track `id` that has not been removed.
    fn live_mut(&mut self, id: &str) -> Option<&mut TrackState> {
        self.tracks
            .iter_mut()
            .find(|t| t.track.id == id && !t.closing)
    }

    /// Whether nothing is waiting or in flight: every object given so far
    /// has gone up or been left behind.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.stopped
            || (self.session.is_empty()
                && self.session_in_flight.is_none()
                && self.tracks.iter().all(TrackState::is_idle))
    }

    /// Whether segments may go up at `now`, `front` being the one waiting:
    /// every track has had its header up (§6.2 item 2), except a track with
    /// no header at all once `front` has waited one segment duration.
    fn initiated(&self, front: &Pending, now: Instant) -> bool {
        let waited = front
            .queued_at
            .checked_add(front.duration)
            .is_some_and(|at| at <= now);
        self.tracks.iter().all(|t| {
            t.header_ever_sent
                || t.header_failed
                || t.closing
                || (waited && t.header.is_none() && t.header_retry.is_none())
        })
    }

    /// Track `index`'s next object: a header waiting to be resent once its
    /// time comes, else its current header when it has not gone up since
    /// the last error and a segment is due (at once for its first header,
    /// with the next segment after the receiver refused it), else its next
    /// due segment once its header is up and the session is initiated.
    fn next_for_track(&mut self, index: usize, now: Instant) -> Option<Pending> {
        let initiated = self.tracks[index]
            .queue
            .front()
            .is_some_and(|front| self.initiated(front, now));
        let state = &mut self.tracks[index];
        if let Some(retry) = &state.header_retry {
            return (retry.not_before <= now)
                .then(|| state.header_retry.take())
                .flatten();
        }
        let front_due = state.queue.front().is_some_and(|p| p.not_before <= now);
        if let Some(header) = &state.header
            && !state.header_sent
        {
            if (state.header_ever_sent || state.header_failed) && !front_due {
                return None;
            }
            let body = header.clone();
            let url = object_url(&self.config, &state.track, None);
            let mime = state.track.media.mime_type();
            return Some(Pending::new(Kind::Header, url, body, Some(mime), now));
        }
        if state.header_sent && front_due && initiated {
            return state.queue.pop_front();
        }
        None
    }

    fn expire(&mut self, index: usize, now: Instant) {
        while let Some(front) = self.tracks[index].queue.front() {
            if front.give_up_at.is_none_or(|at| at > now) {
                break;
            }
            if let Some(gone) = self.tracks[index].queue.pop_front() {
                let track = Some(self.tracks[index].track.id.clone());
                self.events.push_back(CmafSenderEvent::GaveUp {
                    track,
                    url: gone.url,
                    status: None,
                });
            }
        }
    }

    fn request(&mut self, pending: &Pending, now: Instant) -> OutboundRequest {
        let id = RequestId::from_counter(self.next_request);
        self.next_request += 1;
        let authorization = self.authenticator.as_mut().and_then(|a| {
            let ctx = RequestContext::new(Method::PUT.as_str(), pending.url.path())
                .with_body(&pending.body);
            a.authorization(&ctx).ok()
        });
        let span = if pending.duration.is_zero() {
            self.config.timings.connect_timeout
        } else {
            pending.duration
        };
        OutboundRequest {
            id,
            method: Method::PUT,
            url: pending.url.clone(),
            content_type: pending.content_type,
            user_agent: self.config.user_agent.clone(),
            authorization,
            body: pending.body.clone(),
            connect_timeout: self.config.timings.connect_timeout,
            deadline: pending.give_up_at.or_else(|| now.checked_add(span)),
        }
    }

    /// When the engine next has something to do while no response is
    /// awaited for it: the session's retry or the manifest while the tracks
    /// wait behind them, else each idle track's retry, due segment, wait
    /// bound or expiry. `None` while only responses are awaited.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.stopped {
            return None;
        }
        let mut times: Vec<Instant> = Vec::new();
        if self.session_in_flight.is_none() {
            times.extend(self.session.front().map(|p| p.not_before));
        }
        if !self.manifest_queued {
            times.extend(self.manifest_due());
        }
        if self.session_blocks() {
            return times.into_iter().min();
        }
        let everyone_up = self
            .tracks
            .iter()
            .all(|t| t.header_ever_sent || t.header_failed || t.closing);
        for state in self.tracks.iter().filter(|t| t.in_flight.is_none()) {
            times.extend(state.header_retry.as_ref().map(|p| p.not_before));
            let Some(front) = state.queue.front() else {
                continue;
            };
            times.extend(front.give_up_at);
            if state.header_retry.is_some() || !(state.header_sent || state.header.is_some()) {
                continue;
            }
            let bound = if everyone_up {
                Some(front.not_before)
            } else {
                front.queued_at.checked_add(front.duration)
            };
            times.extend(bound.map(|b| b.max(front.not_before)));
        }
        times.into_iter().min()
    }

    /// The response to request `id`.
    pub fn on_response(&mut self, id: RequestId, response: &ResponseHead<'_>, now: Instant) {
        let Some((track, mut pending)) = self.take(id) else {
            return;
        };
        let status = response.status;
        if pending.kind == Kind::Manifest {
            self.manifest_settled = true;
        }
        if status.is_success() {
            self.complete(track, pending);
            return;
        }
        self.lose_header(track, &pending);
        if status.is_redirection() {
            let target = response
                .location
                .and_then(|l| redirect_target(&pending.url, l));
            match target {
                Some(target)
                    if pending.redirects < self.config.limits.max_redirects
                        && may_redirect_to(
                            &self.config.publishing_point,
                            &target,
                            &self.config.redirect_origins,
                        ) =>
                {
                    pending.redirects += 1;
                    pending.url = target;
                    pending.not_before = now;
                    self.requeue(track, pending);
                }
                _ => self.give_up(track, pending, Some(status), now),
            }
        } else if status == StatusCode::UNAUTHORIZED {
            if !pending.challenged && self.answer(response.www_authenticate) {
                pending.challenged = true;
                pending.not_before = now;
                self.requeue(track, pending);
            } else {
                self.stop(status);
            }
        } else if status.is_client_error() {
            if pending.client_errors < self.config.limits.client_error_retries {
                pending.client_errors += 1;
                self.retry(track, pending, now, Some(status));
            } else if status == StatusCode::FORBIDDEN {
                self.stop(status);
            } else {
                self.give_up(track, pending, Some(status), now);
            }
        } else {
            self.retry(track, pending, now, Some(status));
        }
    }

    /// Request `id` ended without a response (§6.2 item 5).
    pub fn on_failure(&mut self, id: RequestId, _failure: TransportFailure, now: Instant) {
        if let Some((track, pending)) = self.take(id) {
            if pending.kind == Kind::Manifest {
                self.manifest_settled = true;
            }
            self.lose_header(track, &pending);
            self.retry(track, pending, now, None);
        }
    }

    /// After an error on one of a track's segments its header goes up
    /// again before the next one (§6.2 item 6).
    fn lose_header(&mut self, track: Option<usize>, pending: &Pending) {
        if let Some(index) = track
            && pending.kind == Kind::Segment
        {
            self.tracks[index].header_sent = false;
        }
    }

    fn take(&mut self, id: RequestId) -> Option<(Option<usize>, Pending)> {
        if self
            .session_in_flight
            .as_ref()
            .is_some_and(|(r, _)| *r == id)
        {
            return self.session_in_flight.take().map(|(_, p)| (None, p));
        }
        let index = self
            .tracks
            .iter()
            .position(|t| t.in_flight.as_ref().is_some_and(|(r, _)| *r == id))?;
        self.tracks[index]
            .in_flight
            .take()
            .map(|(_, p)| (Some(index), p))
    }

    fn answer(&mut self, challenge: Option<&str>) -> bool {
        let (Some(challenge), Some(credentials)) = (challenge, self.config.credentials.clone())
        else {
            return false;
        };
        match Authenticator::from_challenge(challenge, credentials) {
            Ok(authenticator) => {
                self.authenticator = Some(authenticator);
                true
            }
            Err(_) => false,
        }
    }

    /// Resend `pending` after the retry interval, unless its window has
    /// passed. The probe only tests the receiver (§6.2 item 1): it is
    /// reported and the session goes on.
    fn retry(
        &mut self,
        track: Option<usize>,
        mut pending: Pending,
        now: Instant,
        status: Option<StatusCode>,
    ) {
        if pending.kind == Kind::Probe || pending.give_up_at.is_some_and(|at| at <= now) {
            self.give_up(track, pending, status, now);
            return;
        }
        pending.not_before = now
            .checked_add(self.config.timings.retry_interval)
            .unwrap_or(now);
        self.requeue(track, pending);
    }

    fn requeue(&mut self, track: Option<usize>, pending: Pending) {
        match track {
            None => self.session.push_front(pending),
            Some(index) if pending.kind == Kind::Header => {
                self.tracks[index].header_retry = Some(pending);
            }
            Some(index) => self.tracks[index].queue.push_front(pending),
        }
    }

    /// Leave `pending` behind. A header left behind takes the track's
    /// waiting segments with it and fails the track
    /// ([`CmafSenderEvent::TrackFailed`]): the header is tried again with
    /// the next segment. A manifest left behind is rendered and sent again
    /// after the resend window.
    fn give_up(
        &mut self,
        track: Option<usize>,
        pending: Pending,
        status: Option<StatusCode>,
        now: Instant,
    ) {
        let name = track.map(|i| self.tracks[i].track.id.clone());
        if pending.kind == Kind::Manifest {
            self.manifest_queued = false;
            self.manifest_not_before = now.checked_add(self.resend_window());
        }
        if let Some(index) = track
            && pending.kind == Kind::Header
        {
            let state = &mut self.tracks[index];
            state.header_sent = false;
            state.header_retry = None;
            if !state.header_failed {
                state.header_failed = true;
                self.events.push_back(CmafSenderEvent::TrackFailed {
                    track: state.track.id.clone(),
                    status,
                });
            }
            let state = &mut self.tracks[index];
            for blocked in state.queue.drain(..) {
                self.events.push_back(CmafSenderEvent::GaveUp {
                    track: name.clone(),
                    url: blocked.url,
                    status,
                });
            }
        }
        self.events.push_back(CmafSenderEvent::GaveUp {
            track: name,
            url: pending.url,
            status,
        });
    }

    fn stop(&mut self, status: StatusCode) {
        self.stopped = true;
        self.session.clear();
        for state in &mut self.tracks {
            state.queue.clear();
            state.header_retry = None;
        }
        self.events.push_back(CmafSenderEvent::Stopped { status });
    }

    fn complete(&mut self, track: Option<usize>, pending: Pending) {
        if pending.kind == Kind::Probe
            && self.config.naming == CmafNaming::Streams
            && let Some(state) = self
                .tracks
                .iter_mut()
                .find(|t| t.header.as_ref() == Some(&pending.body))
        {
            state.header_sent = true;
            state.header_ever_sent = true;
            state.header_failed = false;
        }
        if let Some(index) = track
            && pending.kind == Kind::Header
        {
            let state = &mut self.tracks[index];
            if state.header.as_ref() == Some(&pending.body) {
                state.header_sent = true;
            }
            state.header_ever_sent = true;
            state.header_failed = false;
        }
        self.events.push_back(CmafSenderEvent::Uploaded {
            track: track.map(|i| self.tracks[i].track.id.clone()),
            url: pending.url,
        });
    }

    /// Add `track` to the session (§6.2 item 16g): with
    /// [`CmafNaming::Manifest`] the manifest goes up again once its first
    /// segment is known. A track already present, or whose id is not one
    /// path segment, is refused.
    pub fn add_track(&mut self, track: CmafTrack, _now: Instant) {
        if !is_path_segment(&track.id)
            || self
                .tracks
                .iter()
                .any(|t| t.track.id == track.id && !t.closing)
        {
            self.events
                .push_back(CmafSenderEvent::TrackRefused { track: track.id });
            return;
        }
        self.tracks.push(TrackState::new(track));
    }

    /// Track `id` continues as `track` describes it now (§6.2 item 16g):
    /// its waiting segments and its numbering stay, its next header is the
    /// changed track's, and with [`CmafNaming::Manifest`] the manifest goes
    /// up again. A track not in the session is added.
    pub fn replace_track(&mut self, track: CmafTrack, now: Instant) {
        let Some(state) = self.live_mut(&track.id) else {
            self.add_track(track, now);
            return;
        };
        state.track = track;
        self.resend_manifest(now);
    }

    /// Remove track `id`: the objects already given for it still go up,
    /// then it leaves the session, and with [`CmafNaming::Manifest`] the
    /// manifest goes up again without it.
    pub fn remove_track(&mut self, id: &str, now: Instant) {
        let Some(state) = self.live_mut(id) else {
            return;
        };
        state.closing = true;
        self.resend_manifest(now);
    }

    /// Queue the manifest again once it has gone up (§6.2 item 16g).
    fn resend_manifest(&mut self, now: Instant) {
        if self.config.naming != CmafNaming::Manifest || !self.manifest_queued {
            return;
        }
        self.session.retain(|p| p.kind != Kind::Manifest);
        self.manifest_queued = false;
        self.queue_manifest(now);
    }

    /// The next event, oldest first.
    pub fn next_event(&mut self) -> Option<CmafSenderEvent> {
        self.events.pop_front()
    }
}
