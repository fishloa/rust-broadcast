//! The Interface-2 ingest source: uploads a live presentation of CMAF
//! segments to a receiving entity, one object at a time, in the order §7.3.4
//! sets, and answers each response as §5.3 and §7.1.3 direct. The manifest
//! is an HLS media playlist (§7.3) or a DASH MPD (§7.2,
//! [`SenderConfig::with_dash`], #4880).
//!
//! The DASH MPD is a `dynamic` presentation of the full profile
//! (ISO/IEC 23009-1 §8.2) with one Period and one Representation whose
//! `SegmentList` names the uploaded window by the objects' own names, with
//! an `Initialization@sourceURL` and a millisecond `SegmentTimeline`
//! (§5.3.9.6); a segment given up leaves a gap in the timeline, an explicit
//! `S@t` on the next one. When the stream ends the MPD becomes `static` with
//! its `mediaPresentationDuration`. §7.2 sets no upload order for DASH; the
//! sender keeps the §7.3.4 one (segment, then the manifest naming it), which
//! a DASH receiver can rely on as well.
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §5.1: every request carries the configured `User-Agent`.
//! - §5.2 item 1: objects go up with PUT.
//! - §5.2 items 6-7: credentials are the caller's [`Credentials`] (Basic,
//!   Digest or Bearer through `broadcast-auth`), never URL userinfo, which
//!   [`SenderConfig::new`] moves out of the session URL. A `401` is answered
//!   once from its challenge; a `401` that cannot be answered, or that
//!   follows an answer, stops the session. Client certificates are the
//!   host's TLS configuration.
//! - §5.2 item 8 and §7.1.3 item 2: a `403` is retried
//!   [`SenderLimits::client_error_retries`] times, after which the session
//!   stops; any other 4xx is retried as often and then given up.
//! - §5.3 item 1: the host bounds establishing a connection by
//!   [`SenderTimings::connect_timeout`]; the upload itself by
//!   [`OutboundRequest::deadline`], which for a segment is its duration
//!   after its first attempt (§7.1.3 item 1b) and for any other object the
//!   duration of the latest segment (§5.2 item 9: a rate commensurate with
//!   the fragment duration).
//! - §5.3 item 6: a 30x is followed to its `Location` on the session's
//!   origin (or an `https` upgrade of it, or an origin the caller allows),
//!   never to a plain-`http` downgrade, at most
//!   [`SenderLimits::max_redirects`] times per object; a `301`/`308` moves
//!   the session. The playlist names objects by their names, never by a
//!   redirect target.
//! - §7.1.1 item 1: a segment that leaves the playlist window, or that went
//!   up late, is deleted after the [`DeletePolicy`] wait.
//! - §7.1.2 items 1, 3, 5-7 and Table 6: every object has a unique name under
//!   the session URL, ending in a number that grows with each object, with
//!   its Table 6 extension and media type; initialization segments end in
//!   `.init`.
//! - §7.1.3 item 1: after a timeout, an abort or a 5xx, a playlist is
//!   retried (and superseded by the next one), and a segment or an
//!   initialization segment is retried until a segment duration has passed
//!   since its first attempt; a segment given up is left out of the
//!   playlist, the next segment carries `EXT-X-DISCONTINUITY`, and the
//!   missed segment is uploaded again at a lower priority (its playlist
//!   entry is not restored: the §7.1.3 note warns clients may not accept a
//!   changed past); an initialization segment given up is not named by
//!   `EXT-X-MAP`.
//! - §7.3.4: the segment, then the playlist naming it, and the next segment
//!   only after that.
//!
//! The engine is sans-IO: the host takes each [`OutboundRequest`] from
//! [`Sender::poll`], performs it, and hands the outcome to
//! [`Sender::on_response`] or [`Sender::on_failure`].

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use broadcast_auth::{Authenticator, Credentials, RequestContext};
use broadcast_core::impl_spec_display;
use broadcast_core::stage::Instant;
use broadcast_dash::{
    AdaptationSet, Mpd, Period, PresentationType, Representation, SegmentList, SegmentTimeline,
    SegmentUrl, TimelineEntry, UrlType,
};
use broadcast_hls::{DecimalSeconds, MapTag, MediaPlaylist, MediaSegment, MediaSequence};
use bytes::Bytes;
use http::{Method, StatusCode};
use url::Url;

use super::object::{MIME_ISO_SEGMENT, MIME_M3U8, MIME_MPD, MIME_VIDEO_MP4};

/// Every profile: the bound on establishing the connection, §5.3 item 1
/// ("in the order of a segment duration (e.g., 1-6 seconds)"), at the top
/// of that range.
const SENDER_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// Every profile: the wait before a retry, the bottom of the §5.3 item 1
/// range.
const SENDER_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Embedded: segments the playlist lists.
const SENDER_WINDOW_SEGMENTS_EMBEDDED: usize = 6;
/// Device: segments the playlist lists.
const SENDER_WINDOW_SEGMENTS_DEVICE: usize = 10;
/// Server: segments the playlist lists.
const SENDER_WINDOW_SEGMENTS_SERVER: usize = 30;
/// Headend: segments the playlist lists.
const SENDER_WINDOW_SEGMENTS_HEADEND: usize = 60;
/// Every profile: retries of an object answered 400 or 403; §7.1.3 item 2
/// permits zero.
const SENDER_CLIENT_ERROR_RETRIES: u32 = 0;
/// Every profile: redirects followed for one object (§5.3 item 6).
const SENDER_MAX_REDIRECTS: u32 = 5;
/// Embedded: objects waiting to go up.
const SENDER_MAX_QUEUED_EMBEDDED: usize = 16;
/// Device: objects waiting to go up.
const SENDER_MAX_QUEUED_DEVICE: usize = 32;
/// Server: objects waiting to go up.
const SENDER_MAX_QUEUED_SERVER: usize = 64;
/// Headend: objects waiting to go up.
const SENDER_MAX_QUEUED_HEADEND: usize = 128;
/// Embedded: missed segments kept for a late upload.
const SENDER_MAX_BACKLOG_EMBEDDED: usize = 4;
/// Device: missed segments kept for a late upload.
const SENDER_MAX_BACKLOG_DEVICE: usize = 8;
/// Server: missed segments kept for a late upload.
const SENDER_MAX_BACKLOG_SERVER: usize = 32;
/// Headend: missed segments kept for a late upload.
const SENDER_MAX_BACKLOG_HEADEND: usize = 64;

/// The extension of an uploaded initialization segment (§7.1.2 item 6).
const INIT_EXTENSION: &str = "init";
/// The extension of an uploaded media segment (Table 6).
const SEGMENT_EXTENSION: &str = "m4s";
/// The extension of the uploaded playlist (§7.3.1 item 1).
const PLAYLIST_EXTENSION: &str = "m3u8";
/// The extension of the uploaded MPD (§7.2.1 item 1).
const MPD_EXTENSION: &str = "mpd";
/// The MPD's timescale: milliseconds.
const DASH_TIMESCALE: u32 = 1000;
/// The full profile (ISO/IEC 23009-1 §8.2), which admits a `SegmentList`.
const DASH_FULL_PROFILE: &str = "urn:mpeg:dash:profile:full:2011";
/// The MPD's Period and Representation id.
const DASH_ONLY_ID: &str = "0";
/// Bits per byte, for `Representation@bandwidth`.
const BITS_PER_BYTE: u64 = 8;
/// The scheme a redirect may always move to (§5.2 item 1: HTTP over TLS).
const SECURE_SCHEME: &str = "https";

