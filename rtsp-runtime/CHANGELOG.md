# Changelog

All notable changes to `rtsp-runtime` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres
to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.17.0] - 2027-01-01
### Changed

- **Breaking:** `AsyncRtspClient::queue_interleaved_paced` and `pump_interleaved_paced` take a `RtpSendPacer<P>` without the clock-rate const generic (`buffering-runtime`): before `pacer: &mut RtpSendPacer<P, 90_000>` with `fn f<const HZ: u32>`, now `pacer: &mut RtpSendPacer<P>`; the rate is given to `RtpSendPacer::new`.
- `v1::Client`, `v1::Server` and `v2::Probe` queue their sends and events in `broadcast_net::connection::Outbox`, which `rtmp-runtime` shares (#5348). One behaviour follows: `v2::Probe::on_closed` after the probe gave up now cancels the `Action::Close` still to be polled (no second close of a connection the host has closed), as the contract of `docs/ENGINES.md` says and `v2::Client` and the 1.0 engines already did.
- The `rtsp2` feature (RTSP 2.0, RFC 7826, module `v2`) is now a default feature: `default = ["rtsp2"]`. `--no-default-features` builds RTSP 1.0 only, and a crate that takes the dependency with `default-features = false` names `rtsp2` itself if it wants 2.0.
- The `tokio` adapter (`io::AsyncRtspClient`, `io::AsyncRtspServer`) now drives `v1::Client` / `v1::Server` through `broadcast_net::driver::Driver`; its own socket loop is gone. The public methods, results (`ClientEvent`, `ServerEvent`), errors (`Io`, `Timeout`, `MessageParse`, `SessionNotFound`, ...) and bounds (`Timeouts`) are unchanged. The adapter runs the engines with its real `Timeouts` as `v1::Timings`: `idle` is `read_idle` (time without a complete message or frame while the peer owes one), `handshake` the server's handshake; the engines' session timeout is switched off in the adapter, the client's keep-alive runs from the session's timeout. `Driver::flush` writes without reading where the old adapter did not read. An exchange waits for its response even when interleaved media is already queued for `recv_interleaved` (the next request of a pusher with the peer's media unread). `v1::Client` gained `from_session` and `session_mut`; `v1::ClientEvent::Response` carries the `CSeq`, and `ClientEvent::KeepAliveRefused` tells a refused keep-alive answer; the trait's `Connection` lost `type Error` and gained `queued`. `Error` implements `UnwindSafe`/`RefUnwindSafe` again, so `AsyncRtspServer` keeps them (#5315).
- Technically breaking: `v2::Client`, `v2::Probe` and `v2::Router` implement the engine contract of `docs/ENGINES.md` (`broadcast_net::connection::Connection`; #5315). `v2::Client`: `Err` is only for a mistake of the caller (no connection, unknown session, not allowed in this state); what the server, the network, the time or the damage policy does ends the connection as one `Event::Disconnected(reason)`, the last event of that connection, and `on_closed(now)` and `on_deadline(now)` return nothing. New reasons: `Disconnect::Unreadable(Box<Error>)` (what cannot be parsed), `Disconnect::Damage(Box<Damage>)` (a refused report), `Disconnect::Limit(Box<LimitExceeded>)` (a limit the caller set the server exceeded: a head, a message, an inbound backlog or the cap on unwritten answers; the name is in `LimitExceeded::what`) and `Disconnect::Closed` (the host said `on_closed`); `ClientError::Connection` is gone, and `on_connected` no longer fails for what the peer did. `v2::Action` is `broadcast_net::connection::Action<RequestBytes>` (`Write` is `Send`) and `RouterAction` carries `RequestBytes` too (`Debug` prints only their number); `poll(now)` takes the clock and the answer timer of a request starts when the host takes it to write (RFC 7826 §10.4), not when the request was made; only a request taken to write has a timer (reading stopping and starting starts none for one that never left), and a keep-alive that cannot be sent is `Event::KeepAliveNotSent { session, error }`. `Action::Close` follows the last event and not after a host's own `on_closed`, which after the client gave up only cancels a pending `Close`. `Disconnect` and `Event` have no `PartialEq` any more. `v2::Probe`'s outcome is its one event (`v2::ProbeEvent::Outcome`; `take_outcome` and `has_outcome` are gone); `v2::Router`'s `on_closed` and `poll` take the clock. `v2::Server::poll(now)` returns `(ConnectionId, Action)`: `ServerAction` is `Action<RequestBytes>` (`StopReading`/`ResumeReading` are `PauseRead`/`ResumeRead`).
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- `tls::TlsIdentity` takes a PKCS#1 (`RSA PRIVATE KEY`) or SEC1 (`EC PRIVATE KEY`) key as well as a PKCS#8 one (#5254).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.
- `Debug` of `InterleavedFrame` prints the length of the payload in place of its bytes, in the 1.0 events too.

### Fixed

- The platform certificate check of `rtsps://` (`TlsRoots::Platform`) no longer stalls the other tasks of a multi-thread runtime: it runs through `tokio::task::block_in_place`. A current-thread runtime still waits for it (#5370).
- `rtsps://` uses rustls 0.23.49, still with *ring* (#5317). rustls prefers P-384 for the key exchange since 0.23.48, so the first connection to a peer that takes only X25519 or P-256 costs one more round trip.
- The RTSP 2.0 client no longer loses a session to a `503` with a very long `Retry-After`: the hold the server asked for ends a quarter of the session timeout before the session would expire, so the next keep-alive still arrives in time (RFC 7826 §10.7, §17.5.4) (#5347).
- `Transport` writes `interleaved=6` back as `interleaved=6`, and reads it as one channel for RTP, not as RTCP on 6 as well (RFC 2326 §10.12, §12.39): it was written `interleaved=6-6` and the pair was taken as the RTP and RTCP channels both (#5294).
- Behaviour change: a request of the server is answered; it was dropped without a word, so a camera that asks with `OPTIONS` or `GET_PARAMETER` whether its client is still there could end the session. `OPTIONS` and an empty `GET_PARAMETER` or `SET_PARAMETER` get a `200`, one that asks for parameters a `451`, and `ANNOUNCE`, `REDIRECT` and other methods a `501` (RFC 2326 §10, §11.3). `AsyncRtspClient` writes the answer itself; who drives a `ClientSession` writes the `response` of the new event (#5286).
- A `401` without a `WWW-Authenticate` that answers a request already sent again with credentials is reported as the answer it is (`ClientEvent::Response`, in 2.0 the request's own answer) instead of ending the connection with `MissingAuthChallenge` (2.0: `CredentialsWithheld`) (#5276). gortsplib refuses a wrong password this way.
- A request of `AsyncRtspClient` waits at most `Timeouts::read_idle` for its response, whatever the server sends meanwhile (#5227). A server that kept sending interleaved frames held the call for ever: one frame a second, still waiting after 40 s with a limit of 3 s. Each authentication retry has a limit of its own, and the retries stay bounded by `RtspLimits::max_auth_retries`. The limit runs from the request, so one sent after a silence longer than `read_idle` no longer times out at once.
- `v2::Server`: the linger of a connection without a session (`Rtsp2ServerTimings::linger`) runs from the accept or from the last request that was let in, not from the last byte, so a byte or a refused request every few seconds no longer holds a slot for ever (#5183). A half-received message is timed by `message_timeout` between its pieces and, on a connection without a session, by the new `Rtsp2ServerTimings::message_limit` (`with_message_limit`, 300 s in `rfc7826()`: 256 KiB at 1 KiB/s) from its first byte to its last, so a byte every few seconds of a valid request no longer holds a slot for days.
- `v2::Client` answers a Digest challenge that offers only `qop=auth-int` with the body of the request in the digest (RFC 7616 §3.4.3); before, it took every body for empty.
- `v2::RedirectAnswer` puts a `Location` with a comma or a semicolon in quotes (RFC 7826 §18).
- What a stream is read as no longer depends on where a read ends in three more cases, which #5146 left. A line longer than `max_head_bytes` ends the client's stream also when all of it came in one read; before, a `$` in it could pass for a frame and the session went on. A message or frame larger than `max_inbound_bytes` (client), and a request larger than `max_message_bytes` (server), are refused also when they came whole in one read. Junk is reported up to `max_head_bytes` before it ends the stream.
- The 1.0 client's events no longer depend on where a TCP read ends (#5146). A server request whose method has an underscore (`GET_PARAMETER`, `SET_PARAMETER`, `PLAY_NOTIFY`, any RFC 2616 token) is a message however it is split, never junk. Junk with no `$` after it no longer discards the messages behind it: the client resumes at the next `$`, plausible request or status line, and a malformed `RTSP/` line behind junk is skipped with it. A start line counts only when it is a whole request line (`Method SP URI SP RTSP/x.y`) or a status line through the status code, so binary junk and a bare token line do not make a message. Line ends between messages are skipped as by the server. `Damage` byte offsets after a head with bare LF or CR line ends count the bytes received, not the rewritten head. A run of junk is one report however many reads it spans within a call; a junk run of a whole head or more is still the framing error. Drops the `memchr` dependency.
- Documentation builds without the `tokio` feature (links to `AsyncRtspClient`, `AsyncRtspServer`, `io` and `tls` were broken).

### Added

- `auto::AutoConfig` is `#[non_exhaustive]`, built with `AutoConfig::new(server, profile)` and `with_limits`, `with_timings`, `with_bounds`, `with_policy`, `with_known`, `with_again` and `with_credentials`; whether the connection is over TLS follows from the scheme of `server` (`rtsps`), so there is no `tls` field. `AutoClient::new` starts both versions with `AutoConfig::credentials` (nothing is sent with them before the version is known, `AutoClient::set_credentials` stays for logins learnt later), and `auto::drive::AsyncAutoClient` keeps them across its reconnect in 1.0.
- `AutoClient` never writes user information (`user:password@`) of `AutoConfig::server` or of a request URI on a request line; `AutoError::Server` when a URL's user information cannot be removed.
- `auto::drive::DriveError::ConnectionEnded`: the connection ended before a request could be sent or answered (it was `NotSent("the connection ended")`). `AsyncAutoClient` waits on `broadcast_net::driver::Driver::step` alone, which serves the engine's deadlines; dropping a call loses no byte.
- The `play` example reads a login from the URL's user information and prints the version it plays in; the password is never printed.
- `AutoClient::new` only makes the client; `AutoClient::on_connected(now)` starts it on its engine (the probe, 2.0 or 1.0), so the probe's `probe_timeout` runs from when the host's connection stands and not while the host is still connecting. `AsyncAutoClient` calls it itself.
- `auto`, the client that chooses the RTSP version (RFC 2326 or RFC 7826) for one connection: `AutoClient`, on the `broadcast_net::connection::Connection` contract, begins with an unauthenticated RTSP 2.0 `OPTIONS` probe when its `RtspVersionPolicy` allows 2.0, plays in 2.0 when answered in 2.0, goes on in 1.0 on the same connection when answered in 1.x or 505, and reports `AutoEvent::Disconnected { again: Some(reason), .. }` when the probe got no answer (the host connects once more in 1.0). `AutoEvent::VersionChosen` reports the version and why; `AutoEvent::VersionUnavailable` the policy `Rtsp2Only`. `AutoAnswer` gives the answer of either version in one shape (`transport`, `rtp_info`, `controls`). `KnownServers` is what the host keeps between connections: what a server answered (`learn`), one version per scheme, host and port; a 1.0 connection after an unanswered probe is remembered by the host at its first sample. `RtspVersionPolicy`, `Rtsp2Settings` (including `probe_timeout`, 2 s in the preset), `RtspVersionReason`, `RtspVersionChosen`, `RtspNotice`, `RtspWithheld` live in `auto::version`. The automatic client over the shared `broadcast_net::driver::Driver` (`auto::drive::AsyncAutoClient`, feature `tokio`: the host gives a connect function, called again after `again`, and gets `describe`, `setup`, `play`, `next_event` and `teardown`; `DriveError` is its error) and the example `play` (features `rtsp2` and `tokio`; it plays from an RTSP URL and prints the version chosen, the frames and their count).

- `v1::ClientEvent::Response` is one boxed `v1::Response` carrying what the engine read out of an answer (the `Location` of a 3xx, the `Content-Base` of a DESCRIBE, the `WWW-Authenticate` challenge of a 401, the negotiated `Transport` of a SETUP and the `RTP-Info` of a PLAY), so a host no longer re-reads them from the session. `v1::ClientEvent::AuthRetry` says the engine sent a request again with credentials after a 401. `ClientSession::rtp_info` reads the entries without taking them. The v1 keep-alive is armed from the last answer (`mark_activity`), as the v2 engine's is.
- `Error::timeout(what)` builds `Error::Timeout`, so an adapter bounding a wait outside the crate reports the same error as the runtime's own waits.
- `v1`, the RTSP 1.0 (RFC 2326) client and server engines on the engine contract of `docs/ENGINES.md` (`broadcast_net::connection::Connection`), always built (no feature): `v1::Client` and `v1::Server` own the present `ClientSession` and `ServerSession` and drive them, so no protocol logic is written twice. The names follow `v2::Client`: `on_connected`, `describe`, `setup`, `play`, `pause`, `teardown`, `options`, `announce`, `record`, `get_parameter`, `send_frame` (on the server too, for RTP/RTCP in `$` frames), with the request each answer belongs to named by `v1::RequestId`. `v1::ClientEvent::{Response, ServerRequest, Media, Damage, Disconnected}` and `v1::ServerEvent::{Session, Damage, Disconnected}` are per role, and the reason of an end is `v1::Disconnect` (`Closed`, `Protocol`, `Timeout`, `SessionTimeout`, `Damage`). Keep-alives, the 401 retry and the session timeout run inside the engine: a keep-alive's answer moves the session deadline, the read idle runs only while the peer owes an answer or media (not for a recording or paused client), and with a session the server's idle timer is the session timeout it advertises. Timers are the caller's `v1::Timings` (`for_profile`, `with_*`: `idle`, the time without a complete message or frame while the peer owes one; `handshake`; `session_timeout`, the client's session timeout and its half-timeout keep-alive, on the server its advertised timeout); the queue is bounded by `v1::Bounds`, over which a frame or request is `v1::EngineError::QueueFull` while protocol answers still go out. `Bytes` is `RequestBytes` (its `Debug` prints the length only). `on_closed` sends and closes nothing, and a message cut off by it is no damage (`ClientSession::has_buffered_input` tells a cut-off end from a clean one); `on_data` after the engine ended is ignored. `ClientEvent::KeepAliveRefused` tells a keep-alive the server refused. Example `v1_engine_loopback`; fuzz targets `rtsp1_engine_client` and `rtsp1_engine_server`. `ClientSession`, `ServerSession` and the `tokio` adapter are unchanged and stay.
- `ClientSession::play_with_range` and `record_with_range` send a `Range` header (`npt`, `clock`, `smpte`, RFC 2326 §10.5, §10.11, §12.29), and `ClientSession::range`/`take_range` report the `Range` of a successful `PLAY` answer; `Range` is the typed `Range` header value (#5294).
- `TransportSpec::interleaved_single`: `interleaved=6` names one channel (RFC 2326 §10.12: RTCP goes on the first available channel higher), and a `PlayPlan` setup answered so takes the first channel higher than the RTP channel that no earlier setup uses for RTCP (#5294).
- `ClientEvent::ServerRequest`: a request of the server, with the answer to write (#5286).
- `RtspLimits::max_sdp_bytes` (`with_max_sdp_bytes`; 64 KiB Embedded, 256 KiB Device and Server, 1 MiB Headend, each over 20 times the largest real SDP), `SdpDescription::parse_limited`, `PlayPlan::from_describe_limited` and `from_description`, and `SdpParseError::TooLarge { limit, size }` (#5195). A tiny-section SDP took 55 times its size parsed (15 MiB held 833 MiB); one over the limit is now refused before any of it is read, and `AsyncRtspClient::start_play` uses the limit. `SdpDescription::parse` and `PlayPlan::from_describe*` are unchanged and take no limit: use the limited forms for bytes from outside.
- `v2::Server` sends requests to its clients (#5136, RFC 7826 §13.5, §13.7.2, §13.10). `notify` sends a PLAY_NOTIFY from a typed `Notice` (end of the stream, new media properties, new scale), `redirect` and `redirect_connection` a REDIRECT, `terminate` and `terminate_connection` a TEARDOWN; the constructors take the headers the RFC makes mandatory, and what depends on the session (state, time format, the streams in `RTP-Info`, `Media-Range` for live media) is checked before anything is sent. A request goes out at once over the connection the session was last named on, or fails and is never sent later. Each has one outcome, `ServerEvent::Answered` with the status or `ServerEvent::Unanswered`; `CSeq` counts per connection; `Rtsp2ServerLimits::max_unanswered_requests_per_session`, `Rtsp2ServerTimings::response_timeout` and `Rtsp2ServerTimings::response_limit` are the caller's bounds, whatever the client sends, and `terminate` always has room. What is about a session made over TLS is only sent over TLS (§19.3.1): a request for a whole connection without TLS that controls one is `ServerError::NeedsTls`, and `v2::Client` takes no connection without TLS while it has one. `Server::poll` takes `now`: a client has its time to answer from when the host takes the request to write it, and an immediate REDIRECT that is not taken by `response_limit` is taken back (`NoAnswer::NotWritten`) and ends nothing. `Server::time_format` says which time format a notice has to have. A session ends with its TEARDOWN, and with the 2xx to an immediate REDIRECT or without an answer in time. Answers are found behind a full queue of requests. An answer in RTSP/1.0, as GStreamer gives it, is taken and reported. `ServerConfig::with_first_cseq` sets the first number.
- `v2::Server` ends sessions by itself (`SessionEnd::TimedOut`): when a client gave no sign of life for the session timeout and the caller's `Rtsp2ServerTimings::session_grace`. A request that names the session counts from its arrival, and RTCP on the interleaved RTCP channel; RTP from the client does not. Media sent through `Server::send_rtp` keeps a session whose streams are all interleaved, so the host has to close a connection that takes no data. The time does not count while the host owes an answer. A host no longer has to `forget` silent sessions.
- `v2::TextParameters`: the format `text/parameters` (RFC 7826 App. F) with the caller's `ParameterLimits`. GET_PARAMETER and SET_PARAMETER with a body are questions of `v2::Server` (`ServerEvent::GetParameter::parameters`, `ServerEvent::SetParameter`), answered with `ParameterAnswer::with_parameters`, `SetParameterAnswer`, `ErrorAnswer::parameters_not_understood` (451) or `ErrorAnswer::parameters_read_only` (458); another format is still 415, a broken body 400, one over the limits 413. The client has `ParameterRequest::with_names` and `with_parameters`, and `Answer::parameters`.
- Conditional requests in `v2` (#5136, RFC 7826 §18.24 to §18.27, §18.31). `If-Match`, `If-None-Match`, `If-Modified-Since`, `MTag` and `Last-Modified` are typed headers. The host gives its answer a version (`Validators`), and the server sends 304 or 412 in place of a success where the `Conditions` of the DESCRIBE, SETUP or GET_PARAMETER want that; a SETUP refused this way is followed by `ServerEvent::Cancelled`. The client has `with_if_none_match`, `with_if_match` and `with_if_modified_since` on its requests, and `Answer::mtag` and `Answer::last_modified`.
- No `Debug` output of a type of `v2` has a message body, a media payload, the value of a parameter, the user information or the query of a URL, or a session identifier (#5136): it prints how long they are, or `redacted`. A test goes over every public type that can hold one.
- `v2::Server` checks the `RTP-Info` of an answer (#5136, RFC 7826 §18.45): it names streams of the session only, and has values only while the session plays (`AnswerError::RtpInfo`).
- `v2::Server` has the feature `play.basic`, always: it is in `Supported`, and a client may `Require` it, as the examples of RFC 7826 App. A do.
- `v2::Probe` and `v2::Router` (feature `rtsp2`, #5136): which RTSP version does the other side speak? `Probe` sends `OPTIONS <resource> RTSP/2.0` without credentials and ends in a typed `ProbeOutcome`: `V2` (the connection is now a `v2::Client` that has read the answer, its CSeq going on), `V1` (a final answer in RTSP/1.x or a 505 in any version, with `next_cseq` for `RtspClientConfig::with_initial_cseq` and the bytes read after the answer in `leftover`, so the caller goes on in 1.0 on the same connection) or `NoAnswer` (closed, silent until the caller's timeout, unreadable, too much), and does nothing after that; the host reports the end of the connection with `Probe::on_closed`; there is never a silent downgrade, and an on-path attacker can force `V1` or `NoAnswer`, so the host decides what each means. `Router` reads the first start line of an accepted connection, bounded by the caller's head cap and before `rtsp-types` (which cannot say 505), and names the engine: `AcceptVersions` says what is served; `RouterEvent::{Chosen, Rtsp1Request, Rtsp1Frame, Rtsp2Bytes, Refused, Abandoned}` hands every byte received to a 1.0 `ServerSession` (one per connection, a request at a time, `RTSP/1.x` rewritten to `RTSP/1.0`) or to the one `v2::Server`; a version not served gets a 505 in the version of the request (a 1.0 request never gets a 2.0 answer, App. H, and neither does a line that shows no version) with a text body that names the versions served, and the connection stays open so a probing client can continue; the first request not refused fixes the version. The result is the same however the input is cut, every line is bounded by the head cap, the caller says how many refusals a connection survives, silence ends an undecided connection at the caller's timeout (a refusal starts it again, a trickle of bytes does not), and the router reads no clock. Example `v2_router` serves both versions on one port; fuzz target `rtsp2_router`. Tested against GStreamer 1.28.10 (`V2`, then the same connection plays), mediamtx (`NoAnswer`: it closes at once, then 1.0 plays on a new connection) and this crate's 1.0 server (`V1`, then the same connection plays).
- `v2::Server` (feature `rtsp2`): a sans-IO RTSP 2.0 (RFC 7826) server engine for many connections and one table of sessions (#5136). It answers what the protocol decides (App. B states, 400, 401, 403, 404, 415, 454, 455 with `Allow`, 456, 459, 460, 461, 463, 464, 501 with `Public`, 503, 505, 551 with `Unsupported`, TEARDOWN, keep-alives) and asks the host for the rest through `ServerEvent`s with a `Ticket`, answered with typed answers (`DescribeAnswer`, `SetupAnswer`, `PlayAnswer`, `PauseAnswer`, `ParameterAnswer`, `Position`, `ErrorAnswer`, `RedirectAnswer`) whose constructors take what the RFC makes mandatory. Requests of a connection are answered in order and of a session one at a time, with a 100 (Continue) every five seconds; a full backlog asks the host to stop reading; `Pipelined-Requests` works before the session has an identifier; a session goes on over another connection. A destination other than the client is 463, session identifiers have 128 random bits, `ServerConfig::with_verifier` authenticates every request by its head and ties a session to its user (454 for others), `ServerConfig::with_session_access` ties it to an address, every question says who asks, and all limits are the caller's (`Rtsp2ServerLimits`, `Rtsp2ServerTimings`). Example `v2_server`, fuzz target `rtsp2_server`.
- `v2::Client` (#5136): the cap on unwritten answers is per session (`Rtsp2Limits::max_unwritten_answers_per_session`, 10 for every profile, for each session there is and once more for requests that name none). A `Location` is a `v2::Location`, whose `Debug` hides the user information and the query it may hold; a REDIRECT whose `Location` is relative or unusable is reported and has none, never one on this server. `Client::forget` takes `now`, and forgetting the last session of a redirected connection closes it. A SETUP answer that names the identifier of another session is not adopted and is reported.
- `v2::Answer::www_authenticate` (the challenge of a 401), `v2::Client::set_credentials_for` (credentials with a challenge of an earlier connection, answered from the first request on) and `v2::Answer::rtp_info_1_0` (an `RTP-Info` in the form of RFC 2326 §12.33, which GStreamer's server writes in its 2.0 answers; it is no longer reported as damage) (#5136).
- `v2::Client::set_reading` (#5136): a host that stops reading the connection (a full read-ahead) says so, and the client stops counting answers as late while it does not. The sessions are kept alive at their rhythm for as long as it lasts, and the keep-alives that nobody can answer yet are one record per session (the first and the last `CSeq`), so they neither use up the room for the host's requests nor grow with the time; when reading resumes, what waits has one response time to arrive, in any number and order, and is matched without damage or events. A server that ended the session or died meanwhile is found by the first answer that says so, or within one response time. Every session is kept alive for the whole pause, also when sixteen requests of the host wait: the keep-alives are kept as ranges of `CSeq` (one range for one session, about 80 bytes for each keep-alive when those of two sessions alternate), a second answer to one finds no request, and of the failing answers of one session's run at most one is replayed after a 401 or replaced by OPTIONS. When the host started reading and nothing came in since it last did, a request does not get its response time anew, so stopping and starting again does not hide a dead server. The state belongs to the client and holds across a connection that is replaced: the host says `true` when it reads. `Answer::rtp_info_1_0` is held to `HeaderLimits::max_value_bytes` and `max_list_items`, and what is over is reported as damage as for 2.0.
- `v2::Client` answers the requests of the server (#5136). PLAY_NOTIFY is 200 and `Event::Notified` with a typed `Notification` for end-of-stream (with the `RequestId` of the PLAY it is about), media-properties-update and scale-change, and 465 for another reason. REDIRECT is 200 and `Event::Redirected`, for one session or for the connection: without a time the sessions end at once, with one at the server's `time` less its `Date` on the monotonic clock of the host (`Redirect::due`), also when the connection has gone meanwhile. TEARDOWN is 200 and `Event::TornDownByServer`, for one session or, with `*`, for all of the connection. OPTIONS is answered with `Public`, anything else 501, a request without `CSeq` 400, one in RTSP 1.0 505, an unknown session 454, an unmet `Require` 551. A redirection is never followed. New: `SessionEnd::TerminatedByServer`, `Disconnect::{ServerTerminates, Redirected, TooManyRequests}`, `Rtsp2Limits::max_unwritten_answers_per_session` (the cap on answers the host has not polled) and `Client::set_wall_clock` (the `Date` of requests and answers). `next_deadline` can now name a redirection while there is no connection. A session that the rest of a pipeline began after its own had ended is torn down.
- `v2::Client` (feature `rtsp2`): a sans-IO RTSP 2.0 (RFC 7826) client engine for one server (#5136). DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, OPTIONS, SET_PARAMETER and GET_PARAMETER; several sessions over one connection; SETUP and PLAY pipelined with `Pipelined-Requests`, or one after the other (`Startup`); the App. B state of each session as the pure function `SessionState::on_event`, by which a request that cannot succeed is refused before it is sent; answers paired by `CSeq` in any order. Keep-alive is SET_PARAMETER without a body at half the session timeout, with OPTIONS for a server that refuses it, and only requests that succeed count as activity. Sessions outlive the connection: unanswered requests come back as `Event::Lost` and are never sent again, and each session gets one keep-alive on the next connection. A 401 is answered with Digest, and with Basic or Bearer only on a connection the host marks as TLS; a client has one server for life, so credentials cannot follow a redirection. `Rtsp2Limits` and `Rtsp2Timings` hold the caller's bounds. `Event::Media` carries the session and stream a frame belongs to. What a server leaves out is reported as `Event::Damage` and playback goes on. Version detection is `v2::Probe`. Tested against GStreamer 1.28.10.
- `rtsp_runtime::v2` behind the new cargo feature `rtsp2` (off by default): typed RTSP 2.0 (RFC 7826) header values (#5136). `Accept-Ranges`, `Connection`, `CSeq`, `Date`, `Media-Properties`, `Media-Range`, `Notify-Reason`, `Pipelined-Requests`, `Proxy-Supported`, `Range`, `Request-Status`, `Require`, `Retry-After`, `RTP-Info`, `Scale`, `Seek-Style`, `Session`, `Speed`, `Supported`, `Terminate-Reason`, `Timestamp`, `Transport` (offer and answer) and `Unsupported` parse from a received field value and write their canonical form through `Display`. `Reading::BestEffort` leaves a part that breaks the grammar out and reports it as a `HeaderReport` with its position, which converts to a `Damage`; `Reading::Strict` refuses the header with a `HeaderError` that names it. A legal part that cannot be used is left out and reported in both. `HeaderName::join_lines` combines repeated header lines. `HeaderLimits` holds the caller's caps. SRTP profiles, MIKEY and RTP over its own TCP connections are not implemented. The feature brings `jiff`; without it the crate has the same dependencies and API as before.
- Example `v2_driver` (features `rtsp2`, `tokio`): an RTSP 2.0 client driven by a tokio host over `broadcast_net::driver::Driver` (`Driver<S, v2::Client>`), playing from the `v2_server` example (started in a thread when no address is given) or from any RTSP 2.0 server's URL: DESCRIBE, SETUP, PLAY, ten media frames.
- `AsyncRtspClient::from_stream_after`: an async 1.0 client on a stream of which some bytes were read already, such as the `leftover` of a `v2::Probe`.
- `AsyncRtspClient::teardown` ends the connection gracefully: after the answer it shuts the write side and reads what the server still sends and throws it away until the server closes, within `Timeouts::write` (#5315).
- `AsyncRtspClient::send_interleaved` on a connection that ended is an error (the engine's reason, else `UnexpectedEof`), not a quiet `Ok(())`: a pusher kept sending into a connection that was gone and never reconnected (#5315).
- `auto::AutoConfig` is `#[non_exhaustive]`, built with `AutoConfig::new(server, profile)` and `with_limits`, `with_timings`, `with_bounds`, `with_policy`, `with_known`, `with_again` and `with_credentials`; whether the connection is over TLS follows from the scheme of `server` (`rtsps`), so there is no `tls` field. `AutoClient::new` starts both versions with `AutoConfig::credentials` (nothing is sent with them before the version is known, `AutoClient::set_credentials` stays for logins learnt later), and `auto::drive::AsyncAutoClient` keeps them across its reconnect in 1.0.
- `AutoClient` never writes user information (`user:password@`) of `AutoConfig::server` or of a request URI on a request line; `AutoError::Server` when a URL's user information cannot be removed.
- `auto::drive::DriveError::ConnectionEnded`: the connection ended before a request could be sent or answered (it was `NotSent("the connection ended")`). `AsyncAutoClient` waits on `broadcast_net::driver::Driver::step` alone, which serves the engine's deadlines; dropping a call loses no byte.
- The `play` example reads a login from the URL's user information and prints the version it plays in; the password is never printed.
- `auto`, the client that chooses the RTSP version (RFC 2326 or RFC 7826) for one connection: `AutoClient`, on the `broadcast_net::connection::Connection` contract, begins with an unauthenticated RTSP 2.0 `OPTIONS` probe when its `RtspVersionPolicy` allows 2.0, plays in 2.0 when answered in 2.0, goes on in 1.0 on the same connection when answered in 1.x or 505, and reports `AutoEvent::Disconnected { again: Some(reason), .. }` when the probe got no answer (the host connects once more in 1.0). `AutoEvent::VersionChosen` reports the version and why; `AutoEvent::VersionUnavailable` the policy `Rtsp2Only`. `AutoAnswer` gives the answer of either version in one shape (`transport`, `rtp_info`, `controls`). `KnownServers` is what the host keeps between connections: what a server answered (`learn`), one version per scheme, host and port; a 1.0 connection after an unanswered probe is remembered by the host at its first sample. `RtspVersionPolicy`, `Rtsp2Settings` (including `probe_timeout`, 2 s in the preset), `RtspVersionReason`, `RtspVersionChosen`, `RtspNotice`, `RtspWithheld` live in `auto::version`. The automatic client over the shared `broadcast_net::driver::Driver` (`auto::drive::AsyncAutoClient`, feature `tokio`: the host gives a connect function, called again after `again`, and gets `describe`, `setup`, `play`, `next_event` and `teardown`; `DriveError` is its error) and the example `play` (features `rtsp2` and `tokio`; it plays from an RTSP URL and prints the version chosen, the frames and their count).

## [0.16.1] - 2026-12-19
### Added

- `AsyncRtspClient` (feature `tokio`) interleaved RTP send pacing (#5019): `queue_interleaved_paced` queues one access unit in a `buffering_runtime::pacer::RtpSendPacer` without blocking and `pump_interleaved_paced` writes the packets due at `now`, returning the next deadline: each packet is fed into the write buffer and only then taken from the pacer, and a flush cancelled mid-way is completed by the next pump first, so a cancelled pump never sends a packet twice or loses one. `send_ts` is the frame's DTS on the RTP clock; a step back is refused with `Error::Pacing` (`RtpSendError::SendClockWentBack`). The pacing epoch is fixed when the client is built. The wait is the caller's: `sleep_until_pacing(deadline)` waits with `sleep_until(tokio::time::Instant::now() + wait)` on the current monotonic base, taking no client borrow so RTCP reads and keepalives keep flowing. `pacing_now()` is that clock as a `broadcast_core::stage::Instant`. An empty frame is refused with `Error::Pacing` (`buffering_runtime::pacer::RtpSendError`). The feature pulls `buffering-runtime` (the sans-IO pacer; the core needs none).

## [0.16.0] - 2026-12-08
### Changed

- Technically breaking: `RtspLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.15.1] - 2026-12-05

### Added

- `RtspLimits::for_profile` sizes the framing caps and queue depths for the four deployment profiles; every profile keeps the established 1 s keepalive floor, and the Embedded inbound cap is 128 KiB so the largest valid interleaved frame is not refused (#4766).

### Changed

- `RtspLimits::for_profile` framing caps are their old Headend values on every profile: head 512 KiB, message and inbound frame 16 MiB (was 8/32/128/512 KiB, 64 KiB/1/4/16 MiB and 128 KiB/1/4/16 MiB) (#4809). Queue depths still scale.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `InvalidStatusCode` keeps its number private: build it with `new` and read it with `get` (#4800).

## [0.15.0] - 2026-12-04
### Breaking

- `StatusCode::from_code` is the only way to build `StatusCode::Extension`; its private `ExtensionStatus` cannot hold a code outside `100..=999`. Codes 99 and 1000 are refused, 100 and 999 are three-digit, and a malformed response status is reported as damage (R5-7, #4700).
- `ClientEvent::AuthRetry::request` is a `RequestBytes` (derefs to `[u8]`, `into_bytes()`), whose `Debug` prints only its length; `ClientSession`'s `Debug` no longer prints a pending request's `Authorization` header (R8-6, #4707).
- `PlayPlan` sends every request to the authority the caller connected to: a `Content-Base` or `Content-Location` on another authority (a camera behind NAT) supplies its path only; an absolute control on another authority is skipped and reported, for a session control as `PlayPlan::skipped_session_control` and a damage report (R8-5, #4707).
- `Method::Extension` holds the new `ExtensionMethod` and `StatusCode::Extension` the new `ExtensionStatus`: neither can be built outside the crate, so `Extension("PLAY")` and `Extension(200)` (a second value for a named variant) and an extension that renders a malformed request line or status line no longer exist. `From<&str> for Method` becomes `TryFrom<&str>` (refuses a non-RFC 2326 `token`; method names stay case-sensitive) and `StatusCode::from_code` and `From<u16>` become fallible (`InvalidStatusCode` outside `100..=999`). A response whose status is not three digits is reported as damage instead of being read as an extension code (#4702, R6-9).
- `sdp::resolve_control` and `PlayPlan` resolve a media section with no `a=control` to the Content-Base (else Content-Location, else request URL) as RFC 2326 C.1.1 orders the bases, the same as `a=control:*`; the code used the request URL and the documentation said the base. `SdpDescription` documents the lines it drops: it is a lossy view with no serializer (#4702, R6-10, R6-12).
- The `tls` feature names no TLS library type: `AsyncRtspClient::connect_tls` takes `&tls::TlsClientConfig`, `AsyncRtspServer::accept_tls` takes `&tls::TlsServerConfig`, both over the crate's own `tls::{TlsRoots, TlsIdentity}` (roots, client identity, ALPN; certificates and the PKCS#8 key as DER), and the connected types are `AsyncRtspClient<tls::TlsClientStream<TcpStream>>` and `AsyncRtspServer<tls::TlsServerStream<TcpStream>>`. `io::default_tls_client_config` is `TlsClientConfig::platform_roots()`; `tls::connect` and `tls::accept` run a handshake over any stream. A configuration the TLS library refuses is `Error::TlsConfig` when the handshake starts, not when the value is built.
- `ClientSession::poll_timeout` is `next_deadline` and `handle_timeout` is `on_deadline`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The `auth` module and the `Authenticator`/`Credentials`/`RequestContext` re-exports of `broadcast-auth` are deleted: import them from `broadcast_auth`.
- No `sdp-types` type is in the public API: `sdp::session_description` takes a `sdp::SessionOrigin`, the connection address and `&[broadcast_common::sdp::SdpMedia]`; `sdp::MediaDescription` is deleted (build a `SdpMedia`); `PlayPlan::from_describe_selecting`'s closure receives a `&SdpMedia`; `sdp::SdpDescription::parse` reads a session description into its attributes and media sections.
- `Method` and `StatusCode` are this crate's own enums (the RFC 2326 names, with an `Extension` catch-all, `name()` and `Display`) instead of a re-export of `rtsp_types`'; `Method::as_str` gives the request-line token and `StatusCode::code`/`from_code` the number. A match on the old variants keeps its names.
- `Error::MessageWrite`, `Error::Tls`, `Error::TlsConfig` and `MessageParseError::Codec` carry no third-party error type: the writer's, TLS library's or codec's error is a boxed `dyn Error` source (or, for the codec, its message), so a release of `rtsp-types` or `rustls` is not a release of this crate. All four are `#[non_exhaustive]` struct variants.
- `PlayPlan::from_describe` and `AsyncRtspClient::start_play` take `max_setups` (the number of media sections set up), which `from_describe` used to fill with `usize::MAX`.
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `broadcast-common` dependency is removed; `Timeouts::default()` is gone, so callers pass `Timeouts::new(..)`.
- The session bounds are the caller's (#4389, #4427): `RtspLimits` (head, message and inbound bytes, pending requests, session warnings, keepalive floor, pending media frames, drain items, auth retries, challenges read) is a required field of `RtspClientConfig::new(limits)`, `RtspServerConfig::new(limits, timeouts)` and, through the session, `RtspClientIoConfig::new(session, timeouts)`. `RtspClientConfig`, `RtspServerConfig`, `RtspClientIoConfig` and `ClientSession` have no `Default`; `MAX_INBOUND_BYTES`, `MAX_PENDING_REQUESTS`, `MAX_SESSION_WARNINGS`, `MIN_KEEPALIVE_INTERVAL` and `MAX_TRACKS` are deleted. `RtspLimits::validate` refuses a zero bound as `Error::InvalidLimits`; `ClientSession::set_credentials` and `ClientSession::limits` are added. The stale-challenge reader is `broadcast_auth::is_stale_challenge`.
- `ClientEvent` gains `Damage(Box<broadcast_core::damage::Damage>)`: the one
  report of content the session skipped or resynchronised past, in wire order
  with the events around it. `RtspClientConfig` gains `damage_policy`
  (`with_damage_policy`); with `Fail` the session ends with
  `Error::Damage` carrying the same report. `Error` gains `Damage`.
- `SkippedMedia` gains a public `new(media_index, control)` constructor, and a
  media section dropped from the play plan converts to a `Damage`
  (`SkippedMedia::damage`, `From<&SkippedMedia>`).
- `Client::{poll_timeout, handle_timeout, mark_activity}` take and return `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `PlayPlan::refuse_setup` and `PlaySession::damage`: a media section whose
  `SETUP` the server refuses is left out of the plan, reported as
  `TrackDropped`, and the remaining sections still play. `start_play` now does
  this instead of failing the whole flow on the first refusal, and ends with
  `Error::UnexpectedResponse` only when no section could be set up.
- `StatusCode` names the four RFC 2326 §7.1.1 codes it was missing: `Created` (201), `LowOnStorageSpace` (250), `MultipleChoices` (300) and `LengthRequired` (411); `from_code` used to return `Extension(n)` for them, and `StatusCode` is `#[non_exhaustive]`.

### Changed

- Junk between interleaved `$` frames is resynchronised over rather than
  ending the session: the client scans to the next frame, reports the bytes it
  jumped over as one `Damage` (with their absolute byte range) and keeps
  decoding the frames after it. A run of junk longer than a whole header block
  (or a header block past the framing cap) is still a terminal
  `Error::MessageParse`, because the framing is then gone. A response with no
  or an unmatched `CSeq`, and an unusable `Session` or `Transport` header, are
  now also reported as informational `MetadataSkipped` reports.

### Fixed

- The server ignores a client-chosen `destination`, `source` and `ttl` in `Transport`, and always answers a UDP `SETUP` with its configured `server_port` (RFC 2326 section 12.39, R8-11, #4707).
- The client adopts a `Session` id only from a `SETUP` response; a different id on a later response is reported and ignored instead of overwriting the session's (R8-12, #4707).
- The server codec drops blank lines (CR and LF bytes) that precede a request instead of re-parsing the whole growing buffer on every feed: a peer sending only blank lines made the codec re-run `Message::parse` over up to 64 KiB for each 2 bytes (about 45 s in a debug build for the `rtsp_server_codec` fuzz input `0C 0A 0D`). The parser skips leading empty lines itself, so no message is read differently. (#4713)
- A message head whose lines end in a bare LF, a lone CR or a mix is accepted: the framing rewrites it to CRLF inside the head cap (and the cap applies to the rewritten head) instead of refusing it (#4488, RFC 2326 section 4). `MessageParseError::BareLineFeed` is deleted. A lone CR as the very last byte of the buffer stays undecided until the next byte arrives.
- The doubled, fused `control_url` doc sentence is one sentence (#4479).
- The framing check and the parser share one head terminator, CRLF CRLF: a bare line feed in a header block is refused at once with the new `MessageParseError::BareLineFeed` instead of a head the parser calls incomplete growing the server codec's buffer without limit; an incomplete head past the head cap is `TooLarge` (#4366).
- `test-seams` feature and the hidden `fuzz_support::ServerFraming`, which the `rtsp_server_codec` fuzz target drives.
- The async adapter no longer discards the report for junk between interleaved
  frames: a send-only pusher's `drain_inbound` kept only `MediaData`, so the
  resync report fell into its catch-all, and `AsyncRtspClient::recv_interleaved`
  swallowed it too. Both now treat `ClientEvent::Damage` as media-class content
  and return it in wire order, before the frame that follows the junk (#4210).

## [0.14.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-auth` 0.8 -> 0.9, `broadcast-common` 13 -> 14). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and `broadcast-auth`'s `Verifier`/`Credentials` it takes are 0.9 ones.

### Added

- `client::MAX_INBOUND_BYTES` (1 MiB) is public: the bound on the client's inbound buffer.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- Behaviour change: `rtsps://` (`default_tls_client_config`) now trusts the OS trust store through `rustls-platform-verifier` (ring provider); a private CA installed in the OS now works and the bundled Mozilla root list (`webpki-roots`) is gone (#3960).
- README's `rtsps://` row names the OS trust store (`rustls-platform-verifier`) instead of `webpki-roots` (#4012).

### Tests

- The whole RFC 2326 Appendix A state table is exercised transition by transition for both roles, and a server test drives SETUP, PLAY, a second PLAY (a seek) and a SETUP while Playing, so a valid transition can no longer degrade into a 455 (audit 22 finding 27, #2995).
- A server that hands out several sessions over its lifetime is tested to give each one a distinct `Session` id, so the allocation counter cannot silently stay at zero (audit 22 finding 28, #2996).
- `sdp::session_description` is asserted line by line for a video + audio session (and parses back through `sdp-types`), and `sdp::resolve_control` is tested at both default ports (`rtsp` 554, `rtsps` 322), so a builder returning a constant and a wrong per-scheme default cannot pass (audit 22 finding 30, #2998).
- The 64 KiB header and 2 MiB message caps are pinned at their literal byte values with both edges, a header terminator split at any chunk boundary is still found, a zero-length interleaved payload is a complete frame, and the RFC 2326 numeric lexer is tested at its digit and range bounds (audit 22 finding 31, #2999).
- `InterleavedFrame::serialized_len` is asserted against the bytes it writes, the configured initial `CSeq` is checked on the wire, and `PlayPlan::channels` is tested per setup (offered pair, server-chosen pair, and past the end) (audit 22 finding 32, #3000).
- The async client is tested to refuse a `PLAY` answered 454/455, to drop a stale response carrying another `CSeq`, and to bound its pending-media queue by dropping the oldest frame on both the exchange and the push-drain paths; the client session and the server's session-id/timeout accessors are asserted against the wire (audit 22 finding 29, #2997).
- The parse-error `Display` impls, the `SessionState`/`LowerTransport`/`Delivery`/`TransportMode` labels and `Display`s, the `ServerSession`/`SessionId` `Debug` output, and the TLS handshake bound are each pinned, so an empty message or a default timeout cannot pass (audit 22 finding 33, #3001).
- The inbound cap, the `public_methods`/`session_timeout`/`negotiated_transport` accessors, the PLAY/DESCRIBE capture conditions and the auth-retry bound each have a test pinning the literal value and both edges, so a changed constant, a loosened `&&`, or an accessor returning a constant fails the suite (audit 21 findings 49 and 50, #2944/#2945).

## [0.13.0] - 2026-11-17
### Added
- `ServerCodec::decode` is pinned at its message-size cap: a `Content-Length` of 3 000 000 bytes is refused with `MessageParseError::TooLarge`, a message of exactly `MAX_MESSAGE_BYTES` is still a body wait, and one byte over is refused (#2860).

### Changed
- BREAKING: the TLS crypto provider is ring, not aws-lc-rs. `io::default_tls_client_config` and the `tls` feature's `rustls` dependency build on `rustls::crypto::ring`, and `rustls`/`tokio-rustls` are taken with `default-features = false`, so aws-lc-rs and aws-lc-sys leave the build graph (#2877). Migration: a caller that needs the aws-lc-rs provider must select it itself with `ClientConfig::builder_with_provider`.
- `bytes` no longer turns on its own `serde` feature unconditionally: only this crate's opt-in `serde` feature forwards `bytes/serde`, so a build without it no longer links `serde` (#2872).
- BREAKING: `ClientSession::with_user_agent`, `RtspClientConfig::with_user_agent` and `RtspServerConfig::with_server_header` return `Result<Self>`, rejecting a value with a control character as `Error::HeaderSerialize`. `rtsp-types` stores a header value as a bare `String` and the serializer writes it raw, so a CR/LF in config forged a header or ended the header block. Migration: `.with_user_agent(ua)` -> `.with_user_agent(ua)?` (likewise `with_server_header`) (#2859).

### Fixed
- The async client keeps one read deadline for the whole inbound read and pushes it back only when a frame is decoded, instead of restarting `Timeouts::read_idle` on every call. A keepalive wake in `recv_interleaved` at half the session timeout (always shorter than `read_idle` by default) used to cancel and restart the read timer, so a server that answered nothing was never detected (#2838).
- `ClientSession` remembers at most `MAX_PENDING_REQUESTS` (64) unanswered requests, evicting the oldest `CSeq`. A server withholding replies used to leak one full request copy per keepalive interval and per abandoned exchange, without bound (#2839).

## [0.12.0] - 2026-11-15
### Changed
- BREAKING: `Error::MessageParse { what, source }` carries `source: MessageParseError`, a new typed enum (`Codec(rtsp_types::ParseError)`, `TooLarge { at_least, limit }`, `Buffered { buffered, limit }`, `HeaderUnterminated { at_least, limit }`, `NotARequest`) instead of a boxed any-error, so a caller matches the failure instead of reading its text. `Error::Tls { source }` is a `rustls::pki_types::InvalidDnsNameError` and `Error::TlsConfig` wraps `rustls::Error`, both named types the `tls` feature already depends on (#2695).

### Changed
- BREAKING: `Error::MessageParse { what, source }` carries `source: MessageParseError`, a new typed enum (`Codec(rtsp_types::ParseError)`, `TooLarge { at_least, limit }`, `Buffered { buffered, limit }`, `HeaderUnterminated { at_least, limit }`, `NotARequest`) instead of a boxed any-error, so a caller matches the failure instead of reading its text. `Error::Tls { source }` is a `rustls::pki_types::InvalidDnsNameError` and `Error::TlsConfig` wraps `rustls::Error`, both named types the `tls` feature already depends on (#2695).


#### Changed
- BREAKING: one config per role, beside the adapter's IO config. `ClientSession::new(RtspClientConfig)` and `ServerSession::new(RtspServerConfig) -> Result<Self>` replace `ClientSession::new()` and `ServerSession::new(closure)`/`try_new(closure)`: the client config carries `user_agent` and `initial_cseq` (`with_user_agent`, `with_initial_cseq`; `ClientSession::default()` is a fresh session), the server config carries `session_ids`, `server_header`, `describe_sdp`, `server_ports` and `session_timeout` (`Duration`) (`with_session_ids`, `with_server_header`, `with_describe_sdp`, `with_server_ports`, `with_session_timeout`, `with_timeouts`). The `tokio` adapter's config is now `RtspClientIoConfig` (session + timeouts), so `RtspClientConfig` names the protocol config alone. Migration: `ClientSession::new()` -> `ClientSession::new(RtspClientConfig::default())?`, `ServerSession::new(|| id)` -> `ServerSession::new(RtspServerConfig::default().with_session_ids(SessionIdSource::counter(id)))?`, `session.with_describe_sdp(..).with_server_timeout(secs)` -> the same setters on the server config passed to `new` (#2698).
- BREAKING: session ids are a `SessionId` newtype, not a raw `u64` (`SessionId::new`, `value`, `parse`, `Display` as 16 lower-case hex digits) and their source is `SessionIdSource` (`OsRandom`, the default, or `Counter(seed)` for deterministic tests) rather than an untyped closure; `ServerSession::session_id`, `AsyncRtspServer::session_id` and `ClientSession::session_id`/`AsyncRtspClient::session_id` return it. A client reads a peer's id leniently (upper case, or fewer hex digits, is the same session), so a non-conforming server still gets a `TEARDOWN`. The `try_new` seam that staged a failing random source is gone with the closure form; a source failure still surfaces as `Error::RandomSource` on the `SETUP` (#2698).
- BREAKING: the keepalive clock is a `broadcast_common::stage::Timestamp`, not a microsecond `u64`: `ClientSession::mark_activity` and `ClientSession::handle_timeout` take one, and `ClientSession::poll_timeout` returns one. Migration: `session.mark_activity(now_us)` -> `session.mark_activity(Timestamp::from_micros(now_us))`, likewise `handle_timeout`, and a deadline compared against the host's clock compares as a `Timestamp`.

#### Removed
- BREAKING: the `state` module's FSM transition helpers, `is_state_neutral`, `client_next_state` and `server_next_state`, are crate-private: they are the state tables the crate's own client and server use, with no use outside it. `SessionState` stays public. Migration: nothing to call; the state transitions happen inside `ClientSession`/`ServerSession` (#2665).
- BREAKING: `RtspClientConfig::new(session)`, `RtspServerConfig::new(session)` and the `From<ClientSession>`/`From<ServerSession>` impls, and the `impl Into<RtspClientConfig>`/`impl Into<RtspServerConfig>` parameters that let a bare session stand in for a config. Build a config with `RtspClientConfig::default().with_session(session).with_timeouts(t)` (or the server's), so `with_*` is only ever a builder setter. Migration: `RtspClientConfig::new(s)` -> `RtspClientConfig::default().with_session(s)`, `connect(addr, session)` -> `connect(addr, RtspClientConfig::default().with_session(session))`.
- BREAKING: `AsyncRtspServer::accept(stream)` and `accept_with(stream, session)`. Migration: `AsyncRtspServer::from_stream(stream, RtspServerConfig::default())` (the default config's session takes its ids from the OS random source, exactly as `accept` did) and `from_stream(stream, RtspServerConfig::default().with_session(session))` for `accept_with`.

#### Added
- `AsyncRtspServer::from_stream(stream, RtspServerConfig)`: the one plain (or TLS-stream) server constructor, named as `AsyncRtmpClient::from_stream`/`AsyncRtmpServer::bind` are, beside `accept_tls` for an accepted `rtsps://` connection.

#### Changed
- BREAKING: `AsyncRtspClient::with_stream` and `AsyncRtspServer::with_stream` are now `from_stream` (a constructor named `with_*` read as a builder setter; `with_*` stays reserved for setters). Every constructor takes its `RtspClientConfig`/`RtspServerConfig` by value, no `impl Into` (#2660).
- BREAKING: `Error::TransportParse`, `HeaderSerialize`, `SessionParse`, `InterleavedFrame` and `InvalidSdp` now wrap reason enums (`TransportParseError`, `HeaderSerializeError`, `SessionParseError`, `FrameError`, `SdpParseError`) instead of `String`; `InterleavedFrame::payload` is now `bytes::Bytes` (zero-copy) (#2659).

## Changed
- BREAKING: `rtsp-types` is bumped from 0.1 to 0.2, and its types are part of this crate's public API (`rtsp_types::Message`, `Request`, `Response`, headers, and `ParseError` as the `source` of `Error::MessageParse`). Callers that name `rtsp-types` must move to 0.2 in the same build: `rtsp_types::ParseError` has a new `Invalid(ParseSyntaxError)` variant (with `Error` and `Incomplete` kept), so exhaustive matches need an arm for it; `Error::MessageParse` now carries the real parse error, so a syntax error reports its position and expected input; the 0.2 parser rejects empty list elements, an over-64 KiB interleaved frame and conflicting duplicate `Content-Length` headers that 0.1 accepted. The own `Transport` and `Session` parser stays, since 0.2 still treats `rtp/avp/udp` and `UNICAST`/`CLIENT_PORT` as unknown, rejects quoted values and ignores an upper-case `TIMEOUT`. Wire change: responses now carry the RFC reason phrase `200 OK` where 0.1 wrote `200 Ok` (the session-transcript golden is updated).

### Changed
- Narrowed the `tokio` dev-dependency from `features = ["full"]` to the features the tests use (`net`, `io-util`, `rt`, `rt-multi-thread`, `macros`, `time`, `sync`, `test-util`).

## [0.11.0] - 2026-11-14
### Removed
- BREAKING: the `connect_with`, `connect_with_timeouts`, `connect_tls_with`, `connect_tls_with_timeouts`, `accept_tls_with_timeouts` and `with_stream_timeouts` ladder. `AsyncRtspClient::connect(addr, config)`, `connect_tls(addr, server_name, tls, config)`, `with_stream(stream, config)` and `AsyncRtspServer::accept_tls(stream, tls, config)` / `with_stream(stream, config)` take the config; `connect(addr)` and `connect_tls(addr, name, tls)` without one now pass `RtspClientConfig::default()` (#2514).
- BREAKING: `RtspTimeouts`; the adapters take `broadcast_common::timeouts::Timeouts` (the same four fields and defaults), shared with the RTMP and SRT adapters (#2514).

### Changed
- BREAKING: `io::default_tls_client_config` returns `Result<ClientConfig>` (new `Error::TlsConfig`) instead of panicking when the crypto provider refuses the safe default protocol versions (#2591).
- BREAKING: `ServerSession::new` takes a session-id source that is `Send + Sync` (it was `Send`), so a `ServerSession` is `Sync` and can be shared behind an `Arc`; a test pins it (issue #2533).
- The RTSP session keepalive schedule is the only one: `poll_timeout`/`handle_timeout` derive the deadline from the SETUP-declared `Session;timeout=` (RFC 2326 §12.37, 60 s default) and now drive every adapter, which no longer keep timers of their own.
- A `3xx` or `454 Session Not Found` response now resets the session (id, transport, timeout, authenticator) and the caller must `SETUP` again.

### Added
- `ServerSession::try_new` (a fallible `Session` id source) and `Error::RandomSource`: when the OS random source is unavailable the `SETUP` that needs an id returns that error and creates no session, instead of panicking. `AsyncRtspServer::accept` and `RtspServerConfig::default` use it; their `# Panics` section is gone (#2591).
- `RtspClientConfig { session, timeouts }` and `RtspServerConfig { session, timeouts }` (`new`, `with_session`, `with_timeouts`, `Default`, `From<ClientSession>`/`From<ServerSession>`): every client and server constructor takes `impl Into<..Config>` (#2514).
- `MAX_TRACKS` (16): the track cap owned by rtsp-runtime, used by `PlayPlan` consumers.
- `AsyncRtspClient::start_record(url, sdp, interleaved_channel)` runs the whole publish flow: `ANNOUNCE` (RFC 2326 §10.3), `SETUP` on the track's control URL in `mode=record` (§10.4, §12.39) and `RECORD` (§10.11), returning `Error::UnexpectedResponse { method, status }` for the first request a server rejects and `Error::UnexpectedEvent` when a request draws anything but a response, so a pushing caller supplies only its SDP and its payload.
- `sdp::control_url(base)` and `TRACK_CONTROL`: the track's control URL, `base` with `trackID=0` appended as a final path segment (RFC 2326 Appendix C.1.1) via `Url::path_segments_mut`, and the attribute value that names it; a URL with no authority (`rtsp:cam`) is `Error::InvalidUrl`. `url` is now a plain dependency.
- `sdp::session_description(name, origin, connection, medias)` (re-exported as `session_description`), the workspace's one RFC 4566 §5 session builder: it renders the `v=`/`o=`/`s=`/`c=`/`t=` lines and each media description handed to it, so a crate owning a container's payload formats (`transmux`) describes only its media sections and the RTSP push announces its one section through it. It returns `Error::SdpWrite { what, source }` instead of a lossy conversion when the writer's bytes are not UTF-8, and `sdp-types` 0.3 is now a plain dependency (it is `std`-only, as this crate).
- `AsyncRtspClient::start_play(url, first_channel)` runs the whole pull flow: `DESCRIBE` (RFC 2326 §10.2), `SETUP` per media section in interleaved TCP with consecutive channel pairs from `first_channel` (§12.39), then `PLAY` (§10.5). Relative `a=control` values resolve against the `Content-Base` (else `Content-Location`, else the request URL) of the DESCRIBE response (Appendix C.1.1); `PLAY` goes to the session-level control (absent or `*` is the aggregate); a session control on another authority leaves `PLAY` on the request URL. It returns a `PlaySession { sdp, tracks, skipped }` of `PlayTrack { control, channel }`: a media control on another authority is not set up and is listed in `skipped`, and the channel the server answered with is the one reported.
- `PlayPlan` (module `play`, re-exported with `PlannedSetup`, `SkippedMedia`, `PlayTrack`, `PlaySession`): the sans-IO core of the pull flow. `PlayPlan::from_describe` turns a `DESCRIBE` answer into the `SETUP` list (absolute control URIs, interleaved channel pairs), the skipped foreign-authority media and the `PLAY` URI; `from_describe_selecting` also takes a per-media filter and falls back to the request URL for a foreign session control; `accept_setup` records each `SETUP` answer and rejects a reused channel (RTP or RTCP) or a non-interleaved-TCP answer. `AsyncRtspClient::start_play` is a thin driver of it, and a sans-IO host drives the same plan. `PlayTrack`/`PlaySession` moved here (still re-exported).
- `Error::UnusableTransport`.
- `Error::InterleavedChannelCollision { channel }` (the server assigned one interleaved channel to two tracks), `Error::InterleavedChannelExhausted` (the channel pairs no longer fit in a `u8` from the requested first channel) and `Error::InvalidSdp` (a `DESCRIBE` body that is not UTF-8 or not an SDP).
- `ClientSession::keepalive_method`/`public_methods`: the keepalive uses `GET_PARAMETER` only when the server listed it in the `Public` header of its `OPTIONS` response (RFC 2326 §12.28), and `OPTIONS` otherwise — a server that never advertised it need not implement it, and an unsupported keepalive can draw a `405`/`501` or drop a camera's session.
- `ServerSession::with_describe_sdp` (the `DESCRIBE` body, `Content-Type: application/sdp`) and `with_server_ports` (the `server_port` pair a UDP `SETUP` reply advertises); an `OPTIONS` reply now carries `Public` listing the implemented methods (audit B).

### Fixed
- A `Content-Base`/`Content-Location` carrying a control character is ignored instead of being repaired into another URL by the raw `Url::join`; it resolves through `broadcast_common::url_ref::resolve` (RFC 3986 §2) (#2585).
- `a=control:*` names the aggregate URL itself (`Content-Base`/`Content-Location`, else the request URL) without a trailing slash added, so `PLAY` for request URL `rtsp://h/live/key` goes to `rtsp://h/live/key`; the slash is kept only when joining relative media controls onto a request-URL base (an interop choice, documented).
- A 2xx `SETUP` reply with no `Transport` header no longer leaves the previous `SETUP`'s negotiated transport in `ClientSession::negotiated_transport()`; the transport is cleared on every `SETUP` response, so a second track cannot inherit the first track's channels.
- BREAKING: `PlayPlan::accept_setup(index, None)` is the new `Error::MissingTransport` (RFC 2326 §12.39 requires `Transport` in a 2xx `SETUP` reply) instead of silently keeping the offered channel pair; `start_play` surfaces it for a server that omits the header.
- `AsyncRtspClient::start_play` no longer shows the `send_interleaved` paragraph at the head of its rustdoc.
- `sdp::resolve_control` compiled only with the `tokio` feature because it read the default-port constants from `io`; `RTSP_DEFAULT_PORT`/`RTSPS_DEFAULT_PORT` now live at the crate root (the `rtsp_runtime::` paths are unchanged; BREAKING: the `rtsp_runtime::io::RTSP_DEFAULT_PORT`/`RTSPS_DEFAULT_PORT` paths are gone), so the sans-IO build has them.
- `AsyncRtspClient::start_record` now sends `ANNOUNCE`, `SETUP` and `RECORD` one at a time, checking each response before sending the next, so a rejected `ANNOUNCE` no longer leaks `SETUP`/`RECORD`.
- `AsyncRtspClient::start_record` uses checked arithmetic for the RTCP interleaved channel and returns `Error::InterleavedChannelExhausted` on overflow (matching the play flow) instead of wrapping.
- `AsyncRtspClient::start_record` and `start_play` (and `PlayPlan`) strip userinfo from the request URI, so credentials travel only in the `Authorization` header.
- A reversed `port`/`client_port`/`server_port`/`interleaved` range (`5001-5000`, `3-1`) is a `Transport` parse error instead of being accepted.
- BREAKING: `Error::MissingCSeq` is removed. `ServerSession::handle_request` answers a request with no parseable `CSeq` with a `400 Bad Request` (RFC 2326 §12.17 makes `CSeq` mandatory, and nothing can be echoed) and carries on, instead of returning an error that ended the connection; the variant had no other user.
- The server picks the first `Transport` spec in the list it can serve and answers `461` only when none is supported; one unmodelled spec (`RTP/SAVP`) used to fail the whole header.
- The server answers a method it does not implement (an extension method, `REDIRECT`, `PLAY_NOTIFY`) with `501 Not Implemented` (RFC 2326 §11.3 / Table 2 note) instead of `455`.
- The client forgets the Session id, timeout, negotiated transport and authenticator on a `3xx` (the redirect target never saw that session) and on a `454 Session Not Found` to any request, returning to `Init`; the keepalive stops and the next `SETUP` carries no stale `Session`.
- A non-2xx `SETUP` response no longer records a `Session` or `negotiated_transport`. A 2xx `SETUP` whose `Transport` is a profile the crate does not model still delivers the `Response` event (no negotiated transport, a session warning) instead of a terminal error that lost it.
- A `401` with `stale=true` is replayed at most three times per logical request; a server that keeps answering stale now ends in the `401` response reaching the caller instead of an endless re-signing loop.
- `ClientSession::handle_data` applies the 1 MiB inbound cap to the bytes left buffered after decoding, so one read of many valid frames is processed frame by frame; a single frame or message over the bound is still rejected.
- `Session` `timeout=` is parsed as `delta-seconds` in a `u64` (up to 19 digits); a value above `u32::MAX` used to fall to the 60 s default.
- `AsyncRtspClient`'s send-side drain keeps a decode error and returns it from the next read as itself; it used to be swallowed, and the next read reported a bogus `UnexpectedEof`.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-auth` 0.6 -> 0.7.
- New sibling dependencies: `broadcast-common` 12.

## [0.10.0] - 2026-11-08
### Changed
- BREAKING: `Error` keeps the underlying error as its `source()` instead of flattening it to a `String`, and its `Display` prints only its own context (so an error-chain reporter prints each message once): `Error::MessageParse { what: MessageKind, source }` (the codec's or framing check's error, `what` = request / response / message framing), `Error::Tls { server_name, source }` (the rejected server name next to the rustls error), `Error::MessageWrite` carries the `rtsp_types::WriteError`, `Error::Auth` no longer repeats the `broadcast_auth::Error` in its message, and `Error::Io` is `Io { context: IoContext, source: std::io::Error }` with the closed set `IoContext::{Connect, TlsHandshake, Read, Socket}`. `Error` no longer derives `Clone`, `PartialEq` or `Eq` (#1726).
- New `IoContext` and `MessageKind` label enums (`name()` + `Display`), re-exported at the crate root.

## [0.9.0] - 2026-11-07
### Changed
- BREAKING: `Error::Auth` wraps `broadcast_auth::Error` (it was a flattened `String`); a `401` without a `WWW-Authenticate` header is the new `Error::MissingAuthChallenge` (c6 C6-14).
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- Session-id comparison uses `broadcast_auth::constant_time_eq`; the direct `subtle` dependency is gone (c2 L1).
### Removed
- The two `log::warn!` calls on a malformed `Session` header and the `log` dependency: the same warnings stay in `ClientSession::session_warnings()` (c4 T7).
- BREAKING: `Error::UnknownCSeq`, `Error::MissingSession` and `Error::MissingRequestUri`, never constructed: RFC 2326 puts the Session id (§10.4) and the CSeq echo on the server, and the client deliberately skips an uncorrelatable response (c2 TH3).
- BREAKING: Unused `AsyncRtspServer::accept_with_timeouts`; `ClientSession::session_warning_count` is now test-only (c2 TH1).

## [0.8.1] - 2026-11-01
### Added
- `ClientSession::take_rtp_info` and `RtpInfoEntry`: the `RTP-Info` entries (RFC 2326 12.33) of a successful PLAY response.
### Changed
- Dependency `sdp-types` 0.2 -> 0.3 (used only by tests; not in the public API).
### Changed
- Dependency `getrandom` 0.2 -> 0.4 (internal OS-RNG call site: `getrandom::getrandom` -> `getrandom::fill`). No public API exposure.
### Changed
- Dependency `webpki-roots` 0.26 -> 1.0.

### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).
### Added
- `ClientSession::redirect_location()`: the `Location` header of the most recent redirection (3xx) response, cleared by any other response (`ClientEvent::Response` carries no headers). Used by `broadcast-client` to follow an RTSP redirect.
- `ClientSession::content_base()`: the `Content-Base` (else `Content-Location`) of the most recent successful DESCRIBE response, the base for relative `a=control` values (RFC 2326 Appendix C.1.1). `ClientEvent::Response` carries no headers.
- `ClientSession::take_negotiated_transport()`: takes the transport of the latest SETUP reply and clears it, so a later reply without a `Transport` header is detectable.
- `ClientSession::last_challenge()`: the most recent `WWW-Authenticate` (else `Proxy-Authenticate`) value seen on any response, recorded even when no credentials are configured, so a caller can learn the scheme and realm to ask for (`ClientEvent::Response` carries no headers).
- `ClientSession::authenticate_with(credentials, challenge)`: attaches credentials to a live session and builds the authenticator from the given (else the last recorded) challenge, so the next request already carries `Authorization`. Used by `broadcast-client`'s RTSP source to resume after a `401`.

## [0.8.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-auth 0.5)
- Builds against new caret epochs of workspace siblings (`broadcast-auth` 0.4 -> 0.5). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff.

### Security (secrets and identity handling, #1142)

- The `Session` id comparison uses `subtle::ConstantTimeEq` (new `subtle` dependency) instead of a hand-written fold; new `tests/secret_debug_guard.rs`.

### Changed
- `ClientSession::handle_data` decodes with a cursor and drains the consumed prefix once per call instead of memmoving the remainder per frame/message (audit r09-O3): 600 interleaved frames in one read decode ~17x faster (4.2 ms -> 0.24 ms, debug build).
- **BREAKING:** `ClientSession::handle_data` now returns `HandleOutcome { events, error }` instead of `Result<Vec<ClientEvent>>` (audit T16, #1144). A terminal protocol error (an unparseable message head, an over-long header, an unfulfillable `Content-Length`: TCP framing is lost) used to discard every event already decoded in the same call, including media frames and responses that preceded the damage; they are now returned alongside the error. Migrate: `session.handle_data(b)?` becomes `session.handle_data(b).into_result()?` (identical all-or-nothing behaviour; also available as the new `handle_data_strict`), or read `outcome.events` first and then act on `outcome.error`. The tokio `ClientCodec` delivers the events decoded before the error and raises the error on the next `decode`.

### Added
- `HandleOutcome` (exported at the crate root), `HandleOutcome::into_result` and `ClientSession::handle_data_strict`.

## [0.7.1] - 2026-10-13
### Fixed
- `AsyncRtspClient::send_interleaved` no longer parks ~1.5 ms per frame. Its
  per-frame inbound probe was `timeout(Duration::ZERO, ..)`, which tokio
  resolves only on its next 1 ms timer tick, capping an RTSP pusher at roughly
  650 frames/s (~0.85 MB/s of TS, ~7 Mbit/s) regardless of the link. The probe
  is now a single `now_or_never()` poll (#1165).

## [0.7.0] - 2026-10-05

### Security
Security fix. Upgrade if you run `ServerSession`/`io::AsyncRtspServer` against
clients you do not control.

### Changed (breaking)
- `ServerSession::new` now takes the `Session` id source,
  `impl FnMut() -> u64 + Send + 'static`, which must be a CSPRNG (RFC 2326
  §3.4); `impl Default for ServerSession` is removed and `Debug` is now
  hand-written. `io::AsyncRtspServer::accept`/`accept_tls` supply the OS RNG
  (new optional `getrandom` dependency under the `tokio` feature).
  `with_session_seed` keeps its signature but is now `#[doc(hidden)]` and
  documented as for deterministic tests only.

### Fixed
- `ServerSession` ids are 64 random bits rendered as 16 hex digits instead of
  the fixed counter `305419896`, so separate connections no longer share ids.
- A request whose `Session` header names another id, or a
  `PLAY`/`PAUSE`/`RECORD`/`TEARDOWN` carrying none once a session exists, is
  answered `454 Session Not Found` (RFC 2326 §11.3.2, §12.37) instead of `200`.
- The SETUP reply's `Transport` header carries only the chosen (first) spec
  rather than every offered one (§12.39); `negotiated_transport()` and
  `ServerEvent::SessionSetup` hold that single spec.
- An unparseable `Transport` header on SETUP is answered `461 Unsupported
  Transport` instead of returning `Err` (which dropped the connection).

- The send-only push drain no longer discards a `454 Session Not Found`
  (RFC 2326 §11.3.2) that answers our `GET_PARAMETER` keepalive. Such a
  response now surfaces as the new `Error::SessionNotFound { method }` from
  `send_interleaved` (its next call), so a pusher learns the session is gone
  instead of writing into a dead one. The drain also reads with a single
  `timeout(Duration::ZERO, framed.next())` per probe rather than nesting a
  second `read_idle` timer around every packet, and the dead pre-check on the
  media queue is gone. The drain now consumes at most `MAX_DRAIN_ITEMS` (64)
  items per call, so a peer streaming interleaved frames faster than they are
  parsed cannot starve the pusher's own send (or the keepalive); the excess
  stays buffered for the next call.
- A received `Session` header whose id carries an unterminated quote (e.g. `ab"c;timeout=30`) no longer swallows the `;`: the id is taken up to the first `;` (as before) instead of through the unbalanced quote, so the `timeout` parameter is not lost.
- `WWW-Authenticate` `stale=true` was missed when `stale` was the first parameter or the realm contained a comma; `Session` header parsing is now rtsp-runtime's own RFC 2326 §12.37 parser (see Changed).
- `AsyncRtspServer::next_request` is cancel-safe on the response write: the events are kept and the response is flushed exactly once by the next call.
- Slow-loris and never-terminated requests no longer hold a server connection or grow memory (no awaited IO is unbounded).
- `AsyncRtspServer::next_request` no longer re-parses an unterminated header on every 8 KiB read (quadratic; the oversize-buffer test timed out on CI); it parses only once a blank line has arrived.
- `ClientSession`'s 401 auth retry (#1065) now replays the original request's body and every
  non-hop-by-hop header (`Content-Type` included), instead of an empty body with
  `Content-Length: 0`. An authenticated `ANNOUNCE` (RFC 2326 §10.3) previously lost its SDP on
  retry, so a push to any Digest- or Basic-challenging server always failed after the first 401.
- `ClientSession` now always rebuilds its Digest authenticator from a 401's challenge, instead of
  only when it had none yet or the challenge said `stale=true` (#1088). A server that rotates its
  nonce per session or per time window without setting `stale` used to sign the retry with the
  stale nonce, fail again, and be abandoned instead of adapted to. `stale` detection is also now
  case-insensitive and tolerates a quoted value (`stale="true"`).
- `ClientSession::handle_data` no longer aborts the whole call (discarding every event already
  decoded from the same buffer) on one response carrying an unknown or duplicate `CSeq`; that
  response is now skipped (#1088).
- `ClientSession`'s inbound buffer, and `io::AsyncRtspServer`'s request buffer, are now capped
  (1 MiB / 2 MiB) rather than unbounded, so an unterminated header or an unfulfilled
  `Content-Length` can't grow memory without limit (#1088).
- `io::AsyncRtspClient::exchange` now matches the response it returns against the `CSeq` it just
  sent, instead of returning whichever `Response` event was last in a decoded batch; a stray
  response for a request a previous, abandoned `exchange` call sent could otherwise be mistaken
  for the current one (#1088). Its `pending_media` buffer is also now capped, dropping the oldest
  frame once full, instead of growing without bound while waiting on a slow-to-answer request.
- `io::AsyncRtspServer::next_request` now demultiplexes an interleaved `$`-framed block (RFC 2326
  §10.12) into `ServerEvent::MediaData` (see Added), instead of erroring; a TCP-interleaved PLAY client
  sending RTCP receiver reports (ffmpeg, VLC, GStreamer all do) previously had its connection
  dropped at the first one (#1088).

### Changed
- **BREAKING** The tokio adapter is a `tokio_util::codec::Framed` over the sans-IO core. New `RtspTimeouts` (connect / handshake / read_idle / write; defaults 10 s / 10 s / 30 s / 10 s) and `*_with_timeouts` constructors; `AsyncRtspClient::with_stream` / `AsyncRtspServer::with_stream` keep their signatures and use the defaults. New `Error::Timeout { what }` (and `From<std::io::Error>`). `read_idle` bounds the whole frame, so a peer dripping bytes times out; on a server connection the first request is bounded by `handshake`.
- **BREAKING** Header blocks are capped at 64 KiB while no `Content-Length` is known, and request bodies at 2 MiB (was a single 2 MiB buffer cap); the client core rejects an unterminated header over 64 KiB. The cap is enforced on the bytes buffered before the header terminator by an incremental `memchr` search resumed from the last scanned offset (a bounded framing check, not protocol parsing), so `rtsp_types::Message::parse` runs once per message instead of once per read and no unterminated shape (a long run of one byte, thousands of valid header lines) can reach the 2 MiB cap or force quadratic re-parsing; a server codec re-parses a body only once it can be complete.
- **BREAKING** `Transport` (RFC 2326 §12.39) and `Session` (§12.37) are now parsed and serialized by rtsp-runtime itself (owner decision (c); `rtsp-types` mis-parses real-world values, see README "rtsp-types gaps"): one RFC 2326 §15.1 lexer, a typed model of every parameter, canonical symmetric output. `TransportSpec` / `Transport` are `#[non_exhaustive]` (use `Default` / `rtp_avp_tcp_interleaved`), `TransportSpec::mode` is now `Vec<TransportMode>` (new public enum) and `TransportSpec::extensions` preserves unknown parameters in order; new `SessionHeader`, `session_header::DEFAULT_SESSION_TIMEOUT`, `Error::SessionParse`. Input is case-insensitive, LWS-tolerant, accepts quoted values and unquoted `mode`; range errors are rejected (port > 65535, ttl/channel > 255, ssrc not 8 hex digits). `to_header_value` is now fallible (`Result<String>`, new `Error::HeaderSerialize`): a control character in a value, a non-token parameter/extension/mode name, or an invalid session id is rejected, never emitted. Every output difference from the previous release: (1) parameter order is the spec listing order, e.g. `RTP/AVP;unicast;interleaved=2-3;mode="RECORD";append` is now `RTP/AVP;unicast;interleaved=2-3;append;mode="RECORD"` (and `append` now precedes `ttl`); (2) `mode` is upper-cased and normalised: `mode=record` was `mode="record"` and is now `mode="RECORD"`, `mode="play, record"` is now `mode="PLAY,RECORD"`; (3) unknown parameters are now preserved and emitted (`RTP/AVP;unicast;x-foo=Bar;client_port=1-2` kept `x-foo=Bar` in the new output; it was dropped); (4) a bare `destination` is emitted as `destination` (it was `destination=`); ranges stay `lo-hi`, `ssrc` stays 8 upper-case hex. `Session: x;timeout=0` and a non-numeric timeout use the 60 s default (with a warning), `ClientSession::session_warnings()` exposes the most recent `MAX_SESSION_WARNINGS` (16) warnings and `session_warning_count()` the total (also `log::warn!`); a received session id is kept verbatim whatever it contains (`"weird"`, `a b`, `abc,def`, `ab"c`) except control characters, and echoed unchanged, and the keepalive interval is floored at `MIN_KEEPALIVE_INTERVAL` (1 s).
- `sdp-types` 0.1 -> 0.2 (used only by the tests; not in the public API).

### Added
- **`AsyncRtspClient::{announce, record, send_interleaved}`** — `ANNOUNCE` (with
  an SDP body), `RECORD`, and a client-side interleaved (`$`-framed) media send
  (the mirror of the server's `AsyncRtspServer::send_interleaved`), each built on
  the existing sans-IO `ClientSession::announce`/`record` and bounded by
  `RtspTimeouts::write`. These unblock the RTSP pusher (W2b-1 Task 6). New
  public inherent methods: additive, so a minor bump (this is a 0.x series; it
  is not a breaking change to any existing caller).
- **`AsyncRtspClient::poll_keepalive`** — drives the `GET_PARAMETER` liveness
  ping for a SEND-ONLY pusher (and is called automatically by
  `send_interleaved`, which also drains buffered server→client bytes). Before
  this, a client that only ever sent interleaved media emitted no keepalive and
  its session expired after the server's timeout (RFC 2326 §12.37).
  `send_interleaved` now takes the payload by borrow (no per-packet copy).
  Documented: a `Timeout`/cancelled interleaved send leaves a partial frame and
  the connection is DEAD — reconnect, do not retry.
- `InterleavedFrame::slice_to_bytes(channel, &[u8])` — build the wire bytes from
  a borrowed payload, byte-identical to `new` + `to_bytes`.
- `ClientSession::{mark_activity, poll_timeout, handle_timeout}`: keepalive deadline (half the `Session` timeout, default 60 s per RFC 2326 §12.37) driven by the adapter (`recv_interleaved` sends the `GET_PARAMETER`). Only requests written count as activity, so a busy interleaved stream does not postpone the keepalive. `ClientSession::has_buffered_input`; `recv_interleaved` now returns an error (not a clean end) when the peer closes mid-frame.
- `ClientSession::peek_next_cseq()`: the `CSeq` the next request-builder call will assign, so an
  IO adapter can capture which response it must wait for before building the request (#1088).
- `ServerEvent::MediaData`: an interleaved `$`-framed block (RFC 2326 §10.12) received by a
  server, surfaced instead of an error (see Fixed; the enum is `#[non_exhaustive]`, so this is
  additive).

## [0.6.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- Doc accuracy (#941 row 6): README install snippet corrected from `"0.3"`
  to `"0.5"` (the crate is 0.5.0).

## [0.5.0] - 2026-08-07

### Added
- `ClientSession::announce()` — ANNOUNCE request builder (RFC 2326 §10.3) (#744).
- `ClientSession::record()` — RECORD request builder (RFC 2326 §10.11) (#744).
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.4.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.3.0] - 2026-07-21

### Changed
- **Internal:** `auth` now delegates to the new shared [`broadcast-auth`](../broadcast-auth)
  crate instead of wrapping `http-auth` directly. `broadcast_auth::Credentials`/
  `Authenticator` are re-exported unchanged (same `Credentials::new(user, pass)`
  API, same transparent-401-retry behaviour) — this is a refactor with no
  behaviour change, extracted so RTSP and (future) HTTP clients share one auth
  implementation instead of duplicating it. Adds `Credentials::bearer(token)`
  (RFC 6750), previously unsupported (#663 multimux-hub P3b).

### Added
- Pre-release hardening (release audit): `tests/label_coverage.rs` #204 drift-guard
  (SessionState/LowerTransport/Delivery labelled; Error/ClientEvent/ServerEvent skipped),
  named `DEFAULT_SESSION_SEED`, and field-mutation round-trip bites for Transport /
  InterleavedFrame.

- **Async socket adapter** (feature `tokio`) — `io::AsyncRtspClient` /
  `io::AsyncRtspServer` (RFC 2326 transport). Each owns a
  `tokio::net::TcpStream`, writes the request/response bytes the sans-IO session
  produces, reads the peer's reply — buffering fragmented reads until a full
  RTSP message or interleaved `$`-frame parses (§10.12) — feeds it through
  `handle_data`/`handle_request`, and returns the `ClientEvent`/`ServerEvent`s.
  The client answers Digest `401` challenges transparently and pulls interleaved
  media with `recv_interleaved`; the server sends media with `send_interleaved`.
  Both are generic over the stream type (`AsyncRead + AsyncWrite + Unpin`).
- **`rtsps://` over TLS** (feature `tls`) — `AsyncRtspClient::connect_tls` /
  `AsyncRtspServer::accept_tls` wrap the TCP stream in a `tokio-rustls` session
  before the RTSP exchange (default port **322**). `default_tls_client_config`
  builds a `rustls::ClientConfig` trusting the `webpki-roots` bundle; a custom
  config can trust a self-signed camera cert.
- New `Error::Io` / `Error::Tls` variants for the async adapter's failure
  surface.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.0] - 2026-07-03

Initial release — the sans-IO RTSP 1.0 ([RFC 2326](https://www.rfc-editor.org/rfc/rfc2326))
session engine.

### Added

- **Sans-IO session engine.** Feed inbound bytes and read back outbound bytes +
  typed events; no sockets in the core.
- **Client (`ClientSession`)** — RFC 2326 Appendix A.1. Request builders
  (`options`, `describe`, `setup`, `play`, `pause`, `teardown`, `get_parameter`)
  that reject any method not valid in the current state, attach an incrementing
  `CSeq`, the negotiated `Session` id, and (once authenticated) an
  `Authorization` header. `handle_data` correlates responses by `CSeq`, advances
  the state machine on `2xx`, resets to `Init` on `3xx`, transparently answers
  `401` challenges (including `stale=true` nonce refresh), captures the `Session`
  id/timeout from the SETUP response, and surfaces interleaved frames as
  `ClientEvent::MediaData`.
- **Server (`ServerSession`)** — RFC 2326 Appendix A.2. `handle_request` returns
  the response bytes plus events, validates the method against the server state
  table (`455 Method Not Valid In This State` otherwise), allocates a `Session`
  id on SETUP, and echoes/negotiates the `Transport` (`461 Unsupported
  Transport` when nothing is offered).
- **`Transport` header** (§12.39) — a typed, round-trippable `Transport` /
  `TransportSpec` supporting `RTP/AVP[/TCP|/UDP]`, `unicast`/`multicast`,
  `interleaved`, `client_port`/`server_port`/`port`, `ttl`, `layers`, `ssrc`,
  `destination`/`source`, `mode`, and `append`.
- **Interleaved framing** (§10.12) — `InterleavedFrame` parse/serialize plus a
  streaming demultiplexer (`interleaved::parse_frames`) that returns the complete
  frames and the unconsumed partial-tail length.
- **Authentication** (§14) — Basic and Digest wired over the `http-auth` crate
  via `Credentials` / `Authenticator`, using the RTSP request URI in the digest
  computation.
- **Structured errors** (`Error`) and an optional `serde` feature on the public
  wire/event types.
- Message parse/serialize delegated to `rtsp-types`; SDP to `sdp-types`.

[0.1.0]: https://github.com/fishloa/rust-broadcast/releases
