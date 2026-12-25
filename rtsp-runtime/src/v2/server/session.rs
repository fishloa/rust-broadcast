//! One session of the server.

use std::collections::{BTreeMap, BTreeSet};

use broadcast_core::stage::Instant;
use url::Url;

use super::event::{ConnectionId, Requester, StreamHandle, Ticket};
use crate::lex::scan;
use crate::v2::{
    AcceptRanges, CSeq, MediaProperties, RangeFormat, Route, RtpInfo, Scale, Security,
    SessionEvent, SessionState, SessionToken, Target, TransportSpec,
};
use crate::{RTSP_DEFAULT_PORT, RTSPS_DEFAULT_PORT};

const TLS_SCHEME: &str = "rtsps";

/// `uri` in the one form that two spellings of it have in common: scheme and host compare without
/// case, and a port left out is the scheme's own (§4.2).
pub(super) fn canonical(uri: &Url) -> Url {
    let mut uri = uri.clone();
    let default_port = if uri.scheme() == TLS_SCHEME {
        RTSPS_DEFAULT_PORT
    } else {
        RTSP_DEFAULT_PORT
    };
    if uri.port() == Some(default_port) {
        let _ = uri.set_port(None);
    }
    if let Some(host) = uri.host_str().map(str::to_ascii_lowercase) {
        let _ = uri.set_host(Some(&host));
    }
    uri.set_fragment(None);
    uri
}

/// The streams that `rtp_info` names in a message about `request_uri`, in their [`canonical`] form
/// (§18.45). `None` when one of the names leads nowhere.
pub(super) fn named_in(rtp_info: &RtpInfo, request_uri: &Url) -> Option<BTreeSet<Url>> {
    let streams = rtp_info.streams().iter();
    let uris = streams.map(|stream| stream.resolve(request_uri).ok());
    uris.map(|uri| Some(canonical(&uri?))).collect()
}

pub(super) struct Stream {
    pub(super) handle: StreamHandle,
    /// As in the SETUP, which is how `RTP-Info` has to name it (§18.45).
    pub(super) uri: Url,
    /// In its [`canonical`] form.
    pub(super) place: Url,
    pub(super) transport: TransportSpec,
    /// The connection its interleaved channels are on.
    pub(super) carrier: Option<ConnectionId>,
}

impl Stream {
    pub(super) fn is_detached(&self) -> bool {
        self.carrier.is_none() && matches!(self.transport.route(), Route::Interleaved(_))
    }
}

/// What a request about a PLAY needs of it.
pub(super) struct Played {
    pub(super) cseq: CSeq,
    /// The format of the `Range` in the answer.
    pub(super) format: RangeFormat,
    pub(super) scale: Scale,
}

pub(super) struct Session {
    pub(super) token: SessionToken,
    pub(super) state: SessionState,
    pub(super) streams: Vec<Stream>,
    /// In its [`canonical`] form.
    pub(super) aggregate: Option<Url>,
    /// The same as the host has it, to name the session by in a request to the client.
    pub(super) control: Option<Url>,
    /// Who made it.
    pub(super) owner: Requester,
    /// What protected the connection it was made over.
    pub(super) security: Security,
    /// The connection it was made over, which may be gone.
    pub(super) made_on: ConnectionId,
    /// When the client showed last that it is there (§10.5).
    pub(super) heard_at: Instant,
    /// When its time is up. `None` while it is not counted, and then it starts anew.
    pub(super) due: Option<Instant>,
    /// The connection that named it last (§10.2).
    pub(super) connection: Option<ConnectionId>,
    /// The time formats the client can read, and those of the media.
    pub(super) client_formats: AcceptRanges,
    pub(super) media_formats: AcceptRanges,
    pub(super) properties: MediaProperties,
    /// The format of the last `Range` in a PLAY.
    pub(super) play_format: Option<RangeFormat>,
    /// The last PLAY that was carried out.
    pub(super) played: Option<Played>,
    /// Whether media went to the client since the time was last looked at.
    pub(super) has_sent: bool,
    /// The binding of `Pipelined-Requests` that leads to it.
    pub(super) pipeline: Option<(ConnectionId, u64)>,
    /// The request in it that the host is working on. The next one waits (§12), whatever connection
    /// it comes over.
    pub(super) busy: Option<Ticket>,
    /// The connection whose request was waiting and goes next.
    pub(super) turn: Option<ConnectionId>,
    /// The connections that wait, in the order they came. While there is one, the session is busy or
    /// it is somebody's turn.
    pub(super) waiters: BTreeMap<u64, ConnectionId>,
}

