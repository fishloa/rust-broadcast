//! RTSP 2.0 (RFC 7826), behind the cargo feature `rtsp2`: a client engine, a server engine and the
//! typed headers.
//!
//! [`Client`] and [`Server`] speak RTSP 2.0 and nothing else, [`ClientSession`](crate::ClientSession)
//! and [`ServerSession`](crate::ServerSession) speak 1.0: none falls back to the other version.
//!
//! # Which version?
//!
//! The library never picks one for you and never downgrades silently.
//!
//! - **A client** asks with a [`Probe`]: `OPTIONS <resource> RTSP/2.0`, without credentials, on the new
//!   connection. [`ProbeOutcome::V2`] hands the connection over as a [`Client`] that has read the answer
//!   (its CSeq goes on). [`ProbeOutcome::V1`] (an answer in RTSP/1.0, or a 505) leaves the connection
//!   usable for 1.0: start a [`ClientSession`](crate::ClientSession) with
//!   `RtspClientConfig::with_initial_cseq(next_cseq)` and read `leftover` before the socket.
//!   `AsyncRtspClient::from_stream_after` (feature `tokio`) takes `leftover` for the async client.
//!   [`ProbeOutcome::NoAnswer`] (closed, silent until the caller's timeout, unreadable, too much) is
//!   what a server such as mediamtx gives, which closes at once: a read of zero bytes must be reported
//!   with [`Probe::on_closed`]. Whether to try 1.0 on a new connection is the host's. An attacker on the path
//!   can make a server look like `V1` or `NoAnswer`, so a host that refuses to fall back to Basic over
//!   plaintext must refuse it here.
//! - **A server** puts a [`Router`] in front of each accepted connection. It reads the first start line
//!   (bounded by the head cap), says [`RouterEvent::Chosen`], and then passes every byte on: to a
//!   [`ServerSession`](crate::ServerSession) (one for each 1.0 connection, [`RouterEvent::Rtsp1Request`]
//!   one request at a time) or to the one [`Server`] ([`RouterEvent::Rtsp2Bytes`]). A version not in
//!   [`AcceptVersions`] gets a 505 in the version of the request, naming what is served, and the
//!   connection stays open for a probing client, for as many refusals as the caller allows. `examples/v2_router.rs` serves both on one port.
//!
//! # The client
//!
//! What it does: DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, OPTIONS, SET_PARAMETER and GET_PARAMETER;
//! several sessions over one connection; SETUP and PLAY in one round trip (§12); the state of each
//! session (App. B), with requests that cannot succeed refused before they are sent; keep-alive
//! (§10.5); sessions that outlive their connection (§10.4); Digest, and Basic and Bearer over TLS
//! (§19.1); media inside the connection (§14).
//!
//! It answers the server too: PLAY_NOTIFY (§13.5), REDIRECT (§13.10) and TEARDOWN (§13.7.2) become
//! [`Event::Notified`], [`Event::Redirected`] and [`Event::TornDownByServer`], and OPTIONS is answered
//! with `Public`. Everything else gets the status RFC 7826 has for it, 501 for a method such as
//! SET_PARAMETER that Table 7 leaves to the client, and is reported.
//!
//! Which version a server speaks is found out by [`Probe`] (below). UDP and multicast
//! are signalled only: the host has the sockets. SRTP is missing altogether (below).
//!
//! It is a sans-IO engine. The host has the connection and the clock:
//!
//! | The host | calls |
//! |---|---|
//! | has a connection, or lost it | [`Client::on_connected`], [`Client::on_closed`] |
//! | received bytes, in pieces of any size | [`Client::on_data`] |
//! | reached [`Client::next_deadline`] | [`Client::on_deadline`] |
//! | after any of these, and after a request | [`Client::poll`] until it is `None`, writing each [`Action::Send`]; [`Client::next_event`] likewise |
//!
//! [`Client`] is an engine of the contract of `docs/ENGINES.md`: it implements
//! [`broadcast_net::connection::Connection`]. `on_data`, `on_closed` and `on_deadline` return
//! nothing: what the server, the network, the time or the damage policy does ends the connection
//! as one [`Event::Disconnected`], the last event of that connection. The inherent `on_data`
//! returns the mistake of the host (no connection) as an `Err`; the trait's ignores it. `poll(now)` takes the clock: the answer timer of a request starts
//! when the host takes it to write (§10.4).
//!
//! A host that stops at [`Action::Close`] has missed nothing, because it comes after the last event.
//! An [`Event`] takes 64 bytes, and an empty `$` frame four on the wire, so a server can make the host
//! hold about 16 times what it sent. Nothing caps that but the size of the pieces the host reads: keep
//! it bounded, and read the events in between. Answers to the server are capped by
//! [`Rtsp2Limits::max_unwritten_answers_per_session`]: a server that sends more requests than that before the host
//! has polled the answers loses the connection.
//!
//! What a server leaves out or gets wrong is an [`Event::Damage`], and playback goes on. An unanswered
//! request is an [`Event::Lost`] when the connection ends, never sent again. A redirection is not
//! followed: a [`Client`] has one server for life, so its credentials cannot reach another. That holds
//! for a REDIRECT all the more, since nothing proves that the server sent it (§19.1). Its time counts
//! from the server's own `Date`, so [`Client::set_wall_clock`], which gives the messages of the client
//! their `Date`, moves no deadline.
//!
//! ```
//! use broadcast_core::Profile;
//! use broadcast_core::stage::Instant;
//! use rtsp_runtime::v2::{
//!     Action, Client, ClientConfig, DescribeRequest, Event, Rtsp2Limits, Rtsp2Timings, Security,
//! };
//!
//! let url = url::Url::parse("rtsp://example.com/movie")?;
//! let limits = Rtsp2Limits::for_profile(Profile::Device);
//! let mut client = Client::new(ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826())?);
//!
//! let now = Instant::from_millis(0);
//! client.on_connected(Security::Plain, now)?;
//! let request = client.describe(&url, DescribeRequest::new(), now)?;
//! let Some(Action::Send(bytes)) = client.poll(now) else { panic!("a request to write") };
//! assert!(bytes.starts_with(b"DESCRIBE rtsp://example.com/movie RTSP/2.0\r\n"));
//!
//! client.on_data(b"RTSP/2.0 404 Not Found\r\nCSeq: 0\r\n\r\n", now)?;
//! let Some(Event::Response { request: answered, answer, .. }) = client.next_event() else {
//!     panic!("an answer")
//! };
//! assert_eq!((answered, answer.status().code()), (request, 404));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # The server
//!
//! What it does: every method a client may send, over any number of connections, with one table of
//! sessions; the states of App. B, and every status that follows from them; answers in the order of the
//! requests while the host takes its time, with a 100 (Continue) every five seconds (§10.4);
//! `Pipelined-Requests` (§18.33); sessions that go on over another connection (§10.2); interleaved
//! channels that never clash (§14); authentication with a [`broadcast_auth::Verifier`] (§19.1).
//!
//! A DESCRIBE or SETUP may have [`Conditions`] on the version of the presentation (§18.24 to §18.26).
//! The host puts the version in its answer ([`Validators`]), and the engine sends 304 or 412 where that is
//! called for.
//!
//! It has the feature `play.basic` (§11.1). SRTP is missing here too (below), and so are OPTIONS,
//! GET_PARAMETER and SET_PARAMETER from the server to the client, which Table 7 leaves open.
//!
//! What the media is and where it stands only the host knows, so it is asked:
//!
//! | The host | calls |
//! |---|---|
//! | accepted a connection, or lost it | [`Server::on_accept`], [`Server::on_closed`] |
//! | received bytes, in pieces of any size | [`Server::on_data`] |
//! | reached [`Server::next_deadline`] | [`Server::on_deadline`] |
//! | read an event with a [`Ticket`] | [`Server::respond`], at once or later |
//! | has a packet for an interleaved stream | [`Server::send_rtp`], [`Server::send_rtcp`] |
//! | received RTCP over UDP | [`Server::mark_alive`] |
//! | has news of the media, or wants a client to go | [`Server::notify`], [`Server::redirect`], [`Server::terminate`] (below) |
//! | after any of these | [`Server::next_event`] and [`Server::poll`] until they are `None` |
//!
//! | Event | Answer |
//! |---|---|
//! | [`ServerEvent::Options`] | [`OptionsAnswer`] |
//! | [`ServerEvent::Describe`] | [`DescribeAnswer`] |
//! | [`ServerEvent::Setup`] | [`SetupAnswer`] |
//! | [`ServerEvent::Play`] | [`PlayAnswer`], or [`PlayErrorAnswer`] |
//! | [`ServerEvent::PlayRefused`] | [`Position`] |
//! | [`ServerEvent::Pause`] | [`PauseAnswer`] |
//! | [`ServerEvent::GetParameter`] | [`ParameterAnswer`] |
//! | [`ServerEvent::SetParameter`] | [`SetParameterAnswer`] |
//!
//! Any of them but the refused PLAY may also be answered with a [`RedirectAnswer`], and any but the two
//! of PLAY with an [`ErrorAnswer`].
//!
//! The constructors take what RFC 7826 makes mandatory, and [`Server::respond`] refuses an answer that
//! does not fit its request, which then still waits. The engine answers TEARDOWN, a keep-alive and
//! OPTIONS about the server by itself, and refuses what is wrong before the host hears of it, but for
//! the position that has to go with every error to a PLAY (§13.4.1).
//!
//! ## Requests to the client
//!
//! | The host | calls | and the session |
//! |---|---|---|
//! | sees the media end, change, or play at another scale | [`Server::notify`] with a [`Notice`] | stays in Play |
//! | sends a client elsewhere | [`Server::redirect`], [`Server::redirect_connection`] | ends when the client has agreed or did not answer in time; with a `time` the client ends it |
//! | ends a session, or all of a connection | [`Server::terminate`], [`Server::terminate_connection`] | is over at once |
//!
//! Each call sends its request at once, over the connection that named the session last, or fails:
//! nothing is kept for a client that comes back (§10.2). What becomes of it is told once, as
//! [`ServerEvent::Answered`] or [`ServerEvent::Unanswered`], for the [`ServerRequestId`] the call has
//! returned. Most of them need a `Date`, so give the server the time ([`Server::set_wall_clock`]).
//!
//! ## How long a session lasts
//!
//! It ends by itself ([`SessionEnd::TimedOut`]) when its client gives no sign of life for the timeout
//! ([`ServerConfig::with_session_timeout`]) and the grace ([`Rtsp2ServerTimings::session_grace`]).
//! Requests that name the session are signs of life, and so is RTCP inside the connection; RTCP over UDP
//! only the host sees ([`Server::mark_alive`]).
//!
//! Media that [`Server::send_rtp`] sends counts too, if every stream of the session is interleaved,
//! because TCP fails when the client has gone. **The host has to act on that failure**: close a
//! connection that takes no data, or its sessions last for as long as there is media. A stream over UDP
//! tells nothing, and neither does a host that sends nothing: such a session needs its client.
//!
//! The time does not count while the host has a question of the session to answer.
//!
//! ## Security
//!
//! - Media goes to the address of the client, or to a multicast group that the host agrees to; any
//!   other destination is 463 (§21.2.1). There is no way around it.
//! - With [`ServerConfig::with_verifier`] a session belongs to the user who made it (§21.1). For anybody
//!   else it is not there: 454. **Without one the session identifier is the only protection**: whoever
//!   knows it controls the session, from any address, TEARDOWN included. It has 128 random bits and is
//!   in no event and no `Debug`, but it crosses the network, and only TLS hides it.
//!   [`ServerConfig::with_session_access`] ties a session to the address that made it, and every
//!   question says who asks ([`Requester`]), to compare with [`Server::owner`].
//! - A verifier separates users only if it can tell them apart. Basic and Digest have one account, and
//!   a Bearer token or a signed URL names nobody, so with those all clients are one user and the
//!   identifier is again the only protection between them. `Forwarded` gives the user of each request.
//! - A client that makes sessions, reconnects and makes more is held back by `max_sessions` alone, so it
//!   can take all of them. To bound the sessions of one address or user is the host's.
//! - A request is let in or refused by its head. The body of one that is refused is not kept.
//! - A message whose end two readers could see in different places (another line end than CRLF, a line
//!   that is no header, a `Content-Length` that is repeated or no plain number) is answered with 400
//!   and is the last of its connection.
//! - Every [`Rtsp2ServerLimits`] cap is the caller's. Three things are the host's: to do what
//!   [`ServerAction::PauseRead`] says; to bound what waits to be written to a client and drop one
//!   that does not read; and to let an answer that `respond` refuses cost one request, not the server.
//!   `examples/v2_server.rs` does all three.
//! - A client can leave every request of the server unanswered. That costs it the session after a
//!   REDIRECT, and nothing else: [`Server::disconnect`] is there for a host that has enough of it.
//!
//! ```
//! use broadcast_core::Profile;
//! use broadcast_core::stage::Instant;
//! use rtsp_runtime::v2::{
//!     ConnectionId, DescribeAnswer, Rtsp2ServerLimits, Rtsp2ServerTimings, Security, Server,
//!     ServerAction, ServerConfig, ServerEvent,
//! };
//!
//! let limits = Rtsp2ServerLimits::for_profile(Profile::Server);
//! let mut server = Server::new(ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826())?);
//!
//! let now = Instant::from_millis(0);
//! let viewer = ConnectionId::new(7);
//! server.on_accept(viewer, "192.0.2.53:40000".parse()?, Security::Plain, now)?;
//! server.on_data(viewer, b"DESCRIBE rtsp://example.com/movie RTSP/2.0\r\nCSeq: 1\r\n\r\n", now)?;
//! let Some(ServerEvent::Describe { request, uri, .. }) = server.next_event() else {
//!     panic!("a question")
//! };
//! assert_eq!(uri.path(), "/movie");
//! server.respond(request, DescribeAnswer::new("application/sdp", "v=0\r\n")?, now)?;
//! let Some((connection, ServerAction::Send(bytes))) = server.poll(now) else {
//!     panic!("an answer to write")
//! };
//! assert_eq!(connection, viewer);
//! assert!(bytes.starts_with(b"RTSP/2.0 200 OK\r\n"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Parameters
//!
//! [`TextParameters`] is the format `text/parameters` (App. F), in which both sides of GET_PARAMETER and
//! SET_PARAMETER name parameters. The RFC defines none, so the names are between the hosts.
//!
//! ```
//! use broadcast_core::Profile;
//! use rtsp_runtime::v2::{ParameterLimits, Reading, TextParameters};
//!
//! let limits = ParameterLimits::for_profile(Profile::Device);
//! let body = b"packets_received: 10\r\njitter: 0.3838\r\n";
//! let parameters = TextParameters::parse(body, &limits, Reading::BestEffort)?;
//! assert_eq!(parameters.value().get("jitter"), Some("0.3838"));
//! assert_eq!(parameters.value().to_string().as_bytes(), body);
//! # Ok::<(), rtsp_runtime::v2::ParameterError>(())
//! ```
//!
//! # The headers
//!
//! Every type has a `parse` for a received field value and writes the canonical value through
//! `Display`. All of them are checked values: a header built or parsed here holds no control
//! character, so writing it cannot start another header.
//!
//! ## Reading
//!
//! [`Reading`] picks what a broken part does. [`Reading::BestEffort`], for a client, leaves it out
//! and adds a [`HeaderReport`] to the [`Parsed`] result. [`Reading::Strict`], for a server, stops
//! with a [`HeaderError`] that names the header. It is one parser: strict reading stops at text
//! outside the grammar, where best effort would report. A part that follows the grammar and cannot
//! be used is legal, so both leave it out and report it: a second retention property, a `seq` of
//! 99999, an unusable `Transport` specification (which becomes [`OfferEntry::Ignored`]).
//!
//! A message may repeat a header that is a list, and `parse` takes the one combined value (§5.2):
//! put the lines together with [`HeaderName::join_lines`] first. A message read with `rtsp-types`
//! has done so already.
//!
//! What stays an error in best-effort reading: a value over a [`HeaderLimits`] cap, one that is not
//! UTF-8 or holds a control character, a single value that is broken, a list of which every element
//! is broken, and a `Transport` answer whose specification is not understood. A client that can do
//! without the header turns the [`HeaderError`] into a
//! [`Damage`](broadcast_core::damage::Damage), as it does each [`HeaderReport`]. The error names the
//! first fault and keeps the reports made before it.
//!
//! [`UtcTime`] and [`Date`] hold what the wire can say, leap seconds and the end of the year 9999
//! included; their `timestamp()` is where `jiff`'s limit appears. An `RTP-Info` URL is kept as
//! written, and [`StreamInfo::resolve`] makes it absolute.
//!
//! ```
//! use broadcast_core::Profile;
//! use rtsp_runtime::v2::{HeaderFault, HeaderLimits, Reading, Session, TimeRange};
//!
//! let limits = HeaderLimits::for_profile(Profile::Device);
//!
//! let session = Session::parse("OccldOFF ; Timeout = 90", &limits, Reading::Strict)?;
//! assert_eq!(session.value().timeout().as_secs(), 90);
//! assert_eq!(session.value().to_string(), "OccldOFF;timeout=90");
//!
//! let (session, reports) = Session::parse("OccldOFF;timeout=soon", &limits, Reading::BestEffort)?
//!     .into_parts();
//! assert_eq!(session.timeout().as_secs(), 60);
//! assert_eq!(reports[0].fault(), &HeaderFault::Syntax("timeout"));
//!
//! let refused = TimeRange::parse("npt=1:2:3:4-", &limits, Reading::BestEffort).unwrap_err();
//! assert_eq!(refused.to_string(), "invalid Range header: npt-time: not the RFC 7826 syntax");
//! # Ok::<(), rtsp_runtime::v2::HeaderError>(())
//! ```
//!
//! ## Types
//!
//! | Header | Type |
//! |---|---|
//! | `Accept-Ranges` | [`AcceptRanges`] of [`RangeFormat`] |
//! | `Connection` | [`Connection`] of [`ConnectionOption`] |
//! | `CSeq` | [`CSeq`] |
//! | `Date` | [`Date`] |
//! | `Media-Properties` | [`MediaProperties`] |
//! | `Media-Range` | [`MediaRange`] of [`TimeRange`] |
//! | `Notify-Reason` | [`NotifyReason`] |
//! | `Pipelined-Requests` | [`PipelineId`] |
//! | `Range` | [`TimeRange`] |
//! | `Request-Status` | [`RequestStatus`] |
//! | `Require`, `Supported`, `Unsupported`, `Proxy-Supported` | [`Require`], [`Supported`], [`Unsupported`], [`ProxySupported`] of [`FeatureTag`] |
//! | `Retry-After` | [`RetryAfter`] |
//! | `RTP-Info` | [`RtpInfo`] of [`StreamInfo`] |
//! | `Scale`, `Speed` | [`Scale`], [`Speed`] over [`Decimal`] |
//! | `Seek-Style` | [`SeekStyle`] |
//! | `Session` | [`Session`] with a [`SessionToken`] |
//! | `Terminate-Reason` | [`TerminateReason`] |
//! | `Timestamp` | [`Timestamp`] |
//! | `Transport` in a request | [`TransportOffer`] |
//! | `Transport` in a response | [`TransportAnswer`] of one [`TransportSpec`] |
//!
//! SRTP (`RTP/SAVP`, `RTP/SAVPF`, MIKEY) and RTP over its own TCP connections are not implemented:
//! such a `Transport` specification is kept as [`OfferEntry::Ignored`]. RFC 7826 §21.2.2 requires
//! SRTP of every agent that supports RTP, so this is not a fully conforming implementation.
//!
//! Spec: RFC 7826 §4 (parameters), §10 (connections), §12 (pipelining), §13 (methods), §17 (status
//! codes), §18 (headers), §20 (syntax), App. B (states), App. C (RTP transport) and App. F
//! (`text/parameters`), in
//! `private/specs-verified/rtp/rtsp2/`. Design: `docs/rtsp-runtime/RTSP2-DESIGN.md`.

