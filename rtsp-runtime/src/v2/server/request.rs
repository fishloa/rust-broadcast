//! What the server asks its client on its own: PLAY_NOTIFY (RFC 7826 §13.5), REDIRECT (§13.10) and
//! TEARDOWN (§13.7.2). The constructors take what the RFC makes mandatory, so a request without it
//! cannot be built. What depends on the session is checked when it is sent.

use rtsp_types::headers::{self, HeaderName as WireName};
use url::Url;

use super::answer::{Headers, has_explicit_start, location_value};
use super::event::StreamHandle;
use crate::StatusCode;
use crate::v2::{
    CSeq, HeaderFault, HeaderName, MediaProperties, MediaRange, NotifyReason, NptTime,
    RequestStatus, RtpInfo, Scale, SsrcInfo, TerminateReason, TimeRange,
};

/// A method the server sends to its client.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerMethod {
    /// PLAY_NOTIFY (RFC 7826 §13.5).
    PlayNotify,
    /// REDIRECT (RFC 7826 §13.10).
    Redirect,
    /// TEARDOWN (RFC 7826 §13.7.2).
    Teardown,
}

impl ServerMethod {
    /// The method as written on the wire.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::PlayNotify => "PLAY_NOTIFY",
            Self::Redirect => "REDIRECT",
            Self::Teardown => "TEARDOWN",
        }
    }
}

broadcast_core::impl_spec_display!(ServerMethod);

