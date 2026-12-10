//! The Interface-2 ingest source: uploads a live HLS presentation of CMAF
//! segments to a receiving entity, one object at a time, in the order §7.3.4
//! sets, and answers each response as §5.3 and §7.1.3 direct.
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §5.1: every request carries the configured `User-Agent`.
//! - §5.2 item 1: objects go up with PUT.
//! - §5.2 item 8 and §7.1.3 item 2: a 403 is retried
//!   [`SenderLimits::client_error_retries`] times, after which the session
//!   stops; any other 4xx is retried as often and then given up.
//! - §5.3 item 1: each request is bounded by [`SenderTimings::request_timeout`].
//! - §5.3 item 6: a 30x is followed to its `Location`, at most
//!   [`SenderLimits::max_redirects`] times per object.
//! - §7.1.1 item 1: a segment that leaves the playlist window is deleted
//!   after the [`DeletePolicy`] delay.
//! - §7.1.2 items 1, 3, 5-7 and Table 6: every object has a unique name under
//!   the configured session URL, ending in a number that grows with each
//!   object, with its Table 6 extension and media type; initialization
//!   segments end in `.init`.
//! - §7.1.3 item 1: after a timeout, an abort or a 5xx, a playlist is
//!   retried and a segment is retried until its duration has passed since
//!   its first attempt; a segment given up is left out of the playlist, the
//!   next segment carries `EXT-X-DISCONTINUITY`, and the missed segment is
//!   uploaded again at a lower priority (its playlist entry is not restored:
//!   the §7.1.3 note warns clients may not accept a changed past).
//! - §7.3.4: the segment, then the playlist naming it, and the next segment
//!   only after that.
//!
//! The engine is sans-IO: the host takes each [`OutboundRequest`] from
//! [`Sender::poll`], performs it, and hands the outcome to
//! [`Sender::on_response`] or [`Sender::on_failure`].

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_core::impl_spec_display;
use broadcast_core::stage::Instant;
use broadcast_hls::{DecimalSeconds, MapTag, MediaPlaylist, MediaSegment, MediaSequence};
use bytes::Bytes;
use http::{Method, StatusCode};
use url::Url;

use super::object::{MIME_ISO_SEGMENT, MIME_M3U8, MIME_VIDEO_MP4};

/// Every profile: the request bound of §5.3 item 1, "in the order of a
/// segment duration (e.g., 1-6 seconds)", at the top of that range.
const SENDER_REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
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

/// The sender's timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderTimings {
    /// How long one request may take before the host abandons it (§5.3
    /// item 1).
    pub request_timeout: Duration,
    /// The wait before an object is sent again.
    pub retry_interval: Duration,
}

impl SenderTimings {
    /// The one preset: the §5.3 item 1 range, the same on every profile.
    #[must_use]
    pub const fn dashif_ingest() -> Self {
        Self {
            request_timeout: SENDER_REQUEST_TIMEOUT,
            retry_interval: SENDER_RETRY_INTERVAL,
        }
    }

    /// Replace [`Self::request_timeout`].
    #[must_use]
    pub const fn with_request_timeout(mut self, request_timeout: Duration) -> Self {
        self.request_timeout = request_timeout;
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
        }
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

/// Whether, and when, a segment that left the playlist window is deleted
/// from the receiving entity (§7.1.1 item 1: "SHOULD", the wait
/// configurable).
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
    /// `http`/`https` URL ending in `/`.
    #[error("session URL must be an http(s) URL ending in '/'")]
    InvalidSessionUrl,
    /// The playlist name is empty or holds a `/`.
    #[error("playlist name must be one non-empty path segment")]
    InvalidPlaylistName,
    /// The playlist window is empty.
    #[error("the playlist window must hold at least one segment")]
    EmptyWindow,
}

/// An ingest source's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderConfig {
    session_url: Url,
    playlist_name: String,
    user_agent: String,
    timings: SenderTimings,
    limits: SenderLimits,
    delete: DeletePolicy,
}

impl SenderConfig {
    /// Upload under `session_url`, a directory URL (ending in `/`) unique to
    /// this live stream session (§7.1.2 items 1 and 3: one way is the
    /// session's start time in the path), with the media playlist named
    /// `<playlist_name>.m3u8`, every request carrying `user_agent` (§5.1).
    ///
    /// # Errors
    /// [`SenderConfigError`] for a session URL that is not an `http(s)`
    /// directory URL, a playlist name that is not one path segment, or an
    /// empty window.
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
        Ok(Self {
            session_url,
            playlist_name: playlist_name.to_owned(),
            user_agent: user_agent.to_owned(),
            timings,
            limits,
            delete,
        })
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

