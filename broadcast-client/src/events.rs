//! Action, event, status and configuration types.

use alloc::string::String;
use alloc::vec::Vec;

use core::time::Duration;
use http::StatusCode;
use url::Url;

use broadcast_auth::Scheme as AuthScheme;
use broadcast_core::stage::Instant;
use broadcast_net::backoff::BackoffSteps;
use broadcast_net::timeouts::Timeouts;

use transmux::{DisplayInfo, JoinDecision, Sample, TrackSpec};

use broadcast_core::ids::TrackId;

use alloc::sync::Arc;

use crate::ConnId;
use dash_runtime::client::config::DashConfig;
use dash_runtime::timing::clock::ClockSource;

/// Source kind for [`Config`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Auto-detect from the URL: a `udp://` URL is UDP, an `rtp://` URL is RTP, an `rtsp://` or
    /// `rtsps://` URL is RTSP, an `rtmp://` or `rtmps://` URL is RTMP, an `srt://` URL is SRT, a
    /// `.m3u8`/`.m3u` path is HLS, a `.mpd` path (ASCII case-insensitive) is DASH, a path whose
    /// last segment is `Manifest` (ASCII case-insensitive) is Smooth Streaming, anything else
    /// TS-over-HTTP.
    Auto,
    /// TS-over-HTTP.
    TsHttp,
    /// HLS (M3U8) on `hls-runtime`.
    Hls,
    /// MPEG-DASH (MPD) on `dash-runtime`, static and dynamic presentations.
    Dash,
    /// RTSP with RTP interleaved over the RTSP TCP connection (`rtsp://` and `rtsps://`): version 1.0, or 2.0
    /// with the feature `rtsp2` and `Config::rtsp_version`.
    Rtsp,
    /// MPEG-TS in plain UDP datagrams (`udp://`), unicast or multicast.
    Udp,
    /// MPEG-TS in RTP (RFC 3551 payload type 33) datagrams (`rtp://`), unicast or multicast.
    Rtp,
    /// MPEG-TS over SRT as the caller (`srt://host:port`), on `srt-runtime`.
    Srt,
    /// Microsoft Smooth Streaming (MS-SSTR) pull of a client manifest, static and live.
    Smooth,
    /// RTMP play (`rtmp://` and `rtmps://`) on `rtmp-runtime`'s client.
    Rtmp,
}

impl SourceKind {
    /// Spec label for this kind.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::TsHttp => "ts-http",
            Self::Hls => "hls",
            Self::Dash => "dash",
            Self::Rtsp => "rtsp",
            Self::Udp => "udp",
            Self::Rtp => "rtp",
            Self::Srt => "srt",
            Self::Smooth => "smooth",
            Self::Rtmp => "rtmp",
        }
    }
}

broadcast_core::impl_spec_display!(SourceKind);

/// The kind of a PMT-declared elementary stream a start gate waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum StreamKind {
    /// A video stream.
    Video,
    /// An audio stream.
    Audio,
}

impl StreamKind {
    /// Stable label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }
}
broadcast_core::impl_spec_display!(StreamKind);

/// The live TS-over-HTTP track hold: whether the session waits for every declared stream to
/// resolve before it announces the track set, and for how long.
///
/// Both choices are the caller's: [`Self::Off`] announces each stream as it resolves, and
/// [`Self::Bounded`] holds the announcement until the set is complete or either bound is reached.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TracksHold {
    /// No hold: tracks are announced as each stream resolves.
    Off,
    /// Hold the announcement until every stream resolves or a bound is reached.
    Bounded {
        /// Most media time held (the largest per-track pts span), at least one microsecond.
        max_media: Duration,
        /// Longest the hold may last on the caller's clock, at least one microsecond.
        max_wall: Duration,
    },
}

impl TracksHold {
    /// Spec label for this choice.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bounded { .. } => "bounded",
        }
    }
}

broadcast_core::impl_spec_display!(TracksHold);

/// Read-ahead limit for every pull source: how far media may run ahead of the
/// player's reported position before the session stops pulling it.
///
/// The library chooses no numbers: the host states [`Self::Unlimited`] or sets a bound with
/// [`Self::time`], [`Self::bytes`] or [`Self::time_and_bytes`]
/// ([`crate::TsHttpConfig::with_read_ahead`]). `time`
/// measures the latest delivered presentation time minus the playback position;
/// `bytes` measures the media the player has not passed yet, segments still
/// arriving included; answers, playlists and the like are no media. The gate
/// closes once either bound is reached and reopens once both fall under half of
/// it. The byte bound never holds a reader whose player has nothing left to play:
/// it was given nothing yet, has passed everything, or stands still at the end of
/// it. Only audio and video are measured: samples of a data or subtitle track count
/// with the next audio or video sample, and a stream of nothing else is not paced.
///
/// What the gate closes differs by source: TS-over-HTTP and RTSP over
/// interleaved TCP emit [`Action::PauseRead`] for the connection the media
/// arrives on, so the host stops reading its socket; HLS, DASH and Smooth stop
/// scheduling the next segment or fragment request, and a request already in
/// flight completes. UDP, RTP, SRT and RTMP are not paced.
///
/// [`Self::Unlimited`] means the session never paces a source: memory is then
/// bounded only by the host's own buffering.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ReadAhead {
    /// No cap: the session never paces a source.
    Unlimited,
    /// Stop pulling once media ahead of the playback position reaches either
    /// bound; at least one must be set.
    Limit {
        /// Media-time bound.
        time: Option<Duration>,
        /// Accepted-byte bound.
        bytes: Option<u64>,
    },
}

impl ReadAhead {
    /// A media-time bound only.
    #[must_use]
    pub const fn time(time: Duration) -> Self {
        Self::Limit {
            time: Some(time),
            bytes: None,
        }
    }

    /// An accepted-byte bound only.
    #[must_use]
    pub const fn bytes(bytes: u64) -> Self {
        Self::Limit {
            time: None,
            bytes: Some(bytes),
        }
    }

    /// Both bounds; the earlier one pauses.
    #[must_use]
    pub const fn time_and_bytes(time: Duration, bytes: u64) -> Self {
        Self::Limit {
            time: Some(time),
            bytes: Some(bytes),
        }
    }

    /// Spec label for this limit.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unlimited => "unlimited",
            Self::Limit {
                time: Some(_),
                bytes: None,
            } => "time",
            Self::Limit {
                time: None,
                bytes: Some(_),
            } => "bytes",
            Self::Limit {
                time: Some(_),
                bytes: Some(_),
            } => "time-and-bytes",
            Self::Limit {
                time: None,
                bytes: None,
            } => "invalid",
        }
    }

    pub(crate) fn bounds(self) -> (Option<Duration>, Option<u64>) {
        match self {
            Self::Unlimited => (None, None),
            Self::Limit { time, bytes } => (time, bytes),
        }
    }
}

broadcast_core::impl_spec_display!(ReadAhead);

use transmux::AvSync;

/// Status values carried by [`Event::Status`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Connection being established.
    Establishing,
    /// Live playback.
    Live,
    /// Stalled for `stalled`.
    Stalled {
        /// How long the stall has lasted.
        stalled: Duration,
    },
    /// Reconnecting. `attempt` is the number of consecutive failed attempts; `0` announces the
    /// reconnect of a connection that had played (a finished stream, a stall reconnect, a close
    /// by the server), after which [`Status::Establishing`] and [`Status::Live`] follow with the
    /// first sample. A caller-initiated [`crate::Session::reconnect`] reports no
    /// `Reconnecting`.
    Reconnecting {
        /// Consecutive failed attempts, `0` for a reconnect after a played connection.
        attempt: u32,
    },
    /// Not found.
    NotFound,
    /// Waiting for credentials.
    WaitingForCredentials,
    /// Waiting for a declared track to resolve before the first `Start`.
    AwaitingTracks,
    /// The demuxer refused a sample whose timing cannot be represented (a PTS
    /// with no DTS). The stream is otherwise intact; that sample is dropped.
    /// The reason is carried as its message: [`Status`] is a flat state value
    /// (historically `Copy`), not a place to carry a nested error tree.
    DemuxError {
        /// The demuxer's message.
        reason: String,
    },
    /// Ended.
    Ended,
    /// A media-class request of a segment-pull source received no response head and no body
    /// byte for [`Config::segment_inactivity_timeout`]; the client closed it and will
    /// request it again on the retry schedule, a [`Status::Reconnecting`] follows.
    RequestStalled {
        /// How the new request will get the resource.
        resume: ResumeMode,
    },
}

impl Status {
    /// Spec label for this status.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Establishing => "establishing",
            Self::Live => "live",
            Self::Stalled { .. } => "stalled",
            Self::Reconnecting { .. } => "reconnecting",
            Self::NotFound => "not-found",
            Self::WaitingForCredentials => "waiting-for-credentials",
            Self::AwaitingTracks => "awaiting-tracks",
            Self::Ended => "ended",
            Self::RequestStalled { .. } => "request-stalled",
            Self::DemuxError { .. } => "demux-error",
        }
    }
}

broadcast_core::impl_spec_display!(Status);

/// How a request closed for inactivity is asked for again, carried by
/// [`Status::RequestStalled`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeMode {
    /// The retry sends `Range` and `If-Range` (RFC 9110 14.2, 13.1.5) for the bytes not yet
    /// received: the first response was a `200` or `206` with a strong validator and the
    /// received prefix is kept.
    Range,
    /// The retry asks for the whole resource and the received prefix is dropped.
    Full,
}

impl ResumeMode {
    /// Spec label for this mode.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Range => "range",
            Self::Full => "full",
        }
    }
}

broadcast_core::impl_spec_display!(ResumeMode);

/// Why a [`BufferEvent::Pause`] was emitted.
///
/// Maps from `buffering_runtime::Reason` (see that crate's controller semantics); `Startup` and any
/// reason not named here fall back to [`PauseReason::NoData`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    /// Lead exhausted and no chunk for `nodata_after_us` (or the source ended/down).
    NoData,
    /// Lead exhausted while chunks were still arriving.
    DataArriving,
    /// Baseline reset (jitter-detected media-time jump beyond `discontinuity_us`, or a caller
    /// hint); pauses regardless of lead.
    Discontinuity,
    /// Voluntary re-prime.
    Reprime,
}

impl PauseReason {
    /// Spec label for this reason.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoData => "no data",
            Self::DataArriving => "data arriving",
            Self::Discontinuity => "discontinuity",
            Self::Reprime => "reprime",
        }
    }
}

broadcast_core::impl_spec_display!(PauseReason);

/// Buffer event mapped from `buffering_runtime::Event`.
///
/// Positions are in the player's sample-time domain: the presentation time stamp of a sample
/// converted to 27 MHz ticks, so `Start.at_27mhz` and `Resume.at_27mhz` are the 27 MHz clock the
/// player must set before it plays (its position in `Session::on_playback_position` is a
/// `Clock27` on the same clock). A timeline whose first kept sample has a negative time stamp (a jump whose
/// unrolled timestamps go below zero) cannot be expressed in `u64`: its positions are measured from
/// that first kept sample, so `0` is that sample. Live TS-over-HTTP decides `Start` inside
/// `Session::on_playback_position`: a host that never calls it gets no buffer event, and one that
/// calls it less often than every display tick gets `Start` later, not never; a demuxer-level
/// discontinuity (PCR discontinuity flag, re-anchor) is invisible to the host except through
/// these events, whose `at_27mhz` may then jump.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BufferEvent {
    /// Start playback.
    Start {
        /// Media position 27 MHz.
        at_27mhz: u64,
    },
    /// Pause playback.
    Pause {
        /// Hold position 27 MHz.
        hold_at_27mhz: u64,
        /// Why the controller paused.
        reason: PauseReason,
        /// Starving track.
        starving_track: Option<u32>,
    },
    /// Resume playback.
    Resume {
        /// Media position 27 MHz.
        at_27mhz: u64,
    },
}

impl BufferEvent {
    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::Pause { .. } => "pause",
            Self::Resume { .. } => "resume",
        }
    }
}

broadcast_core::impl_spec_display!(BufferEvent);

