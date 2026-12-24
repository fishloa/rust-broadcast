//! What the requests of the server say (RFC 7826 §13.5, §13.7.2, §13.10), read best effort.

use broadcast_core::stage::Instant;
use rtsp_types::Request;
use rtsp_types::headers;
use url::Url;

use super::event::RequestId;
use super::read::HeaderReader;
use crate::v2::{
    Date, HeaderName, MediaProperties, MediaRange, NotifyReason, RequestStatus, RtpInfo, Scale,
    TerminateReason, TimeRange,
};

/// A PLAY_NOTIFY of the server (RFC 7826 §13.5), which the client has answered with 200. A header the
/// server left out, or wrote so that it cannot be used, is `None`;
/// [`Event::Damage`](super::Event::Damage) says which it was, as far as RFC 7826 wants the header there.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    reason: NotifyReason,
    uri: Option<Url>,
    date: Option<Date>,
    request_status: Option<RequestStatus>,
    request: Option<RequestId>,
    range: Option<TimeRange>,
    scale: Option<Scale>,
    rtp_info: Option<RtpInfo>,
    media_properties: Option<MediaProperties>,
    media_range: Option<MediaRange>,
}

impl Notification {
    pub(super) fn read(
        reason: NotifyReason,
        request: &Request<Vec<u8>>,
        headers: &mut HeaderReader<'_>,
    ) -> Self {
        let notification = Self {
            uri: request.request_uri().cloned(),
            date: headers.value(HeaderName::Date, Date::parse),
            request_status: headers.value(HeaderName::RequestStatus, RequestStatus::parse),
            request: None,
            range: headers.value(HeaderName::Range, TimeRange::parse),
            scale: headers.value(HeaderName::Scale, Scale::parse),
            rtp_info: headers.value(HeaderName::RtpInfo, RtpInfo::parse),
            media_properties: headers.value(HeaderName::MediaProperties, MediaProperties::parse),
            media_range: headers.value(HeaderName::MediaRange, MediaRange::parse),
            reason,
        };
        notification.report_missing(headers);
        notification
    }

    /// What §13.5.1 to §13.5.3 want for each reason. `Scale` at the end of a stream is there unless it
    /// is 1, and `Media-Range` and `Media-Properties` with a new scale only for some media, so their
    /// absence says nothing.
    fn report_missing(&self, headers: &mut HeaderReader<'_>) {
        let wanted: &[HeaderName] = match self.reason {
            NotifyReason::EndOfStream => &[
                HeaderName::RequestStatus,
                HeaderName::Range,
                HeaderName::RtpInfo,
            ],
            NotifyReason::MediaPropertiesUpdate => &[
                HeaderName::Date,
                HeaderName::MediaProperties,
                HeaderName::MediaRange,
                HeaderName::Range,
            ],
            NotifyReason::ScaleChange => &[
                HeaderName::Date,
                HeaderName::Range,
                HeaderName::Scale,
                HeaderName::RtpInfo,
            ],
            NotifyReason::Extension(_) => &[],
        };
        for header in wanted {
            headers.need_typed(*header);
        }
    }

    pub(super) fn about(mut self, request: Option<RequestId>) -> Self {
        self.request = request;
        self
    }

    /// What happened: never an extension, which the client answers with 465 and does not report as a
    /// notification.
    #[must_use]
    pub const fn reason(&self) -> &NotifyReason {
        &self.reason
    }

    /// The aggregate control URI, or that of the one stream the notification is about.
    #[must_use]
    pub const fn uri(&self) -> Option<&Url> {
        self.uri.as_ref()
    }

    /// When the server sent it.
    #[must_use]
    pub const fn date(&self) -> Option<Date> {
        self.date
    }

    /// How the request that is over ended. Its `CSeq` is one of the connection it was sent on; see
    /// [`request`](Self::request).
    #[must_use]
    pub const fn request_status(&self) -> Option<&RequestStatus> {
        self.request_status.as_ref()
    }

    /// The PLAY that [`request_status`](Self::request_status) is about: `None` unless it is the last one
    /// of the session that succeeded. A new connection counts from the start again, so a notification
    /// about a PLAY of an earlier connection can be mistaken for one about this (RFC 7826 §18.42).
    #[must_use]
    pub const fn request(&self) -> Option<RequestId> {
        self.request
    }

    /// Where the media ends (end-of-stream), what is still to be played (media-properties-update), or
    /// where the new scale begins (scale-change).
    #[must_use]
    pub const fn range(&self) -> Option<&TimeRange> {
        self.range.as_ref()
    }

    /// The playback rate.
    #[must_use]
    pub const fn scale(&self) -> Option<Scale> {
        self.scale
    }

    /// The last packet of each stream (end-of-stream), or the first with the new scale (scale-change).
    /// [`StreamInfo::resolve`](crate::v2::StreamInfo::resolve) takes [`Self::uri`].
    #[must_use]
    pub const fn rtp_info(&self) -> Option<&RtpInfo> {
        self.rtp_info.as_ref()
    }

    /// What kind of media it is now.
    #[must_use]
    pub const fn media_properties(&self) -> Option<&MediaProperties> {
        self.media_properties.as_ref()
    }

    /// What there is of the media now.
    #[must_use]
    pub const fn media_range(&self) -> Option<&MediaRange> {
        self.media_range.as_ref()
    }
}

