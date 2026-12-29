//! Client-side RTSP session engine — RFC 2326 Appendix A.1.
//!
//! [`ClientSession`] is a sans-IO driver: request-builder methods return the
//! outbound bytes to send, and [`ClientSession::handle_data`] consumes inbound
//! bytes (responses and interleaved `$` frames) and returns typed
//! [`ClientEvent`]s. It holds the session state, the next `CSeq`, the negotiated
//! `Session` id and timeout, optional credentials, and the digest
//! [`Authenticator`].
//!
//! Behaviour implemented here (see `private/specs-verified/rtp/rtsp-runtime/state-machines.md`,
//! `private/specs-verified/rtp/rtsp-runtime/methods-and-status.md`,
//! `private/specs-verified/rtp/rtsp-runtime/auth.md`):
//!
//! - Request builders reject any method not valid in the current state
//!   ([`Error::MethodNotValidInState`]) before emitting bytes.
//! - Every request carries an incrementing `CSeq`, the `Session` id once known,
//!   and (once authenticated) a freshly-computed `Authorization` header.
//! - A `2xx` response advances the state per the §A.1 table; a `3xx` resets it
//!   to `Init`.
//! - A `401` with configured credentials transparently re-sends the request
//!   with `Authorization` (a new `CSeq`), including on `stale=true`.
//! - The `Session` id and timeout are captured from the SETUP response.
//! - Interleaved frames are surfaced as [`ClientEvent::MediaData`].

use std::collections::HashMap;
use std::time::Duration;

use crate::{Method, StatusCode};
use broadcast_core::damage::Damage;
use broadcast_core::stage::Instant;
use rtsp_types::{Message, Request, Response, Version, headers};

use crate::error::{Error, Result};
use crate::inlet::{Inflow, Inlet};
use crate::session_id::SessionId;
use crate::state::{SessionState, client_next_state};
use crate::transport::Transport;
use broadcast_auth::{Authenticator, Credentials, RequestContext};

/// A message body type: owned bytes.
type Body = Vec<u8>;

/// RFC 2326 §12.37: the `Session` timeout when the server declares none.
const DEFAULT_SESSION_TIMEOUT_SECS: u64 = 60;

/// The `Public` value of the answer to a server's `OPTIONS`.
const ANSWERED_METHODS: &str = "OPTIONS, GET_PARAMETER, SET_PARAMETER";

/// The keepalive is sent at `timeout / KEEPALIVE_FRACTION_DEN` after the last
/// activity, so one lost keepalive still leaves time for a retry.
pub(crate) const KEEPALIVE_FRACTION_DEN: u32 = 2;

/// Record of a request the client has sent and is awaiting a response for.
#[derive(Clone)]
struct Pending {
    method: Method,
    uri: String,
    /// The full request, retained so it can be re-signed and re-sent on a 401.
    request: Request<Body>,
    /// Auth retries already attempted for this logical request.
    auth_retries: u8,
    /// The `CSeq` this request was re-signed from after a `401` (it is the same request).
    retried_from: Option<u32>,
}

/// The request's headers carry the `Authorization` value, so they never render.
impl core::fmt::Debug for Pending {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Pending")
            .field("method", &self.method)
            .field("uri", &self.uri)
            .field("request", &"<redacted>")
            .field("auth_retries", &self.auth_retries)
            .finish()
    }
}

/// A serialised request that carries an `Authorization` header: its `Debug` prints only its
/// length, so a logged [`ClientEvent`] never carries the credential.
#[derive(Clone, PartialEq, Eq)]
pub struct RequestBytes(Vec<u8>);

impl RequestBytes {
    pub(crate) const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The bytes to write to the socket.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// The bytes, by value.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl core::ops::Deref for RequestBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for RequestBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl core::fmt::Debug for RequestBytes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "RequestBytes({} bytes, redacted)", self.0.len())
    }
}

/// One stream's entry of a PLAY response `RTP-Info` header (RFC 2326 12.33).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpInfoEntry {
    /// The stream's URL.
    pub uri: String,
    /// Sequence number of the first packet of the stream, when given.
    pub seq: Option<u16>,
    /// RTP timestamp corresponding to the start time in the `Range` header, when given.
    pub rtptime: Option<u32>,
}

impl RtpInfoEntry {
    pub(crate) fn read(response: &rtsp_types::Response<Vec<u8>>) -> Vec<Self> {
        let infos = response.typed_header::<headers::RtpInfos>().ok().flatten();
        let Some(headers::RtpInfos::V1(list)) = infos.and_then(|i| i.try_into_v1().ok()) else {
            return Vec::new();
        };
        let entries = list.into_iter().map(|i| Self {
            uri: i.uri.to_string(),
            seq: i.seq,
            rtptime: i.rtptime,
        });
        entries.collect()
    }
}

/// An event produced by [`ClientSession::handle_data`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// A response was correlated to a request and the state machine updated.
    Response {
        /// The `CSeq` of the correlated request.
        cseq: u32,
        /// The method that was responded to.
        method: Method,
        /// The response status code.
        status: StatusCode,
        /// The response body (e.g. the SDP for a DESCRIBE), possibly empty.
        body: Vec<u8>,
    },
    /// The engine transparently re-sent a request with an `Authorization`
    /// header after a `401`. The caller MUST write `request` to the socket.
    AuthRetry {
        /// The method being retried.
        method: Method,
        /// The `CSeq` assigned to the retried request.
        cseq: u32,
        /// The serialized retried request bytes to send.
        request: RequestBytes,
    },
    /// The server sent a request (RFC 2326 §10 Table 2 has `OPTIONS`,
    /// `GET_PARAMETER`, `SET_PARAMETER`, `ANNOUNCE` and `REDIRECT` in that
    /// direction), such as a camera's `OPTIONS` or `GET_PARAMETER` that asks
    /// whether the client is still there. The caller MUST write `response` to
    /// the socket. A redirection is told, never followed.
    ServerRequest {
        /// The method of the request.
        method: Method,
        /// The status of the answer.
        status: StatusCode,
        /// The serialized answer to send.
        response: Vec<u8>,
    },
    /// Interleaved binary media data (RFC 2326 §10.12).
    MediaData {
        /// The interleaved channel id.
        channel: u8,
        /// The payload bytes (one upper-layer PDU).
        data: bytes::Bytes,
    },
    /// Content the session skipped or repaired — the one
    /// [`broadcast_core::damage::Damage`] report, in wire order with the
    /// events around it. Whether it also stops the session is the caller's
    /// [`RtspClientConfig::damage_policy`](crate::RtspClientConfig::damage_policy).
    /// Boxed because this event is embedded in [`Error::UnexpectedEvent`],
    /// and an unboxed report would enlarge every `Result` in the crate.
    Damage(Box<broadcast_core::damage::Damage>),
}

/// What [`ClientSession::handle_data`] decoded from one chunk of inbound
/// bytes: every event produced, and the terminal error that stopped decoding,
/// if any. The events are valid even when `error` is `Some` — they were
/// decoded before the failure and are never discarded with it.
#[must_use = "an unchecked outcome silently ignores a terminal protocol error"]
#[derive(Debug)]
pub struct HandleOutcome {
    /// Events decoded from the input, in wire order.
    pub events: Vec<ClientEvent>,
    /// The terminal error that ended decoding (framing lost), if any.
    pub error: Option<Error>,
}

impl HandleOutcome {
    /// All-or-nothing view: `Ok(events)` when decoding ran clean, else the
    /// error (dropping the events - prefer reading the fields when they
    /// matter).
    pub fn into_result(self) -> Result<Vec<ClientEvent>> {
        match self.error {
            Some(e) => Err(e),
            None => Ok(self.events),
        }
    }
}

/// A driveable RTSP client session (RFC 2326 §A.1).
#[derive(Debug)]
pub struct ClientSession {
    state: SessionState,
    next_cseq: u32,
    session_id: Option<String>,
    session_timeout: Option<u64>,
    /// The methods the server advertised in the `Public` header of its most
    /// recent `OPTIONS` response (RFC 2326 §12.28), which decide the
    /// keepalive method ([`ClientSession::keepalive_method`]).
    public_methods: Vec<String>,
    credentials: Option<Credentials>,
    authenticator: Option<Authenticator>,
    negotiated_transport: Option<Transport>,
    pending: HashMap<u32, Pending>,
    /// Accumulates inbound bytes across `handle_data` calls (partial frames /
    /// partial messages).
    inlet: Inlet,
    user_agent: String,
    /// When the caller last reported traffic (see [`ClientSession::mark_activity`]),
    /// on the caller's own monotonic clock.
    last_activity: Option<Instant>,
    /// The URI of the most recent request, reused for the keepalive.
    last_uri: Option<String>,
    /// Recoverable `Session` header problems seen so far (see `session_warnings`).
    session_warnings: Vec<String>,
    /// Total `Session` warnings ever recorded (the list keeps only the latest).
    session_warning_total: usize,
    /// The most recent `WWW-Authenticate` (else `Proxy-Authenticate`) value seen on any response.
    last_challenge: Option<String>,
    /// `Content-Base` (else `Content-Location`) of the most recent successful DESCRIBE response.
    content_base: Option<String>,
    /// `Location` of the most recent redirection (3xx) response, cleared by any other response.
    redirect_location: Option<String>,
    rtp_info: Vec<RtpInfoEntry>,
    /// `Range` of the most recent successful PLAY response (RFC 2326 §12.29):
    /// the range of time actually being played.
    range: Option<crate::range::Range>,
    /// What each damage report means for this session.
    damage_policy: broadcast_core::damage::DamagePolicy,
    limits: crate::limits::RtspLimits,
}