/// The sender's timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderTimings {
    /// How long establishing a connection may take (§5.3 item 1). The host
    /// applies it; the engine hands it on with every request.
    pub connect_timeout: Duration,
    /// The wait before an object is sent again.
    pub retry_interval: Duration,
}

impl SenderTimings {
    /// The [`broadcast_core::Profile`] preset: the §5.3 item 1 range, the
    /// same on every profile.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            connect_timeout: profile.select(
                SENDER_CONNECT_TIMEOUT,
                SENDER_CONNECT_TIMEOUT,
                SENDER_CONNECT_TIMEOUT,
                SENDER_CONNECT_TIMEOUT,
            ),
            retry_interval: SENDER_RETRY_INTERVAL,
        }
    }

    /// Replace [`Self::connect_timeout`].
    #[must_use]
    pub const fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    /// Replace [`Self::retry_interval`].
    #[must_use]
    pub const fn with_retry_interval(mut self, retry_interval: Duration) -> Self {
        self.retry_interval = retry_interval;
        self
    }
}

/// The sender's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderLimits {
    /// Segments the uploaded playlist lists.
    pub window_segments: usize,
    /// Retries of an object answered with a 4xx (§5.2 item 8, §7.1.3 item 2).
    pub client_error_retries: u32,
    /// Redirects followed for one object (§5.3 item 6).
    pub max_redirects: u32,
    /// Objects waiting to go up; past it the oldest waiting segment is given
    /// up.
    pub max_queued: usize,
    /// Missed segments kept for a late upload; past it the oldest is
    /// dropped.
    pub max_backlog: usize,
    /// Bounds on reading an initialization segment for the `@codecs` of
    /// the manifest.
    pub init: isobmff::Limits,
}

impl SenderLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented
    /// constant, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            window_segments: profile.select(
                SENDER_WINDOW_SEGMENTS_EMBEDDED,
                SENDER_WINDOW_SEGMENTS_DEVICE,
                SENDER_WINDOW_SEGMENTS_SERVER,
                SENDER_WINDOW_SEGMENTS_HEADEND,
            ),
            client_error_retries: SENDER_CLIENT_ERROR_RETRIES,
            max_redirects: SENDER_MAX_REDIRECTS,
            max_queued: profile.select(
                SENDER_MAX_QUEUED_EMBEDDED,
                SENDER_MAX_QUEUED_DEVICE,
                SENDER_MAX_QUEUED_SERVER,
                SENDER_MAX_QUEUED_HEADEND,
            ),
            max_backlog: profile.select(
                SENDER_MAX_BACKLOG_EMBEDDED,
                SENDER_MAX_BACKLOG_DEVICE,
                SENDER_MAX_BACKLOG_SERVER,
                SENDER_MAX_BACKLOG_HEADEND,
            ),
            init: isobmff::Limits::for_profile(profile),
        }
    }

    /// Replace [`Self::init`].
    #[must_use]
    pub const fn with_init(mut self, init: isobmff::Limits) -> Self {
        self.init = init;
        self
    }

    /// Replace [`Self::window_segments`].
    #[must_use]
    pub const fn with_window_segments(mut self, window_segments: usize) -> Self {
        self.window_segments = window_segments;
        self
    }

    /// Replace [`Self::client_error_retries`].
    #[must_use]
    pub const fn with_client_error_retries(mut self, client_error_retries: u32) -> Self {
        self.client_error_retries = client_error_retries;
        self
    }

    /// Replace [`Self::max_redirects`].
    #[must_use]
    pub const fn with_max_redirects(mut self, max_redirects: u32) -> Self {
        self.max_redirects = max_redirects;
        self
    }

    /// Replace [`Self::max_queued`].
    #[must_use]
    pub const fn with_max_queued(mut self, max_queued: usize) -> Self {
        self.max_queued = max_queued;
        self
    }

    /// Replace [`Self::max_backlog`].
    #[must_use]
    pub const fn with_max_backlog(mut self, max_backlog: usize) -> Self {
        self.max_backlog = max_backlog;
        self
    }
}

/// Whether, and when, a segment that left the playlist window (or went up
/// late) is deleted from the receiving entity (§7.1.1 item 1: "SHOULD", the
/// wait configurable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeletePolicy {
    /// Leave every uploaded object on the receiving entity.
    Never,
    /// DELETE a segment this long after it left the window.
    After(Duration),
}

impl DeletePolicy {
    /// The lowercase policy label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            DeletePolicy::Never => "never",
            DeletePolicy::After(_) => "after",
        }
    }
}

impl_spec_display!(DeletePolicy);

/// Why a sender configuration was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SenderConfigError {
    /// The session URL cannot carry relative object names: it is not an
    /// `http`/`https` URL ending in `/`, or its userinfo cannot be read.
    #[error("session URL must be an http(s) URL ending in '/'")]
    InvalidSessionUrl,
    /// The playlist name is empty or holds a `/`.
    #[error("playlist name must be one non-empty path segment")]
    InvalidPlaylistName,
    /// The playlist window is empty.
    #[error("the playlist window must hold at least one segment")]
    EmptyWindow,
    /// The delete wait is longer than the engine's clock can count.
    #[error("the delete wait is longer than the clock can represent")]
    DeleteWaitOutOfRange,
}

/// Width of the `entry_count` of a `stsd` (ISO/IEC 14496-12:2026 §8.5.2).
const ENTRY_COUNT_SIZE: usize = size_of::<u32>();

/// What a DASH MPD says about the uploaded Representation (#4880).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DashManifest {
    /// `MPD@availabilityStartTime`: the wall-clock instant the session's
    /// media time zero stands for.
    pub availability_start: jiff::Timestamp,
    /// `Representation@mimeType` where the initialization segment does not
    /// say what it carries (one that does is `video/mp4` or `audio/mp4` by
    /// its tracks).
    pub mime_type: String,
    /// `Representation@codecs`, when the host knows it.
    pub codecs: Option<String>,
}

impl DashManifest {
    /// A `video/mp4` Representation whose media time zero is
    /// `availability_start`.
    #[must_use]
    pub fn new(availability_start: jiff::Timestamp) -> Self {
        Self {
            availability_start,
            mime_type: MIME_VIDEO_MP4.to_owned(),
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

/// An ingest source's configuration.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderConfig {
    session_url: Url,
    dash: Option<DashManifest>,
    credentials: Option<Credentials>,
    redirect_origins: Vec<url::Origin>,
    playlist_name: String,
    user_agent: String,
    timings: SenderTimings,
    limits: SenderLimits,
    delete: DeletePolicy,
}

impl std::fmt::Debug for SenderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SenderConfig")
            .field("session_url", &self.session_url.as_str())
            .field("dash", &self.dash)
            .field("credentials", &self.credentials.as_ref().map(|_| "***"))
            .field("redirect_origins", &self.redirect_origins)
            .field("playlist_name", &self.playlist_name)
            .field("user_agent", &self.user_agent)
            .field("timings", &self.timings)
            .field("limits", &self.limits)
            .field("delete", &self.delete)
            .finish()
    }
}