/// Snapshot of buffering-controller statistics exposed by [`crate::Session::buffer_stats`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BufferStats {
    /// Underrun pauses (not first fill, discontinuities or re-primes).
    pub stalls: u32,
    /// Voluntary re-primes.
    pub reprimes: u32,
    /// Baseline resets.
    pub discontinuities: u32,
    /// Longest pause (Pause to Resume).
    pub longest_freeze: Duration,
}

/// Why a session reported [`Event::Error`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// The stream is encrypted in a way this client does not decrypt: SAMPLE-AES, another
    /// non-AES-128 method, a non-`identity` `KEYFORMAT` (FairPlay, Widevine, ...), an encrypted
    /// `EXT-X-MAP`, encrypted I-frames-only segments, or an `EXT-X-KEY` without a `URI`. `method`
    /// is the `METHOD` value, or the `KEYFORMAT` value for an unsupported key format; for a
    /// CENC/CBCS-protected track inside fragmented MP4 (this client decrypts AES-128 segments
    /// only, never sample encryption) it is the track's encrypted sample entry (`encv`, `enca`),
    /// reported once per track id as a non-fatal error, and fatal once no track is left to play.
    UnsupportedEncryption {
        /// The `METHOD` (or unsupported `KEYFORMAT`) value.
        method: String,
    },
    /// A key request failed with a non-authentication status, a transport error, a timeout, or
    /// an oversized body. 401/407/403 on a key request surface as `AuthRequired`/`AuthRejected`/
    /// `Forbidden` instead.
    KeyFetchFailed {
        /// The HTTP status, `None` for a transport error, timeout or oversized body.
        status: Option<StatusCode>,
    },
    /// A Media Initialization Section (`EXT-X-MAP`) fetch failed with a non-authentication
    /// status, a transport error, a timeout, or an oversized body. The fetch is
    /// retried with backoff; [`Config::max_key_failures`] consecutive failures (no decoded
    /// samples in between) make one fatal error of this kind. Unlike a key request, a `403`
    /// counts too (it is also reported as [`Event::Forbidden`]).
    InitFetchFailed {
        /// The HTTP status, `None` for a transport error, timeout or oversized body.
        status: Option<StatusCode>,
    },
    /// A Media Initialization Section (`EXT-X-MAP`) arrived with a success status but holds no
    /// complete `moov` box. Retried and counted exactly like [`ErrorKind::InitFetchFailed`]:
    /// [`Config::max_key_failures`] consecutive failures (no decoded samples in between) make one
    /// fatal error of this kind.
    InitDecodeFailed,
    /// An HLS media segment (or part) could not be obtained: the origin answered with a non-success
    /// status, a transport error or a timeout, an oversized body, or a `200` whose body is not
    /// media for its container (an HTML error page, random bytes, an empty body, a fragment
    /// without its `mdat`). Each failure is retried on the backoff schedule;
    /// [`Config::max_segment_failures`] consecutive failures of the same segment end it: a
    /// VOD playlist (`EXT-X-ENDLIST`) with one fatal error of this kind, a live one with one
    /// non-fatal error of this kind followed by [`Event::Discontinuity`] and playback continuing
    /// with the next segment.
    SegmentFetchFailed {
        /// The HTTP status of the last failure, `None` for a transport error, timeout, oversized
        /// body or a `2xx` body that is not media.
        status: Option<StatusCode>,
    },
    /// The HLS Media Playlist could not be reloaded: the origin answered with a non-success
    /// status, a transport error, a timeout, an oversized body or a playlist the client could
    /// not accept. Each failure is retried on the backoff schedule;
    /// [`ClientBounds::max_playlist_failures`](hls_runtime::client::ClientBounds::max_playlist_failures)
    /// consecutive failures end the session with one fatal error of this kind.
    PlaylistFetchFailed {
        /// The HTTP status of the last failure, `None` for a transport error, timeout, oversized
        /// body or a `2xx` body that is not a playlist.
        status: Option<StatusCode>,
    },
    /// The key response was not a valid 16-byte AES-128 key.
    BadKey,
    /// A segment did not decrypt (bad padding or length), typically because the key is wrong.
    DecryptFailed,
    /// The stream uses a codec the client cannot handle. Defined for players; not emitted by the
    /// BC-3 sources yet.
    UnsupportedCodec {
        /// The codec's four-character code.
        fourcc: String,
    },
    /// The main HLS playlist carries a track whose id is at or above
    /// [`AUDIO_TRACK_ID_OFFSET`], the range reserved for separate audio renditions. That track
    /// and its samples are dropped (reported once per session); the other tracks play.
    TrackIdReserved {
        /// The first offending track id.
        track_id: TrackId,
    },
    /// An HLS track was left out. For a TS segment: an elementary stream that cannot be carried
    /// in the fragmented MP4 the HLS source produces (opaque data such as SCTE-35, ID3 or
    /// private PES, or a subtitle without a sample entry). For an fMP4 init: a track whose
    /// sample entry the demuxer cannot model (an unrecognised codec; an encrypted one is
    /// [`ErrorKind::UnsupportedEncryption`]). Reported once per track per source; the other
    /// tracks play, and a stream with no playable track ends fatally after these reports.
    TrackDropped {
        /// The dropped track's id (remapped for an audio rendition); `TrackId::new(0)` for a
        /// track the fMP4 demuxer could not name. For RTSP it is not the id of an announced track:
        /// it is the 1-based position of the dropped `m=` line among all media lines of the
        /// DESCRIBE SDP, whatever the other lines are.
        track_id: TrackId,
        /// The PMT `stream_type` (ISO/IEC 13818-1 Table 2-34) when the track is opaque TS data.
        stream_type: Option<u8>,
        /// The fMP4 sample entry's four-character code (`None` for a TS stream).
        fourcc: Option<String>,
    },
    /// The HLS media is not in the container layout this client plays. `reason` is
    /// `non_fragmented_mp4` (a progressive MP4 served as init and segment — HLS fMP4 carries
    /// `moof`/`mdat` fragments; fatal, reported at the first segment) or `damaged_fragment` (a
    /// `moof` the demuxer had to skip: unparsable, or its sample data offset points outside its
    /// own segment, as with an absolute `tfhd` base-data-offset — CMAF uses
    /// default-base-is-moof — so that fragment's samples are lost; non-fatal, reported once per
    /// session).
    UnsupportedContainer {
        /// The stable reason token.
        reason: &'static str,
    },
    /// A response body outgrew the cap `field` names (`max_manifest_bytes` or
    /// `max_segment_bytes`), so the request was closed and retried. Reported once per field and
    /// session, non-fatal: the retry meets the same cap unless the origin's response shrinks, so
    /// a host that sees this should raise the cap.
    BodyTooLarge {
        /// The [`Config`] field whose cap was exceeded.
        field: &'static str,
    },
    /// An HTTP pull asked for `Accept-Encoding: identity` and the server answered with another
    /// `Content-Encoding` and a body that really is in it (a gzip or zstd header, or bytes that
    /// do not begin like a playlist, manifest or media): the answer is refused whole, never read
    /// as media, a playlist or a manifest, and the request is retried like any other server
    /// fault. Reported once per run of such answers, non-fatal; the session goes on when the
    /// server stops compressing. A body that begins like what was asked for is read as it is,
    /// whatever the header says (the host decoded it); if it then fails to parse, this error
    /// precedes the parse failure and names the declared coding.
    ContentEncoding {
        /// The first coding other than `identity`, lower-case (`gzip` for `x-gzip`).
        encoding: String,
    },
    /// [`crate::Session::set_rendered_tracks`] named a track id that no [`Event::Tracks`] has
    /// announced. The id is ignored until an announcement names it (then it takes effect), and
    /// reported once per declaration. A declaration none of whose ids is announced renders the
    /// default set meanwhile.
    UnknownRenderedTrack {
        /// The declared id.
        track_id: TrackId,
    },
    /// An MPD could not be read as XML or broke a size or structure bound (`reason` is a stable
    /// token). Non-fatal and reported once per kind until a good MPD arrives; the session keeps
    /// the last good MPD and retries. After [`Config::max_key_failures`] consecutive bad MPDs
    /// with no good one between, one fatal error of this kind follows.
    MpdParse {
        /// The stable reason token.
        reason: &'static str,
    },
    /// An HLS playlist exceeded a `broadcast_hls::limits` bound (`reason` is a
    /// stable token; [`Config::hls_limits`]). The same response always exceeds
    /// it, so this is fatal at once and never retried.
    PlaylistParse {
        /// The stable reason token.
        reason: &'static str,
    },
    /// An MPD parsed but cannot be played: no Period, no playable AdaptationSet, or an
    /// essential descriptor group none of whose members is understood. Fatal when nothing is
    /// left to play.
    MpdInvalid {
        /// The stable reason token.
        reason: &'static str,
    },
    /// The MPD addresses media in a way this client does not implement: `presentation_type_list`,
    /// `data_url`, `open_ended_range`, `hierarchical_sidx` or `cross_origin` (a URL whose origin
    /// differs from the MPD's while [`DashConfig::cross_origin_urls`] is `false`). The affected
    /// Representation is dropped; fatal only when no Representation is left.
    UnsupportedAddressing {
        /// The stable reason token.
        reason: &'static str,
    },
    /// A feature the stream uses and this client ignores: `preselection`, `xlink`, `mpd_patch`,
    /// `segment_sequence`, `event_stream` or `low_latency`. Non-fatal, reported once per feature
    /// and session; playback continues without it.
    UnsupportedFeature {
        /// The stable feature token.
        feature: &'static str,
    },
    /// A live session fell behind the availability window: the segments it needed are no longer
    /// served, so it skipped ahead (an [`Event::Discontinuity`] follows). Non-fatal, reported
    /// once per run of consecutive occurrences.
    LiveEdgeLost,
    /// A dynamic MPD needs a UTC clock and there is none: no usable `UTCTiming`, no response
    /// `Date` header, and the host never called [`crate::Session::set_wall_clock`]. Fatal.
    ClockUnavailable,
    /// A PMT-declared stream never resolved to a track before the start-gate wait expired, so
    /// the first `Start` went ahead without it. Non-fatal: the stream may still arrive later.
    PendingTrackUnresolved {
        /// The kind of stream that never resolved.
        kind: StreamKind,
    },
    /// The SRT peer refused the handshake. Non-fatal: the connect-failure backoff follows and
    /// the next attempt may succeed (a listener that is restarting, a stream id that is not
    /// published yet); a wrong passphrase will be refused again every time.
    SrtRejected {
        /// The peer's reason (`name()` of the draft's rejection reason, e.g. `bad-secret`).
        reason: &'static str,
    },
    /// The SRT handshake did not finish inside `SrtCallerConfig::timeouts`'
    /// `handshake` bound. Non-fatal: the connect-failure backoff follows.
    SrtHandshakeTimeout,
    /// The SRT peer sent nothing, not even a keepalive, for
    /// `SrtCallerConfig::timeouts`' `read_idle` bound. Non-fatal: the link is
    /// dropped and rebuilt at once.
    SrtPeerIdle,
    /// An RTSP server answered DESCRIBE, SETUP or PLAY with a status the session cannot proceed
    /// on (other than the authentication, forbidden and DESCRIBE-not-found answers, which have
    /// their own events). Non-fatal: the session reconnects with backoff.
    RequestRefused {
        /// The refused request.
        method: RequestPhase,
        /// The status as the server sent it, for example `Service Unavailable`.
        status: String,
    },
    /// The session gave up after [`Config::ts_http`]'s `max_reconnect_attempts` failed attempts in
    /// a row with no media played in between, so a URL that accepts and then drops, or keeps
    /// answering `429`/`503`, cannot hold a connection slot forever. Fatal: no further request is
    /// attempted for this session. `None` (the default) retries forever.
    ReconnectAttemptsExhausted {
        /// The failed attempts that led here.
        attempts: u32,
    },
    /// A Smooth Streaming client manifest could not be read as XML, broke a size or structure
    /// bound or is not a manifest (`reason` is a stable token). Non-fatal and reported once per
    /// reason until a good manifest arrives; the session keeps the last good manifest and
    /// retries. After [`Config::max_key_failures`] consecutive bad manifests with no good one
    /// between, one fatal error of this kind follows.
    SmoothManifest {
        /// The stable reason token.
        reason: &'static str,
    },
    /// The RTMP server answered `connect`, `createStream` or `play` with an error status. Non-fatal:
    /// the connection is closed and the connect-failure backoff follows. `code` is the status code
    /// the server sent (`NetStream.Play.Failed`, `NetConnection.Connect.Rejected`, ...), stripped of
    /// control characters and capped at [`crate::TsHttpConfig::max_refused_reason_bytes`]. A missing stream
    /// (`NetStream.Play.StreamNotFound`) is [`Status::NotFound`] instead.
    RtmpStatus {
        /// The server's status code.
        code: String,
    },
    /// The recorded-buffering-input queue reached [`Config::max_recorded_buffer_inputs`] and
    /// inputs are being dropped (the count is [`crate::Session::dropped_buffer_inputs`]); a log
    /// with drops no longer replays faithfully. Non-fatal, reported once per session.
    BufferInputsDropped,
    /// The RTSP session could not be rebuilt for a reconnect because a bound in
    /// [`Config::rtsp_limits`] is zero.
    RtspLimitsInvalid,
    /// The session's damage policy refused a report: the session ended at it.
    /// The report itself was published as [`Event::Damage`] first, so the
    /// player has everything the policy stopped on.
    DamageRefused,
    /// An SDP media section names a codec the client plays, sent in an RTP mode it does not read, so
    /// its packets would come out wrong: H.265 with decoding order numbers or over several RTP
    /// streams (RFC 7798 §7.1). Fatal when the DESCRIBE leaves nothing else to play; otherwise
    /// non-fatal, right after the section's [`ErrorKind::TrackDropped`], and the other sections
    /// play.
    UnsupportedRtpMode {
        /// The 1-based position of the `m=` line among all media lines of the SDP, as in
        /// [`ErrorKind::TrackDropped`].
        track_id: TrackId,
        /// The mode the section states.
        mode: transmux::UnsupportedRtpMode,
    },
    /// The SDP of a `DESCRIBE` answer is longer than [`RtspLimits::max_sdp_bytes`](rtsp_runtime::RtspLimits::max_sdp_bytes)
    /// of [`Config::rtsp_limits`](crate::Config::rtsp_limits). Fatal and permanent: the server will say the same again.
    SdpTooLarge {
        /// The limit that was set.
        limit: usize,
        /// The length of the SDP.
        size: usize,
    },
    /// The policy is [`crate::rtsp_version::RtspVersionPolicy::Rtsp2Only`] and the server does not play RTSP 2.0: it
    /// answered the probe in `RTSP/1.x` or with 505 (fatal, the server has said so), or nothing
    /// answered it (not fatal, the reconnect rules apply).
    #[cfg(feature = "rtsp2")]
    RtspVersionUnavailable {
        /// What the probe found.
        reason: crate::rtsp_version::RtspVersionReason,
    },
    /// The RTSP 2.0 engine holds credentials it did not send, because the connection is not TLS
    /// and the server offers Basic only (RFC 7826 §19.1), or offers nothing they answer. Fatal.
    #[cfg(feature = "rtsp2")]
    RtspCredentialsWithheld {
        /// Why they were not sent.
        reason: crate::rtsp_version::RtspWithheld,
    },
    /// The RTSP 2.0 server redirected the session and the redirection took effect. The pull never
    /// follows it: [`crate::rtsp_version::RtspNotice::Redirect`] named the target. Fatal.
    #[cfg(feature = "rtsp2")]
    RtspRedirected,
}