impl ClientSession {
    /// Creates a fresh client session in the `Init` state, configured by
    /// `config`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidLimits`] when a field of the config's
    /// [`RtspLimits`](crate::RtspLimits) is zero.
    pub fn new(config: crate::config::RtspClientConfig) -> Result<Self> {
        config.limits.validate()?;
        Ok(ClientSession {
            state: SessionState::Init,
            next_cseq: config.initial_cseq,
            session_id: None,
            session_timeout: None,
            public_methods: Vec::new(),
            credentials: None,
            authenticator: None,
            negotiated_transport: None,
            pending: HashMap::new(),
            inlet: Inlet::new(&config.limits),
            user_agent: config.user_agent,
            last_activity: None,
            last_uri: None,
            session_warnings: Vec::new(),
            session_warning_total: 0,
            last_challenge: None,
            content_base: None,
            redirect_location: None,
            rtp_info: Vec::new(),
            range: None,
            damage_policy: config.damage_policy,
            limits: config.limits,
        })
    }

    /// Attaches credentials so the engine can answer `401` challenges (§14).
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.set_credentials(credentials);
        self
    }

    /// Attaches credentials in place, as [`ClientSession::with_credentials`] does.
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = Some(credentials);
    }

    /// The most recent `WWW-Authenticate` (else `Proxy-Authenticate`) header value seen on any
    /// response, kept even when no credentials are configured so the caller can learn the scheme
    /// and realm to ask for.
    pub fn last_challenge(&self) -> Option<&str> {
        self.last_challenge.as_deref()
    }

    /// Attaches `credentials` to a live session and, when `challenge` (else the last challenge
    /// seen) is available, builds the authenticator from it so the very next request already
    /// carries an `Authorization` header instead of waiting for another `401`.
    ///
    /// # Errors
    /// [`Error::Auth`] when the challenge cannot be answered with these credentials.
    pub fn authenticate_with(
        &mut self,
        credentials: Credentials,
        challenge: Option<&str>,
    ) -> Result<()> {
        let line = challenge
            .map(str::to_string)
            .or_else(|| self.last_challenge.clone());
        self.authenticator = match line {
            Some(line) => Some(Authenticator::from_challenge(&line, credentials.clone())?),
            None => None,
        };
        self.credentials = Some(credentials);
        Ok(())
    }

    /// Overrides the `User-Agent` header value sent on requests.
    ///
    /// # Errors
    /// [`Error::HeaderSerialize`] when `ua` holds a control character, which
    /// would inject a header (or end the header block) on the wire.
    pub fn with_user_agent(mut self, ua: impl Into<String>) -> Result<Self> {
        self.user_agent = crate::error::header_value(&ua.into(), "User-Agent")?;
        Ok(self)
    }

    /// The bounds this session was built with.
    pub fn limits(&self) -> crate::limits::RtspLimits {
        self.limits
    }

    /// The current session state.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// The `CSeq` the next request-builder call (`options`/`describe`/…) will
    /// assign. Lets an IO adapter capture which response it must wait for
    /// *before* building the request, since building it also consumes this
    /// value (audit run-09 W7: `io::AsyncRtspClient::exchange` needs this to
    /// tell "the" response apart from a stray one for an abandoned request).
    pub fn peek_next_cseq(&self) -> u32 {
        self.next_cseq
    }

    /// The `CSeq` that the request waiting under `cseq` was re-signed from after a `401`, when
    /// that `CSeq` is a retry. The engine of [`crate::v1`] tells the two requests apart.
    pub(crate) fn retried_from(&self, cseq: u32) -> Option<u32> {
        self.pending.get(&cseq)?.retried_from
    }

    /// Forgets a request the engine built but did not queue (over its bound): its pending entry
    /// is dropped, so no answer is waited for. The `CSeq` it took stays used.
    pub(crate) fn forget_request(&mut self, cseq: u32) {
        self.pending.remove(&cseq);
    }

    fn record_session_warning(&mut self, w: String) {
        self.session_warning_total += 1;
        if self.session_warnings.len() >= self.limits.max_session_warnings {
            self.session_warnings.remove(0);
        }
        self.session_warnings.push(w);
    }

    /// Total number of `Session` warnings recorded, including ones that have
    /// since been dropped from [`session_warnings`](Self::session_warnings).
    #[cfg(test)]
    pub(crate) fn session_warning_count(&self) -> usize {
        self.session_warning_total
    }

    /// Warnings about `Session` response headers (a malformed or zero `timeout`
    /// that fell back to the 60 s default, or an unusable header), oldest first.
    pub fn session_warnings(&self) -> &[String] {
        &self.session_warnings
    }

    /// True if a partial message or frame is buffered (bytes fed to
    /// [`handle_data`](Self::handle_data) that did not yet form a whole one). An
    /// adapter uses it to tell a clean end of stream from a truncated one.
    pub fn has_buffered_input(&self) -> bool {
        !self.inlet.is_empty()
    }

    /// Records that a request was written at `now`. The core never reads a
    /// clock; `now` is always caller-supplied, a
    /// [`broadcast_core::stage::Instant`] on whatever monotonic clock the
    /// caller drives the session with. Only requests count: the server's
    /// session timeout is refreshed by requests (RFC 2326 §12.37), not by
    /// inbound media or responses.
    pub fn mark_activity(&mut self, now: Instant) {
        self.last_activity = Some(now);
    }

    /// The keepalive interval: half the session timeout (the SETUP response's
    /// `timeout=`, else the RFC 2326 §12.37 default of 60 s), so one lost
    /// keepalive still leaves time for a retry, and never below
    /// [`RtspLimits::min_keepalive_interval`](crate::limits::RtspLimits::min_keepalive_interval).
    pub fn keepalive_interval(&self) -> Duration {
        let timeout =
            Duration::from_secs(self.session_timeout.unwrap_or(DEFAULT_SESSION_TIMEOUT_SECS));
        (timeout / KEEPALIVE_FRACTION_DEN).max(self.limits.min_keepalive_interval)
    }

    /// Next keepalive deadline — `last_activity + keepalive_interval()`, on the
    /// caller's own clock — once a Session id exists. `None` before SETUP,
    /// after TEARDOWN, if no activity was ever recorded, or if the deadline
    /// does not fit in the clock (then it can never be reached: the timer never
    /// fires).
    pub fn next_deadline(&self) -> Option<Instant> {
        self.session_id.as_ref()?;
        self.last_activity?.checked_add(self.keepalive_interval())
    }

    /// If `now >= next_deadline()`, the bytes of the keepalive on the last
    /// request URI (and activity is re-armed at `now`); `Ok(None)`
    /// otherwise. The method is [`ClientSession::keepalive_method`].
    pub fn on_deadline(&mut self, now: Instant) -> Result<Option<Vec<u8>>> {
        match self.next_deadline() {
            Some(deadline) if now >= deadline => {}
            _ => return Ok(None),
        }
        let Some(uri) = self.last_uri.clone() else {
            return Ok(None);
        };
        let bytes = match self.keepalive_method() {
            Method::GetParameter => self.get_parameter(&uri, b"")?,
            _ => self.options(&uri)?,
        };
        self.last_activity = Some(now);
        Ok(Some(bytes))
    }

    /// The method the keepalive uses: `GET_PARAMETER` when the server listed
    /// it in the `Public` header of its `OPTIONS` response (RFC 2326 §12.28),
    /// else `OPTIONS` — a server that did not advertise `GET_PARAMETER`, or
    /// sent no `Public` at all, need not implement it (§10.6 does not require
    /// it), and an unsupported keepalive can draw a `405`/`501` or even make a
    /// camera drop the session.
    pub fn keepalive_method(&self) -> Method {
        if self
            .public_methods
            .iter()
            .any(|m| m.eq_ignore_ascii_case("GET_PARAMETER"))
        {
            Method::GetParameter
        } else {
            Method::Options
        }
    }

    /// The methods the server advertised in the `Public` header of its most
    /// recent `OPTIONS` response (RFC 2326 §12.28), in wire order and
    /// LWS-trimmed. Empty until one is seen.
    pub fn public_methods(&self) -> &[String] {
        &self.public_methods
    }

    /// The negotiated session id, once a SETUP response has been processed.
    pub fn session_id(&self) -> Option<SessionId> {
        self.session_id
            .as_ref()
            .and_then(|id| SessionId::parse(id).ok())
    }

    /// The session timeout in seconds, if the SETUP response declared one.
    pub fn session_timeout(&self) -> Option<u64> {
        self.session_timeout
    }

    /// The transport negotiated in the SETUP response, if any.
    pub fn negotiated_transport(&self) -> Option<&Transport> {
        self.negotiated_transport.as_ref()
    }

    /// The `RTP-Info` entries (RFC 2326 12.33) of the most recent successful PLAY response.
    /// Empty when the response carried no usable `RTP-Info`.
    #[must_use]
    pub fn rtp_info(&self) -> &[RtpInfoEntry] {
        &self.rtp_info
    }

    /// Takes the `RTP-Info` entries (RFC 2326 12.33) of the most recent successful PLAY response,
    /// leaving none behind. Empty when the response carried no usable `RTP-Info`.
    pub fn take_rtp_info(&mut self) -> Vec<RtpInfoEntry> {
        core::mem::take(&mut self.rtp_info)
    }

    /// The `Range` header of the most recent successful `PLAY` response
    /// (RFC 2326 §12.29): the range of time the server says is being played.
    #[must_use]
    pub fn range(&self) -> Option<&crate::range::Range> {
        self.range.as_ref()
    }

    /// Takes the `Range` header of the most recent successful `PLAY` response,
    /// leaving none behind.
    pub fn take_range(&mut self) -> Option<crate::range::Range> {
        self.range.take()
    }

    /// Takes the transport negotiated by the most recent SETUP response, leaving none behind, so
    /// a later SETUP reply that carries no `Transport` header cannot be mistaken for it.
    pub fn take_negotiated_transport(&mut self) -> Option<Transport> {
        self.negotiated_transport.take()
    }

    /// The base URI for relative `a=control` values (RFC 2326 Appendix C.1.1): the
    /// `Content-Base` of the most recent successful DESCRIBE response, else its
    /// `Content-Location`, else `None` (the caller then uses the request URI).
    pub fn content_base(&self) -> Option<&str> {
        self.content_base.as_deref()
    }

    /// The `Location` header of the most recent redirection (3xx) response, `None` when that
    /// response carried none or the most recent response was not a redirection
    /// (`ClientEvent::Response` carries no headers).
    pub fn redirect_location(&self) -> Option<&str> {
        self.redirect_location.as_deref()
    }

    // --- Request builders -------------------------------------------------

    /// Builds an `OPTIONS` request (state-neutral).
    pub fn options(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(Method::Options, uri, None, &[])
    }

    /// Builds a `DESCRIBE` request with `Accept: application/sdp` (state-neutral).
    pub fn describe(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(
            Method::Describe,
            uri,
            None,
            &[(headers::ACCEPT, "application/sdp".to_string())],
        )
    }

    /// Builds a `SETUP` request carrying the given `Transport` (Init/Ready/…).
    pub fn setup(&mut self, uri: &str, transport: &Transport) -> Result<Vec<u8>> {
        self.build_request(
            Method::Setup,
            uri,
            None,
            &[(headers::TRANSPORT, transport.to_header_value()?)],
        )
    }

    /// Builds a `PLAY` request (valid in Ready/Playing).
    pub fn play(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(Method::Play, uri, None, &[])
    }

    /// Builds a `PLAY` request with a `Range` header (RFC 2326 §10.5,
    /// §12.29): the range of time to play.
    pub fn play_with_range(&mut self, uri: &str, range: &crate::range::Range) -> Result<Vec<u8>> {
        self.build_request(Method::Play, uri, Some(range), &[])
    }

    /// Builds a `PAUSE` request (valid in Playing/Recording).
    pub fn pause(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(Method::Pause, uri, None, &[])
    }

    /// Builds a `TEARDOWN` request (valid in any non-Init state, and Init).
    pub fn teardown(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(Method::Teardown, uri, None, &[])
    }

    /// Builds an `ANNOUNCE` request carrying an SDP body (RFC 2326 §10.3).
    pub fn announce(&mut self, uri: &str, sdp: &str) -> Result<Vec<u8>> {
        self.build_request_with_body(
            Method::Announce,
            uri,
            sdp.as_bytes(),
            &[(headers::CONTENT_TYPE, "application/sdp".to_string())],
        )
    }

    /// Builds a `RECORD` request (RFC 2326 §10.11, valid in Ready).
    pub fn record(&mut self, uri: &str) -> Result<Vec<u8>> {
        self.build_request(Method::Record, uri, None, &[])
    }

    /// Builds a `RECORD` request with a `Range` header (RFC 2326 §10.11,
    /// §12.29): the range of time to record.
    pub fn record_with_range(&mut self, uri: &str, range: &crate::range::Range) -> Result<Vec<u8>> {
        self.build_request(Method::Record, uri, Some(range), &[])
    }

    /// Builds a `GET_PARAMETER` request, optionally with a body (state-neutral;
    /// an empty body is the liveness ping).
    pub fn get_parameter(&mut self, uri: &str, body: &[u8]) -> Result<Vec<u8>> {
        self.build_request_with_body(Method::GetParameter, uri, body, &[])
    }

    fn build_request(
        &mut self,
        method: Method,
        uri: &str,
        range: Option<&crate::range::Range>,
        extra: &[(headers::HeaderName, String)],
    ) -> Result<Vec<u8>> {
        let mut all = extra.to_vec();
        if let Some(range) = range {
            all.push((headers::RANGE, range.to_string()));
        }
        self.build_request_with_body(method, uri, &[], &all)
    }

    fn build_request_with_body(
        &mut self,
        method: Method,
        uri: &str,
        body: &[u8],
        extra: &[(headers::HeaderName, String)],
    ) -> Result<Vec<u8>> {
        // Reject methods not valid in the current state (state-neutral pass).
        client_next_state(self.state, &method)?;

        let cseq = self.next_cseq;
        let request = self.assemble(method.clone(), uri, cseq, body, extra)?;
        let bytes = serialize(&Message::from(request.clone()))?;
        self.next_cseq += 1;
        self.last_uri = Some(uri.to_string());
        self.remember_pending(
            cseq,
            Pending {
                method,
                uri: uri.to_string(),
                request,
                auth_retries: 0,
                retried_from: None,
            },
        );
        Ok(bytes)
    }

    /// Records an awaited request, evicting the oldest `CSeq` once
    /// [`RtspLimits::max_pending_requests`](crate::limits::RtspLimits::max_pending_requests) are already outstanding.
    fn remember_pending(&mut self, cseq: u32, pending: Pending) {
        if self.pending.len() >= self.limits.max_pending_requests
            && let Some(oldest) = self.pending.keys().copied().min()
        {
            self.pending.remove(&oldest);
        }
        self.pending.insert(cseq, pending);
    }

    /// Assembles a `Request` with CSeq, User-Agent, Session (if known),
    /// Authorization (if authenticated), any extra headers, and the body.
    fn assemble(
        &mut self,
        method: Method,
        uri: &str,
        cseq: u32,
        body: &[u8],
        extra: &[(headers::HeaderName, String)],
    ) -> Result<Request<Body>> {
        let url = rtsp_types::Url::parse(uri).map_err(|e| {
            Error::TransportParse(crate::error::TransportParseError::Other(format!(
                "invalid request URI {uri:?}: {e}"
            )))
        })?;
        let mut builder = Request::builder(method.to_wire(), Version::V1_0)
            .request_uri(url)
            .header(headers::CSEQ, cseq.to_string())
            .header(headers::USER_AGENT, self.user_agent.clone());
        if let Some(sid) = &self.session_id {
            builder = builder.header(headers::SESSION, sid.clone());
        }
        for (name, value) in extra {
            builder = builder.header(name.clone(), value.clone());
        }
        if let Some(auth) = &mut self.authenticator {
            let ctx = RequestContext::new(method.as_str(), uri);
            let value = auth.authorization(&ctx)?;
            builder = builder.header(headers::AUTHORIZATION, value);
        }
        let request = if body.is_empty() {
            builder.build(Vec::new())
        } else {
            builder.build(body.to_vec())
        };
        Ok(request)
    }

    // --- Inbound handling -------------------------------------------------

    /// Feeds inbound bytes and returns everything decoded from them.
    ///
    /// Retains any partial trailing message or frame internally for the next
    /// call. A failure never discards what was already decoded in the same
    /// call (audit T16, #1144): the [`HandleOutcome`] carries the events
    /// produced *before* the failure together with the terminal
    /// [`HandleOutcome::error`], if any. A terminal error means the TCP
    /// framing is lost (an unparseable message head, an over-long header, an
    /// unfulfillable `Content-Length`) and the session cannot continue; an
    /// interleaved `$` frame is opaque at this layer (it is handed up whole as
    /// [`ClientEvent::MediaData`]), so a malformed RTP/RTCP payload inside one
    /// is the consumer's to skip without ending the session.
    pub fn handle_data(&mut self, data: &[u8]) -> HandleOutcome {
        let mut events = Vec::new();
        let error = self.handle_data_into(data, &mut events).err();
        HandleOutcome { events, error }
    }

    /// All-or-nothing form of [`handle_data`](Self::handle_data): `Ok(events)`
    /// when decoding ran clean, `Err` (discarding any events decoded before
    /// it) otherwise. For callers - simple scripts, tests - that treat any
    /// protocol error as fatal; a long-lived session should use
    /// [`handle_data`](Self::handle_data) so events decoded before a failure
    /// are not lost.
    pub fn handle_data_strict(&mut self, data: &[u8]) -> Result<Vec<ClientEvent>> {
        self.handle_data(data).into_result()
    }

    fn handle_data_into(&mut self, data: &[u8], events: &mut Vec<ClientEvent>) -> Result<()> {
        self.push_input(data);
        while self.next_inflow(events)? {}
        Ok(())
    }

    /// Takes inbound bytes for [`next_inflow`](Self::next_inflow).
    pub(crate) fn push_input(&mut self, data: &[u8]) {
        self.inlet.push(data);
    }

    /// Handles one message, frame or run of junk of the input. `false` once nothing whole is
    /// left. Between two calls the session holds what the last answer carried, and no later one.
    pub(crate) fn next_inflow(&mut self, events: &mut Vec<ClientEvent>) -> Result<bool> {
        let Some(inflow) = self.inlet.next()? else {
            self.inlet.check_backlog()?;
            return Ok(false);
        };
        match inflow {
            Inflow::Junk(range) => {
                let damage = Damage::new(
                    broadcast_core::damage::DamageKind::Resynchronised,
                    broadcast_core::damage::Severity::Degraded,
                    "RTSP interleaved junk",
                )
                .with_byte_range(range);
                self.publish(events, damage)?;
            }
            Inflow::Media(frame) => events.push(ClientEvent::MediaData {
                channel: frame.channel,
                data: frame.payload,
            }),
            Inflow::Message(message) => self.process_message(message, events)?,
        }
        Ok(true)
    }

    /// Hand one report to the caller's policy: publish it, or end the
    /// session with it when the policy says `Fail`.
    fn publish(&self, events: &mut Vec<ClientEvent>, damage: Damage) -> Result<()> {
        match self.damage_policy.admit(damage) {
            Ok(damage) => {
                events.push(ClientEvent::Damage(Box::new(damage)));
                Ok(())
            }
            Err(error) => Err(Error::Damage(error)),
        }
    }

    fn process_message(
        &mut self,
        message: Message<Body>,
        events: &mut Vec<ClientEvent>,
    ) -> Result<()> {
        match message {
            Message::Response(response) => {
                // A response with no parseable CSeq can't be correlated to
                // anything pending. Skip it rather than aborting the whole
                // `handle_data` call — bytes already drained from `inbound`
                // (and events already decoded from them earlier in this same
                // call) must not be discarded for one bad response (RFC 2326
                // gives no reason to treat this as fatal).
                let Some(cseq) = header_value(response.header(&headers::CSEQ))
                    .and_then(|s| s.trim().parse::<u32>().ok())
                else {
                    let damage = Damage::new(
                        broadcast_core::damage::DamageKind::MetadataSkipped,
                        broadcast_core::damage::Severity::Informational,
                        "RTSP response (no CSeq)",
                    );
                    self.publish(events, damage)?;
                    return Ok(());
                };
                let Some(status) = StatusCode::from_wire(response.status()) else {
                    let damage = Damage::new(
                        broadcast_core::damage::DamageKind::MetadataSkipped,
                        broadcast_core::damage::Severity::Informational,
                        "RTSP response (status is not three digits)",
                    );
                    self.publish(events, damage)?;
                    return Ok(());
                };

                if let Some(challenge) = header_value(response.header(&headers::WWW_AUTHENTICATE))
                    .or_else(|| header_value(response.header(&headers::PROXY_AUTHENTICATE)))
                {
                    self.last_challenge = Some(challenge.to_string());
                }

                // 401: attempt a transparent auth retry.
                if status == StatusCode::Unauthorized
                    && let Some(retry) = self.try_auth_retry(cseq, &response)?
                {
                    events.push(retry);
                    return Ok(());
                }

                // An unknown or already-answered CSeq (a duplicate response,
                // or a reply to a request the caller gave up waiting for) is
                // likewise skipped rather than fatal, for the same reason.
                let Some(pending) = self.pending.remove(&cseq) else {
                    let damage = Damage::new(
                        broadcast_core::damage::DamageKind::MetadataSkipped,
                        broadcast_core::damage::Severity::Informational,
                        "RTSP response (unmatched CSeq)",
                    );
                    self.publish(events, damage)?;
                    return Ok(());
                };

                // Capture the `Public` advertisement (typically from a bare
                // `OPTIONS`): it decides the keepalive method, and it must be
                // read here, before the success transition moves the state on.
                if status.is_success()
                    && pending.method == Method::Options
                    && let Some(public) = header_value(response.header(&headers::PUBLIC))
                {
                    self.public_methods =
                        crate::lex::split_outside_quotes(public, crate::lex::LIST_SEP)
                            .into_iter()
                            .map(crate::lex::trim_lws)
                            .filter(|m| !m.is_empty())
                            .map(str::to_string)
                            .collect();
                }

                // Capture Session id + timeout (typically from SETUP). Recoverable
                // problems (a malformed or zero timeout) are kept in
                // `session_warnings()`; an unusable header is recorded there and ignored.
                if status.is_success()
                    && let Some(session_hdr) = header_value(response.header(&headers::SESSION))
                {
                    match crate::session_header::SessionHeader::parse_with_warnings(session_hdr) {
                        Ok((parsed, warnings)) => {
                            for w in warnings {
                                self.record_session_warning(w);
                            }
                            let known = self.session_id.as_deref();
                            let accepted = match known {
                                None => pending.method == Method::Setup,
                                Some(id) => id == parsed.id,
                            };
                            if accepted {
                                if known.is_none() {
                                    self.session_id = Some(parsed.id);
                                }
                                if let Some(t) = parsed.timeout {
                                    self.session_timeout = Some(t.as_secs());
                                }
                            } else if known.is_some() {
                                self.record_session_warning(format!(
                                    "{} answered with a Session id that is not this session's; \
                                     it is ignored",
                                    pending.method
                                ));
                                let damage = Damage::new(
                                    broadcast_core::damage::DamageKind::MetadataSkipped,
                                    broadcast_core::damage::Severity::Informational,
                                    "RTSP Session header",
                                );
                                self.publish(events, damage)?;
                            }
                        }
                        Err(e) => {
                            let w = format!("unusable Session header {session_hdr:?}: {e}");
                            self.record_session_warning(w);
                            let damage = Damage::new(
                                broadcast_core::damage::DamageKind::MetadataSkipped,
                                broadcast_core::damage::Severity::Informational,
                                "RTSP Session header",
                            );
                            self.publish(events, damage)?;
                        }
                    }
                }
                if pending.method == Method::Setup {
                    self.negotiated_transport = None;
                }
                if pending.method == Method::Setup
                    && status.is_success()
                    && let Some(t) = header_value(response.header(&headers::TRANSPORT))
                {
                    match Transport::parse(t) {
                        Ok(parsed) => self.negotiated_transport = Some(parsed),
                        Err(e) => {
                            self.negotiated_transport = None;
                            let w = format!("unusable Transport header {t:?}: {e}");
                            self.record_session_warning(w);
                            let damage = Damage::new(
                                broadcast_core::damage::DamageKind::MetadataSkipped,
                                broadcast_core::damage::Severity::Informational,
                                "RTSP Transport header",
                            );
                            self.publish(events, damage)?;
                        }
                    }
                }

                if pending.method == Method::Play && status.is_success() {
                    self.rtp_info = RtpInfoEntry::read(&response);
                    self.range = header_value(response.header(&headers::RANGE))
                        .and_then(|v| v.trim().parse::<crate::range::Range>().ok());
                }

                self.redirect_location = status
                    .is_redirection()
                    .then(|| header_value(response.header(&headers::LOCATION)))
                    .flatten()
                    .map(|v| v.trim().to_string());

                if pending.method == Method::Describe && status.is_success() {
                    self.content_base = header_value(response.header(&headers::CONTENT_BASE))
                        .or_else(|| header_value(response.header(&headers::CONTENT_LOCATION)))
                        .map(|v| v.trim().to_string());
                }

                // State transition.
                if status.is_success() {
                    self.state = client_next_state(self.state, &pending.method)?;
                    // TEARDOWN invalidates the session.
                    if pending.method == Method::Teardown {
                        self.session_id = None;
                        self.session_timeout = None;
                        self.authenticator = None;
                    }
                } else if status.is_redirection() || status == StatusCode::SessionNotFound {
                    self.state = SessionState::Init;
                    self.session_id = None;
                    self.session_timeout = None;
                    self.negotiated_transport = None;
                    self.authenticator = None;
                }
                // 3xx and 454 drop the session; other 4xx / 5xx change nothing.

                events.push(ClientEvent::Response {
                    cseq,
                    method: pending.method,
                    status,
                    body: response.into_body(),
                });
                Ok(())
            }
            Message::Data(data) => {
                events.push(ClientEvent::MediaData {
                    channel: data.channel_id(),
                    data: data.into_body().into(),
                });
                Ok(())
            }
            Message::Request(request) => {
                events.push(self.answer(&request)?);
                Ok(())
            }
        }
    }

    /// The answer to a request of the server: `OPTIONS` and a ping (§10.8) are
    /// a `200`, a parameter this client has none of is a `451` and any other
    /// method a `501`.
    fn answer(&self, request: &Request<Body>) -> Result<ClientEvent> {
        let method = Method::from_wire(request.method());
        let cseq =
            header_value(request.header(&headers::CSEQ)).and_then(|s| s.trim().parse::<u32>().ok());
        let status = match method {
            _ if cseq.is_none() => StatusCode::BadRequest,
            Method::Options => StatusCode::Ok,
            Method::GetParameter | Method::SetParameter if request.body().is_empty() => {
                StatusCode::Ok
            }
            Method::GetParameter | Method::SetParameter => StatusCode::ParameterNotUnderstood,
            _ => StatusCode::NotImplemented,
        };
        let mut builder = Response::builder(Version::V1_0, status.to_wire())
            .header(headers::USER_AGENT, self.user_agent.clone());
        if let Some(cseq) = cseq {
            builder = builder.header(headers::CSEQ, cseq.to_string());
        }
        if let Some(session) = header_value(request.header(&headers::SESSION)) {
            builder = builder.header(headers::SESSION, session);
        }
        if status == StatusCode::Ok && method == Method::Options {
            builder = builder.header(headers::PUBLIC, ANSWERED_METHODS);
        }
        Ok(ClientEvent::ServerRequest {
            method,
            status,
            response: serialize(&Message::from(builder.build(Vec::new())))?,
        })
    }

    /// On a 401, build/refresh the authenticator from `WWW-Authenticate` and
    /// re-send the pending request with an `Authorization` header, unless a
    /// retry was already attempted (wrong credentials) or none are configured.
    fn try_auth_retry(
        &mut self,
        cseq: u32,
        response: &rtsp_types::Response<Body>,
    ) -> Result<Option<ClientEvent>> {
        let creds = match &self.credentials {
            Some(c) => c.clone(),
            None => return Ok(None),
        };
        // Only retry if the original request is still pending and hasn't retried.
        let (method, uri, already) = match self.pending.get(&cseq) {
            Some(p) => (p.method.clone(), p.uri.clone(), p.auth_retries),
            None => return Ok(None),
        };

        if crate::auth::refuses_for_good(response, already) {
            return Ok(None);
        }
        let plan = crate::auth::plan_retry(response, creds, already, &self.limits)?;
        self.authenticator = Some(plan.authenticator);
        if !plan.retry {
            return Ok(None);
        }

        // Preserve the original body and every non-hop-by-hop header (e.g.
        // Content-Type for an ANNOUNCE's SDP, Accept/Transport/Range for a
        // SETUP/PLAY) before we drop the old pending entry, then issue a new
        // request with a fresh CSeq. RFC 2326 §10.3 requires the retried
        // ANNOUNCE to carry the same SDP body as the original.
        let (body, extra) = self.replay_extra(cseq);
        self.pending.remove(&cseq);
        let new_cseq = self.next_cseq;
        let request = self.assemble(method.clone(), &uri, new_cseq, &body, &extra)?;
        let bytes = serialize(&Message::from(request.clone()))?;
        self.next_cseq += 1;
        self.remember_pending(
            new_cseq,
            Pending {
                method: method.clone(),
                uri,
                request,
                auth_retries: already + 1,
                retried_from: Some(cseq),
            },
        );
        Ok(Some(ClientEvent::AuthRetry {
            method,
            cseq: new_cseq,
            request: RequestBytes(bytes),
        }))
    }

    fn replay_extra(&self, old_cseq: u32) -> (Vec<u8>, Vec<(headers::HeaderName, String)>) {
        self.pending
            .get(&old_cseq)
            .map(|p| crate::auth::replay_parts(&p.request))
            .unwrap_or_default()
    }
}