/// Where a server sends the client: the `Location` of a REDIRECT (RFC 7826 §13.10) or of a 3rr answer
/// (§18.28).
///
/// It is the URL as the server wrote it, so it can hold credentials in its user information, and the
/// host that follows it needs them as they are: [`url`](Self::url) and [`Deref`](core::ops::Deref) give
/// it whole. `Debug` hides them, because a `{:?}` of an event ends up in logs the host did not mean to
/// put a password in: the user name and password are `redacted`, the rest is shown. No server vouches
/// for what a REDIRECT says (§19.1), so a host should not send its own credentials to a `Location`
/// without deciding that it may.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Location(Url);

impl Location {
    pub(super) const fn new(url: Url) -> Self {
        Self(url)
    }

    /// The URL, user information included.
    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.0
    }

    /// The URL, user information included.
    #[must_use]
    pub fn into_url(self) -> Url {
        self.0
    }
}

impl core::ops::Deref for Location {
    type Target = Url;

    fn deref(&self) -> &Url {
        &self.0
    }
}

impl core::fmt::Debug for Location {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        const REDACTED: &str = "redacted";
        let mut shown = self.0.clone();
        let has_userinfo = !shown.username().is_empty() || shown.password().is_some();
        let hidden = !has_userinfo
            || shown.set_password(None).is_ok() && shown.set_username(REDACTED).is_ok();
        if hidden {
            f.debug_tuple("Location").field(&shown.as_str()).finish()
        } else {
            f.debug_tuple("Location").field(&REDACTED).finish()
        }
    }
}

/// When a [`Redirect`] takes effect.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RedirectDue {
    /// Now: the sessions are over, as the [`Event::SessionEnded`](super::Event::SessionEnded) that
    /// follow say.
    Immediately,
    /// At this time of the host's monotonic clock. Until then the sessions go on.
    At(Instant),
    /// Later than the clock can say, so never.
    Never,
}

impl RedirectDue {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Immediately => "immediately",
            Self::At(_) => "at a time",
            Self::Never => "never",
        }
    }
}

broadcast_core::impl_spec_display!(RedirectDue);

/// A REDIRECT of the server (RFC 7826 §13.10), which the client has answered with 200.
///
/// Nobody vouches for it: RTSP has no authentication of the server's requests (§19.1), so without TLS
/// whoever can write to the connection can send one. The client does not go to
/// [`location`](Self::location). To follow it, make a new [`Client`](super::Client), and decide whether
/// that server may have the credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct Redirect {
    uri: Option<Url>,
    location: Option<Location>,
    reason: Option<TerminateReason>,
    date: Option<Date>,
    due: RedirectDue,
}

impl Redirect {
    /// `server` is the base of a `Location` that is not absolute.
    pub(super) fn read(
        request: &Request<Vec<u8>>,
        headers: &mut HeaderReader<'_>,
        in_session: bool,
        now: Instant,
    ) -> Self {
        const TIME: &str = "time";
        let uri = request.request_uri().cloned();
        let location = headers
            .absolute_uri(&headers::LOCATION, "Location")
            .map(Location::new);
        let reason = headers.value(HeaderName::TerminateReason, TerminateReason::parse);
        let date = headers.value(HeaderName::Date, Date::parse);
        if in_session {
            headers.need(&headers::LOCATION, "Location");
        }
        headers.need_typed(HeaderName::TerminateReason);
        let time = reason.as_ref().and_then(TerminateReason::time);
        let due = match (time, date) {
            (None, _) => RedirectDue::Immediately,
            (Some(_), None) => {
                headers.unusable(TIME, "no Date to count from");
                RedirectDue::Immediately
            }
            (Some(time), Some(date)) => now
                .checked_add(date.until(time))
                .map_or(RedirectDue::Never, RedirectDue::At),
        };
        Self {
            uri,
            location,
            reason,
            date,
            due,
        }
    }

    /// The resource that moves. `None` for `*`.
    #[must_use]
    pub const fn uri(&self) -> Option<&Url> {
        self.uri.as_ref()
    }

    /// Where it moves to: a whole URI when one session is redirected, only a host and a port when the
    /// connection is. `None` when the server gave none, or one that is not an absolute URI (§13.10
    /// wants a complete one, §18.28 an absolute one): a relative reference would name this server, the
    /// one that is leaving, so it is reported as [`Event::Damage`](super::Event::Damage) and not guessed.
    /// The redirection takes effect all the same.
    #[must_use]
    pub const fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// Why, with the time as the server wrote it and its message for the user.
    #[must_use]
    pub const fn reason(&self) -> Option<&TerminateReason> {
        self.reason.as_ref()
    }

    /// When the server sent it, by its clock.
    #[must_use]
    pub const fn date(&self) -> Option<Date> {
        self.date
    }

    /// When it takes effect: the `time` of the server less its `Date`, after the request arrived. Both
    /// are the server's, so no other clock matters. `Date` has whole seconds and the request took time
    /// to arrive, so the server may stop up to a second and that delay earlier.
    ///
    /// Without a usable `Date` nobody can tell when `time` is, and the redirection is immediate.
    #[must_use]
    pub const fn due(&self) -> RedirectDue {
        self.due
    }
}

/// A TEARDOWN of the server (RFC 7826 §13.7.2), which the client has answered with 200.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerTeardown {
    reason: Option<TerminateReason>,
}

impl ServerTeardown {
    pub(super) fn read(headers: &mut HeaderReader<'_>) -> Self {
        let reason = headers.value(HeaderName::TerminateReason, TerminateReason::parse);
        headers.need_typed(HeaderName::TerminateReason);
        Self { reason }
    }

    /// Why, with the message of the server for the user.
    #[must_use]
    pub const fn reason(&self) -> Option<&TerminateReason> {
        self.reason.as_ref()
    }
}