impl Session {
    /// The URI that stands for the whole session: the aggregate control URI, or that of its only stream
    /// (§13.3).
    pub(super) fn control_uri(&self) -> Option<&Url> {
        let first = || self.streams.first().map(|stream| &stream.uri);
        self.control.as_ref().or_else(first)
    }

    pub(super) fn apply(&mut self, event: SessionEvent) {
        if let Ok(next) = self.state.on_event(self.streams.len(), event) {
            self.state = next.state();
        }
    }

    /// Whether media went out since the last call that says something of the client: the session plays,
    /// and all of it goes over connections that are there. One stream over UDP goes on without it.
    pub(super) fn take_media(&mut self) -> bool {
        let is_carried = self.streams.iter().all(|stream| stream.carrier.is_some());
        core::mem::take(&mut self.has_sent) && is_carried && self.state == SessionState::Play
    }

    /// Whether `rtp_info` names no stream but those of the session.
    pub(super) fn has_all_in(&self, rtp_info: &RtpInfo, request_uri: &Url) -> bool {
        let named = named_in(rtp_info, request_uri);
        named.is_some_and(|named| named.iter().all(|uri| self.stream(uri).is_some()))
    }

    pub(super) fn stream(&self, uri: &Url) -> Option<&Stream> {
        self.streams.iter().find(|stream| stream.place == *uri)
    }

    /// What `uri`, in its [`canonical`] form, stands for in this session.
    pub(super) fn target(&self, uri: &Url) -> Option<Target> {
        if self.stream(uri).is_some() {
            return Some(Target::Stream);
        }
        (self.aggregate.as_ref() == Some(uri)).then_some(Target::Aggregate)
    }

    /// Whether the aggregate control URI can stand for more than one stream: it is another than that
    /// of each (§13.3).
    pub(super) fn can_aggregate(&self) -> bool {
        self.aggregate
            .as_ref()
            .is_some_and(|aggregate| self.stream(aggregate).is_none())
    }

    /// Whether a `Range` in `format` can be sent to the client: one it named in `Accept-Ranges`
    /// (§18.5), or used itself in a PLAY.
    pub(super) fn is_readable(&self, format: &RangeFormat) -> bool {
        self.media_formats.formats().contains(format)
            && (self.client_formats.formats().contains(format)
                || self.play_format.as_ref() == Some(format))
    }

    /// The formats of the media that the client can read, and `asked`, which it has just used.
    pub(super) fn readable_formats(&self, asked: Option<&RangeFormat>) -> AcceptRanges {
        let media = self.media_formats.formats().iter();
        let readable = media.filter(|format| self.is_readable(format) || asked == Some(*format));
        // Every SETUP has made sure that there is one.
        AcceptRanges::new(readable.cloned()).unwrap_or_else(|_| self.media_formats.clone())
    }

    /// The format to use when the request has none (§13.4.1): that of the last PLAY, else NPT.
    pub(super) fn default_format(&self) -> RangeFormat {
        let last = self.play_format.clone();
        let readable = self.readable_formats(None);
        let first = || readable.formats().first().cloned();
        last.filter(|format| self.is_readable(format))
            .or_else(|| Some(RangeFormat::Npt).filter(|npt| self.is_readable(npt)))
            .or_else(first)
            .unwrap_or(RangeFormat::Npt)
    }
}

/// A `Pipelined-Requests` identifier. RFC 7826 §20.2.3 allows 8 digits, and GStreamer sends up to 10;
/// all that the server does with the number is to compare it.
pub(super) fn pipeline_number(text: &str) -> Option<u64> {
    scan::number(&scan::unfold(text)?, crate::v2::value::LONG_DIGITS)
}