    /// The session URL objects are named under.
    #[must_use]
    pub fn session_url(&self) -> &Url {
        &self.session_url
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
    /// The request's sequence number in this session.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

/// One HTTP request for the host to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutboundRequest {
    /// Echo this with the outcome.
    pub id: RequestId,
    /// PUT for an upload, DELETE for a removal.
    pub method: Method,
    /// Where to send it.
    pub url: Url,
    /// The `Content-Type` (Table 6), for an upload.
    pub content_type: Option<&'static str>,
    /// The `User-Agent` (§5.1).
    pub user_agent: String,
    /// The body; empty for a DELETE.
    pub body: Bytes,
    /// Abandon the request at this instant and report
    /// [`TransportFailure::Timeout`]; `None` when the instant is past the
    /// clock's range.
    pub deadline: Option<Instant>,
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
    /// A segment's duration passed without a successful upload (§7.1.3
    /// item 1b).
    Expired,
    /// More objects waited than [`SenderLimits::max_queued`].
    QueueFull,
    /// More redirects than [`SenderLimits::max_redirects`].
    TooManyRedirects,
    /// A playlist that failed while a segment waited behind it: the
    /// playlist that follows that segment replaces it (§7.3.4).
    Superseded,
}

/// What the sender reports.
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
    /// The session stopped: a 403 outlasted its retries (§5.2 item 8).
    /// Nothing further is sent.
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
    url: Url,
    body: Bytes,
    content_type: Option<&'static str>,
    not_before: Instant,
    give_up_at: Option<Instant>,
    client_errors: u32,
    redirects: u32,
}

#[derive(Debug, Clone)]
struct WindowEntry {
    name: String,
    duration: Duration,
    discontinuous: bool,
    map: String,
}

#[derive(Debug, Clone)]
struct InFlight {
    id: RequestId,
    pending: Pending,
}

#[derive(Debug, Clone)]
struct HeldSegment {
    index: u64,
    duration: Duration,
    discontinuous: bool,
    map: String,
}

/// The ingest source of one live stream session.
#[derive(Debug, Clone)]
pub struct Sender {
    config: SenderConfig,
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
        Self {
            config,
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

    /// Whether a 403 stopped the session.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    fn object_url(&mut self, stem: &str, extension: &str) -> Url {
        let number = self.next_object;
        self.next_object += 1;
        let name = format!("{stem}-{number}.{extension}");
        self.join(&name)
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
        url: Url,
        body: Bytes,
        content_type: &'static str,
        now: Instant,
    ) -> Pending {
        Pending {
            job,
            url,
            body,
            content_type: Some(content_type),
            not_before: now,
            give_up_at: None,
            client_errors: 0,
            redirects: 0,
        }
    }

    /// A new initialization segment: it goes up before any segment that
    /// follows it, named `init-<n>.init`.
    pub fn on_init(&mut self, bytes: Bytes, now: Instant) {
        if self.stopped {
            return;
        }
        let url = self.object_url("init", INIT_EXTENSION);
        self.current_map = Some(url.to_string());
        let pending = self.pending(Job::Init, url, bytes, MIME_VIDEO_MP4, now);
        self.enqueue(pending);
    }

    /// A finished segment: it goes up as `segment-<n>.m4s`, followed by the
    /// playlist that lists it (§7.3.4).
    pub fn on_segment(&mut self, segment: OutgoingSegment, now: Instant) {
        if self.stopped {
            return;
        }
        let url = self.object_url("segment", SEGMENT_EXTENSION);
        let index = self.next_object;
        let map = self.current_map.clone().unwrap_or_default();
        self.held.push(HeldSegment {
            index,
            duration: segment.duration,
            discontinuous: segment.discontinuous,
            map,
        });
        let pending = self.pending(
            Job::Segment { index },
            url,
            segment.bytes,
            MIME_ISO_SEGMENT,
            now,
        );
        self.enqueue(pending);
    }