/// The RTSP request an answer refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestPhase {
    /// `DESCRIBE`.
    Describe,
    /// `SETUP`.
    Setup,
    /// `PLAY`.
    Play,
}

impl RequestPhase {
    /// The RTSP method token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Describe => "DESCRIBE",
            Self::Setup => "SETUP",
            Self::Play => "PLAY",
        }
    }
}

broadcast_core::impl_spec_display!(RequestPhase);

/// Why a host that owns reconnection should end the current attempt, as the
/// session classifies an [`Event`]. The host maps a class to its own error and
/// its own retry decision; the class is the session's, never a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttemptFailure<'a> {
    /// The server asked for authentication the session has no credentials for.
    AuthRequired,
    /// A permission refusal (`403`) on a source whose session retries itself.
    Forbidden {
        /// The status.
        status: StatusCode,
    },
    /// An authentication rejection, or a refusal on a host-retried source.
    Refused {
        /// The status.
        status: StatusCode,
    },
    /// The resource does not exist.
    NotFound,
    /// An RTSP request was answered with a status the session cannot proceed on.
    RequestRefused {
        /// The refused request.
        phase: RequestPhase,
        /// The status as the server sent it.
        status: &'a str,
    },
    /// The link the session was reading from ended.
    ConnectionEnded {
        /// The error that ended it.
        kind: &'a ErrorKind,
    },
    /// A fetch the server answered `401` or `403`.
    FetchUnauthorised {
        /// The error carrying the refusal.
        kind: &'a ErrorKind,
    },
    /// Retrying cannot help: the content or its codec is wrong.
    Permanent {
        /// The error.
        kind: &'a ErrorKind,
    },
    /// The session gave up.
    Fatal {
        /// The error.
        kind: &'a ErrorKind,
    },
}

impl AttemptFailure<'_> {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::Forbidden { .. } => "forbidden",
            Self::Refused { .. } => "refused",
            Self::NotFound => "not_found",
            Self::RequestRefused { .. } => "request_refused",
            Self::ConnectionEnded { .. } => "connection_ended",
            Self::FetchUnauthorised { .. } => "fetch_unauthorised",
            Self::Permanent { .. } => "permanent",
            Self::Fatal { .. } => "fatal",
        }
    }
}

broadcast_core::impl_spec_display!(AttemptFailure<'_>);

impl Event {
    /// The class of failure this event reports to a host that owns reconnection, or `None` when
    /// the event is not a failure. `session_retries` is `true` for a source that retries each
    /// request itself (a segmented source), where a refused request or a not-found answer does
    /// not end the attempt.
    #[must_use]
    pub fn attempt_failure(&self, session_retries: bool) -> Option<AttemptFailure<'_>> {
        match self {
            Self::Status(Status::NotFound) if !session_retries => Some(AttemptFailure::NotFound),
            Self::Forbidden { status } if session_retries => {
                Some(AttemptFailure::Forbidden { status: *status })
            }
            Self::ServerRefused { status, .. } if !session_retries => {
                Some(AttemptFailure::Refused { status: *status })
            }
            Self::Forbidden { status } | Self::AuthRejected { status } => {
                Some(AttemptFailure::Refused { status: *status })
            }
            Self::AuthRequired { .. } => Some(AttemptFailure::AuthRequired),
            Self::Error {
                kind: ErrorKind::RequestRefused { method, status },
                fatal: false,
            } => Some(AttemptFailure::RequestRefused {
                phase: *method,
                status,
            }),
            Self::Error { kind, fatal: false } if kind.ends_connection() => {
                Some(AttemptFailure::ConnectionEnded { kind })
            }
            Self::Error { kind, fatal: false }
                if session_retries
                    && matches!(
                        kind.refusal_status(),
                        Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                    ) =>
            {
                Some(AttemptFailure::FetchUnauthorised { kind })
            }
            Self::Error { kind, fatal: false } if session_retries && kind.is_permanent() => {
                Some(AttemptFailure::Permanent { kind })
            }
            Self::Error { kind, fatal: true } => Some(AttemptFailure::Fatal { kind }),
            _ => None,
        }
    }
}

impl Event {
    /// A failure to read a playlist, manifest, init section or stream: what a body the session
    /// took for plain but that is really encoded ends in.
    pub(crate) fn is_unreadable_body(&self) -> bool {
        matches!(
            self,
            Self::Error {
                kind: ErrorKind::MpdParse { .. }
                    | ErrorKind::PlaylistParse { .. }
                    | ErrorKind::InitDecodeFailed
                    | ErrorKind::UnsupportedContainer { .. },
                ..
            } | Self::Status(Status::DemuxError { .. })
        )
    }
}

impl ErrorKind {
    /// `true` when the error ended the connection the session was reading from, so a host that
    /// owns reconnection (rather than letting the session rebuild the link) should treat the
    /// attempt as failed.
    #[must_use]
    pub fn ends_connection(&self) -> bool {
        matches!(
            self,
            Self::SrtRejected { .. }
                | Self::SrtHandshakeTimeout
                | Self::SrtPeerIdle
                | Self::RequestRefused { .. }
        )
    }

    /// The HTTP status behind a failed key, initialization-section or segment request, when the
    /// server sent one.
    #[must_use]
    pub fn refusal_status(&self) -> Option<StatusCode> {
        self.fetch_status()
    }

    /// Every HTTP status this error kind can carry, whichever fetch it ended.
    pub(crate) fn fetch_status(&self) -> Option<StatusCode> {
        match self {
            Self::KeyFetchFailed { status }
            | Self::InitFetchFailed { status }
            | Self::SegmentFetchFailed { status }
            | Self::PlaylistFetchFailed { status } => *status,
            _ => None,
        }
    }

    /// `true` when retrying cannot help because the content or its codec is wrong, not the
    /// network or a key server that may answer correctly later: a host that owns reconnection should fail the attempt at once.
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedEncryption { .. }
                | Self::InitDecodeFailed
                | Self::DecryptFailed
                | Self::UnsupportedCodec { .. }
                | Self::UnsupportedRtpMode { .. }
                | Self::SdpTooLarge { .. }
                | Self::TrackIdReserved { .. }
        )
    }

    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnsupportedEncryption { .. } => "unsupported_encryption",
            Self::KeyFetchFailed { .. } => "key_fetch_failed",
            Self::InitFetchFailed { .. } => "init_fetch_failed",
            Self::SegmentFetchFailed { .. } => "segment_fetch_failed",
            Self::PlaylistFetchFailed { .. } => "playlist_fetch_failed",
            Self::InitDecodeFailed => "init_decode_failed",
            Self::BadKey => "bad_key",
            Self::DecryptFailed => "decrypt_failed",
            Self::UnsupportedCodec { .. } => "unsupported_codec",
            Self::UnsupportedRtpMode { .. } => "unsupported_rtp_mode",
            Self::SdpTooLarge { .. } => "sdp_too_large",
            Self::TrackIdReserved { .. } => "track_id_reserved",
            Self::TrackDropped { .. } => "track_dropped",
            Self::UnknownRenderedTrack { .. } => "unknown_rendered_track",
            Self::UnsupportedContainer { .. } => "unsupported_container",
            Self::BodyTooLarge { .. } => "body_too_large",
            Self::ContentEncoding { .. } => "content_encoding",
            Self::MpdParse { .. } => "mpd_parse",
            Self::PlaylistParse { .. } => "playlist_parse",
            Self::MpdInvalid { .. } => "mpd_invalid",
            Self::UnsupportedAddressing { .. } => "unsupported_addressing",
            Self::UnsupportedFeature { .. } => "unsupported_feature",
            Self::LiveEdgeLost => "live_edge_lost",
            Self::ClockUnavailable => "clock_unavailable",
            Self::PendingTrackUnresolved { .. } => "pending_track_unresolved",
            Self::SrtRejected { .. } => "srt_rejected",
            Self::SrtHandshakeTimeout => "srt_handshake_timeout",
            Self::SrtPeerIdle => "srt_peer_idle",
            Self::RequestRefused { .. } => "request_refused",
            Self::ReconnectAttemptsExhausted { .. } => "reconnect_attempts_exhausted",
            Self::SmoothManifest { .. } => "smooth_manifest",
            Self::RtmpStatus { .. } => "rtmp_status",
            Self::BufferInputsDropped => "buffer_inputs_dropped",
            Self::RtspLimitsInvalid => "rtsp_limits_invalid",
            Self::DamageRefused => "damage_refused",
            #[cfg(feature = "rtsp2")]
            Self::RtspVersionUnavailable { .. } => "rtsp_version_unavailable",
            #[cfg(feature = "rtsp2")]
            Self::RtspCredentialsWithheld { .. } => "rtsp_credentials_withheld",
            #[cfg(feature = "rtsp2")]
            Self::RtspRedirected => "rtsp_redirected",
        }
    }
}