/// Why a request to the client cannot be built, or does not fit its session.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerRequestError {
    /// A header that is mandatory here is missing, or has no value.
    #[error("the request needs a {0} header")]
    Missing(HeaderName),
    /// A value cannot be written in a header.
    #[error("invalid header value")]
    Header(#[from] HeaderFault),
    /// `Range` has no start, or the start is `now`.
    #[error("the Range needs an explicit start")]
    ImplicitStart,
    /// `Range` at the end of a stream has no end, or the end is `now` (RFC 7826 §13.5.1).
    #[error("the Range needs an explicit end")]
    ImplicitEnd,
    /// `Range` is in a format the client cannot read, or at the end of a stream in another than the
    /// answer to the PLAY had (RFC 7826 §13.5.1).
    #[error("the Range is in another format than the client goes by")]
    RangeFormat,
    /// `RTP-Info` has a source without the `seq` of the last packet (RFC 7826 §13.5.1), or without the
    /// `rtptime` of the change (§13.5.3).
    #[error("RTP-Info: {0} is missing")]
    RtpInfo(&'static str),
    /// `RTP-Info` does not name exactly the streams the request is about, by the URIs of their SETUPs
    /// (RFC 7826 §13.5.1, §18.45).
    #[error("RTP-Info does not name the streams of the request")]
    Streams,
    /// Not the status of a request that is over.
    #[error("{} is no final status", .0.code())]
    Status(StatusCode),
    /// A `Location` that is no URI with a host, or for a session one with nothing but a host
    /// (RFC 7826 §13.10).
    #[error("the Location names no resource")]
    Location,
}

fn has_explicit_end(range: &TimeRange) -> bool {
    match range {
        TimeRange::Npt(interval) => {
            matches!(interval.end(), Some(end) if *end != NptTime::Now)
        }
        TimeRange::Smpte(range) => range.interval().end().is_some(),
        TimeRange::Clock(interval) => interval.end().is_some(),
        TimeRange::Extension(range) => range.value().is_some(),
    }
}

fn starting(range: TimeRange) -> Result<TimeRange, ServerRequestError> {
    if has_explicit_start(&range) {
        return Ok(range);
    }
    Err(ServerRequestError::ImplicitStart)
}

/// `rtp_info`, if each of its sources has `what`.
fn with_each(
    rtp_info: RtpInfo,
    what: &'static str,
    has: impl Fn(&SsrcInfo) -> bool,
) -> Result<RtpInfo, ServerRequestError> {
    if rtp_info.is_query() {
        return Err(ServerRequestError::Missing(HeaderName::RtpInfo));
    }
    let mut sources = rtp_info.streams().iter().flat_map(|stream| stream.ssrcs());
    if !sources.all(has) {
        return Err(ServerRequestError::RtpInfo(what));
    }
    Ok(rtp_info)
}

fn known(
    properties: MediaProperties,
    media_range: MediaRange,
) -> Result<(MediaProperties, MediaRange), ServerRequestError> {
    if properties.is_query() {
        return Err(ServerRequestError::Missing(HeaderName::MediaProperties));
    }
    if media_range.is_query() || media_range.ranges().iter().any(TimeRange::is_query) {
        return Err(ServerRequestError::Missing(HeaderName::MediaRange));
    }
    Ok((properties, media_range))
}

#[derive(Debug, Clone)]
pub(super) enum News {
    EndOfStream {
        status: RequestStatus,
        range: TimeRange,
        rtp_info: RtpInfo,
        /// `None` for all of them.
        stream: Option<StreamHandle>,
    },
    Properties {
        media: (MediaProperties, MediaRange),
        range: TimeRange,
    },
    Scale {
        scale: Scale,
        range: TimeRange,
        rtp_info: RtpInfo,
        media: Option<(MediaProperties, MediaRange)>,
    },
}

/// A PLAY_NOTIFY (RFC 7826 §13.5): what happened to the media of a session that plays.
/// [`Server::notify`](super::Server::notify) sends it.
#[derive(Debug, Clone)]
pub struct Notice(pub(super) News);

impl Notice {
    /// The media ends, or has ended (§13.5.1). `status` and `phrase` say how the PLAY came out: 200 for
    /// one that was carried out. `range` ends where the media ends, in the format of the answer to the
    /// PLAY, and may do so before the last packet is sent. `rtp_info` has the sequence number of the
    /// last packet of every stream.
    ///
    /// The engine adds the `Request-Status` with the number of the PLAY, and the `Scale` when it is not
    /// 1. The session stays in the Play state (App. B.4).
    ///
    /// # Errors
    /// [`ServerRequestError::Status`] for a 1xx, [`ServerRequestError::Header`] for a `phrase` that is
    /// empty or holds a control character, [`ServerRequestError::ImplicitEnd`],
    /// [`ServerRequestError::Missing`] for an empty `rtp_info`, and [`ServerRequestError::RtpInfo`] when
    /// it lacks a sequence number.
    pub fn end_of_stream(
        status: StatusCode,
        phrase: &str,
        range: TimeRange,
        rtp_info: RtpInfo,
    ) -> Result<Self, ServerRequestError> {
        if status.is_informational() {
            return Err(ServerRequestError::Status(status));
        }
        if !has_explicit_end(&range) {
            return Err(ServerRequestError::ImplicitEnd);
        }
        Ok(Self(News::EndOfStream {
            status: RequestStatus::new(CSeq::FIRST, status, phrase)?,
            range,
            rtp_info: with_each(rtp_info, "seq", |source| source.seq().is_some())?,
            stream: None,
        }))
    }

    /// The media properties or the media that there is have changed (§13.5.2). `range` starts at the
    /// current point and has what is still to be played. For time-progressing media this is to be sent
    /// about every five minutes too, and the host keeps that time.
    ///
    /// # Errors
    /// [`ServerRequestError::Missing`] for empty `properties` or an empty `media_range`, and
    /// [`ServerRequestError::ImplicitStart`].
    pub fn media_properties_update(
        properties: MediaProperties,
        media_range: MediaRange,
        range: TimeRange,
    ) -> Result<Self, ServerRequestError> {
        Ok(Self(News::Properties {
            media: known(properties, media_range)?,
            range: starting(range)?,
        }))
    }

    /// The server had to change the scale (§13.5.3). `range` starts where the new one begins, and
    /// `rtp_info` has the RTP time of that point in every stream.
    ///
    /// # Errors
    /// [`ServerRequestError::ImplicitStart`], [`ServerRequestError::Missing`] for an empty `rtp_info`,
    /// and [`ServerRequestError::RtpInfo`] when it lacks an RTP time.
    pub fn scale_change(
        scale: Scale,
        range: TimeRange,
        rtp_info: RtpInfo,
    ) -> Result<Self, ServerRequestError> {
        Ok(Self(News::Scale {
            scale,
            range: starting(range)?,
            rtp_info: with_each(rtp_info, "rtptime", |source| source.rtptime().is_some())?,
            media: None,
        }))
    }

    /// The same end of the stream, but only of `stream`, whose media is shorter than that of the others.
    /// One for all of them is to follow (§13.5.1). It changes nothing in another notice: those are about
    /// the whole session.
    #[must_use]
    pub fn for_stream(mut self, ended: StreamHandle) -> Self {
        if let News::EndOfStream { stream, .. } = &mut self.0 {
            *stream = Some(ended);
        }
        self
    }

    /// The same change of the scale, with what is there now: mandatory for time-progressing media, and
    /// when other scales are supported from now on (§13.5.3). It changes nothing in another notice.
    ///
    /// # Errors
    /// [`ServerRequestError::Missing`] for empty `properties` or an empty `media_range`.
    pub fn with_media(
        mut self,
        properties: MediaProperties,
        media_range: MediaRange,
    ) -> Result<Self, ServerRequestError> {
        let now = known(properties, media_range)?;
        if let News::Scale { media, .. } = &mut self.0 {
            *media = Some(now);
        }
        Ok(self)
    }
}

impl News {
    pub(super) const fn reason(&self) -> NotifyReason {
        match self {
            Self::EndOfStream { .. } => NotifyReason::EndOfStream,
            Self::Properties { .. } => NotifyReason::MediaPropertiesUpdate,
            Self::Scale { .. } => NotifyReason::ScaleChange,
        }
    }

    pub(super) const fn range(&self) -> &TimeRange {
        let (Self::EndOfStream { range, .. }
        | Self::Properties { range, .. }
        | Self::Scale { range, .. }) = self;
        range
    }

    pub(super) const fn rtp_info(&self) -> Option<&RtpInfo> {
        match self {
            Self::EndOfStream { rtp_info, .. } | Self::Scale { rtp_info, .. } => Some(rtp_info),
            Self::Properties { .. } => None,
        }
    }

    pub(super) const fn media(&self) -> Option<&(MediaProperties, MediaRange)> {
        match self {
            Self::EndOfStream { .. } => None,
            Self::Properties { media, .. } => Some(media),
            Self::Scale { media, .. } => media.as_ref(),
        }
    }

    pub(super) const fn stream(&self) -> Option<StreamHandle> {
        match self {
            Self::EndOfStream { stream, .. } => *stream,
            _ => None,
        }
    }

    /// `played` is the number of the PLAY, and `scale` the one in use.
    pub(super) fn headers(&self, played: CSeq, scale: Scale) -> Headers {
        let scale = match self {
            Self::EndOfStream { .. } => Some(scale).filter(|scale| *scale != Scale::NORMAL),
            Self::Properties { .. } => None,
            Self::Scale { scale, .. } => Some(*scale),
        };
        let status = match self {
            Self::EndOfStream { status, .. } => Some(status.clone().about(played).to_string()),
            _ => None,
        };
        let (properties, media_range) = self.media().map(|(p, r)| (p, r)).unzip();
        let fields: [(WireName, Option<String>); 7] = [
            (headers::NOTIFY_REASON, Some(self.reason().to_string())),
            (headers::REQUEST_STATUS, status),
            (headers::RANGE, Some(self.range().to_string())),
            (headers::SCALE, scale.map(|scale| scale.to_string())),
            (headers::RTP_INFO, self.rtp_info().map(ToString::to_string)),
            (
                headers::MEDIA_PROPERTIES,
                properties.map(ToString::to_string),
            ),
            (headers::MEDIA_RANGE, media_range.map(ToString::to_string)),
        ];
        let fields = fields.into_iter();
        fields
            .filter_map(|(name, value)| Some((name, value?)))
            .collect()
    }
}

/// Whether the time of a reason leaves the client something to wait for.
fn is_immediate(reason: &TerminateReason) -> bool {
    reason.time().is_none()
}

/// A REDIRECT of one session (RFC 7826 §13.10). [`Server::redirect`](super::Server::redirect) sends it.
#[derive(Debug, Clone)]
pub struct SessionRedirect {
    location: Url,
    reason: TerminateReason,
}

impl SessionRedirect {
    /// `location` is the resource that goes on with the media. A `time` in `reason` is when this server
    /// stops: without one the client leaves at once.
    ///
    /// # Errors
    /// [`ServerRequestError::Location`] for a URI without a host, or with nothing else.
    pub fn new(location: Url, reason: TerminateReason) -> Result<Self, ServerRequestError> {
        if !location.has_host() || matches!(location.path(), "" | "/") {
            return Err(ServerRequestError::Location);
        }
        Ok(Self { location, reason })
    }

    pub(super) fn is_immediate(&self) -> bool {
        is_immediate(&self.reason)
    }

    pub(super) fn headers(&self) -> Headers {
        vec![
            (headers::LOCATION, location_value(&self.location)),
            (headers::TERMINATE_REASON, self.reason.to_string()),
        ]
    }
}

/// A REDIRECT of a connection, with every session on it (RFC 7826 §13.10).
/// [`Server::redirect_connection`](super::Server::redirect_connection) sends it.
#[derive(Debug, Clone)]
pub struct ConnectionRedirect {
    location: Option<Url>,
    reason: TerminateReason,
}

impl ConnectionRedirect {
    /// A `time` in `reason` is when this server stops: without one the client leaves at once.
    #[must_use]
    pub const fn new(reason: TerminateReason) -> Self {
        Self {
            location: None,
            reason,
        }
    }

    /// The same redirection to the server that `server` names: the scheme, the host and the port. The
    /// rest of the URI is left out, as §13.10 wants it.
    ///
    /// # Errors
    /// [`ServerRequestError::Location`] for a URI without a host.
    pub fn with_location(mut self, server: &Url) -> Result<Self, ServerRequestError> {
        let stripped = broadcast_auth::strip_userinfo(server).ok();
        let stripped = stripped.filter(Url::has_host);
        let mut server = stripped.ok_or(ServerRequestError::Location)?;
        server.set_path("");
        server.set_query(None);
        server.set_fragment(None);
        self.location = Some(server);
        Ok(self)
    }

    pub(super) fn is_immediate(&self) -> bool {
        is_immediate(&self.reason)
    }

    pub(super) fn headers(&self) -> Headers {
        let location = self.location.as_ref().map(location_value);
        let location = location.map(|location| (headers::LOCATION, location));
        let reason = (headers::TERMINATE_REASON, self.reason.to_string());
        location.into_iter().chain([reason]).collect()
    }
}