    /// The stream ended: the playlist goes up once more with
    /// `EXT-X-ENDLIST`.
    pub fn on_end(&mut self, now: Instant) {
        if self.stopped {
            return;
        }
        self.ended = true;
        self.queue_playlist(now);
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

    fn queue_playlist(&mut self, now: Instant) {
        self.queue.retain(|p| p.job != Job::Playlist);
        let url = self.playlist_url();
        let body = Bytes::from(self.render_playlist().into_bytes());
        let pending = self.pending(Job::Playlist, url, body, MIME_M3U8, now);
        self.queue.push_back(pending);
    }

    fn playlist_url(&self) -> Url {
        self.join(&format!(
            "{}.{PLAYLIST_EXTENSION}",
            self.config.playlist_name
        ))
    }

    /// The media playlist over the uploaded window (RFC 8216 §4.3).
    #[must_use]
    pub fn render_playlist(&self) -> String {
        let mut playlist = MediaPlaylist {
            msn: MediaSequence::new(self.media_sequence),
            discontinuity_sequence: self.discontinuity_sequence,
            endlist: self.ended && self.held.is_empty(),
            ..MediaPlaylist::default()
        };
        let mut longest = Duration::ZERO;
        for entry in &self.window {
            longest = longest.max(entry.duration);
            let map = (!entry.map.is_empty()).then(|| MapTag {
                uri: self.relative(&entry.map),
                ..MapTag::default()
            });
            playlist.segments.push(MediaSegment {
                uri: entry.name.clone(),
                duration: DecimalSeconds::from_duration(entry.duration),
                discontinuous: entry.discontinuous,
                map,
                ..MediaSegment::default()
            });
        }
        playlist.target_duration = whole_seconds_up(longest);
        playlist.to_m3u8().unwrap_or_default()
    }

    fn relative(&self, absolute: &str) -> String {
        absolute
            .strip_prefix(self.config.session_url.as_str())
            .unwrap_or(absolute)
            .to_owned()
    }

    /// The next request to perform, when one is due and none is in flight.
    pub fn poll(&mut self, now: Instant) -> Option<OutboundRequest> {
        if self.stopped || self.in_flight.is_some() {
            return None;
        }
        self.expire_front(now);
        let pending = if self.queue.front().is_some_and(|p| p.not_before <= now) {
            self.queue.pop_front()
        } else if self.queue.is_empty() {
            self.take_low_priority(now)
        } else {
            None
        }?;
        let id = RequestId(self.next_request);
        self.next_request += 1;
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
            body: pending.body.clone(),
            deadline: now.checked_add(self.config.timings.request_timeout),
        };
        let mut pending = pending;
        if let Job::Segment { .. } = pending.job
            && pending.give_up_at.is_none()
        {
            pending.give_up_at = self
                .held_duration(&pending)
                .and_then(|d| now.checked_add(d));
        }
        self.in_flight = Some(InFlight { id, pending });
        Some(request)
    }

    fn held_duration(&self, pending: &Pending) -> Option<Duration> {
        let Job::Segment { index } = pending.job else {
            return None;
        };
        self.held
            .iter()
            .find(|h| h.index == index)
            .map(|h| h.duration)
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
                url,
                body: Bytes::new(),
                content_type: None,
                not_before: now,
                give_up_at: None,
                client_errors: 0,
                redirects: 0,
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

    /// The response to request `id`: its status and, for a 30x, its
    /// `Location`.
    pub fn on_response(
        &mut self,
        id: RequestId,
        status: StatusCode,
        location: Option<&str>,
        now: Instant,
    ) {
        let Some(mut pending) = self.take_in_flight(id) else {
            return;
        };
        if status.is_success() {
            self.complete(pending, now);
        } else if status.is_redirection() {
            let target = location.and_then(|l| pending.url.join(l).ok());
            match target {
                Some(url) if pending.redirects < self.config.limits.max_redirects => {
                    pending.redirects += 1;
                    pending.url = url;
                    pending.not_before = now;
                    self.requeue(pending);
                }
                _ => self.fail(pending, GiveUpCause::TooManyRedirects),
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
            Job::Segment { .. } if pending.give_up_at.is_some_and(|at| at <= now) => {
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
        pending.not_before = now
            .checked_add(self.config.timings.retry_interval)
            .unwrap_or(now);
        if pending.job == Job::Late {
            self.retry_late(pending, now);
        } else {
            self.requeue(pending);
        }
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
        if let Job::Segment { index } = pending.job {
            self.held.retain(|h| h.index != index);
            self.break_pending = true;
            let mut late = pending.clone();
            late.job = Job::Late;
            late.give_up_at = None;
            late.client_errors = 0;
            late.redirects = 0;
            self.backlog.push_back(late);
            while self.backlog.len() > self.config.limits.max_backlog {
                if let Some(dropped) = self.backlog.pop_front() {
                    self.events
                        .push_back(SenderEvent::BacklogDropped { url: dropped.url });
                }
            }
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
                        name: self.relative(pending.url.as_str()),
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
                self.queue_playlist_after_segment(now);
            }
            Job::Playlist => self.events.push_back(SenderEvent::Uploaded {
                kind: ObjectKind::Playlist,
                url: pending.url,
            }),
            Job::Delete => self
                .events
                .push_back(SenderEvent::Deleted { url: pending.url }),
            Job::Late => self
                .events
                .push_back(SenderEvent::LateUploaded { url: pending.url }),
        }
    }

    fn queue_playlist_after_segment(&mut self, now: Instant) {
        self.queue.retain(|p| p.job != Job::Playlist);
        let url = self.playlist_url();
        let body = Bytes::from(self.render_playlist().into_bytes());
        let pending = self.pending(Job::Playlist, url, body, MIME_M3U8, now);
        self.queue.push_front(pending);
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
            if let DeletePolicy::After(wait) = self.config.delete
                && let Some(due) = now.checked_add(wait)
            {
                let url = self.join(&left.name);
                self.deletes.push_back((due, url));
            }
        }
    }

    /// The next event, oldest first.
    pub fn next_event(&mut self) -> Option<SenderEvent> {
        self.events.pop_front()
    }
}

/// `duration` in whole seconds, rounded up: `EXT-X-TARGETDURATION` (RFC 8216
/// §4.3.3.1).
fn whole_seconds_up(duration: Duration) -> u32 {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() > 0));
    u32::try_from(seconds).unwrap_or_default()
}