impl SenderConfig {
    /// Upload under `session_url`, a directory URL (ending in `/`) unique to
    /// this live stream session (§7.1.2 items 1 and 3: one way is the
    /// session's start time in the path, [`Self::session_url_at`]), with the
    /// media playlist named `<playlist_name>.m3u8`, every request carrying
    /// `user_agent` (§5.1). Userinfo in `session_url` becomes the session's
    /// credentials and is removed from every URL the engine hands out.
    ///
    /// # Errors
    /// [`SenderConfigError`] for a session URL that is not an `http(s)`
    /// directory URL, a playlist name that is not one path segment, an
    /// empty window, or a delete wait the clock cannot count.
    pub fn new(
        session_url: Url,
        playlist_name: &str,
        user_agent: &str,
        timings: SenderTimings,
        limits: SenderLimits,
        delete: DeletePolicy,
    ) -> Result<Self, SenderConfigError> {
        let http = matches!(session_url.scheme(), "http" | "https");
        if !http || !session_url.path().ends_with('/') || session_url.cannot_be_a_base() {
            return Err(SenderConfigError::InvalidSessionUrl);
        }
        if playlist_name.is_empty() || playlist_name.contains(['/', '?', '#']) {
            return Err(SenderConfigError::InvalidPlaylistName);
        }
        if limits.window_segments == 0 {
            return Err(SenderConfigError::EmptyWindow);
        }
        if let DeletePolicy::After(wait) = delete
            && Instant::ZERO.checked_add(wait).is_none()
        {
            return Err(SenderConfigError::DeleteWaitOutOfRange);
        }
        let credentials = broadcast_auth::credentials_from_url(&session_url)
            .map_err(|_| SenderConfigError::InvalidSessionUrl)?;
        let session_url = broadcast_auth::strip_userinfo(&session_url)
            .map_err(|_| SenderConfigError::InvalidSessionUrl)?;
        Ok(Self {
            session_url,
            dash: None,
            credentials,
            redirect_origins: Vec::new(),
            playlist_name: playlist_name.to_owned(),
            user_agent: user_agent.to_owned(),
            timings,
            limits,
            delete,
        })
    }

    /// Upload a DASH MPD named `<playlist_name>.mpd` instead of an HLS
    /// playlist (§7.2).
    #[must_use]
    pub fn with_dash(mut self, dash: DashManifest) -> Self {
        self.dash = Some(dash);
        self
    }

    /// Answer the receiver's challenges with `credentials` (§5.2 items 6-7),
    /// in place of any taken from the session URL.
    #[must_use]
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Follow a redirect to `origin` as well as to the session's own.
    #[must_use]
    pub fn with_redirect_origin(mut self, origin: url::Origin) -> Self {
        self.redirect_origins.push(origin);
        self
    }

    /// The session URL of a live stream session that started at `started`,
    /// under the configured `publishing_point`: the start time in whole
    /// seconds since the Unix epoch, as one more directory (§7.1.2 item 3
    /// suggests the start time; item 1 makes every object path unique
    /// across sessions).
    ///
    /// # Errors
    /// [`SenderConfigError::InvalidSessionUrl`] when `publishing_point` is
    /// not an `http(s)` URL that can carry a path.
    pub fn session_url_at(
        publishing_point: &Url,
        started: jiff::Timestamp,
    ) -> Result<Url, SenderConfigError> {
        let http = matches!(publishing_point.scheme(), "http" | "https");
        if !http || publishing_point.cannot_be_a_base() {
            return Err(SenderConfigError::InvalidSessionUrl);
        }
        let mut base = publishing_point.clone();
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        base.join(&format!("{}/", started.as_second()))
            .map_err(|_| SenderConfigError::InvalidSessionUrl)
    }

    /// The session URL objects are named under, without userinfo.
    #[must_use]
    pub fn session_url(&self) -> &Url {
        &self.session_url
    }

    /// The timings, for the host's connection setup.
    #[must_use]
    pub fn timings(&self) -> &SenderTimings {
        &self.timings
    }
}

/// One segment handed to the sender.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutgoingSegment {
    /// The CMAF segment's bytes.
    pub bytes: Bytes,
    /// The segment's duration.
    pub duration: Duration,
    /// A media-timeline break before this segment.
    pub discontinuous: bool,
}

impl OutgoingSegment {
    /// A segment with no discontinuity before it.
    #[must_use]
    pub fn new(bytes: Bytes, duration: Duration) -> Self {
        Self {
            bytes,
            duration,
            discontinuous: false,
        }
    }

    /// Mark a media-timeline break before this segment.
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }
}

/// The identity of one request, echoed back with its outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

impl RequestId {
    pub(crate) fn from_counter(counter: u64) -> Self {
        Self(counter)
    }

    /// The request's sequence number in this session.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

/// One HTTP request for the host to perform.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutboundRequest {
    /// Echo this with the outcome.
    pub id: RequestId,
    /// PUT for an upload, DELETE for a removal.
    pub method: Method,
    /// Where to send it; never carries userinfo.
    pub url: Url,
    /// The `Content-Type` (Table 6), for an upload.
    pub content_type: Option<&'static str>,
    /// The `User-Agent` (§5.1).
    pub user_agent: String,
    /// The `Authorization` header value, once the receiver has challenged.
    pub authorization: Option<String>,
    /// The body; empty for a DELETE.
    pub body: Bytes,
    /// Abandon establishing the connection after this long (§5.3 item 1)
    /// and report [`TransportFailure::Timeout`].
    pub connect_timeout: Duration,
    /// Abandon the whole request at this instant and report
    /// [`TransportFailure::Timeout`]; `None` when the instant is past the
    /// clock's range.
    pub deadline: Option<Instant>,
}

impl std::fmt::Debug for OutboundRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutboundRequest")
            .field("id", &self.id)
            .field("method", &self.method)
            .field("url", &self.url.as_str())
            .field("content_type", &self.content_type)
            .field("user_agent", &self.user_agent)
            .field("authorization", &self.authorization.as_ref().map(|_| "***"))
            .field("body_len", &self.body.len())
            .field("connect_timeout", &self.connect_timeout)
            .field("deadline", &self.deadline)
            .finish()
    }
}

/// The parts of a response the engine decides on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResponseHead<'a> {
    /// The status.
    pub status: StatusCode,
    /// The `Location` header, for a 30x.
    pub location: Option<&'a str>,
    /// The `WWW-Authenticate` header, for a 401.
    pub www_authenticate: Option<&'a str>,
}

impl<'a> ResponseHead<'a> {
    /// A response with only a status.
    #[must_use]
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            location: None,
            www_authenticate: None,
        }
    }

    /// Attach the `Location` header.
    #[must_use]
    pub fn with_location(mut self, location: &'a str) -> Self {
        self.location = Some(location);
        self
    }

    /// Attach the `WWW-Authenticate` header.
    #[must_use]
    pub fn with_www_authenticate(mut self, challenge: &'a str) -> Self {
        self.www_authenticate = Some(challenge);
        self
    }
}