broadcast_core::impl_spec_display!(ErrorKind);

/// Host action produced by [`crate::Session`].
///
/// `Debug` prints header names, lengths and URLs but never header values or `Send` payloads,
/// which carry `Authorization`, `Cookie` and RTSP authentication in clear.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    /// HTTP request to issue.
    HttpRequest {
        /// Connection id.
        conn: ConnId,
        /// HTTP method.
        method: http::Method,
        /// URL to request.
        url: url::Url,
        /// Headers to send. A pull that sets no `Accept-Encoding` of its own sends
        /// `Accept-Encoding: identity`; a host may drop or replace it (a browser forbids a
        /// script to set it, an HTTP client may add its own) and nothing depends on it. The
        /// session never decompresses and does not trust `Content-Encoding` alone: a 2xx answer
        /// that declares a coding is read from the first bytes of its body, refused when they
        /// are really gzip, zstd or otherwise not what was asked for ([`ErrorKind::ContentEncoding`]),
        /// and played as it is when a decoding host left the header on text or media it already
        /// decoded. A resume or range answer is judged the same way. A request resuming a transfer closed for inactivity (see
        /// [`Config::segment_inactivity_timeout`]) carries its own `Range` and `If-Range`
        /// headers here and a `byte_range` of `None`; send them as given.
        headers: http::HeaderMap,
        /// Byte range to request (`broadcast_net::range::range_header` renders the
        /// `Range` field value): RFC 9110 §14.2, first and last inclusive.
        byte_range: Option<broadcast_core::range::ByteRange>,
        /// Client certificate to present if the server asks for one (mutual TLS); `Some` only
        /// for an `https` URL and only when [`Config::client_identity`] applies to this origin
        /// (see [`Config::client_identity_scope`]).
        identity: Option<Arc<crate::identity::ClientIdentity>>,
    },
    /// Open a TCP connection (RTSP). The host reports the outcome with
    /// [`crate::Session::on_connected`], or [`crate::Session::on_closed`] with an error.
    TcpConnect {
        /// Connection id.
        conn: ConnId,
        /// Host name or IP literal (IPv6 without brackets).
        host: String,
        /// TCP port.
        port: u16,
        /// The host performs TLS and certificate validation before reporting the connection
        /// established; the session only ever exchanges plaintext bytes.
        tls: bool,
        /// Client certificate to present if the server asks for one (mutual TLS); `Some` only
        /// when `tls` is true and [`Config::client_identity`] applies to this host.
        identity: Option<Arc<crate::identity::ClientIdentity>>,
    },
    /// Bind a local datagram socket (UDP and RTP sources; a literal local or multicast address).
    /// The host reports the outcome with [`crate::Session::on_connected`], or
    /// [`crate::Session::on_closed`] with an error; every datagram it then receives goes to
    /// [`crate::Session::on_data`], one call per datagram. The session never resolves a name: a
    /// UDP/RTP URL whose host is not a literal IP is [`crate::Error::DatagramHostNotIp`] at open,
    /// so this action always carries a [`core::net::SocketAddr`].
    ///
    /// With `socket2` the host does: `Socket::new(DGRAM)`, `set_reuse_address` (and
    /// `set_reuse_port`) when `options` asks, `set_recv_buffer_size(options.recv_buffer_bytes)`,
    /// `bind(addr)`, then for a multicast `addr` `join_multicast_v4(group, interface)` or
    /// `join_ssm_v4(source, group, interface)` (the v6 forms with an interface index), as
    /// `options.join` describes ([`broadcast_net::net::UdpOptions`]). Use
    /// [`Self::UdpConnect`] for a peer that must be resolved first.
    UdpBind {
        /// Connection id.
        conn: ConnId,
        /// The local (or multicast) address to bind.
        addr: core::net::SocketAddr,
        /// The socket options to apply: `SO_RCVBUF`, `SO_REUSEADDR`/`SO_REUSEPORT`, and the
        /// multicast join (`options.join`, whose `group` is `addr.ip()` for a multicast bind).
        options: broadcast_net::net::UdpOptions,
    },
    /// Open a datagram socket connected to a peer that may be a host name (the SRT caller). The
    /// host **resolves** `host` (a name or a literal IP), binds an ephemeral local port and
    /// `connect`s to `host:port`, so the session never resolves a name; every datagram it then
    /// receives goes to [`crate::Session::on_data`], one call per datagram. The host reports the
    /// outcome with [`crate::Session::on_connected`], or [`crate::Session::on_closed`] with an
    /// error.
    UdpConnect {
        /// Connection id.
        conn: ConnId,
        /// The peer to resolve and connect to (a name or a literal IP).
        host: url::Host,
        /// UDP port.
        port: u16,
        /// The socket options to apply (`SO_RCVBUF`, `SO_REUSEADDR`/`SO_REUSEPORT`).
        options: broadcast_net::net::UdpOptions,
    },
    /// Write bytes to an open TCP connection (RTSP), or send them as one datagram on the socket a
    /// [`Self::UdpConnect`] opened (SRT).
    Send {
        /// Connection id.
        conn: ConnId,
        /// Bytes to write, in order; one datagram for a UDP socket.
        bytes: Vec<u8>,
    },
    /// Drop a connection.
    Close {
        /// Connection id.
        conn: ConnId,
    },
    /// Stop reading this connection's socket: the media already accepted runs
    /// at least the configured read-ahead cap ahead of the playback position.
    /// Stop read calls (leaving TCP flow control to hold the server) until
    /// [`Self::ResumeRead`] for the same connection. Bytes already in flight may
    /// still be delivered to [`crate::Session::on_data`]; they are accepted and
    /// count toward the cap. Emitted once per pause, by the TS-over-HTTP and
    /// RTSP sources (a segment-pull source stops scheduling fetches instead and
    /// emits nothing); [`crate::Session::read_paused`] answers the same
    /// question.
    PauseRead {
        /// Connection id.
        conn: ConnId,
    },
    /// Resume reading this connection's socket: the lead fell back under half
    /// the cap that paused it. Emitted once per pause, by the TS-over-HTTP and
    /// RTSP sources. A reconnect, a close or a new connection clears the paused
    /// state without this action.
    ResumeRead {
        /// Connection id.
        conn: ConnId,
    },
    /// Call [`crate::Session::poll`] at or after the given host clock instant (`now`); the
    /// session drops a `WakeAt` whose time is not after the `now` of the poll that would
    /// return it, so a past value is never delivered.
    ///
    /// Several can be outstanding, and the session does not repeat one it announced. Keep each
    /// until a poll at or after its time and sleep until the earliest; a host that keeps only the
    /// latest can miss a timeout. A host clock coarser than nanoseconds rounds the time up.
    WakeAt(Instant),
}

impl core::fmt::Debug for Action {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HttpRequest {
                conn,
                method,
                url,
                headers,
                byte_range,
                identity,
            } => {
                let names: Vec<&str> = headers.keys().map(|k| k.as_str()).collect();
                f.debug_struct("HttpRequest")
                    .field("conn", conn)
                    .field("method", method)
                    .field("url", url)
                    .field("header_names", &names)
                    .field("byte_range", byte_range)
                    .field("identity", identity)
                    .finish()
            }
            Self::TcpConnect {
                conn,
                host,
                port,
                tls,
                identity,
            } => f
                .debug_struct("TcpConnect")
                .field("conn", conn)
                .field("host", host)
                .field("port", port)
                .field("tls", tls)
                .field("identity", identity)
                .finish(),
            Self::UdpBind {
                conn,
                addr,
                options,
            } => f
                .debug_struct("UdpBind")
                .field("conn", conn)
                .field("addr", addr)
                .field("options", options)
                .finish(),
            Self::UdpConnect {
                conn,
                host,
                port,
                options,
            } => f
                .debug_struct("UdpConnect")
                .field("conn", conn)
                .field("host", host)
                .field("port", port)
                .field("options", options)
                .finish(),
            Self::Send { conn, bytes } => f
                .debug_struct("Send")
                .field("conn", conn)
                .field("len", &bytes.len())
                .finish(),
            Self::Close { conn } => f.debug_struct("Close").field("conn", conn).finish(),
            Self::PauseRead { conn } => f.debug_struct("PauseRead").field("conn", conn).finish(),
            Self::ResumeRead { conn } => f.debug_struct("ResumeRead").field("conn", conn).finish(),
            Self::WakeAt(at) => f.debug_tuple("WakeAt").field(at).finish(),
        }
    }
}

/// Session event.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum Event {
    /// Full track set after a change.
    Tracks(Vec<TrackSpec>),
    /// A sample.
    Sample {
        /// Track id.
        track: TrackId,
        /// Sample.
        sample: Sample,
        /// Join decision.
        join: Option<JoinDecision>,
    },
    /// Display changed.
    DisplayChanged {
        /// Track id.
        track: TrackId,
        /// PTS.
        pts: Option<i64>,
        /// Display info.
        display: Arc<DisplayInfo>,
    },
    /// A new timeline starts with the next sample: a reconnect that follows a connection that
    /// produced media, a detected timeline jump, an HLS discontinuity. After a detected jump the
    /// other tracks deliver nothing until their first sample lies on the new timeline
    /// (see `Session::stale_samples_dropped`).
    Discontinuity,
    /// The samples of `track` that follow, up to the next `PresentFrom` or
    /// `Discontinuity`, are decoded but shown only from presentation time
    /// `pts` (the track's timescale): a cut inside a GOP starts decoding at
    /// the sync sample before it.
    PresentFrom {
        /// Track id.
        track: TrackId,
        /// First presentation time to show.
        pts: i64,
    },
    /// Finite resource expected byte count (VOD).
    Finite {
        /// Expected bytes.
        expected_bytes: u64,
    },
    /// Status.
    Status(Status),
    /// Starved.
    Starved(crate::tshttp::StarveKind),
    /// Buffer event.
    Buffer(BufferEvent),
    /// Auth required. `resource_metadata` is chosen by the server that sent the challenge and can
    /// be any `https` origin: a host that fetches it must validate it first (expected host, no
    /// private, loopback or link-local address), or the fetch is a server-side request forgery
    /// vector. The session never fetches it.
    AuthRequired {
        /// Scheme.
        scheme: AuthScheme,
        /// Realm.
        realm: Option<String>,
        /// Origin.
        origin: Url,
        /// Resource metadata.
        resource_metadata: Option<Url>,
    },
    /// Auth rejected.
    AuthRejected {
        /// HTTP status.
        status: StatusCode,
    },
    /// Forbidden.
    Forbidden {
        /// HTTP status.
        status: StatusCode,
    },
    /// The server refused a request (typically `429`/`503`): the session is retrying with the
    /// server-requested delay. Emitted once per refused attempt alongside [`Status::Reconnecting`].
    ServerRefused {
        /// HTTP status.
        status: StatusCode,
        /// Server-requested wait, if any.
        retry_after: Option<Duration>,
        /// Response body, only when it is `text/plain` (UTF-8 or no charset); control characters
        /// stripped, trimmed and capped.
        reason: Option<String>,
    },
    /// A master playlist was parsed and a variant chosen.
    Variants(hls_runtime::client::MasterSelection),
    /// The active separate-audio selection changed. `index` is the position in the chosen
    /// variant's audio renditions (see [`crate::Session::select_audio_rendition`]); `None` means
    /// no rendition is active. A rendition carried inside the variant itself (no `URI`) is
    /// reported as active without any separate audio being fetched.
    AudioRendition {
        /// Index of the active rendition, `None` when none is active.
        index: Option<usize>,
        /// `NAME` of the active rendition.
        name: Option<String>,
        /// `LANGUAGE` of the active rendition.
        language: Option<String>,
    },
    /// The session has a UTC clock for the first time, or the source of its clock changed
    /// (for example a measured `UTCTiming` replaced the host clock). Not repeated for a re-sync
    /// from the same source. `uncertainty_us` is the half-width of the error bar around the
    /// session's UTC estimate, microseconds.
    ///
    /// Ordering contract: it is emitted before the first [`Event::Sample`] that depends on the
    /// clock (a live DASH join is placed with it), and never for a source that needs no clock.
    /// The DASH source that emits it lands after this surface; hosts can match on it now.
    ClockSynced {
        /// Where the clock came from.
        source: ClockSource,
        /// Half-width of the error bar, microseconds.
        uncertainty_us: u64,
    },
    /// RTSP only: how the tracks are placed on the common timeline, see [`AvSync`]. Emitted once
    /// per connection before the first sample is delivered (`Provisional`, or
    /// `SenderReport` when the Sender Reports were already in), and again with `SenderReport` when
    /// the mapping from Sender Reports takes over. It is never emitted for a single-track
    /// presentation or for a non-RTSP source.
    AvSync(AvSync),
    /// RTSP with [`Config::rtsp_version`]: the version this connection plays in and why, at the start
    /// of every connection, before any request of it. A downgrade says so
    /// ([`crate::rtsp_version::RtspVersionChosen::downgrade`]); there is no silent one.
    #[cfg(feature = "rtsp2")]
    RtspVersion(crate::rtsp_version::RtspVersionChosen),
    /// RTSP 2.0: a request of the server, which it answered and did not act on beyond what
    /// [`crate::rtsp_version::RtspNotice`] says.
    #[cfg(feature = "rtsp2")]
    RtspNotice(crate::rtsp_version::RtspNotice),
    /// Content the reader skipped, altered, resynchronised past, truncated,
    /// time-repaired or dropped a track for — the one
    /// [`broadcast_core::damage::Damage`] report (see
    /// `docs/API-CONVENTIONS.md` § Best-effort reading). Delivered in order
    /// with the samples around it; what the report means is the player's
    /// decision, never the session's.
    Damage(broadcast_core::damage::Damage),
    /// A condition the player should tell the user about. `fatal` means the session will not
    /// recover by itself: it has closed its connections and goes silent, so the player shows a
    /// message and does not retry. Non-fatal errors are emitted once per kind until a success
    /// (decoded samples) resets them, while the session keeps retrying with backoff; after
    /// [`Config::max_key_failures`] consecutive key, decrypt or init-fetch failures one fatal
    /// error of the same kind follows.
    Error {
        /// What went wrong.
        kind: ErrorKind,
        /// Whether the session gave up.
        fatal: bool,
    },
}