mod client;
mod condition;
mod control;
mod instant;
mod limits;
mod media;
mod parameters;
mod probe;
mod range;
mod reader;
mod router;
mod rtp_info;
mod server;
mod session;
mod state;
mod transport;
mod value;

pub use client::{
    Action, Answer, ChannelOwner, Client, ClientConfig, ClientError, DescribeRequest, Disconnect,
    Event, Location, Notification, ParameterRequest, PlayRequest, Redirect, RedirectDue, RequestId,
    Security, ServerTeardown, SessionEnd, SessionKey, SetupRequest, Startup, Withheld,
};
pub use condition::{
    Conditions, IfMatch, IfModifiedSince, IfNoneMatch, LastModified, MessageTag, Validators,
};
pub use control::{
    Connection, ConnectionOption, Date, FeatureTag, NotifyReason, ProxySupported, RequestStatus,
    Require, RetryAfter, Supported, TerminateCause, TerminateReason, Timestamp, Unsupported,
};
pub use instant::UtcTime;
pub use limits::{HeaderLimits, ParameterLimits, Rtsp2Limits, Rtsp2Timings};
pub use media::{
    ContentModification, MediaProperties, MediaProperty, MediaRange, PropertyExtension,
    RandomAccess, Retention, Scale, ScaleSpan, SeekStyle, Speed,
};
pub use parameters::{
    ParameterError, ParameterFault, ParameterName, ParameterReport, ParsedParameters,
    TextParameter, TextParameters,
};
pub use probe::{
    Event as ProbeEvent, NoAnswerReason, Probe, ProbeAction, ProbeConfig, ProbeError, ProbeOutcome,
    V1Cause,
};
pub use range::{
    AcceptRanges, ExtensionRange, Interval, NptPosition, NptTime, RangeFormat, SmpteRange,
    SmpteRate, SmpteTime, TimeRange,
};
pub use reader::{HeaderError, HeaderFault, HeaderName, HeaderReport, Parsed, Reading};
pub use router::{
    Abandon, AcceptVersions, Router, RouterAction, RouterConfig, RouterError, RouterEvent,
    RtspVersion,
};
pub use rtp_info::{RtpInfo, SsrcInfo, StreamInfo};
pub use server::{
    AnswerError, ConnectionEnd, ConnectionId, ConnectionRedirect, DescribeAnswer, ErrorAnswer,
    MediaExtent, NoAnswer, Notice, OptionsAnswer, ParameterAnswer, PauseAnswer, PlayAnswer,
    PlayErrorAnswer, Position, RedirectAnswer, Redirection, RequestUri, Requester,
    Rtsp2ServerLimits, Rtsp2ServerTimings, Server, ServerAction, ServerAnswer, ServerConfig,
    ServerError, ServerEvent, ServerMethod, ServerRequestError, ServerRequestId, SessionAccess,
    SessionHandle, SessionRedirect, SetParameterAnswer, SetupAnswer, StreamHandle, Ticket,
};
pub use session::{DEFAULT_SESSION_TIMEOUT, Session, SessionToken};
pub use state::{Refusal, SessionEvent, SessionState, Target, Transition};
pub use transport::{
    Address, AddressPair, Delivery, Host, HostName, IgnoredSpec, InterleavedChannels, OfferEntry,
    Route, RtpProfile, TransportAnswer, TransportOffer, TransportSpec,
};
pub use value::{CSeq, Decimal, DeltaSeconds, ExtensionToken, Parameter, PipelineId};