/// A request that ended without a response (§7.1.3 item 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportFailure {
    /// No connection, or no response, before the deadline.
    Timeout,
    /// The connection failed or closed mid-request.
    Aborted,
}

impl TransportFailure {
    /// The lowercase failure label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TransportFailure::Timeout => "timeout",
            TransportFailure::Aborted => "aborted",
        }
    }
}

impl_spec_display!(TransportFailure);

/// What kind of object an event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObjectKind {
    /// An initialization segment.
    Init,
    /// A media segment.
    Segment,
    /// The media playlist.
    Playlist,
}

impl ObjectKind {
    /// The lowercase kind label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            ObjectKind::Init => "init",
            ObjectKind::Segment => "segment",
            ObjectKind::Playlist => "playlist",
        }
    }
}

impl_spec_display!(ObjectKind);

/// Why an object was given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GiveUpCause {
    /// Its retries of a 4xx answer ran out.
    Refused(StatusCode),
    /// A segment duration passed without a successful upload (§7.1.3
    /// item 1b).
    Expired,
    /// More objects waited than [`SenderLimits::max_queued`].
    QueueFull,
    /// More redirects than [`SenderLimits::max_redirects`].
    TooManyRedirects,
    /// A redirect without a `Location`.
    NoLocation,
    /// A redirect to an origin or scheme the session may not move to.
    RedirectRefused,
    /// A playlist that failed while a segment waited behind it: the
    /// playlist that follows that segment replaces it (§7.3.4).
    Superseded,
}

/// What the sender reports. URLs never carry userinfo.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SenderEvent {
    /// An object was uploaded.
    Uploaded {
        /// Its kind.
        kind: ObjectKind,
        /// Where it went.
        url: Url,
    },
    /// A segment missed earlier went up from the backlog.
    LateUploaded {
        /// Where it went.
        url: Url,
    },
    /// An object was given up; a segment leaves a discontinuity.
    GaveUp {
        /// Its kind.
        kind: ObjectKind,
        /// Where it was going.
        url: Url,
        /// Why.
        cause: GiveUpCause,
    },
    /// A missed segment was dropped from the full backlog.
    BacklogDropped {
        /// Where it was going.
        url: Url,
    },
    /// A segment that left the window was deleted.
    Deleted {
        /// What went.
        url: Url,
    },
    /// A DELETE was not answered with a 2xx; it is not retried.
    DeleteFailed {
        /// What it named.
        url: Url,
    },
    /// A `301`/`308` moved the session to a new URL.
    SessionMoved {
        /// The new session URL.
        url: Url,
    },
    /// The manifest could not be written; nothing was uploaded for it.
    ManifestUnrenderable,
    /// The session stopped: an authentication failure (§5.2 item 8,
    /// §5.3 item 4). Nothing further is sent.
    Stopped {
        /// The last status.
        status: StatusCode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Init,
    Segment { index: u64 },
    Playlist,
    Delete,
    Late,
}

#[derive(Debug, Clone)]
struct Pending {
    job: Job,
    name: String,
    url: Url,
    body: Bytes,
    content_type: Option<&'static str>,
    not_before: Instant,
    give_up_at: Option<Instant>,
    client_errors: u32,
    redirects: u32,
    challenged: bool,
}

#[derive(Debug, Clone)]
struct WindowEntry {
    name: String,
    start: Duration,
    /// The segment's own decode time (`tfdt`), `start` when it has none.
    media: Duration,
    bytes: usize,
    duration: Duration,
    discontinuous: bool,
    map: Option<String>,
}

#[derive(Debug, Clone)]
struct InFlight {
    id: RequestId,
    pending: Pending,
}

#[derive(Debug, Clone)]
struct HeldSegment {
    index: u64,
    start: Duration,
    media: Duration,
    duration: Duration,
    discontinuous: bool,
    map: Option<String>,
}

/// The ingest source of one live stream session.
#[derive(Debug)]
pub struct Sender {
    config: SenderConfig,
    authenticator: Option<Authenticator>,
    queue: VecDeque<Pending>,
    backlog: VecDeque<Pending>,
    deletes: VecDeque<(Instant, Url)>,
    in_flight: Option<InFlight>,
    window: VecDeque<WindowEntry>,
    held: Vec<HeldSegment>,
    media_sequence: u64,
    discontinuity_sequence: u64,
    break_pending: bool,
    current_map: Option<String>,
    inits: std::collections::HashMap<String, InitFacts>,
    current_init: Option<Bytes>,
    latest_duration: Option<Duration>,
    media_time: Duration,
    next_object: u64,
    next_request: u64,
    ended: bool,
    stopped: bool,
    events: VecDeque<SenderEvent>,
}

impl Sender {
    /// A session with nothing uploaded yet.
    #[must_use]
    pub fn new(config: SenderConfig) -> Self {
        let authenticator = match &config.credentials {
            Some(credentials @ Credentials::Bearer { .. }) => {
                Authenticator::from_challenge("", credentials.clone()).ok()
            }
            _ => None,
        };
        Self {
            config,
            authenticator,
            queue: VecDeque::new(),
            backlog: VecDeque::new(),
            deletes: VecDeque::new(),
            in_flight: None,
            window: VecDeque::new(),
            held: Vec::new(),
            media_sequence: 0,
            discontinuity_sequence: 0,
            break_pending: false,
            current_map: None,
            inits: std::collections::HashMap::new(),
            current_init: None,
            latest_duration: None,
            media_time: Duration::ZERO,
            next_object: 0,
            next_request: 0,
            ended: false,
            stopped: false,
            events: VecDeque::new(),
        }
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &SenderConfig {
        &self.config
    }

    /// Whether an authentication failure stopped the session.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Whether nothing is in flight, queued, held back or due later: the
    /// session has nothing left to send.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.in_flight.is_none()
            && self.queue.is_empty()
            && self.backlog.is_empty()
            && self.deletes.is_empty()
    }

    /// Start again after [`SenderEvent::Stopped`], for a receiver that may
    /// have lost its state: everything waiting or uploaded is forgotten, the
    /// next initialization segment, segment and manifest go up as the first
    /// objects of the resumed session with a discontinuity before the
    /// segment, and object names keep counting up so none repeats an earlier
    /// one. A session that has not stopped is left as it is.
    pub fn restart(&mut self) {
        if !self.stopped {
            return;
        }
        self.stopped = false;
        self.media_sequence += self.window.len() as u64;
        self.window.clear();
        self.held.clear();
        self.queue.clear();
        self.backlog.clear();
        self.deletes.clear();
        self.in_flight = None;
        self.inits.clear();
        self.current_init = None;
        self.current_map = None;
        self.break_pending = true;
    }

    fn next_name(&mut self, stem: &str, extension: &str) -> String {
        let number = self.next_object;
        self.next_object += 1;
        format!("{stem}-{number}.{extension}")
    }

    fn join(&self, name: &str) -> Url {
        self.config
            .session_url
            .join(name)
            .unwrap_or_else(|_| self.config.session_url.clone())
    }