impl PartialEq for Event {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tracks(a), Self::Tracks(b)) => format!("{a:?}") == format!("{b:?}"),
            (
                Self::Sample {
                    track: ta,
                    sample: sa,
                    join: ja,
                },
                Self::Sample {
                    track: tb,
                    sample: sb,
                    join: jb,
                },
            ) => *ta == *tb && format!("{sa:?}") == format!("{sb:?}") && *ja == *jb,
            (
                Self::DisplayChanged {
                    track: ta,
                    pts: pa,
                    display: da,
                },
                Self::DisplayChanged {
                    track: tb,
                    pts: pb,
                    display: db,
                },
            ) => *ta == *tb && *pa == *pb && *da == *db,
            (Self::Discontinuity, Self::Discontinuity) => true,
            (Self::Finite { expected_bytes: a }, Self::Finite { expected_bytes: b }) => *a == *b,
            (Self::Status(a), Self::Status(b)) => *a == *b,
            (Self::Starved(a), Self::Starved(b)) => *a == *b,
            (
                Self::AuthRequired {
                    scheme: sa,
                    realm: ra,
                    origin: oa,
                    resource_metadata: ma,
                },
                Self::AuthRequired {
                    scheme: sb,
                    realm: rb,
                    origin: ob,
                    resource_metadata: mb,
                },
            ) => *sa == *sb && *ra == *rb && *oa == *ob && *ma == *mb,
            (Self::AuthRejected { status: a }, Self::AuthRejected { status: b }) => *a == *b,
            (Self::Forbidden { status: a }, Self::Forbidden { status: b }) => *a == *b,
            (
                Self::ServerRefused {
                    status: sa,
                    retry_after: ra,
                    reason: rra,
                },
                Self::ServerRefused {
                    status: sb,
                    retry_after: rb,
                    reason: rrb,
                },
            ) => *sa == *sb && *ra == *rb && *rra == *rrb,
            (Self::Buffer(a), Self::Buffer(b)) => *a == *b,
            (Self::Damage(a), Self::Damage(b)) => a == b,
            (Self::AvSync(a), Self::AvSync(b)) => *a == *b,
            #[cfg(feature = "rtsp2")]
            (Self::RtspVersion(a), Self::RtspVersion(b)) => *a == *b,
            #[cfg(feature = "rtsp2")]
            (Self::RtspNotice(a), Self::RtspNotice(b)) => *a == *b,
            (Self::Variants(a), Self::Variants(b)) => *a == *b,
            (
                Self::AudioRendition {
                    index: ia,
                    name: na,
                    language: la,
                },
                Self::AudioRendition {
                    index: ib,
                    name: nb,
                    language: lb,
                },
            ) => *ia == *ib && *na == *nb && *la == *lb,
            (
                Self::ClockSynced {
                    source: sa,
                    uncertainty_us: ua,
                },
                Self::ClockSynced {
                    source: sb,
                    uncertainty_us: ub,
                },
            ) => *sa == *sb && *ua == *ub,
            (
                Self::Error {
                    kind: ka,
                    fatal: fa,
                },
                Self::Error {
                    kind: kb,
                    fatal: fb,
                },
            ) => *ka == *kb && *fa == *fb,
            _ => false,
        }
    }
}

/// Offset added to the track ids of a separate HLS audio rendition so they never collide with the
/// main playlist's track ids, which must stay below this value (a main track at or above it is
/// dropped with [`ErrorKind::TrackIdReserved`]).
pub const AUDIO_TRACK_ID_OFFSET: u32 = 1000;

