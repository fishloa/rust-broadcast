//! One session of the server.

use url::Url;

use super::event::{ConnectionId, StreamHandle, Ticket};
use crate::lex::scan;
use crate::v2::{
    AcceptRanges, MediaProperties, RangeFormat, Route, SessionState, SessionToken, Target,
    TransportSpec,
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

#[derive(Debug)]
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

pub(super) struct Session {
    pub(super) token: SessionToken,
    pub(super) state: SessionState,
    pub(super) streams: Vec<Stream>,
    /// In its [`canonical`] form.
    pub(super) aggregate: Option<Url>,
    /// The connection that named it last (§10.2).
    pub(super) connection: Option<ConnectionId>,
    /// The time formats the client can read, and those of the media.
    pub(super) client_formats: AcceptRanges,
    pub(super) media_formats: AcceptRanges,
    pub(super) properties: MediaProperties,
    /// The format of the last `Range` in a PLAY.
    pub(super) play_format: Option<RangeFormat>,
    /// The binding of `Pipelined-Requests` that leads to it.
    pub(super) pipeline: Option<(ConnectionId, u64)>,
    /// The request in it that the host is working on. The next one waits (§12), whatever connection
    /// it comes over.
    pub(super) busy: Option<Ticket>,
    pub(super) waiters: Vec<ConnectionId>,
}

impl Session {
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

    /// The format to use when the client does not say (§13.4.1).
    pub(super) fn default_format(&self) -> RangeFormat {
        let theirs = self.client_formats.formats();
        let ours = self.media_formats.formats();
        let mut common = ours.iter().filter(|format| theirs.contains(format));
        let last = self.play_format.as_ref();
        last.or_else(|| common.clone().find(|format| **format == RangeFormat::Npt))
            .or_else(|| common.next())
            .cloned()
            .unwrap_or(RangeFormat::Npt)
    }
}

/// A `Pipelined-Requests` identifier. RFC 7826 §20.2.3 allows 8 digits, and GStreamer sends up to 10;
/// all that the server does with the number is to compare it.
pub(super) fn pipeline_number(text: &str) -> Option<u64> {
    scan::number(&scan::unfold(text)?, crate::v2::value::LONG_DIGITS)
}