    fn pending(
        &self,
        job: Job,
        name: String,
        body: Bytes,
        content_type: &'static str,
        now: Instant,
    ) -> Pending {
        Pending {
            job,
            url: self.join(&name),
            name,
            body,
            content_type: Some(content_type),
            not_before: now,
            give_up_at: None,
            client_errors: 0,
            redirects: 0,
            challenged: false,
        }
    }

    /// The current initialization segment. It goes up, named
    /// `init-<n>.init`, before any segment that follows it; the same bytes
    /// again are not sent again.
    pub fn on_init(&mut self, bytes: Bytes, now: Instant) {
        if self.stopped || self.current_init.as_ref() == Some(&bytes) {
            return;
        }
        self.current_init = Some(bytes.clone());
        let name = self.next_name("init", INIT_EXTENSION);
        self.current_map = Some(name.clone());
        if self.config.dash.is_some() {
            let live: HashSet<&String> = self
                .window
                .iter()
                .filter_map(|e| e.map.as_ref())
                .chain(self.held.iter().filter_map(|h| h.map.as_ref()))
                .collect();
            self.inits.retain(|map, _| live.contains(&map));
            self.inits
                .insert(name.clone(), init_facts(&bytes, self.config.limits.init));
        }
        let pending = self.pending(Job::Init, name, bytes, MIME_VIDEO_MP4, now);
        self.enqueue(pending);
    }

    /// Segments were lost before they reached the sender: the next segment
    /// carries a discontinuity.
    pub fn on_lost(&mut self) {
        self.break_pending = true;
    }

    /// A finished segment: it goes up as `segment-<n>.m4s`, followed by the
    /// playlist that lists it (§7.3.4).
    pub fn on_segment(&mut self, segment: OutgoingSegment, now: Instant) {
        if self.stopped {
            return;
        }
        let name = self.next_name("segment", SEGMENT_EXTENSION);
        let index = self.next_object;
        self.latest_duration = Some(segment.duration);
        let start = self.media_time;
        self.media_time = self.media_time.saturating_add(segment.duration);
        let media = self
            .current_map
            .as_ref()
            .and_then(|map| self.inits.get(map))
            .and_then(|init| init.timescale)
            .and_then(|timescale| {
                let ticks = crate::ingest::cmaf_sender::first_decode_time(&segment.bytes)?;
                let nanos = u128::from(ticks) * Duration::from_secs(1).as_nanos()
                    / u128::from(timescale.max(1));
                u64::try_from(nanos).ok().map(Duration::from_nanos)
            })
            .unwrap_or(start);
        self.held.push(HeldSegment {
            index,
            start,
            media,
            duration: segment.duration,
            discontinuous: segment.discontinuous,
            map: self.current_map.clone(),
        });
        let pending = self.pending(
            Job::Segment { index },
            name,
            segment.bytes,
            MIME_ISO_SEGMENT,
            now,
        );
        self.enqueue(pending);
    }

    /// The stream ended: once the last segment is settled, the playlist goes
    /// up with `EXT-X-ENDLIST`.
    pub fn on_end(&mut self, now: Instant) {
        if self.stopped {
            return;
        }
        self.ended = true;
        self.queue_playlist(now, false);
    }

    fn enqueue(&mut self, pending: Pending) {
        self.queue.push_back(pending);
        while self.queue.len() > self.config.limits.max_queued {
            let Some(position) = self
                .queue
                .iter()
                .position(|p| matches!(p.job, Job::Segment { .. }))
            else {
                break;
            };
            if let Some(dropped) = self.queue.remove(position) {
                self.give_up(dropped, GiveUpCause::QueueFull);
            }
        }
    }

    fn queue_playlist(&mut self, now: Instant, front: bool) {
        self.queue.retain(|p| p.job != Job::Playlist);
        let (extension, mime) = match self.config.dash {
            Some(_) => (MPD_EXTENSION, MIME_MPD),
            None => (PLAYLIST_EXTENSION, MIME_M3U8),
        };
        let name = format!("{}.{extension}", self.config.playlist_name);
        let Some(text) = self.render_manifest() else {
            self.events.push_back(SenderEvent::ManifestUnrenderable);
            return;
        };
        let body = Bytes::from(text.into_bytes());
        let pending = self.pending(Job::Playlist, name, body, mime, now);
        if front {
            self.queue.push_front(pending);
        } else {
            self.queue.push_back(pending);
        }
    }

    /// The manifest over the uploaded window: the DASH MPD when the session
    /// uploads DASH, else the HLS media playlist; `None` when it cannot be
    /// written.
    #[must_use]
    pub fn render_manifest(&self) -> Option<String> {
        match &self.config.dash {
            Some(dash) => self.render_mpd(dash),
            None => self.render_hls(),
        }
    }

    /// The DASH MPD over the uploaded window (ISO/IEC 23009-1 §5.3.9.3,
    /// §5.3.9.6).
    fn render_mpd(&self, dash: &DashManifest) -> Option<String> {
        let ended = self.ended && self.held.is_empty();
        let longest = self
            .window
            .iter()
            .map(|e| e.duration)
            .max()
            .unwrap_or(Duration::ZERO);
        let mut mpd = Mpd::default();
        mpd.profiles = vec![DASH_FULL_PROFILE.to_owned()];
        mpd.min_buffer_time = Some(longest);
        mpd.max_segment_duration = Some(longest);
        if ended {
            mpd.kind = PresentationType::Static;
            mpd.media_presentation_duration = Some(self.media_time);
        } else {
            mpd.kind = PresentationType::Dynamic;
            mpd.availability_start_time = Some(dash.availability_start);
            mpd.minimum_update_period = Some(longest);
            mpd.time_shift_buffer_depth =
                Some(self.window.iter().map(|e| e.duration).sum::<Duration>());
        }
        let entries: Vec<&WindowEntry> = self.window.iter().collect();
        for run in entries.chunk_by(|a, b| a.map == b.map) {
            let facts = run
                .first()
                .and_then(|e| e.map.as_ref())
                .and_then(|m| self.inits.get(m));
            mpd.periods.push(dash_period(dash, run, facts));
        }
        if mpd.periods.is_empty() {
            mpd.periods.push(dash_period(dash, &[], None));
        }
        mpd.to_xml().ok()
    }

    /// The media playlist over the uploaded window (RFC 8216 §4.3).
    #[must_use]
    pub fn render_playlist(&self) -> String {
        self.render_hls().unwrap_or_default()
    }

    fn render_hls(&self) -> Option<String> {
        let mut playlist = MediaPlaylist {
            msn: MediaSequence::new(self.media_sequence),
            discontinuity_sequence: self.discontinuity_sequence,
            endlist: self.ended && self.held.is_empty(),
            ..MediaPlaylist::default()
        };
        let mut longest = Duration::ZERO;
        for entry in &self.window {
            longest = longest.max(entry.duration);
            let map = entry
                .map
                .as_ref()
                .map(|uri| MapTag {
                    uri: uri.clone(),
                    ..MapTag::default()
                })
                .map(broadcast_hls::SharedMap::new);
            playlist.segments.push(MediaSegment {
                uri: entry.name.clone(),
                duration: DecimalSeconds::from_duration(entry.duration),
                discontinuous: entry.discontinuous,
                map,
                ..MediaSegment::default()
            });
        }
        playlist.target_duration = whole_seconds_up(longest);
        playlist.to_m3u8().ok()
    }