/// Session configuration.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Config {
    /// Source kind.
    pub kind: SourceKind,
    /// TS-over-HTTP config, which also carries the knobs every pull source shares: the RTSP
    /// timers, the RTMP policy and the read-ahead limit (`TsHttpConfig::read_ahead`). An
    /// inconsistent value (a zero timeout or `min_span`, an empty or zero-entry backoff, a stall
    /// reconnect not after the notice) is refused by `Config::validate` and so by
    /// `Session::open`; nothing repairs it.
    pub ts_http: crate::tshttp::TsHttpConfig,
    /// Maximum redirects per open (per request for HLS). `0` follows none: a redirect response
    /// fails the connection.
    pub max_redirects: u32,
    /// Custom request headers, sent only to the session origin. `Authorization`, `Cookie`, `Host`,
    /// `Content-Length`, `Transfer-Encoding`, `Connection` and `Range` are reserved and rejected
    /// by [`crate::Session::open`].
    pub extra_headers: Vec<(String, String)>,
    /// Cookies sent to the session origin on path `/` (see [`crate::Session::cookies`]).
    pub initial_cookies: Vec<(String, String)>,
    /// Bounds on the session cookie jar and on the challenges read from one response.
    pub auth_limits: broadcast_auth::AuthLimits,
    /// Buffer controller config; a value `buffering_runtime::ControllerConfig::validate`
    /// rejects fails [`crate::Session::open`] with [`crate::Error::InvalidConfig`].
    pub buffer: buffering_runtime::ControllerConfig,
    /// Playout gate leads for HLS and finite TS (live TS-over-HTTP uses [`Config::buffer`]).
    pub playout: crate::playout::PlayoutConfig,
    /// HLS and DASH variant selection policy (`max_bandwidth` and `max_height` bound the chosen
    /// Representation, `supported_codecs` filters by codec prefix).
    pub variant_policy: broadcast_net::abr::Policy,
    /// Segment-pull sources (HLS, DASH): maximum manifest (playlist) body bytes; must be non-zero.
    pub max_manifest_bytes: usize,
    /// Segment-pull sources: maximum media resource body bytes (HLS segment or part, DASH init,
    /// index or segment); must be non-zero.
    pub max_segment_bytes: usize,
    /// HLS: the playlist parse bounds the sans-IO engine enforces (playlist
    /// byte size and segment count; `broadcast_hls::limits::Limits`). A
    /// playlist over one is a permanent failure and ends the session, never
    /// retried. [`Config::max_manifest_bytes`] still bounds the response body
    /// before it reaches the parser.
    pub hls_limits: broadcast_hls::limits::Limits,
    /// DASH: the MPD parse bounds the sans-IO engine enforces
    /// (`broadcast_dash::limits::Limits`); [`Config::max_manifest_bytes`]
    /// replaces its `max_bytes`.
    pub dash_limits: broadcast_dash::limits::Limits,
    /// HLS pull: the memory and pacing bounds of the `hls-runtime` engine (pending key and demux
    /// bytes, error queue, init slots and size, diagnostic memory, reload cadence, demux piece).
    pub hls_bounds: hls_runtime::client::ClientBounds,
    /// HLS, DASH and Smooth pull: the ISO BMFF reader's hostile-input caps for every init and
    /// segment body.
    pub isobmff_limits: isobmff::Limits,
    /// RTSP pull: the size, queue and keepalive bounds of the `rtsp-runtime` session.
    pub rtsp_limits: rtsp_runtime::RtspLimits,
    /// RTSP pull: which version to play in. [`crate::rtsp_version::RtspVersionPolicy::Rtsp1Only`] unless the caller says
    /// otherwise, and then nothing differs from a build without the feature, byte for byte.
    #[cfg(feature = "rtsp2")]
    pub rtsp_version: crate::rtsp_version::RtspVersionPolicy,
    /// RTMP pull: the chunk and AMF0 bounds the session holds the server to, and the chunk size,
    /// window and playback buffer it announces.
    pub rtmp_play: crate::bounds::RtmpPlayBounds,
    /// Most [`Event::Discontinuity`] and [`Event::AvSync`] values the event queue holds at once;
    /// past it the oldest is dropped. Must be non-zero.
    pub keep_lane_ceiling: usize,
    /// How far out the session re-arms its wake when a deadline is already due on the current
    /// poll, so the poll that fires it arms the next one instead of returning nothing forever.
    /// Must be non-zero.
    pub wake_tick: Duration,
    /// Most replays of one request lineage a session signs without an `Authorization` header
    /// (a challenge answered, a redirect followed): past it the connection fails.
    pub max_unauthenticated_replays: u32,
    /// HLS pull: most times one `advance` pass issues work at the same instant (a zero retry
    /// delay releases its gate at once, so the loop must return to the caller between
    /// attempts). Must be non-zero.
    pub max_passes_per_instant: u32,
    /// RTSP and RTP with an SDP: the most media sections played; further ones are reported as
    /// skipped.
    pub max_sdp_tracks: usize,
    /// Segment-pull sources: manifest request timeout; must be non-zero.
    pub request_timeout: Duration,
    /// Segment-pull sources: media resource request timeout; must be non-zero.
    pub segment_timeout: Duration,
    /// Segment-pull sources: inactivity timeout of one media-class request (HLS segment, part,
    /// initialization section and key; DASH init, index and segment); must be non-zero. A request
    /// that receives neither its response head nor a body byte for this long is closed
    /// ([`Action::Close`]), [`Status::RequestStalled`] is emitted and the resource is requested
    /// again on the [`Config::backoff`] schedule, counted as a failure of that resource. When the
    /// first response was a `200` (with `Accept-Ranges: bytes`) or `206` with a strong validator,
    /// the new request is a `Range` request with `If-Range` for the missing bytes (RFC 9110 14.2,
    /// 13.1.5) and the received prefix is kept; otherwise the whole resource is fetched again.
    /// Manifests, playlists and `UTCTiming` requests are exempt: a blocking playlist reload
    /// legitimately holds its response, and only [`Config::request_timeout`] bounds them. The
    /// whole-request timeouts still apply.
    pub segment_inactivity_timeout: Duration,
    /// Segment-pull sources: retry backoff schedule (a per-attempt step table then a cap).
    pub backoff: BackoffSteps,
    /// Segment-pull sources: how long a connection must stay up before its retry series restarts
    /// from its first step (see [`broadcast_net::backoff::ConnectionState`]). A source that
    /// connects and drops seconds later, repeatedly, keeps climbing its series; only a life at
    /// least this long earns a fresh one.
    pub healthy_connection: Duration,
    /// Segment-pull sources: segment and part requests kept outstanding at once, per playlist adapter. The rest
    /// stay queued and are released as responses complete, in order; playlist, key and
    /// initialization-section requests are not counted and never wait behind them. Held bodies
    /// of completed-but-undelivered segments count against the same cap, so memory is bounded
    /// by this value times [`Config::max_segment_bytes`]. Must be at least 1.
    pub max_inflight_segments: usize,
    /// HLS: key request timeout; must be non-zero.
    pub hls_key_timeout: Duration,
    /// HLS: maximum key response body bytes; must be non-zero.
    pub max_key_bytes: usize,
    /// HLS and DASH: consecutive key/decrypt/init-fetch failures (no decoded samples in between) after which the
    /// session emits a fatal [`Event::Error`] and stops; must be at least 1 (`1` makes the first
    /// failure fatal).
    pub max_key_failures: u32,
    /// Segment-pull sources: consecutive failures of one media segment (or part) after which it is given up on: a
    /// VOD playlist (`EXT-X-ENDLIST`) ends with one fatal [`ErrorKind::SegmentFetchFailed`], a
    /// live one skips the segment with one non-fatal [`ErrorKind::SegmentFetchFailed`] followed by
    /// [`Event::Discontinuity`]. The count is per segment, grows the backoff schedule
    /// ([`Config::backoff`]) and resets only when that segment is delivered as media,
    /// never on a playlist delivery. `0` makes the first failure final; `u32::MAX` retries
    /// forever. HLS playlist reload failures are counted apart, against
    /// [`ClientBounds::max_playlist_failures`](hls_runtime::client::ClientBounds::max_playlist_failures)
    /// in [`Config::hls_bounds`]; DASH and Smooth count their own manifests.
    pub max_segment_failures: u32,
    /// HLS and DASH: BCP 47 language (prefix match, ASCII case-insensitive) preferred for the
    /// separate audio rendition (DASH: the audio AdaptationSet, never a commentary or description
    /// role).
    pub preferred_audio_language: Option<String>,
    /// HLS and DASH: pick a separate audio rendition automatically when the master playlist (HLS)
    /// or the Period's selection (DASH) arrives; `false` plays video only until
    /// [`crate::Session::select_audio_rendition`] chooses one.
    pub auto_select_audio: bool,
    /// Events the session keeps queued for the host. The host must drain
    /// [`crate::Session::next_event`]; when a host does not and the queue exceeds this cap, the
    /// oldest [`Event::Sample`]s, [`Event::Starved`] notices and transient [`Status`] values
    /// are dropped (samples are counted by [`crate::Session::dropped_events`]; the latest status
    /// always survives). One [`Event::Discontinuity`] takes the place of each burst of dropped samples
    /// so the player re-syncs. Every other event (tracks, errors, buffer events, terminal
    /// statuses) is kept, so the queue is bounded by this cap plus the undroppable events a
    /// stalled host leaves unread. The kept events that a player can also resync past
    /// ([`Event::Discontinuity`], [`Event::AvSync`]) have a ceiling of their own, and a
    /// [`Event::Discontinuity`] queued right behind another coalesces into it. Must be non-zero (a
    /// zero cap would drop every sample).
    pub max_queued_events: usize,
    /// Bytes of [`Event::Sample`] payload the session keeps queued for the host, next to
    /// [`Config::max_queued_events`]: when a host does not drain and the queued sample bytes exceed
    /// this budget, the oldest samples are dropped, counted and replaced by an
    /// [`Event::Discontinuity`] exactly as for the event cap. A single sample larger than the whole
    /// budget is dropped as well. Must be non-zero (a zero budget would drop every sample).
    pub max_queued_bytes: usize,
    /// Record every call the session makes into its buffering controller so the host can drain
    /// them with [`crate::Session::drain_buffer_inputs`] and replay them offline through a
    /// `buffering_runtime::BufferController` built from [`Config::controller_config`] (see
    /// [`buffering_runtime::input_log::Input`] (`buffering_runtime::input_log::Input`)). Off by default; when off nothing is recorded and no memory is
    /// used.
    pub record_buffer_inputs: bool,
    /// Cap on recorded buffering inputs held for the host while
    /// [`Config::record_buffer_inputs`] is set. When the queue is full new inputs are dropped
    /// and counted by [`crate::Session::dropped_buffer_inputs`], and the first drop emits
    /// [`ErrorKind::BufferInputsDropped`]. Must be non-zero.
    pub max_recorded_buffer_inputs: usize,
    /// What each damage report from any source means: `Report` (the default
    /// for everything) publishes it as [`Event::Damage`] and keeps playing;
    /// `Fail` ends the session at the report with a fatal [`Event::Error`]
    /// carrying [`ErrorKind::DamageRefused`], after the report itself.
    /// The session applies it in one place to every report of every source.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// Timeline-jump detector thresholds; `None` disables the detector. A jump of the media
    /// timeline without a TS discontinuity flag emits [`Event::Discontinuity`] before the first
    /// sample of the new timeline and re-arms the join, buffering and playout state as a
    /// demuxer discontinuity does (see [`transmux::TimelineJumpConfig`]). Applies to every source.
    /// Both thresholds must be non-zero; a threshold of `u64::MAX` never fires in that direction.
    /// A threshold below the stream's frame spacing or reordering depth fires on ordinary
    /// samples and drops the other tracks' samples as stale.
    pub timeline_jump: Option<transmux::TimelineJumpConfig>,
    /// Live TS-over-HTTP: the first media of each connection is held behind one
    /// [`Event::Tracks`] listing every PMT-declared stream until all have resolved or a hold
    /// limit is reached. This is the most input bytes held; must be at least
    /// [`Config::tracks_hold_quiet_input_bytes`].
    pub tracks_hold_max_input_bytes: usize,
    /// Live TS-over-HTTP hold: input bytes without any further stream resolving after which the
    /// hold gives up on the streams still unresolved. Must be non-zero.
    pub tracks_hold_quiet_input_bytes: usize,
    /// Live TS-over-HTTP hold: distinct section-gate keys the PAT/PMT demux retains.
    pub si_gate_capacity: core::num::NonZeroUsize,
    /// Live TS-over-HTTP hold: how long, after the last stream resolved (or the hold began), the
    /// hold still waits for a stream that has not sent a packet yet, in media time and on the
    /// session clock. Must be non-zero.
    pub tracks_hold_settle: Duration,
    /// Live TS-over-HTTP hold: whether tracks are held until the stream set resolves, and the
    /// media-time and wall-clock bounds of the hold. A low-latency host whose first frame must
    /// land early lowers the wall bound (a stream whose declared PID never sends is released
    /// after this long at most).
    pub tracks_hold: TracksHold,
    /// Live TS-over-HTTP: how long the first `Start` waits, counted from the first media, for an
    /// audio or video stream the PMT declares but that has no announced track yet (a live mux
    /// sends audio up to about a second behind video). [`Duration::ZERO`] does not wait: `Start`
    /// goes ahead on the tracks announced so far, which can be followed by a `Pause` when the
    /// late track arrives behind the playback position. A host with a short start lead and a
    /// tight first-frame budget lowers this; any value is accepted and [`Duration::MAX`] waits
    /// until the first `Start`. It also bounds how long a track the host dropped with
    /// [`Session::set_rendered_tracks`](crate::Session::set_rendered_tracks) before the first
    /// `Start` keeps holding it, counted from the drop.
    pub start_pending_track_wait: Duration,
    /// Live TS-over-HTTP: an extra cap on how long the first `Start` waits for an
    /// audio stream the PMT declares but that has no announced track yet, on top
    /// of [`Config::start_pending_track_wait`]. The effective wait while such
    /// an audio stream is still unresolved is the larger of the two, so a
    /// declared audio track that resolves late (up to this cap) no longer makes
    /// `Start` fire on video alone and pause shortly after. [`Duration::ZERO`] adds no cap:
    /// only [`Config::start_pending_track_wait`] applies. Any value is accepted and
    /// [`Duration::MAX`] waits until the first `Start`.
    pub start_pending_track_hard_cap: Duration,
    /// Most pictures per video track the join tracker holds ahead of the contiguous decodable run
    /// while it works out where that run ends (a reorder depth). A stream whose presentation
    /// timestamps run further ahead of its decode timestamps than this advances the run's end to
    /// the oldest held picture instead of holding more.
    pub max_reorder_ahead: usize,
    /// Slack added above the start-pending waits before a silent track is declared gone.
    pub track_silence_margin: Duration,
    /// Most parked partial-body prefixes a segment source keeps for later resumes.
    pub max_parked_prefixes: usize,
    /// How many whole segment bodies the parked prefixes may hold together.
    pub parked_segments: usize,
    /// Most distinct skipped or dropped tracks an HLS or DASH source remembers as already reported;
    /// when it fills the memory is cleared, so an old one is reported once more if it returns.
    pub max_reported_notices: usize,
    /// DASH-specific knobs (clock ladder, `UTCTiming` timeouts, early-request cadence, MPD refresh
    /// floor); the knobs every segment-pull source shares stay on this struct. A value
    /// [`DashConfig::validate`] rejects fails [`crate::Session::open`] with
    /// [`crate::Error::InvalidConfig`] naming `dash.<field>`, even for a session that does not
    /// play DASH.
    pub dash: DashConfig,
    /// The Smooth Streaming engine's numbers (manifest bounds, live join, fragment and
    /// plan caps, refresh clamps). [`Config::max_segment_failures`] and
    /// [`Config::max_key_failures`] replace its fragment and manifest give-up counts,
    /// so the give-up limits every segment-pull source shares stay in one place.
    pub smooth: smooth_runtime::SmoothTuning,
    /// UDP and RTP source settings.
    pub udp: crate::udp::UdpConfig,
    /// SRT caller settings.
    pub srt: crate::srt::SrtCallerConfig,
    /// Client certificate for mutual TLS, carried on the actions the host executes over TLS
    /// (HTTPS requests, `rtsps` connections). The session never performs TLS itself.
    pub client_identity: Option<crate::identity::ClientIdentity>,
    /// Which TLS connections offer [`Config::client_identity`].
    pub client_identity_scope: crate::identity::ClientIdentityScope,
    /// Send `Basic` credentials on the first request to the session origin instead of waiting for
    /// a `401` challenge (RFC 7617 permits preemptive Basic). Off by default: a player offers
    /// credentials only when asked. A relay pulling from a source it is configured for turns it
    /// on, so a resource that answers without a challenge (an AES key server) is still asked
    /// with the credentials.
    pub preemptive_basic: bool,
    /// DASH: send the session's credentials (`Authorization`, `Proxy-Authorization`, `Cookie`) to a
    /// `UTCTiming` server on the session origin. On by default. A relay turns it off: the MPD
    /// names that server, so a remote manifest could otherwise direct the credentials at any
    /// address on the origin.
    pub utc_timing_credentials: bool,
    /// The deployment class this configuration was built for. A bound the session assembles
    /// from the fields above (the DASH pull limits) starts from this profile's preset, so a
    /// bound that type gains later takes this profile's value.
    pub profile: broadcast_core::Profile,
}