/// Extracts the string value of an optional header.
fn header_value(h: Option<&headers::HeaderValue>) -> Option<&str> {
    h.map(|v| v.as_str())
}

/// Serializes an RTSP message to bytes.
pub(crate) fn serialize(message: &Message<Body>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    message.write(&mut out).map_err(Error::message_write)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::units::MICROS_PER_SEC;

    #[test]
    fn play_in_init_bites() {
        let mut c = crate::test_support::session();
        assert!(matches!(
            c.play("rtsp://h/s"),
            Err(crate::error::Error::MethodNotValidInState { .. })
        ));
    }

    #[test]
    fn setup_allowed_in_init() {
        let mut c = crate::test_support::session();
        let t = Transport::single(crate::transport::TransportSpec::rtp_avp_tcp_interleaved(
            0, 1,
        ));
        assert!(c.setup("rtsp://h/s", &t).is_ok());
    }

    #[test]
    fn cseq_increments() {
        let mut c = crate::test_support::session();
        let a = c.options("rtsp://h/s").unwrap();
        let b = c.describe("rtsp://h/s").unwrap();
        assert!(String::from_utf8_lossy(&a).contains("CSeq: 1"));
        assert!(String::from_utf8_lossy(&b).contains("CSeq: 2"));
    }

    fn answer_to(request: &str) -> (Method, StatusCode, String) {
        let mut c = crate::test_support::session();
        let events = c.handle_data(request.as_bytes()).into_result().unwrap();
        let [
            ClientEvent::ServerRequest {
                method,
                status,
                response,
            },
        ] = events.as_slice()
        else {
            panic!("expected one ServerRequest, got {events:?}");
        };
        assert_eq!(c.state(), SessionState::Init);
        let text = String::from_utf8(response.clone()).unwrap();
        assert!(text.ends_with("\r\n\r\n"), "{text}");
        (method.clone(), *status, text)
    }

    #[test]
    fn a_ping_of_the_server_is_answered() {
        let (method, status, text) =
            answer_to("OPTIONS rtsp://client/ RTSP/1.0\r\nCSeq: 7\r\nSession: 12345678\r\n\r\n");
        assert_eq!((method, status), (Method::Options, StatusCode::Ok));
        assert!(text.starts_with("RTSP/1.0 200 OK\r\n"), "{text}");
        for header in [
            "CSeq: 7\r\n",
            "Session: 12345678\r\n",
            "Public: OPTIONS, GET_PARAMETER, SET_PARAMETER\r\n",
        ] {
            assert!(text.contains(header), "{header} in {text}");
        }
        let (method, status, text) = answer_to("GET_PARAMETER * RTSP/1.0\r\nCSeq: 431\r\n\r\n");
        assert_eq!((method, status), (Method::GetParameter, StatusCode::Ok));
        assert!(text.contains("CSeq: 431\r\n"), "{text}");
        assert!(!text.contains("Session"), "{text}");
    }

    #[test]
    fn a_request_the_client_cannot_serve_is_refused_not_dropped() {
        let parameters = "GET_PARAMETER rtsp://a/b RTSP/1.0\r\nCSeq: 1\r\n\
             Content-Type: text/parameters\r\nContent-Length: 6\r\n\r\njitter";
        assert_eq!(answer_to(parameters).1, StatusCode::ParameterNotUnderstood);
        let redirect = "REDIRECT rtsp://a/b RTSP/1.0\r\nCSeq: 2\r\nLocation: rtsp://c:8001\r\n\r\n";
        assert_eq!(answer_to(redirect).1, StatusCode::NotImplemented);
        assert_eq!(
            answer_to("OPTIONS * RTSP/1.0\r\n\r\n").1,
            StatusCode::BadRequest
        );
    }

    #[test]
    fn announce_emits_request_with_sdp_content_type() {
        let mut c = crate::test_support::session();
        let sdp = "v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=Test\r\n";
        let bytes = c.announce("rtsp://h/s", sdp).unwrap();
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("ANNOUNCE rtsp://h/s"));
        assert!(s.contains("Content-Type: application/sdp"));
        assert!(s.contains(sdp));
    }

    #[test]
    fn redirect_location_is_taken_from_a_3xx_and_cleared_by_the_next_response() {
        let mut c = crate::test_support::session();
        c.describe("rtsp://h/s").unwrap();
        assert_eq!(c.redirect_location(), None);
        let _ = c.handle_data(b"RTSP/1.0 302 Found\r\nCSeq: 1\r\nLocation: rtsp://other/s\r\n\r\n");
        assert_eq!(c.redirect_location(), Some("rtsp://other/s"));
        c.describe("rtsp://other/s").unwrap();
        let _ = c.handle_data(b"RTSP/1.0 200 OK\r\nCSeq: 2\r\n\r\n");
        assert_eq!(c.redirect_location(), None);
    }

    #[test]
    fn a_response_with_bare_lf_line_ends_is_accepted() {
        for wire in [
            &b"RTSP/1.0 302 Found\nCSeq: 1\nLocation: rtsp://other/s\n\n"[..],
            &b"RTSP/1.0 302 Found\r\nCSeq: 1\nLocation: rtsp://other/s\r\n\n"[..],
        ] {
            for chunk in [wire.len(), 1, 7] {
                let mut c = crate::test_support::session();
                c.describe("rtsp://h/s").unwrap();
                let mut events = 0;
                for piece in wire.chunks(chunk) {
                    let outcome = c.handle_data(piece);
                    assert!(
                        outcome.error.is_none(),
                        "{wire:?} / {chunk}: {:?}",
                        outcome.error
                    );
                    events += outcome.events.len();
                }
                assert_eq!(events, 1, "{wire:?} / {chunk}");
                assert_eq!(c.redirect_location(), Some("rtsp://other/s"));
                assert!(!c.has_buffered_input());
            }
        }
    }

    fn wire_401(challenge: &str) -> Vec<u8> {
        format!("RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: {challenge}\r\n\r\n")
            .into_bytes()
    }

    #[test]
    fn challenge_is_recorded_without_credentials() {
        let mut c = crate::test_support::session();
        c.describe("rtsp://h/s").unwrap();
        assert_eq!(c.last_challenge(), None);
        let events = c
            .handle_data_strict(&wire_401("Basic realm=\"cam\""))
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::Response {
                status: StatusCode::Unauthorized,
                ..
            }]
        ));
        assert_eq!(c.last_challenge(), Some("Basic realm=\"cam\""));
    }

    #[test]
    fn authenticate_with_makes_next_request_authorized() {
        let mut c = crate::test_support::session();
        c.describe("rtsp://h/s").unwrap();
        c.handle_data_strict(&wire_401("Basic realm=\"cam\""))
            .unwrap();
        let before = c.describe("rtsp://h/s").unwrap();
        assert!(!String::from_utf8_lossy(&before).contains("Authorization"));
        c.authenticate_with(Credentials::new("u", "p"), None)
            .unwrap();
        let after = String::from_utf8_lossy(&c.describe("rtsp://h/s").unwrap()).into_owned();
        assert!(after.contains("Authorization: Basic dTpw"), "got: {after}");
    }

    #[test]
    fn authenticate_with_explicit_challenge_overrides_recorded_one() {
        let mut c = crate::test_support::session();
        c.authenticate_with(Credentials::new("u", "p"), Some("Basic realm=\"x\""))
            .unwrap();
        let req = String::from_utf8_lossy(&c.options("rtsp://h/s").unwrap()).into_owned();
        assert!(req.contains("Authorization: Basic dTpw"), "got: {req}");
    }

    #[test]
    fn a_401_without_a_challenge_cannot_be_answered() {
        let mut c = crate::test_support::session();
        c.authenticate_with(Credentials::new("u", "p"), Some("Basic realm=\"x\""))
            .unwrap();
        c.describe("rtsp://h/s").unwrap();
        let err = c
            .handle_data_strict(b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\n\r\n")
            .unwrap_err();
        assert!(matches!(err, Error::MissingAuthChallenge), "{err:?}");
    }

    /// #5276: gortsplib (mediamtx) refuses a wrong password with a `401` that
    /// has no challenge. That is an answer, not a broken connection.
    #[test]
    fn a_refused_retry_without_a_challenge_is_the_answer() {
        let mut c = crate::test_support::session();
        c.authenticate_with(Credentials::new("u", "p"), Some("Basic realm=\"x\""))
            .unwrap();
        c.describe("rtsp://h/s").unwrap();
        let retry = c
            .handle_data_strict(&wire_401("Basic realm=\"cam\""))
            .unwrap();
        assert!(matches!(retry.as_slice(), [ClientEvent::AuthRetry { .. }]));
        let refused = c
            .handle_data_strict(b"RTSP/1.0 401 Unauthorized\r\nCSeq: 2\r\n\r\n")
            .unwrap();
        assert!(matches!(
            refused.as_slice(),
            [ClientEvent::Response {
                status: StatusCode::Unauthorized,
                ..
            }]
        ));
    }

    #[test]
    fn a_broadcast_auth_failure_keeps_its_source() {
        let err = Error::from(broadcast_auth::Error::InvalidBearerToken);
        assert!(
            matches!(err, Error::Auth(broadcast_auth::Error::InvalidBearerToken)),
            "{err:?}"
        );
    }

    fn setup_request(c: &mut ClientSession) {
        let t = Transport::single(crate::transport::TransportSpec::rtp_avp_tcp_interleaved(
            0, 1,
        ));
        c.setup("rtsp://h/s/trackID=1", &t).unwrap();
    }

    fn feed(c: &mut ClientSession, text: &str) {
        c.handle_data_strict(text.replace('\n', "\r\n").as_bytes())
            .unwrap();
    }

    #[test]
    fn content_base_is_taken_from_the_describe_response() {
        let mut c = crate::test_support::session();
        assert_eq!(c.content_base(), None);
        c.describe("rtsp://h/s").unwrap();
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 1\nContent-Base: rtsp://h/s/\nContent-Location: rtsp://h/loc/\n\n",
        );
        assert_eq!(c.content_base(), Some("rtsp://h/s/"));
        c.describe("rtsp://h/s").unwrap();
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 2\nContent-Location: rtsp://h/loc/\n\n",
        );
        assert_eq!(c.content_base(), Some("rtsp://h/loc/"));
        c.describe("rtsp://h/s").unwrap();
        feed(&mut c, "RTSP/1.0 200 OK\nCSeq: 3\n\n");
        assert_eq!(c.content_base(), None);
    }

    #[test]
    fn take_negotiated_transport_only_returns_the_latest_setup_reply() {
        let mut c = crate::test_support::session();
        setup_request(&mut c);
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: A1\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\n\n",
        );
        let first = c
            .take_negotiated_transport()
            .expect("first reply carries one");
        assert_eq!(first.first().and_then(|s| s.interleaved), Some((0, 1)));
        assert!(c.take_negotiated_transport().is_none(), "taken once");
        setup_request(&mut c);
        feed(&mut c, "RTSP/1.0 200 OK\nCSeq: 2\nSession: A1\n\n");
        assert!(
            c.take_negotiated_transport().is_none(),
            "a reply without Transport negotiates nothing"
        );
    }

    #[test]
    fn a_setup_reply_without_transport_does_not_inherit_the_previous_one() {
        let mut c = crate::test_support::session();
        setup_request(&mut c);
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: A1\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\n\n",
        );
        setup_request(&mut c);
        feed(&mut c, "RTSP/1.0 200 OK\nCSeq: 2\nSession: A1\n\n");
        assert!(c.negotiated_transport().is_none());
    }

    #[test]
    fn take_rtp_info_returns_the_play_response_entries_once() {
        let mut c = crate::test_support::session();
        setup_request(&mut c);
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: A1\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\n\n",
        );
        c.play("rtsp://h/s").unwrap();
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 2\nSession: A1\nRTP-Info: url=rtsp://h/s/t1;seq=7;rtptime=100,url=rtsp://h/s/t2;seq=9;rtptime=4294967295\n\n",
        );
        let info = c.take_rtp_info();
        assert_eq!(info.len(), 2);
        assert_eq!(info[0].uri, "rtsp://h/s/t1");
        assert_eq!(info[0].seq, Some(7));
        assert_eq!(info[0].rtptime, Some(100));
        assert_eq!(info[1].rtptime, Some(u32::MAX));
        assert!(c.take_rtp_info().is_empty(), "taken once");
    }

    #[test]
    fn play_and_record_carry_a_range_header() {
        let mut c = crate::test_support::session();
        setup_request(&mut c);
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: A1\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\n\n",
        );
        let npt: crate::range::Range = "npt=10-20".parse().expect("npt range");
        let bytes = c.play_with_range("rtsp://h/s", &npt).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.contains("Range: npt=10-20\r\n"),
            "npt Range on the wire: {text:?}"
        );
        feed(
            &mut c,
            "RTSP/1.0 200 OK\nCSeq: 2\nSession: A1\nRange: npt=10-20\n\n",
        );
        assert_eq!(c.range().map(ToString::to_string), Some("npt=10-20".into()));
        assert_eq!(
            c.take_range().map(|r| r.to_string()),
            Some("npt=10-20".into())
        );
        assert!(c.range().is_none(), "taken once");

        let mut r = crate::test_support::session();
        setup_request(&mut r);
        feed(
            &mut r,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: B1\nTransport: RTP/AVP/TCP;interleaved=0-1\n\n",
        );
        let clock: crate::range::Range = "clock=19961108T143720.25Z-".parse().expect("clock range");
        let text = String::from_utf8(r.play_with_range("rtsp://h/s", &clock).unwrap()).unwrap();
        assert!(
            text.contains("Range: clock=19961108T143720"),
            "clock Range on the wire: {text:?}"
        );
        assert!(
            text.contains("Z-\r\n") || text.contains("Z-\n"),
            "clock Range on the wire: {text:?}"
        );

        let rec: crate::range::Range = "npt=now-".parse().expect("npt range");
        let mut rec_client = crate::test_support::session();
        setup_request(&mut rec_client);
        feed(
            &mut rec_client,
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: B1\nTransport: RTP/AVP/TCP;interleaved=0-1\n\n",
        );
        let text =
            String::from_utf8(rec_client.record_with_range("rtsp://h/s", &rec).unwrap()).unwrap();
        assert!(
            text.contains("Range: npt=now-\r\n"),
            "npt Range on the RECORD wire: {text:?}"
        );
    }

    // Regression (audit run-09 W5): one unknown/duplicate CSeq in a batch of
    // inbound bytes must not discard events already decoded earlier in the
    // same `handle_data` call. Before the fix, `handle_data` returned `Err`
    // on the first unmatched CSeq, so a caller lost the CSeq-1 `Response`
    // event even though its bytes had already been drained from `inbound`.
    #[test]
    fn unknown_cseq_is_skipped_without_discarding_earlier_events() {
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c = crate::test_support::session();
        c.options("rtsp://h/s").unwrap(); // CSeq 1
        c.describe("rtsp://h/s").unwrap(); // CSeq 2

        // A valid response (CSeq 1), then a duplicate/unmatched response
        // (CSeq 99, never sent), then another valid response (CSeq 2), all
        // in one `handle_data` call.
        let mut batch = wire("RTSP/1.0 200 OK\nCSeq: 1\n\n");
        batch.extend(wire("RTSP/1.0 200 OK\nCSeq: 99\n\n"));
        batch.extend(wire("RTSP/1.0 200 OK\nCSeq: 2\n\n"));

        let events = c
            .handle_data_strict(&batch)
            .expect("an unmatched CSeq must not fail the whole batch");
        let cseqs: Vec<u32> = events
            .into_iter()
            .filter_map(|e| match e {
                ClientEvent::Response { cseq, .. } => Some(cseq),
                // The unmatched response is reported as skipped metadata
                // before the batch's responses are collected.
                ClientEvent::Damage(_) => None,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect();
        assert_eq!(
            cseqs,
            vec![1, 2],
            "expected both real responses despite the unmatched CSeq 99"
        );
    }

    // Audit run-09 O3: many frames in one read are decoded with a cursor (one
    // drain per call, not one memmove of the remainder per frame), and a
    // partial trailing frame is retained for the next call.
    #[test]
    fn many_interleaved_frames_in_one_read_decode_in_order_and_keep_the_tail() {
        const FRAMES: usize = 600;
        const PAYLOAD: usize = 800;
        let mut wire = Vec::new();
        for i in 0..FRAMES {
            let payload = vec![(i % 251) as u8; PAYLOAD];
            wire.extend(
                crate::interleaved::InterleavedFrame::slice_to_bytes((i % 2) as u8, &payload)
                    .unwrap(),
            );
        }
        let split = wire.len() - 100; // last frame arrives in two pieces
        let mut c = crate::test_support::session();
        let first = c.handle_data(&wire[..split]);
        assert!(first.error.is_none());
        assert_eq!(first.events.len(), FRAMES - 1);
        let second = c.handle_data(&wire[split..]);
        assert!(second.error.is_none());
        assert_eq!(second.events.len(), 1);
        for (i, e) in first.events.iter().chain(second.events.iter()).enumerate() {
            match e {
                ClientEvent::MediaData { channel, data } => {
                    assert_eq!(*channel as usize, i % 2);
                    assert_eq!(data.len(), PAYLOAD);
                    assert!(data.iter().all(|b| *b == (i % 251) as u8));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(!c.has_buffered_input());
    }

    // Regression (audit run-09 W6): an unterminated header (or a peer that
    // drips bytes forever without completing a message) must not grow
    // `inbound` without bound.
    #[test]
    fn inbound_buffer_is_capped_against_an_unterminated_header() {
        let cap = crate::test_support::limits().max_inbound_bytes;
        let mut c = crate::test_support::session();
        c.options("rtsp://h/s").unwrap();
        let chunk = vec![b'A'; 64 * 1024];
        let mut last = Ok(Vec::new());
        for _ in 0..(cap / chunk.len() + 2) {
            last = c.handle_data_strict(&chunk);
            if last.is_err() {
                break;
            }
        }
        assert!(
            matches!(last, Err(crate::error::Error::MessageParse { .. })),
            "expected the oversized inbound buffer to be rejected, not grown forever"
        );
    }

    #[test]
    fn record_fails_from_init_state() {
        let mut c = crate::test_support::session();
        assert!(matches!(
            c.record("rtsp://h/s"),
            Err(crate::error::Error::MethodNotValidInState { .. })
        ));
    }

    #[test]
    fn record_transitions_to_recording_state() {
        // RTSP lines are CRLF-terminated (RFC 2326 §1); convert "\n" -> CRLF.
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c = crate::test_support::session();
        // Drive Init -> Ready via a successful SETUP round-trip.
        let t = Transport::single(crate::transport::TransportSpec::rtp_avp_tcp_interleaved(
            0, 1,
        ));
        c.setup("rtsp://h/s", &t).unwrap();
        c.handle_data_strict(&wire(
            "RTSP/1.0 200 OK\nCSeq: 1\nSession: 42\nTransport: RTP/AVP/TCP;interleaved=0-1\n\n",
        ))
        .unwrap();
        assert_eq!(c.state(), SessionState::Ready);

        // RECORD is valid from Ready; the request alone does not move state.
        c.record("rtsp://h/s").unwrap();
        assert_eq!(c.state(), SessionState::Ready);
        // A 2xx response advances Ready -> Recording.
        c.handle_data_strict(&wire("RTSP/1.0 200 OK\nCSeq: 2\nSession: 42\n\n"))
            .unwrap();
        assert_eq!(c.state(), SessionState::Recording);
    }

    // Regression (audit run-09 C1): a 401 auth retry must replay the ORIGINAL
    // request body and Content-Type, not an empty body. Before the fix, the
    // retried ANNOUNCE carried `Content-Length: 0` and no SDP, so an
    // authenticated ANNOUNCE could never reach a real server (RFC 2326 §10.3).
    #[test]
    fn auth_retry_replays_original_body_and_content_type() {
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c =
            crate::test_support::session().with_credentials(Credentials::new("admin", "12345"));
        let sdp = "v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=Test\r\n";
        let first = c.announce("rtsp://h/s", sdp).unwrap();
        assert!(String::from_utf8_lossy(&first).contains("CSeq: 1"));

        let events = c
            .handle_data_strict(&wire(
                "RTSP/1.0 401 Unauthorized\nCSeq: 1\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"abc123\",qop=\"auth\"\n\n",
            ))
            .unwrap();
        let retry = events
            .into_iter()
            .find_map(|e| match e {
                ClientEvent::AuthRetry { request, .. } => Some(request),
                _ => None,
            })
            .expect("expected an AuthRetry event");
        let retry = String::from_utf8_lossy(&retry);

        assert!(retry.contains("ANNOUNCE rtsp://h/s"), "{retry}");
        assert!(retry.contains("Authorization: Digest "), "{retry}");
        assert!(
            retry.contains("Content-Type: application/sdp"),
            "Content-Type dropped on auth retry: {retry}"
        );
        assert!(
            retry.contains(sdp),
            "SDP body dropped on auth retry: {retry}"
        );
        let expected_len = format!("Content-Length: {}", sdp.len());
        assert!(
            retry.contains(&expected_len),
            "expected {expected_len:?} in: {retry}"
        );
    }

    // Issue #5152: a server offering `qop="auth,auth-int"` is answered with `auth`, for a request
    // with a body (ANNOUNCE) as for one without.
    #[test]
    fn auth_and_auth_int_offered_is_answered_with_auth() {
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c =
            crate::test_support::session().with_credentials(Credentials::new("admin", "12345"));
        c.announce("rtsp://h/s", "v=0\r\ns=Test\r\n").unwrap();
        let events = c
            .handle_data_strict(&wire(
                "RTSP/1.0 401 Unauthorized\nCSeq: 1\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"abc123\",qop=\"auth,auth-int\"\n\n",
            ))
            .unwrap();
        let retry = events
            .into_iter()
            .find_map(|e| match e {
                ClientEvent::AuthRetry { request, .. } => Some(request),
                _ => None,
            })
            .expect("expected an AuthRetry event");
        let retry = String::from_utf8_lossy(&retry);
        assert!(retry.contains("qop=auth,"), "{retry}");
        assert!(!retry.contains("auth-int"), "{retry}");
    }

    // Regression (audit run-09 W4): a server that rotates its Digest nonce
    // without `stale=true` must still get a correctly-signed retry on the
    // very next request, not one signed with the stale nonce. Before the fix,
    // the authenticator was rebuilt only when it was `None`, `already`
    // retried, or `stale` was set — none of which hold for a fresh request's
    // first 401 when the client had already authenticated earlier in the
    // session — so the retry reused the old nonce, failed again, and the
    // engine gave up (`already && !stale`) instead of adapting.
    #[test]
    fn nonce_rotation_without_stale_is_picked_up_on_the_first_retry() {
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c =
            crate::test_support::session().with_credentials(Credentials::new("admin", "12345"));

        // Establish the authenticator via an ordinary first challenge.
        c.options("rtsp://h/s").unwrap(); // CSeq 1
        let events = c
            .handle_data_strict(&wire(
                "RTSP/1.0 401 Unauthorized\nCSeq: 1\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"nonce-1\",qop=\"auth\"\n\n",
            ))
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ClientEvent::AuthRetry { cseq: 2, .. })),
            "{events:?}"
        );
        c.handle_data_strict(&wire("RTSP/1.0 200 OK\nCSeq: 2\n\n"))
            .unwrap();

        // A later, unrelated request (e.g. a GET_PARAMETER keepalive) hits a
        // rotated nonce with no `stale=true`.
        c.options("rtsp://h/s").unwrap(); // CSeq 3
        let events = c
            .handle_data_strict(&wire(
                "RTSP/1.0 401 Unauthorized\nCSeq: 3\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"nonce-2\",qop=\"auth\"\n\n",
            ))
            .unwrap();
        let retry = events
            .into_iter()
            .find_map(|e| match e {
                ClientEvent::AuthRetry {
                    cseq: 4, request, ..
                } => Some(request),
                _ => None,
            })
            .expect("expected a retry (CSeq 4), not a give-up");
        let retry = String::from_utf8_lossy(&retry);
        assert!(
            retry.contains("nonce=\"nonce-2\""),
            "retry signed with the stale nonce instead of the rotated one: {retry}"
        );
    }

    /// [`established`] after an `OPTIONS` exchange whose answer carries
    /// `public` as its `Public` header (RFC 2326 §12.28); `None` sends none.
    fn established_publishing(timeout: Option<u64>, public: Option<&str>) -> ClientSession {
        let mut c = established(timeout);
        let _ = c.options("rtsp://h/s").unwrap();
        let hdr = match public {
            Some(list) => format!("Public: {list}\r\n"),
            None => String::new(),
        };
        c.handle_data_strict(format!("RTSP/1.0 200 OK\r\nCSeq: 2\r\n{hdr}\r\n").as_bytes())
            .unwrap();
        c
    }

    fn established(timeout: Option<u64>) -> ClientSession {
        let mut c = crate::test_support::session();
        let _ = c
            .setup(
                "rtsp://h/s",
                &Transport::single(crate::transport::TransportSpec::rtp_avp_tcp_interleaved(
                    0, 1,
                )),
            )
            .unwrap();
        let sess = match timeout {
            Some(t) => format!("abc;timeout={t}"),
            None => "abc".into(),
        };
        let resp = format!(
            "RTSP/1.0 200 OK\r\nCSeq: 1\r\nSession: {sess}\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
        );
        c.handle_data_strict(resp.as_bytes()).unwrap();
        c
    }

    #[test]
    fn a_deadline_that_does_not_fit_the_clock_never_fires() {
        let mut c = established(Some(20));
        c.mark_activity(Instant::from_micros(u64::MAX));
        assert_eq!(
            c.next_deadline(),
            None,
            "a deadline past the end of the clock can never be reached"
        );
        assert!(
            c.on_deadline(Instant::from_micros(u64::MAX))
                .unwrap()
                .is_none(),
            "no keepalive is emitted for a deadline that cannot exist"
        );
    }

    #[test]
    fn a_user_agent_with_a_control_character_is_rejected() {
        // #2859: rtsp-types stores a header value as a bare `String` and the
        // serializer writes it raw, so a CR/LF in config injected a header.
        let err = crate::test_support::session()
            .with_user_agent("cam\r\nX-Injected: 1")
            .expect_err("a control character must be rejected");
        assert!(matches!(err, Error::HeaderSerialize(_)), "got {err:?}");

        let err = crate::config::RtspClientConfig::new(crate::test_support::limits())
            .with_user_agent("cam\r\nX-Injected: 1")
            .expect_err("a control character must be rejected");
        assert!(matches!(err, Error::HeaderSerialize(_)), "got {err:?}");
    }

    #[test]
    fn unanswered_requests_are_bounded_and_evict_the_oldest() {
        // #2839: a server withholding replies used to leave one full request
        // copy per request sent (each keepalive interval, each abandoned
        // exchange) in `pending`, without bound.
        const CAP: usize = 5;
        let mut c = crate::test_support::session_with(|l| l.max_pending_requests = CAP);
        for _ in 0..=CAP {
            let _ = c.options("rtsp://h/s").unwrap();
        }
        assert_eq!(c.pending.len(), CAP);
        let first = crate::config::FIRST_CSEQ;
        let newest = first + u32::try_from(CAP).expect("limit fits u32");
        assert!(
            !c.pending.contains_key(&first),
            "the oldest CSeq is evicted"
        );
        assert!(c.pending.contains_key(&newest), "the newest is retained");
    }

    #[test]
    fn the_keepalive_interval_is_floored_and_fires_at_most_once_per_interval() {
        // timeout=1 would give a 0.5 s half-timeout; the floor makes it 1 s.
        let mut c = established(Some(1));
        c.mark_activity(Instant::ZERO);
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(MICROS_PER_SEC))
        );
        assert!(
            c.on_deadline(Instant::from_micros(500_000))
                .unwrap()
                .is_none()
        );
        // hammer one instant: exactly one keepalive per floor interval
        let mut sent = 0;
        let tick = u64::try_from(
            crate::test_support::limits()
                .min_keepalive_interval
                .as_micros(),
        )
        .unwrap();
        for _ in 0..1000 {
            if c.on_deadline(Instant::from_micros(tick)).unwrap().is_some() {
                sent += 1;
            }
        }
        assert_eq!(sent, 1, "keepalive must not busy-loop");
    }

    #[test]
    fn a_zero_timeout_is_a_warning_and_the_default_not_a_busy_loop() {
        let mut c = crate::test_support::session();
        let _ = c
            .setup(
                "rtsp://h/s",
                &Transport::single(crate::transport::TransportSpec::rtp_avp_tcp_interleaved(
                    0, 1,
                )),
            )
            .unwrap();
        c.handle_data_strict(
            b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nSession: abc;timeout=0\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n",
        )
        .unwrap();
        assert_eq!(c.session_warnings().len(), 1, "{:?}", c.session_warnings());
        assert!(c.session_warnings()[0].contains("timeout"));
        c.mark_activity(Instant::ZERO);
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(30 * MICROS_PER_SEC))
        );
    }

    #[test]
    fn keepalive_is_due_at_half_the_session_timeout() {
        let mut c = established(Some(20));
        assert_eq!(c.next_deadline(), None, "no activity recorded yet");
        c.mark_activity(Instant::ZERO);
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(10 * MICROS_PER_SEC))
        );
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(10 * MICROS_PER_SEC))
        );
        assert!(
            c.on_deadline(Instant::from_micros(9 * MICROS_PER_SEC))
                .unwrap()
                .is_none()
        );
        let req = c
            .on_deadline(Instant::from_micros(10 * MICROS_PER_SEC))
            .unwrap()
            .expect("keepalive due");
        let text = String::from_utf8(req).unwrap();
        assert!(
            text.starts_with("OPTIONS rtsp://h/s RTSP/1.0"),
            "a server that advertised no GET_PARAMETER gets OPTIONS: {text}"
        );
        assert!(text.contains("Session: abc"), "{text}");
        // re-armed from the moment it was sent
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(20 * MICROS_PER_SEC))
        );
    }

    #[test]
    fn a_ten_second_session_asks_for_its_keepalive_before_five_seconds_elapse() {
        // RFC 2326 §12.37: the server may tear the session down at 10 s.
        // The client must ask well inside that window, so the keepalive
        // deadline — not the expiry — is what a driver waits for.
        let mut c = established(Some(10));
        c.mark_activity(Instant::ZERO);
        let deadline = c
            .next_deadline()
            .expect("a ten second session has a deadline");
        assert!(
            deadline < Instant::from_micros(10 * MICROS_PER_SEC),
            "the keepalive must be due strictly before the session expires"
        );
        assert!(
            c.on_deadline(Instant::from_micros(deadline.as_micros() - 1))
                .unwrap()
                .is_none(),
            "nothing is sent before the deadline"
        );
        assert!(
            c.on_deadline(deadline).unwrap().is_some(),
            "the keepalive is sent at the deadline"
        );
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(
                deadline.as_micros() + 5 * MICROS_PER_SEC
            )),
            "and re-armed half a timeout later"
        );
    }

    #[test]
    fn keepalive_uses_the_rfc_default_timeout_when_none_was_declared() {
        let mut c = established(None);
        c.mark_activity(Instant::ZERO);
        assert_eq!(
            c.next_deadline(),
            Some(Instant::from_micros(30 * MICROS_PER_SEC))
        ); // 60 s / 2
    }

    #[test]
    fn no_keepalive_before_setup_or_after_teardown() {
        let mut c = crate::test_support::session();
        c.mark_activity(Instant::ZERO);
        assert_eq!(c.next_deadline(), None);
        assert!(
            c.on_deadline(Instant::from_micros(3600 * MICROS_PER_SEC))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_server_listing_get_parameter_gets_get_parameter_keepalives() {
        let mut c = established_publishing(
            Some(20),
            Some("OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER"),
        );
        assert_eq!(c.keepalive_method(), Method::GetParameter);
        c.mark_activity(Instant::ZERO);
        let req = c
            .on_deadline(Instant::from_micros(10 * MICROS_PER_SEC))
            .unwrap()
            .expect("keepalive due");
        assert!(
            String::from_utf8(req)
                .unwrap()
                .starts_with("GET_PARAMETER rtsp://h/s RTSP/1.0")
        );
    }

    #[test]
    fn a_server_not_listing_get_parameter_gets_options_keepalives() {
        let mut c =
            established_publishing(Some(20), Some("OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN"));
        assert_eq!(c.keepalive_method(), Method::Options);
        c.mark_activity(Instant::ZERO);
        let req = c
            .on_deadline(Instant::from_micros(10 * MICROS_PER_SEC))
            .unwrap()
            .expect("keepalive due");
        assert!(
            String::from_utf8(req)
                .unwrap()
                .starts_with("OPTIONS rtsp://h/s RTSP/1.0")
        );
    }

    #[test]
    fn a_server_that_sent_no_public_header_gets_options_keepalives() {
        let mut c = established_publishing(Some(20), None);
        assert!(c.public_methods().is_empty());
        assert_eq!(c.keepalive_method(), Method::Options);
        c.mark_activity(Instant::ZERO);
        let req = c
            .on_deadline(Instant::from_micros(10 * MICROS_PER_SEC))
            .unwrap()
            .expect("keepalive due");
        assert!(
            String::from_utf8(req)
                .unwrap()
                .starts_with("OPTIONS rtsp://h/s RTSP/1.0")
        );
    }

    #[test]
    fn session_warnings_are_capped_but_counted() {
        const CAP: usize = 3;
        let mut c = crate::test_support::session_with(|l| l.max_session_warnings = CAP);
        for i in 1..=(CAP as u32 + 10) {
            let _ = c.options("rtsp://h/s").unwrap();
            c.handle_data_strict(
                format!("RTSP/1.0 200 OK\r\nCSeq: {i}\r\nSession: abc;timeout=x\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        }
        assert_eq!(c.session_warnings().len(), CAP);
        assert_eq!(c.session_warning_count(), CAP + 10);
    }

    #[test]
    fn head_cap_holds_for_a_70_kib_run_of_a_and_for_9000_header_lines() {
        let mut c = crate::test_support::session();
        assert!(matches!(
            c.handle_data_strict(&vec![b'A'; 70 * 1024]),
            Err(Error::MessageParse { .. })
        ));
        let mut c = crate::test_support::session();
        let mut junk = b"RTSP/1.0 200 OK\r\n".to_vec();
        junk.extend(b"X-A: b\r\n".repeat(9000));
        assert!(matches!(
            c.handle_data_strict(&junk),
            Err(Error::MessageParse { .. })
        ));
    }

    #[test]
    fn a_response_fed_one_byte_at_a_time_is_still_decoded() {
        let mut c = crate::test_support::session();
        let _ = c.options("rtsp://h/s").unwrap();
        let resp = b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nPublic: OPTIONS\r\n\r\n";
        let mut got = 0;
        for b in resp {
            got += c.handle_data_strict(&[*b]).unwrap().len();
        }
        assert_eq!(got, 1);
    }

    #[test]
    fn an_unterminated_header_over_the_head_cap_is_rejected() {
        let mut c = crate::test_support::session();
        let mut junk = b"RTSP/1.0 200 OK\r\nX-Pad: ".to_vec();
        junk.extend(std::iter::repeat_n(b'a', 70 * 1024)); // no terminator, ever
        let err = c
            .handle_data_strict(&junk)
            .expect_err("header phase is capped at 64 KiB");
        assert!(matches!(err, Error::MessageParse { .. }), "{err:?}");
    }

    #[test]
    fn stale_quoted_rechallenge_refreshes_nonce_after_a_prior_retry() {
        fn wire(s: &str) -> Vec<u8> {
            s.replace('\n', "\r\n").into_bytes()
        }
        let mut c =
            crate::test_support::session().with_credentials(Credentials::new("admin", "12345"));
        c.options("rtsp://h/s").unwrap(); // CSeq 1

        // First 401 (no stale) -> normal retry at CSeq 2, marked retried.
        c.handle_data_strict(&wire(
            "RTSP/1.0 401 Unauthorized\nCSeq: 1\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"nonce-1\",qop=\"auth\"\n\n",
        )).unwrap();

        // Re-challenge with a quoted `stale="True"` and a fresh nonce: the
        // retried request must be re-signed with the NEW nonce, not given up.
        let events = c
            .handle_data_strict(&wire(
                "RTSP/1.0 401 Unauthorized\nCSeq: 2\nWWW-Authenticate: Digest realm=\"cam\",nonce=\"nonce-2\",qop=\"auth\",stale=\"True\"\n\n",
            ))
            .unwrap();
        let retry = events
            .into_iter()
            .find_map(|e| match e {
                ClientEvent::AuthRetry {
                    cseq: 3, request, ..
                } => Some(request),
                _ => None,
            })
            .expect("a quoted stale=true re-challenge must trigger a retry");
        let retry = String::from_utf8_lossy(&retry);
        assert!(
            retry.contains("nonce=\"nonce-2\""),
            "quoted stale=\"True\" was not detected: {retry}"
        );
    }

    // Security-blocker regression (pre-release audit): `ClientSession`
    // derives `Debug` and embeds `Option<Credentials>` directly — it must
    // inherit `Credentials`'s redacting `Debug`, never the raw secret.
    #[test]
    fn client_session_debug_does_not_leak_embedded_credentials_secret() {
        let c = crate::test_support::session()
            .with_credentials(Credentials::new("admin", "extremely-secret-password"));
        let debug = format!("{c:?}");
        assert!(
            !debug.contains("extremely-secret-password"),
            "leaked via ClientSession Debug: {debug}"
        );
        assert!(debug.contains("***"), "expected redaction marker: {debug}");
    }

    #[test]
    fn the_keepalive_floor_is_the_callers() {
        let floor = Duration::from_secs(5);
        let mut c = crate::test_support::session_with(|l| l.min_keepalive_interval = floor);
        c.session_timeout = Some(2);
        assert_eq!(c.keepalive_interval(), floor);
    }

    #[test]
    fn a_zero_limit_is_refused_by_name() {
        type Zero = fn(&mut crate::limits::RtspLimits);
        let cases: [(&str, Zero); 8] = [
            ("max_head_bytes", |l| l.max_head_bytes = 0),
            ("max_message_bytes", |l| l.max_message_bytes = 0),
            ("max_inbound_bytes", |l| l.max_inbound_bytes = 0),
            ("max_pending_requests", |l| l.max_pending_requests = 0),
            ("max_session_warnings", |l| l.max_session_warnings = 0),
            ("max_pending_media_frames", |l| {
                l.max_pending_media_frames = 0
            }),
            ("max_drain_items", |l| l.max_drain_items = 0),
            ("min_keepalive_interval", |l| {
                l.min_keepalive_interval = Duration::ZERO;
            }),
        ];
        for (field, zero) in cases {
            let mut limits = crate::test_support::limits();
            zero(&mut limits);
            let err =
                ClientSession::new(crate::config::RtspClientConfig::new(limits)).expect_err(field);
            assert!(
                matches!(err, Error::InvalidLimits { field: f } if f == field),
                "{field}: {err:?}"
            );
        }
    }
}