    /// The next request to perform, when one is due and none is in flight.
    pub fn poll(&mut self, now: Instant) -> Option<OutboundRequest> {
        if self.stopped || self.in_flight.is_some() {
            return None;
        }
        self.expire_front(now);
        let mut pending = if self.queue.front().is_some_and(|p| p.not_before <= now) {
            self.queue.pop_front()
        } else if self.queue.is_empty() {
            self.take_low_priority(now)
        } else {
            None
        }?;
        if pending.give_up_at.is_none() {
            pending.give_up_at = self.budget_of(&pending).and_then(|d| now.checked_add(d));
        }
        let deadline = pending.give_up_at.or_else(|| {
            let span = self
                .latest_duration
                .unwrap_or(self.config.timings.connect_timeout);
            now.checked_add(span)
        });
        let id = RequestId(self.next_request);
        self.next_request += 1;
        let authorization = self.authorization_for(&pending);
        let request = OutboundRequest {
            id,
            method: if pending.job == Job::Delete {
                Method::DELETE
            } else {
                Method::PUT
            },
            url: pending.url.clone(),
            content_type: pending.content_type,
            user_agent: self.config.user_agent.clone(),
            authorization,
            body: pending.body.clone(),
            connect_timeout: self.config.timings.connect_timeout,
            deadline,
        };
        self.in_flight = Some(InFlight { id, pending });
        Some(request)
    }

    fn authorization_for(&mut self, pending: &Pending) -> Option<String> {
        let authenticator = self.authenticator.as_mut()?;
        let method = if pending.job == Job::Delete {
            Method::DELETE
        } else {
            Method::PUT
        };
        let ctx = RequestContext::new(method.as_str(), pending.url.path()).with_body(&pending.body);
        authenticator.authorization(&ctx).ok()
    }

    /// How long an object may keep trying from its first attempt: a
    /// segment's own duration, and for an initialization segment the
    /// duration of the segment behind it (§7.1.3 item 1b).
    fn budget_of(&self, pending: &Pending) -> Option<Duration> {
        match pending.job {
            Job::Segment { index } => self
                .held
                .iter()
                .find(|h| h.index == index)
                .map(|h| h.duration),
            Job::Init => self.held.first().map(|h| h.duration),
            _ => None,
        }
    }

    fn expire_front(&mut self, now: Instant) {
        while let Some(front) = self.queue.front() {
            let expired = front.give_up_at.is_some_and(|at| at <= now);
            if !expired {
                break;
            }
            if let Some(front) = self.queue.pop_front() {
                self.give_up(front, GiveUpCause::Expired);
            }
        }
    }

    fn take_low_priority(&mut self, now: Instant) -> Option<Pending> {
        if self.deletes.front().is_some_and(|(due, _)| *due <= now) {
            let (_, url) = self.deletes.pop_front()?;
            return Some(Pending {
                job: Job::Delete,
                name: String::new(),
                url,
                body: Bytes::new(),
                content_type: None,
                not_before: now,
                give_up_at: None,
                client_errors: 0,
                redirects: 0,
                challenged: false,
            });
        }
        if self.backlog.front().is_some_and(|p| p.not_before <= now) {
            return self.backlog.pop_front();
        }
        None
    }