impl Config {
    /// A session configuration from the caller's groups and the profile they were built for
    /// ([`Self::profile`]): no number is the library's. Everything
    /// not named here starts neutral (auto-detected source, no extra headers or cookies, no
    /// preferred language, audio auto-selected, no input recording, no client certificate) and is
    /// set through the public fields or the `with_*` methods.
    #[must_use]
    pub fn new(
        profile: broadcast_core::Profile,
        limits: crate::bounds::SessionLimits,
        timings: crate::bounds::SessionTimings,
        retry: crate::bounds::RetryBounds,
        engines: crate::bounds::EngineBounds,
        sources: crate::bounds::SourceTuning,
        buffer: buffering_runtime::ControllerConfig,
    ) -> Self {
        Self {
            profile,
            kind: SourceKind::Auto,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            ts_http: sources.ts_http,
            max_redirects: limits.max_redirects,
            extra_headers: Vec::new(),
            initial_cookies: Vec::new(),
            auth_limits: engines.auth_limits,
            buffer,
            playout: sources.playout,
            variant_policy: broadcast_net::abr::Policy::default(),
            max_manifest_bytes: limits.max_manifest_bytes,
            max_segment_bytes: limits.max_segment_bytes,
            hls_limits: engines.hls_limits,
            dash_limits: engines.dash_limits,
            hls_bounds: engines.hls_bounds,
            isobmff_limits: engines.isobmff_limits,
            rtsp_limits: engines.rtsp_limits,
            #[cfg(feature = "rtsp2")]
            rtsp_version: crate::rtsp_version::RtspVersionPolicy::Rtsp1Only,
            rtmp_play: engines.rtmp_play,
            keep_lane_ceiling: limits.keep_lane_ceiling,
            wake_tick: timings.wake_tick,
            max_unauthenticated_replays: retry.max_unauthenticated_replays,
            max_passes_per_instant: retry.max_passes_per_instant,
            max_sdp_tracks: limits.max_sdp_tracks,
            request_timeout: timings.request_timeout,
            segment_timeout: timings.segment_timeout,
            segment_inactivity_timeout: timings.segment_inactivity_timeout,
            backoff: retry.backoff,
            healthy_connection: retry.healthy_connection,
            max_inflight_segments: limits.max_inflight_segments,
            hls_key_timeout: timings.hls_key_timeout,
            max_key_bytes: limits.max_key_bytes,
            max_key_failures: retry.max_key_failures,
            max_segment_failures: retry.max_segment_failures,
            preferred_audio_language: None,
            auto_select_audio: true,
            max_queued_events: limits.max_queued_events,
            max_queued_bytes: limits.max_queued_bytes,
            record_buffer_inputs: false,
            max_recorded_buffer_inputs: limits.max_recorded_buffer_inputs,
            timeline_jump: engines.timeline_jump,
            tracks_hold_max_input_bytes: limits.tracks_hold_max_input_bytes,
            tracks_hold_quiet_input_bytes: limits.tracks_hold_quiet_input_bytes,
            tracks_hold: timings.tracks_hold,
            si_gate_capacity: limits.si_gate_capacity,
            tracks_hold_settle: timings.tracks_hold_settle,
            start_pending_track_wait: timings.start_pending_track_wait,
            start_pending_track_hard_cap: timings.start_pending_track_hard_cap,
            max_reorder_ahead: limits.max_reorder_ahead,
            track_silence_margin: timings.track_silence_margin,
            max_parked_prefixes: limits.max_parked_prefixes,
            parked_segments: limits.parked_segments,
            max_reported_notices: limits.max_reported_notices,
            dash: sources.dash,
            smooth: sources.smooth,
            udp: sources.udp,
            srt: sources.srt,
            client_identity: None,
            client_identity_scope: crate::identity::ClientIdentityScope::default(),
            preemptive_basic: false,
            utc_timing_credentials: true,
        }
    }

    /// A relay configuration: the host forwards samples as they are demuxed and never plays
    /// them, so there is no start-pending wait and no timeline-jump screening that would drop
    /// samples. The initial-tracks hold stays: it is what coalesces a live multiplex's first
    /// [`Event::Tracks`] into the whole track set (bounded by [`TracksHold::Bounded`]),
    /// which a relay needs to build one init segment. [`Event::Buffer`] events are advisory and a
    /// relay ignores them. Each [`TrackSpec`] keeps its `program_number`, so a multi-programme
    /// stream splits per programme.
    #[must_use]
    pub fn into_relay(self) -> Self {
        Self {
            start_pending_track_wait: Duration::ZERO,
            start_pending_track_hard_cap: Duration::ZERO,
            timeline_jump: None,
            ..self
        }
    }

    /// Set what each damage report from any source means (see
    /// [`Config::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Set the time bounds of the session's I/O from one [`Timeouts`], by
    /// [`Config::kind`] (set `kind` first; the meaning of each field differs per
    /// protocol, and this is the one place that says how):
    ///
    /// - [`SourceKind::Hls`]: `read_idle` bounds each playlist, segment and key
    ///   request ([`Config::request_timeout`], [`Config::segment_timeout`],
    ///   [`Config::hls_key_timeout`]); `connect` and `handshake` are the
    ///   host's.
    /// - [`SourceKind::Dash`] and [`SourceKind::Smooth`]: `read_idle` bounds each
    ///   manifest and segment request ([`Config::request_timeout`],
    ///   [`Config::segment_timeout`]).
    /// - [`SourceKind::Srt`]: exactly [`crate::srt::SrtCallerConfig::with_timeouts`]:
    ///   `handshake` bounds the handshake (`srt.timeouts.handshake`) and
    ///   `read_idle` the peer-idle bound (`srt.timeouts.read_idle`).
    /// - [`SourceKind::Auto`]: the session picks the protocol from the URL, so
    ///   every mapping above is applied and the one the URL resolves to takes
    ///   effect.
    /// - every other kind (TS over HTTP, RTSP, UDP, RTP, RTMP): the
    ///   stall policy ([`Config::ts_http`], see the TS-over-HTTP configuration’s `with_timeouts`):
    ///   `connect` is the start timeout, `read_idle` the stall-reconnect
    ///   threshold.
    ///
    /// The bounds are taken as given: a zero or below-`min_span` value is refused by
    /// `Config::validate`, not raised. A bound the protocol does not have is ignored.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        let auto = matches!(self.kind, SourceKind::Auto);
        let hls = auto || matches!(self.kind, SourceKind::Hls);
        let manifest = hls || matches!(self.kind, SourceKind::Dash | SourceKind::Smooth);
        let srt = auto || matches!(self.kind, SourceKind::Srt);
        let stall = auto
            || !matches!(
                self.kind,
                SourceKind::Hls | SourceKind::Dash | SourceKind::Smooth | SourceKind::Srt
            );
        if manifest {
            self.request_timeout = timeouts.read_idle;
            self.segment_timeout = timeouts.read_idle;
        }
        if hls {
            self.hls_key_timeout = timeouts.read_idle;
        }
        if srt {
            self.srt = self.srt.clone().with_timeouts(timeouts);
        }
        if stall {
            self.ts_http = self.ts_http.with_timeouts(timeouts);
        }
        self
    }

    /// The exact controller configuration a session opened with this `Config` builds its
    /// buffering controller from: [`Config::buffer`] with the track-silence timeout raised above
    /// the start-pending wait. Build the replay `buffering_runtime::BufferController` from this,
    /// not from [`Config::buffer`] alone, or the replay can diverge from the session.
    #[must_use]
    pub fn controller_config(&self) -> buffering_runtime::ControllerConfig {
        crate::buffer::effective_controller_config(
            self.buffer,
            self.start_pending_track_wait,
            self.start_pending_track_hard_cap,
            self.track_silence_margin,
        )
    }

    pub(crate) fn rtp_limits(&self) -> Result<transmux::RtpStreamLimits, crate::Error> {
        let mut limits = self.ts_http.rtp;
        limits.max_loss_events = self.loss_event_bound()?;
        Ok(limits)
    }

    pub(crate) fn output_bound(&self) -> Result<core::num::NonZeroUsize, crate::Error> {
        core::num::NonZeroUsize::new(self.max_queued_bytes).ok_or(crate::Error::InvalidConfig(
            crate::error::ConfigField::MaxQueuedBytes,
        ))
    }

    pub(crate) fn loss_event_bound(&self) -> Result<core::num::NonZeroUsize, crate::Error> {
        core::num::NonZeroUsize::new(self.max_queued_events).ok_or(crate::Error::InvalidConfig(
            crate::error::ConfigField::MaxQueuedEvents,
        ))
    }

    pub(crate) fn validate(&self) -> Result<(), crate::Error> {
        use crate::error::ConfigField;
        let invalid = |field| Err(crate::Error::InvalidConfig(field));
        if let Err(e) = self.ts_http.validate() {
            return invalid(ConfigField::TsHttp(e));
        }
        if self.max_inflight_segments == 0 {
            return invalid(ConfigField::MaxInflightSegments);
        }
        if self.max_key_failures == 0 {
            return invalid(ConfigField::MaxKeyFailures);
        }
        if self.max_queued_events == 0 {
            return invalid(ConfigField::MaxQueuedEvents);
        }
        if self.max_queued_bytes == 0 {
            return invalid(ConfigField::MaxQueuedBytes);
        }
        if self.rtsp_limits.validate().is_err() {
            return invalid(ConfigField::RtspLimits);
        }
        #[cfg(feature = "rtsp2")]
        if let Some(settings) = self.rtsp_version.settings()
            && settings.limits.validate().is_err()
        {
            return invalid(ConfigField::RtspLimits);
        }
        if self.keep_lane_ceiling == 0 {
            return invalid(ConfigField::KeepLaneCeiling);
        }
        if self.wake_tick.is_zero() {
            return invalid(ConfigField::WakeTick);
        }
        if self.max_passes_per_instant == 0 {
            return invalid(ConfigField::MaxPassesPerInstant);
        }
        match self.ts_http.read_ahead {
            ReadAhead::Unlimited => {}
            ReadAhead::Limit { time, bytes } => {
                if (time.is_none() && bytes.is_none())
                    || time.is_some_and(|time| time.is_zero())
                    || bytes == Some(0)
                {
                    return invalid(ConfigField::ReadAhead);
                }
            }
        }
        if self.max_recorded_buffer_inputs == 0 {
            return invalid(ConfigField::MaxRecordedBufferInputs);
        }
        if self.max_manifest_bytes == 0 {
            return invalid(ConfigField::MaxManifestBytes);
        }
        if self.max_segment_bytes == 0 {
            return invalid(ConfigField::MaxSegmentBytes);
        }
        if self.max_key_bytes == 0 {
            return invalid(ConfigField::MaxKeyBytes);
        }
        if self.request_timeout.is_zero() {
            return invalid(ConfigField::RequestTimeout);
        }
        if self.segment_timeout.is_zero() {
            return invalid(ConfigField::SegmentTimeout);
        }
        if self.segment_inactivity_timeout.is_zero() {
            return invalid(ConfigField::SegmentInactivityTimeout);
        }
        if self.hls_key_timeout.is_zero() {
            return invalid(ConfigField::HlsKeyTimeout);
        }
        if self.buffer.validate().is_err() {
            return invalid(ConfigField::Buffer);
        }
        if let Some(jump) = &self.timeline_jump {
            if jump.backward.is_zero() {
                return invalid(ConfigField::TimelineJumpBackward);
            }
            if jump.forward_slack.is_zero() {
                return invalid(ConfigField::TimelineJumpForwardSlack);
            }
        }
        self.udp.validate()?;
        self.srt.validate()?;
        if let Some(identity) = &self.client_identity {
            identity.validate()?;
        }
        if let Err(e) = self.dash.validate() {
            return invalid(dash_field(e.field));
        }
        self.validate_tracks_hold()
    }

    fn validate_tracks_hold(&self) -> Result<(), crate::Error> {
        use crate::error::ConfigField;
        if self.tracks_hold_quiet_input_bytes == 0 {
            return Err(crate::Error::InvalidConfig(
                ConfigField::TracksHoldQuietInputBytes,
            ));
        }
        if self.tracks_hold_settle.is_zero() {
            return Err(crate::Error::InvalidConfig(ConfigField::TracksHoldSettle));
        }
        if self.tracks_hold_max_input_bytes < self.tracks_hold_quiet_input_bytes {
            return Err(crate::Error::InvalidConfig(
                ConfigField::TracksHoldMaxInputBytes,
            ));
        }
        Ok(())
    }
}