    /// When the engine next has a request due, if it is waiting for one.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.stopped || self.in_flight.is_some() {
            return None;
        }
        match self.queue.front() {
            Some(front) => Some(match front.give_up_at {
                Some(at) => front.not_before.min(at),
                None => front.not_before,
            }),
            None => {
                let delete = self.deletes.front().map(|(due, _)| *due);
                let late = self.backlog.front().map(|p| p.not_before);
                match (delete, late) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            }
        }
    }

    /// The response to request `id`.
    pub fn on_response(&mut self, id: RequestId, response: &ResponseHead<'_>, now: Instant) {
        let Some(mut pending) = self.take_in_flight(id) else {
            return;
        };
        let status = response.status;
        if status.is_success() {
            self.complete(pending, now);
        } else if status.is_redirection() {
            match response.location {
                None => self.fail(pending, GiveUpCause::NoLocation),
                Some(location) => self.redirect(pending, status, location, now),
            }
        } else if status == StatusCode::UNAUTHORIZED {
            let answered = !pending.challenged && self.answer_challenge(response.www_authenticate);
            if answered {
                pending.challenged = true;
                pending.not_before = now;
                self.requeue(pending);
            } else {
                self.stop(status);
            }
        } else if status.is_client_error() {
            if pending.job == Job::Delete {
                self.events
                    .push_back(SenderEvent::DeleteFailed { url: pending.url });
                return;
            }
            if pending.client_errors < self.config.limits.client_error_retries {
                pending.client_errors += 1;
                self.retry_later(pending, now);
            } else if status == StatusCode::FORBIDDEN {
                self.stop(status);
            } else {
                self.fail(pending, GiveUpCause::Refused(status));
            }
        } else {
            self.on_transient(pending, now);
        }
    }

    fn answer_challenge(&mut self, challenge: Option<&str>) -> bool {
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

    fn redirect(&mut self, mut pending: Pending, status: StatusCode, location: &str, now: Instant) {
        let Some(target) = redirect_target(&pending.url, location) else {
            self.fail(pending, GiveUpCause::RedirectRefused);
            return;
        };
        if !self.may_redirect_to(&target) {
            self.fail(pending, GiveUpCause::RedirectRefused);
            return;
        }
        if pending.redirects >= self.config.limits.max_redirects {
            self.fail(pending, GiveUpCause::TooManyRedirects);
            return;
        }
        let permanent = matches!(
            status,
            StatusCode::MOVED_PERMANENTLY | StatusCode::PERMANENT_REDIRECT
        );
        if permanent
            && !pending.name.is_empty()
            && target.path().ends_with(&format!("/{}", pending.name))
            && let Ok(moved) = target.join("./")
        {
            self.config.session_url = moved.clone();
            for queued in self.queue.iter_mut().chain(self.backlog.iter_mut()) {
                if !queued.name.is_empty() {
                    queued.url = moved
                        .join(&queued.name)
                        .unwrap_or_else(|_| queued.url.clone());
                }
            }
            self.events
                .push_back(SenderEvent::SessionMoved { url: moved });
        }
        pending.redirects += 1;
        pending.url = target;
        pending.not_before = now;
        self.requeue(pending);
    }

    /// A redirect may go to the session's origin, an `https` upgrade of its
    /// host, or an origin the caller allows; never to plain `http` from
    /// `https`.
    fn may_redirect_to(&self, target: &Url) -> bool {
        may_redirect_to(
            &self.config.session_url,
            target,
            &self.config.redirect_origins,
        )
    }

    /// Request `id` ended without a response (§7.1.3 item 1).
    pub fn on_failure(&mut self, id: RequestId, _failure: TransportFailure, now: Instant) {
        if let Some(pending) = self.take_in_flight(id) {
            self.on_transient(pending, now);
        }
    }

    fn take_in_flight(&mut self, id: RequestId) -> Option<Pending> {
        if self.in_flight.as_ref().is_some_and(|f| f.id == id) {
            self.in_flight.take().map(|f| f.pending)
        } else {
            None
        }
    }

    fn on_transient(&mut self, pending: Pending, now: Instant) {
        match pending.job {
            Job::Delete => self
                .events
                .push_back(SenderEvent::DeleteFailed { url: pending.url }),
            Job::Late => self.retry_late(pending, now),
            Job::Segment { .. } | Job::Init if pending.give_up_at.is_some_and(|at| at <= now) => {
                self.give_up(pending, GiveUpCause::Expired);
            }
            Job::Playlist
                if self
                    .queue
                    .iter()
                    .any(|p| matches!(p.job, Job::Segment { .. })) =>
            {
                self.give_up(pending, GiveUpCause::Superseded);
            }
            _ => self.retry_later(pending, now),
        }
    }

    fn retry_later(&mut self, mut pending: Pending, now: Instant) {
        if pending.job == Job::Late {
            self.retry_late(pending, now);
            return;
        }
        pending.not_before = now
            .checked_add(self.config.timings.retry_interval)
            .unwrap_or(now);
        self.requeue(pending);
    }

    fn retry_late(&mut self, mut pending: Pending, now: Instant) {
        pending.not_before = now
            .checked_add(self.config.timings.retry_interval)
            .unwrap_or(now);
        self.backlog.push_back(pending);
    }

    fn requeue(&mut self, pending: Pending) {
        if pending.job == Job::Late {
            self.backlog.push_front(pending);
        } else {
            self.queue.push_front(pending);
        }
    }

    fn fail(&mut self, pending: Pending, cause: GiveUpCause) {
        match pending.job {
            Job::Delete => self
                .events
                .push_back(SenderEvent::DeleteFailed { url: pending.url }),
            Job::Late => self
                .events
                .push_back(SenderEvent::BacklogDropped { url: pending.url }),
            _ => self.give_up(pending, cause),
        }
    }

    fn stop(&mut self, status: StatusCode) {
        self.stopped = true;
        self.queue.clear();
        self.backlog.clear();
        self.deletes.clear();
        self.events.push_back(SenderEvent::Stopped { status });
    }

    fn give_up(&mut self, pending: Pending, cause: GiveUpCause) {
        let kind = match pending.job {
            Job::Init => ObjectKind::Init,
            Job::Segment { .. } | Job::Late => ObjectKind::Segment,
            Job::Playlist | Job::Delete => ObjectKind::Playlist,
        };
        match pending.job {
            Job::Segment { index } => {
                self.held.retain(|h| h.index != index);
                self.break_pending = true;
                let mut late = pending.clone();
                late.job = Job::Late;
                late.url = self.join(&late.name);
                late.give_up_at = None;
                late.client_errors = 0;
                late.redirects = 0;
                late.challenged = false;
                self.backlog.push_back(late);
                while self.backlog.len() > self.config.limits.max_backlog {
                    if let Some(dropped) = self.backlog.pop_front() {
                        self.events
                            .push_back(SenderEvent::BacklogDropped { url: dropped.url });
                    }
                }
                if self.ended && self.held.is_empty() {
                    self.queue_playlist(pending.not_before, false);
                }
            }
            Job::Init => {
                if self.current_map.as_deref() == Some(pending.name.as_str()) {
                    self.current_map = None;
                    self.current_init = None;
                }
                for held in &mut self.held {
                    if held.map.as_deref() == Some(pending.name.as_str()) {
                        held.map = None;
                    }
                }
            }
            _ => {}
        }
        self.events.push_back(SenderEvent::GaveUp {
            kind,
            url: pending.url,
            cause,
        });
    }

    fn complete(&mut self, pending: Pending, now: Instant) {
        match pending.job {
            Job::Init => self.events.push_back(SenderEvent::Uploaded {
                kind: ObjectKind::Init,
                url: pending.url,
            }),
            Job::Segment { index } => {
                if let Some(position) = self.held.iter().position(|h| h.index == index) {
                    let held = self.held.remove(position);
                    self.window.push_back(WindowEntry {
                        name: pending.name.clone(),
                        start: held.start,
                        media: held.media,
                        bytes: pending.body.len(),
                        duration: held.duration,
                        discontinuous: held.discontinuous || self.break_pending,
                        map: held.map,
                    });
                    self.break_pending = false;
                    self.slide_window(now);
                }
                self.events.push_back(SenderEvent::Uploaded {
                    kind: ObjectKind::Segment,
                    url: pending.url,
                });
                self.queue_playlist(now, true);
            }
            Job::Playlist => self.events.push_back(SenderEvent::Uploaded {
                kind: ObjectKind::Playlist,
                url: pending.url,
            }),
            Job::Delete => self
                .events
                .push_back(SenderEvent::Deleted { url: pending.url }),
            Job::Late => {
                self.schedule_delete(&pending.name, now);
                self.events
                    .push_back(SenderEvent::LateUploaded { url: pending.url });
            }
        }
    }

    fn schedule_delete(&mut self, name: &str, now: Instant) {
        if let DeletePolicy::After(wait) = self.config.delete
            && let Some(due) = now.checked_add(wait)
        {
            let url = self.join(name);
            self.deletes.push_back((due, url));
        }
    }

    fn slide_window(&mut self, now: Instant) {
        while self.window.len() > self.config.limits.window_segments {
            let Some(left) = self.window.pop_front() else {
                break;
            };
            self.media_sequence += 1;
            if left.discontinuous {
                self.discontinuity_sequence += 1;
            }
            self.schedule_delete(&left.name, now);
        }
    }

    /// The next event, oldest first.
    pub fn next_event(&mut self) -> Option<SenderEvent> {
        self.events.pop_front()
    }
}

/// One Period of the pushed MPD: the window entries uploaded under one
/// initialization segment (ISO/IEC 23009-1 §5.3.2: a new Period where the
/// initialization changes), with `@start` and `@presentationTimeOffset` at
/// `@start` at the first one's place in the session, and
/// `@presentationTimeOffset` and the `SegmentTimeline` in the media's own
/// decode times, so media whose `tfdt` does not count from zero is placed
/// where the Period says. `@codecs` and `@mimeType` are what the
/// initialization segment says (`facts`), else the host's.
fn dash_period(dash: &DashManifest, run: &[&WindowEntry], facts: Option<&InitFacts>) -> Period {
    let millis = |d: Duration| u64::try_from(d.as_millis()).unwrap_or_default();
    let start = run.first().map_or(Duration::ZERO, |e| e.start);
    let media_start = run.first().map_or(Duration::ZERO, |e| e.media);
    let codecs = facts
        .and_then(|f| f.codecs.clone())
        .or_else(|| dash.codecs.clone());
    let mime_type = facts
        .and_then(|f| f.mime_type)
        .map_or_else(|| dash.mime_type.clone(), str::to_owned);
    let mut timeline = SegmentTimeline::default();
    let mut list = SegmentList::default();
    let mut expected = None;
    let mut bandwidth = 0;
    for entry in run {
        let mut s = TimelineEntry::new(millis(entry.duration));
        if expected != Some(entry.media) {
            s.t = Some(millis(entry.media));
        }
        expected = Some(entry.media.saturating_add(entry.duration));
        timeline.entries.push(s);
        let mut url = SegmentUrl::default();
        url.media = Some(entry.name.clone());
        list.urls.push(url);
        let ms = millis(entry.duration).max(1);
        let bits = (entry.bytes as u64).saturating_mul(BITS_PER_BYTE);
        bandwidth = bandwidth.max(bits.saturating_mul(u64::from(DASH_TIMESCALE)) / ms);
    }
    list.multi.base.timescale = broadcast_core::timescale::Timescale::new(DASH_TIMESCALE);
    list.multi.base.presentation_time_offset = Some(millis(media_start));
    list.multi.timeline = Some(timeline);
    list.multi.base.initialization = run.first().and_then(|e| e.map.clone()).map(|uri| {
        let mut init = UrlType::default();
        init.source_url = Some(uri);
        init
    });
    let mut rep = Representation::default();
    rep.id = DASH_ONLY_ID.to_owned();
    rep.bandwidth = bandwidth;
    rep.common.codecs = codecs;
    rep.segment.list = Some(list);
    let mut set = AdaptationSet::default();
    set.common.mime_type = Some(mime_type);
    set.segment_alignment = true;
    set.representations.push(rep);
    let mut period = Period::default();
    period.id = Some(format!("p{}", millis(start)));
    period.start = Some(start);
    period.adaptation_sets.push(set);
    period
}

/// What an initialization segment says about its Representation.
#[derive(Debug, Clone, Default)]
struct InitFacts {
    /// `@codecs`.
    codecs: Option<String>,
    /// `@mimeType`: `audio/mp4` when every track is audio, `video/mp4` when
    /// one is video, `None` when no track could be read.
    mime_type: Option<&'static str>,
    /// The first track's media timescale, for its segments' `tfdt`.
    timescale: Option<u32>,
}

/// Read `init`'s codecs, MIME type and timescale.
fn init_facts(init: &[u8], limits: isobmff::Limits) -> InitFacts {
    let Ok(info) = crate::client::demux::init_info(init, limits) else {
        return InitFacts::default();
    };
    let mime_type = if info.specs.iter().any(|s| s.config.is_video()) {
        Some(MIME_VIDEO_MP4)
    } else if info.specs.iter().any(|s| s.config.is_audio()) {
        Some(super::object::MIME_AUDIO_MP4)
    } else {
        None
    };
    InitFacts {
        codecs: init_codecs(init, limits),
        mime_type,
        timescale: info.specs.first().map(|s| s.timescale.get()),
    }
}

/// The sample entry type of each track of `init`, in track order
/// (ISO/IEC 14496-12:2026 §8.5.2: the type of the first entry of `stsd`).
fn sample_entry_types(init: &[u8]) -> Vec<[u8; isobmff::box_types::BOX_TYPE_SIZE]> {
    fn child<'a>(
        body: &'a [u8],
        kind: &[u8; isobmff::box_types::BOX_TYPE_SIZE],
    ) -> Option<&'a [u8]> {
        isobmff::BoxIter::new(body)
            .filter_map(Result::ok)
            .find(|b| b.header.box_type.is(kind))
            .map(|b| b.body)
    }
    let Some(moov) = child(init, &isobmff::init_segment::MOOV) else {
        return Vec::new();
    };
    isobmff::BoxIter::new(moov)
        .filter_map(Result::ok)
        .filter(|b| b.header.box_type.is(&isobmff::init_segment::TRAK))
        .filter_map(|trak| {
            let mdia = child(trak.body, &isobmff::init_segment::MDIA)?;
            let minf = child(mdia, &isobmff::init_segment::MINF)?;
            let stbl = child(minf, &isobmff::init_segment::STBL)?;
            let stsd = child(stbl, &isobmff::init_segment::STSD)?;
            let entries = stsd.get(isobmff::box_types::FULLBOX_EXTRA_SIZE + ENTRY_COUNT_SIZE..)?;
            let entry = isobmff::BoxIter::new(entries).next()?.ok()?;
            Some(entry.header.box_type.get())
        })
        .collect()
}

/// `codec` with the sample entry type the track really has as its first
/// element (RFC 6381 §3.3), where the string was built from the
/// configuration record alone and names the entry type that carries the
/// same record with its parameter sets out of band (`avc1` for `avc3`,
/// `hvc1` for `hev1`; §6.3 item 10 recommends the in-band ones).
fn with_entry_type(
    codec: String,
    entry: Option<&[u8; isobmff::box_types::BOX_TYPE_SIZE]>,
) -> String {
    let pairs = [
        (isobmff::codes::AVC1, isobmff::codes::AVC3),
        (isobmff::codes::HVC1, isobmff::codes::HEV1),
    ];
    let Some((head, rest)) = codec.split_once('.') else {
        return codec;
    };
    for (out_of_band, in_band) in pairs {
        if head.as_bytes() == out_of_band
            && entry == Some(&in_band)
            && let Ok(name) = std::str::from_utf8(&in_band)
        {
            return format!("{name}.{rest}");
        }
    }
    codec
}

/// The RFC 6381 codecs of an initialization segment's tracks, comma
/// separated as `@codecs` takes them (ISO/IEC 23009-1 §5.3.7.2), or `None`
/// when it cannot be read or names none.
pub(crate) fn init_codecs(init: &[u8], limits: isobmff::Limits) -> Option<String> {
    let info = crate::client::demux::init_info(init, limits).ok()?;
    let entries = sample_entry_types(init);
    let codecs: Vec<String> = info
        .specs
        .iter()
        .enumerate()
        .filter_map(|(index, spec)| {
            let codec = transmux::dash::rfc6381_track_codec_string(spec).ok()?;
            Some(with_entry_type(codec, entries.get(index)))
        })
        .collect();
    (!codecs.is_empty()).then(|| codecs.join(","))
}

/// Whether an upload under `session` may follow a redirect to `target`: the
/// session's origin, an `https` upgrade of its host, or an origin in
/// `allowed`; never plain `http` from `https` (§5.2 item 1, §5.3 item 6).
pub(crate) fn may_redirect_to(session: &Url, target: &Url, allowed: &[url::Origin]) -> bool {
    let downgrade = session.scheme() == SECURE_SCHEME && target.scheme() != SECURE_SCHEME;
    if downgrade || !matches!(target.scheme(), "http" | "https") {
        return false;
    }
    let origin = target.origin();
    let upgrade = target.scheme() == SECURE_SCHEME
        && target.host() == session.host()
        && target.port().is_none()
        && session.port().is_none();
    origin == session.origin() || upgrade || allowed.contains(&origin)
}

/// `location` resolved against `base` without any userinfo it carries: a
/// redirect never names the credentials a request is sent with.
pub(crate) fn redirect_target(base: &Url, location: &str) -> Option<Url> {
    let target = base.join(location).ok()?;
    broadcast_auth::strip_userinfo(&target).ok()
}

/// `duration` in whole seconds, rounded up: `EXT-X-TARGETDURATION` (RFC 8216
/// §4.3.3.1).
fn whole_seconds_up(duration: Duration) -> u32 {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() > 0));
    u32::try_from(seconds).unwrap_or_default()
}