fn dash_field(name: &str) -> crate::error::ConfigField {
    use crate::error::ConfigField;
    match name {
        "utc_timeout" => ConfigField::DashUtcTimeout,
        "utc_wait" => ConfigField::DashUtcWait,
        "utc_max_rtt" => ConfigField::DashUtcMaxRtt,
        "utc_resync" => ConfigField::DashUtcResync,
        "early_retry" => ConfigField::DashEarlyRetry,
        "min_mpd_refresh" => ConfigField::DashMinMpdRefresh,
        _ => ConfigField::Dash,
    }
}

impl core::fmt::Debug for Config {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let header_names: Vec<&str> = self.extra_headers.iter().map(|(k, _)| k.as_str()).collect();
        let mut shown = f.debug_struct("Config");
        #[cfg(feature = "rtsp2")]
        shown.field("rtsp_version", &self.rtsp_version);
        shown
            .field("kind", &self.kind)
            .field("ts_http", &self.ts_http)
            .field("max_redirects", &self.max_redirects)
            .field("extra_header_names", &header_names)
            .field("initial_cookies", &self.initial_cookies.len())
            .field("buffer", &self.buffer)
            .field("playout", &self.playout)
            .field("variant_policy", &self.variant_policy)
            .field("max_manifest_bytes", &self.max_manifest_bytes)
            .field("max_segment_bytes", &self.max_segment_bytes)
            .field("hls_limits", &self.hls_limits)
            .field("dash_limits", &self.dash_limits)
            .field("hls_bounds", &self.hls_bounds)
            .field("request_timeout", &self.request_timeout)
            .field("segment_timeout", &self.segment_timeout)
            .field(
                "segment_inactivity_timeout",
                &self.segment_inactivity_timeout,
            )
            .field("backoff", &self.backoff)
            .field("max_inflight_segments", &self.max_inflight_segments)
            .field("hls_key_timeout", &self.hls_key_timeout)
            .field("max_key_bytes", &self.max_key_bytes)
            .field("max_key_failures", &self.max_key_failures)
            .field("max_segment_failures", &self.max_segment_failures)
            .field("preferred_audio_language", &self.preferred_audio_language)
            .field("auto_select_audio", &self.auto_select_audio)
            .field("max_queued_events", &self.max_queued_events)
            .field("max_queued_bytes", &self.max_queued_bytes)
            .field("record_buffer_inputs", &self.record_buffer_inputs)
            .field(
                "max_recorded_buffer_inputs",
                &self.max_recorded_buffer_inputs,
            )
            .field("timeline_jump", &self.timeline_jump)
            .field(
                "tracks_hold_max_input_bytes",
                &self.tracks_hold_max_input_bytes,
            )
            .field(
                "tracks_hold_quiet_input_bytes",
                &self.tracks_hold_quiet_input_bytes,
            )
            .field("tracks_hold", &self.tracks_hold)
            .field("tracks_hold_settle", &self.tracks_hold_settle)
            .field("si_gate_capacity", &self.si_gate_capacity)
            .field("start_pending_track_wait", &self.start_pending_track_wait)
            .field("max_reorder_ahead", &self.max_reorder_ahead)
            .field("max_reported_notices", &self.max_reported_notices)
            .field(
                "start_pending_track_hard_cap",
                &self.start_pending_track_hard_cap,
            )
            .field("dash", &self.dash)
            .field("smooth", &self.smooth)
            .field("udp", &self.udp)
            .field("srt", &self.srt)
            .field("client_identity", &self.client_identity)
            .field("client_identity_scope", &self.client_identity_scope)
            .finish()
    }
}

impl From<broadcast_auth::AuthEvent> for Event {
    fn from(value: broadcast_auth::AuthEvent) -> Self {
        match value {
            broadcast_auth::AuthEvent::AuthRequired(data) => Event::AuthRequired {
                scheme: data.scheme,
                realm: data.realm,
                origin: data.origin,
                resource_metadata: data.resource_metadata,
            },
            broadcast_auth::AuthEvent::AuthRejected { status } => Event::AuthRejected { status },
            broadcast_auth::AuthEvent::StatusWaitingForCredentials => {
                Event::Status(Status::WaitingForCredentials)
            }
            _ => Event::Status(Status::WaitingForCredentials),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{ErrorKind, TrackId};

    #[test]
    fn track_id_reports_carry_their_typed_id_and_the_unnamed_sentinel_is_zero() {
        let reserved = ErrorKind::TrackIdReserved {
            track_id: TrackId::new(7),
        };
        let dropped = ErrorKind::TrackDropped {
            track_id: TrackId::new(0),
            stream_type: None,
            fourcc: None,
        };
        let unknown = ErrorKind::UnknownRenderedTrack {
            track_id: TrackId::new(999),
        };
        assert_eq!(
            reserved,
            ErrorKind::TrackIdReserved {
                track_id: TrackId::new(7)
            }
        );
        assert_ne!(
            reserved,
            ErrorKind::TrackIdReserved {
                track_id: TrackId::new(8)
            }
        );
        assert_eq!(
            dropped,
            ErrorKind::TrackDropped {
                track_id: TrackId::new(0),
                stream_type: None,
                fourcc: None,
            }
        );
        assert_eq!(
            unknown,
            ErrorKind::UnknownRenderedTrack {
                track_id: TrackId::new(999)
            }
        );
        assert_eq!(dropped.name(), "track_dropped");
    }

    #[test]
    fn event_eq_compares_every_field() {
        use super::{AuthScheme, BufferEvent, Event, Status};
        use crate::tshttp::StarveKind;
        use broadcast_bitstream::facts::ActiveFormatDescription;
        use core::time::Duration;
        use http::StatusCode;
        use transmux::{ActiveFormat, DisplayInfo, JoinDecision, Sample, UserDataCarriage};
        use url::Url;

        let sample = Sample::timed(vec![0u8], 10, 20, None);
        let sample_event = Event::Sample {
            track: TrackId::new(1),
            sample: sample.clone(),
            join: None,
        };
        assert_eq!(sample_event, sample_event.clone());
        assert_ne!(
            sample_event,
            Event::Sample {
                track: TrackId::new(2),
                sample: sample.clone(),
                join: None,
            }
        );
        assert_ne!(
            sample_event,
            Event::Sample {
                track: TrackId::new(1),
                sample: Sample::timed(vec![1u8], 10, 20, None),
                join: None,
            }
        );
        assert_ne!(
            sample_event,
            Event::Sample {
                track: TrackId::new(1),
                sample: sample.clone(),
                join: Some(JoinDecision::Keep),
            }
        );

        let plain = alloc::sync::Arc::new(DisplayInfo::new(None));
        let with_afd = alloc::sync::Arc::new(DisplayInfo::new(None).with_active_format(Some(
            ActiveFormat::new(
                Some(ActiveFormatDescription::Unknown),
                None,
                UserDataCarriage::AvcSei,
            ),
        )));
        let display_event = Event::DisplayChanged {
            track: TrackId::new(1),
            pts: Some(90),
            display: plain.clone(),
        };
        assert_eq!(display_event, display_event.clone());
        assert_ne!(
            display_event,
            Event::DisplayChanged {
                track: TrackId::new(2),
                pts: Some(90),
                display: plain.clone(),
            }
        );
        assert_ne!(
            display_event,
            Event::DisplayChanged {
                track: TrackId::new(1),
                pts: Some(91),
                display: plain.clone(),
            }
        );
        assert_ne!(
            display_event,
            Event::DisplayChanged {
                track: TrackId::new(1),
                pts: Some(90),
                display: with_afd,
            }
        );

        let finite = Event::Finite { expected_bytes: 1 };
        assert_eq!(finite, finite.clone());
        assert_ne!(finite, Event::Finite { expected_bytes: 2 });

        let auth_required = Event::AuthRequired {
            scheme: AuthScheme::Basic,
            realm: Some("realm".into()),
            origin: Url::parse("https://one.example/").unwrap(),
            resource_metadata: None,
        };
        assert_eq!(auth_required, auth_required.clone());
        assert_ne!(
            auth_required,
            Event::AuthRequired {
                scheme: AuthScheme::Bearer,
                realm: Some("realm".into()),
                origin: Url::parse("https://one.example/").unwrap(),
                resource_metadata: None,
            }
        );
        assert_ne!(
            auth_required,
            Event::AuthRequired {
                scheme: AuthScheme::Basic,
                realm: Some("other".into()),
                origin: Url::parse("https://one.example/").unwrap(),
                resource_metadata: None,
            }
        );
        assert_ne!(
            auth_required,
            Event::AuthRequired {
                scheme: AuthScheme::Basic,
                realm: Some("realm".into()),
                origin: Url::parse("https://two.example/").unwrap(),
                resource_metadata: None,
            }
        );
        assert_ne!(
            auth_required,
            Event::AuthRequired {
                scheme: AuthScheme::Basic,
                realm: Some("realm".into()),
                origin: Url::parse("https://one.example/").unwrap(),
                resource_metadata: Some(Url::parse("https://meta.example/").unwrap()),
            }
        );

        let rejected = Event::AuthRejected {
            status: StatusCode::UNAUTHORIZED,
        };
        assert_eq!(rejected, rejected.clone());
        assert_ne!(
            rejected,
            Event::AuthRejected {
                status: StatusCode::FORBIDDEN,
            }
        );

        let forbidden = Event::Forbidden {
            status: StatusCode::FORBIDDEN,
        };
        assert_eq!(forbidden, forbidden.clone());
        assert_ne!(
            forbidden,
            Event::Forbidden {
                status: StatusCode::UNAUTHORIZED,
            }
        );

        let refused = Event::ServerRefused {
            status: StatusCode::TOO_MANY_REQUESTS,
            retry_after: Some(Duration::from_secs(1)),
            reason: Some("slow down".into()),
        };
        assert_eq!(refused, refused.clone());
        assert_ne!(
            refused,
            Event::ServerRefused {
                status: StatusCode::SERVICE_UNAVAILABLE,
                retry_after: Some(Duration::from_secs(1)),
                reason: Some("slow down".into()),
            }
        );
        assert_ne!(
            refused,
            Event::ServerRefused {
                status: StatusCode::TOO_MANY_REQUESTS,
                retry_after: None,
                reason: Some("slow down".into()),
            }
        );
        assert_ne!(
            refused,
            Event::ServerRefused {
                status: StatusCode::TOO_MANY_REQUESTS,
                retry_after: Some(Duration::from_secs(1)),
                reason: None,
            }
        );

        let rendition = Event::AudioRendition {
            index: Some(0),
            name: Some("English".into()),
            language: Some("en".into()),
        };
        assert_eq!(rendition, rendition.clone());
        assert_ne!(
            rendition,
            Event::AudioRendition {
                index: Some(1),
                name: Some("English".into()),
                language: Some("en".into()),
            }
        );
        assert_ne!(
            rendition,
            Event::AudioRendition {
                index: Some(0),
                name: Some("French".into()),
                language: Some("en".into()),
            }
        );
        assert_ne!(
            rendition,
            Event::AudioRendition {
                index: Some(0),
                name: Some("English".into()),
                language: Some("fr".into()),
            }
        );

        let error = Event::Error {
            kind: ErrorKind::BadKey,
            fatal: false,
        };
        assert_eq!(error, error.clone());
        assert_ne!(
            error,
            Event::Error {
                kind: ErrorKind::DecryptFailed,
                fatal: false,
            }
        );
        assert_ne!(
            error,
            Event::Error {
                kind: ErrorKind::BadKey,
                fatal: true,
            }
        );

        let status = Event::Status(Status::Ended);
        assert_eq!(status, status.clone());
        assert_ne!(status, Event::Status(Status::Live));

        let starved = Event::Starved(StarveKind::Data);
        assert_eq!(starved, starved.clone());
        assert_ne!(starved, Event::Starved(StarveKind::NoData));

        let buffer = Event::Buffer(BufferEvent::Start { at_27mhz: 1 });
        assert_eq!(buffer, buffer.clone());
        assert_ne!(buffer, Event::Buffer(BufferEvent::Start { at_27mhz: 2 }));

        assert_ne!(Event::Discontinuity, finite);
        assert_ne!(sample_event, Event::Discontinuity);
    }
}
