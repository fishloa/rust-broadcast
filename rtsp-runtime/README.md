# rtsp-runtime

[![crates.io](https://img.shields.io/crates/v/rtsp-runtime.svg)](https://crates.io/crates/rtsp-runtime)
[![docs.rs](https://img.shields.io/docsrs/rtsp-runtime)](https://docs.rs/rtsp-runtime)

Sans-IO RTSP 1.0 (RFC 2326) session engine: a driveable client and a server state machine, `Transport` negotiation, interleaved RTP/RTCP framing and authenticated requests. An optional `tokio` adapter (and `tls` for `rtsps://`) puts it on real sockets.

The [crate-root guide](https://docs.rs/rtsp-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

```toml
[dependencies]
rtsp-runtime = "0.17"                                                           # sans-IO core, RTSP 1.0 and 2.0
rtsp-runtime = { version = "0.17", features = ["tokio"] }                       # + real sockets
rtsp-runtime = { version = "0.17", features = ["tls"] }                         # + rtsps:// (TLS)
rtsp-runtime = { version = "0.17", default-features = false }                   # RTSP 1.0 only, without `rtsp2`
```

## Engines on the engine contract

The RTSP 1.0 engines to start with are `v1::Client` and `v1::Server` (always built, no feature):
they implement `broadcast_net::connection::Connection` (the contract of `docs/ENGINES.md`) over the
present `ClientSession` and `ServerSession`. The names follow the RTSP 2.0 client of `v2`:
`on_connected`, `describe`, `setup`, `play`, `pause`, `teardown`, `options`, `announce`, `record`,
`get_parameter`, `send_frame`, and `v1::ClientEvent::{Response, ServerRequest, Media, Damage,
Disconnected}` (`v1::Server::send_frame` sends `$` frames, its events are `v1::ServerEvent`); a
request is named by `v1::RequestId`, and the reason of an end is `v1::Disconnect`. Keep-alives,
the 401 retry and the session timeout run inside the engine; timers come from the caller as
`v1::Timings`, queued bytes are bounded by `v1::Bounds`. For RTSP 2.0 the client engine on the
same contract is `v2::Client` (feature `rtsp2`).

Also there, unchanged: `ClientSession` and `ServerSession`, the present RTSP 1.0 sessions that
return `(bytes, events)` / request answers; the `v1` engines own one of these and drive it.
`AsyncRtspClient` and `AsyncRtspServer` (feature `tokio`) still drive those sessions over sockets.

## What it does / what it does not

**Does:** run the RFC 2326 Appendix A session state machines (`Init`, `Ready`, `Playing`, `Recording`) on both sides; build outbound requests (OPTIONS, DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, ANNOUNCE, RECORD, GET_PARAMETER) with an incrementing `CSeq` and match responses back to them; parse and serialize the `Transport` (§12.39) and `Session` (§12.37) headers; frame and de-frame `$`-channel interleaved RTP/RTCP (§10.12); answer `401` challenges with Basic, Digest or Bearer credentials, including `stale=true` nonce refresh; and manage the keepalive timeout. The client's inbound buffer is bounded by the caller's `RtspLimits::max_inbound_bytes`. The server rejects a method that is illegal in the current state with `455`, allocates a `Session` id on SETUP (from a caller-supplied CSPRNG), and echoes the first offered transport.

**Does not:** open sockets in the core (feed bytes in, get bytes and events out), parse RTP or RTCP payloads (use `rtp-packet`, which also holds the `rtcp` module), generate DESCRIBE SDP bodies itself (build one with `sdp::session_description` and pass it to `RtspServerConfig::with_describe_sdp`), or challenge clients in the RTSP 1.0 server session (put a `broadcast-auth` `Verifier` in your own layer; `v2::Server` takes one). RTSP 2.0 is a feature of its own: see [RTSP 2.0](#rtsp-20). `SdpDescription` is nonetheless a lossy typed view for callers that need to inspect a body; the client and server do not parse SDP into `sdp-types`. The client has no SET_PARAMETER builder, and a REDIRECT of the server is told (`ClientEvent::ServerRequest`) and refused with a `501`, never followed.

Checked against outside implementations: the RTSP 2.0 client plays from GStreamer 1.28.10, and its client from the RTSP 2.0 server; the version probe finds GStreamer to speak 2.0 and mediamtx to close the connection; the 1.0 server session answers ffmpeg (TCP-interleaved and UDP, with and without Digest) and mediamtx as RTSP clients, and the client plays from mediamtx; the tests live in `multimux` (`rtsp_server_ffmpeg`, `push_rtsp`) and `broadcast-client` (`e2e_mediamtx_rtsp`) and skip loudly when the tools are absent.

Typical users: IP-camera ingest (`multimux`'s RTSP input), RTSP push to a media server, test servers, and tools that need to drive a camera session deterministically.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF RFC 2326 | The client and server session state machines (Appendix A), requests and answers matched by `CSeq` (§12.17), the methods in the table below | client and server | `Range`, `Scale` and `Speed` on PLAY (no seeking); of the requests a server can send only a ping (`OPTIONS`, an empty `GET_PARAMETER`) is answered with a 200, the others with a 451 or 501; no SET_PARAMETER builder; the server does not end a silent session, does not answer `Require` and has no authentication; the end of a range does not lead back to `Ready` |
| IETF RFC 2326 | `Transport` header (§12.39) | both | a single channel or port (`interleaved=6`) is read and written as a pair of the same number |
| IETF RFC 2326 | `Session` header (§12.37) | both | nothing |
| IETF RFC 2326 | Interleaved RTP and RTCP on `$` channels (§10.12), with a streaming de-framer | both | nothing |
| IETF RFC 7826 | RTSP 2.0, module `v2` (feature `rtsp2`): client and server engines; the state function of App. B; typed header values (§4, §10, §12, §13, §18, §20); `text/parameters` (App. F). The server sends PLAY_NOTIFY, REDIRECT and TEARDOWN, and the client answers them. Checked against GStreamer 1.28.10. See [RTSP 2.0](#rtsp-20) | client and server | SRTP and MIKEY (App. C.1.4); RTP over its own TCP connections; OPTIONS, GET_PARAMETER and SET_PARAMETER from the server; TLS through proxies (§19.3); headers other than those listed under RTSP 2.0 below are not typed |
| IETF RFC 7617, RFC 7616, RFC 6750 | Basic, Digest and Bearer for the client and the RTSP 2.0 server, through `broadcast-auth` | client and server | The RTSP 1.0 server session has no authentication; a proxy's `407` is not answered; the Digest variants named as missing in `broadcast-auth`'s README; not compared with the Basic and Digest texts, which are not held |
| IETF RFC 8866 | The media lines and attributes of a session description (`sdp::SdpDescription::parse`) | read | origin, name, connection address, bandwidth, times, keys and the port count are dropped |
| IETF RFC 8866 | A builder for DESCRIBE bodies (`sdp::session_description`): origin, name, one connection address, media lines with their attributes | write | session attributes, bandwidth, times other than `0 0`, a connection address per medium |
| IETF RFC 7826 §19.2, RTSP over TLS, `rtsps://` (default port 322) | Client `connect_tls` and server `accept_tls`, feature `tls`: roots from the OS trust store or given DER certificates, client identity, ALPN | client and server | the server does not ask for a client certificate; no redirect from `rtsp` to `rtsps`; no TLS through proxies (§19.3) |

Rules used: RTP and RTCP in the interleaved payload are carried as bytes; decode them with `rtp-packet`.

| Method | Client builds | Server session handles | State effect |
|---|---|---|---|
| OPTIONS, DESCRIBE, GET_PARAMETER, ANNOUNCE | yes | accepted, empty 200 | none |
| SET_PARAMETER | no builder | accepted as state-neutral, empty 200 | none |
| SETUP | yes | allocates `Session`, echoes transport | Init to Ready |
| PLAY, PAUSE, RECORD, TEARDOWN | yes | accepted, requires `Session` | Ready/Playing/Recording per Appendix A |
| REDIRECT | no | told as `ClientEvent::ServerRequest` and answered with a 501, not followed (a client resets to `Init` on a `3xx`) | n/a |

## Features

| Feature | Default | Description |
|---|---|---|
| `serde` | no | `Serialize` on the public wire and event types. |
| `tokio` | no | `AsyncRtspClient` / `AsyncRtspServer` (`tokio_util` `Framed` adapters; framing bounds from the caller's `RtspLimits`; `broadcast_net::timeouts::Timeouts`; keepalive at half the session timeout). |
| `tls` | no | Implies `tokio`; adds `rtsps://` via `tokio-rustls`. |
| `rtsp2` | yes | The RTSP 2.0 client and server engines and header types of `rtsp_runtime::v2`; brings `jiff`. `default = ["rtsp2"]`; `--no-default-features` builds RTSP 1.0 only, and a crate that takes `default-features = false` adds `features = ["rtsp2"]` itself. The types have no `serde` implementations, because deserializing would bypass their checks. |
| `test-seams` | no | Implies `tokio`; exposes hidden `fuzz_support` framing seams. Not part of the supported API. |

The core is `std` and uses no async runtime. The crate has `#![forbid(unsafe_code)]`.

## Quick start

A client talking to a server entirely in memory (no socket):

```rust
use rtsp_runtime::{
    ClientEvent, ClientSession, InterleavedFrame, RtspClientConfig, RtspServerConfig, ServerSession,
    SessionIdSource, SessionState, Transport, TransportSpec,
};

use core::time::Duration;
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::RtspLimits;

// The caller supplies every bound; the library holds no default.
let limits = RtspLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_head_bytes(64 * 1024)
    .with_max_message_bytes(2 * 1024 * 1024)
    .with_max_inbound_bytes(1024 * 1024)
    .with_max_pending_requests(64)
    .with_max_session_warnings(16)
    .with_min_keepalive_interval(Duration::from_secs(1))
    .with_max_pending_media_frames(1024)
    .with_max_drain_items(64)
    .with_max_auth_retries(3)
    .with_max_auth_challenges(16);
let timeouts = Timeouts::for_profile(broadcast_core::Profile::Server).with_connect(Duration::from_secs(10)).with_handshake(Duration::from_secs(10)).with_read_idle(Duration::from_secs(30)).with_write(Duration::from_secs(10));

let url = "rtsp://127.0.0.1/stream";
let track = "rtsp://127.0.0.1/stream/trackID=0";

// A fixed id is fine here; a real server draws ids from the CSPRNG
// (`SessionIdSource::default()`).
let mut server = ServerSession::new(
    RtspServerConfig::new(limits, timeouts)
        .with_session_ids(SessionIdSource::counter(0x0123_4567_89ab_cdef)),
)
.unwrap();
let mut client = ClientSession::new(RtspClientConfig::new(limits)).unwrap();

let req = client.options(url).unwrap();
let (resp, _) = server.handle_request(&req).unwrap();
client.handle_data_strict(&resp).unwrap();

let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
let req = client.setup(track, &transport).unwrap();
let (resp, _) = server.handle_request(&req).unwrap();
client.handle_data_strict(&resp).unwrap();
assert_eq!(client.state(), SessionState::Ready);
assert!(client.session_id().is_some());

let req = client.play(url).unwrap();
let (resp, _) = server.handle_request(&req).unwrap();
client.handle_data_strict(&resp).unwrap();
assert_eq!(client.state(), SessionState::Playing);

// While playing, RTP is tunnelled on interleaved channel 0 over the same connection.
let rtp = [0x80, 0x60, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 1, 0xde, 0xad];
let wire = InterleavedFrame::slice_to_bytes(0, &rtp).unwrap();
let events = client.handle_data_strict(&wire).unwrap();
assert!(matches!(&events[0], ClientEvent::MediaData { channel: 0, data } if data.as_ref() == rtp));

let req = client.teardown(url).unwrap();
let (resp, _) = server.handle_request(&req).unwrap();
client.handle_data_strict(&resp).unwrap();
assert_eq!(client.state(), SessionState::Init);
```

Runnable programs: `client_server_loopback`, `transport_and_framing`, `play_plan`, `client_auth` and, with `--features tokio`, `tcp_play`, or, with feature `rtsp2` (on by default), `v2_client`, `v2_server` (a TCP server that plays a tone), `v2_router` (the same on one port for RTSP 1.0 and 2.0 clients) and `v2_headers`, and, with `rtsp2` and `tokio`, `play` (plays from an `rtsp://` URL, choosing the version) (`cargo run -p rtsp-runtime --example <name>`).

## What is implemented

- `ClientSession`: request builders, `handle_data` (returns `HandleOutcome { events, error }` so frames decoded before a terminal error are never lost) and `handle_data_strict`; `with_credentials`; `AuthRetry` events for `401`; `next_deadline`/`on_deadline` keepalive.
- `ServerSession`: `handle_request` returning response bytes plus `ServerEvent`s (`RequestAccepted`, `MethodNotValid`, `SessionSetup`, `MediaData`); `RtspServerConfig::new(limits, timeouts)` carries `with_session_timeout`, `with_describe_sdp` (the `DESCRIBE` body and `Content-Type: application/sdp`) and `with_server_ports` (the `server_port` pair a UDP `SETUP` reply advertises).
- `Transport`, `TransportSpec`, `LowerTransport`, `Delivery`, `TransportMode`: UDP unicast and multicast, TCP interleaved. `SessionHeader`: `Session` id and `timeout`. Both are parsed by this crate over one RFC 2326 §15.1 lexer, because `rtsp-types` 0.2 is still exact-case and drops case-variant parameters (a documented, owner-approved exception to the no-hand-roll rule; probe table in `private/specs-verified/rtp/rtsp-runtime/transport-header.md`).
- `InterleavedFrame` and a streaming demultiplexer (complete frames plus a partial tail).
- `Credentials` comes from `broadcast-auth`; `ClientSession::with_credentials` takes `broadcast_auth::Credentials`. The crate re-exports neither `Credentials` nor `Authenticator`.
- `io` (feature `tokio`): `AsyncRtspClient`, `AsyncRtspServer`, `broadcast_net::timeouts::Timeouts`, `RTSP_DEFAULT_PORT` (554), `RTSPS_DEFAULT_PORT` (322). Interleaved RTP send pacing rides `buffering_runtime::pacer::RtpSendPacer`: `AsyncRtspClient::queue_interleaved_paced` queues one access unit without blocking and `pump_interleaved_paced` writes the packets due at `now`, returning the next deadline (or `None` when empty). The caller drives the wait itself with `sleep_until_pacing(deadline)` (or sleeps to its own next frame), so the client is never borrowed across a wait and RTCP reads and keepalives keep flowing; the wait is `tokio::time::Instant::now() + wait` on the current monotonic base. `pacing_now()` is that clock as a `broadcast_core::stage::Instant`. Cancel safety: `pump` peeks the next packet, writes it, and removes it from the pacer only after the write returned. An empty frame is refused with `Error::Pacing`. There is no blocking send-and-drain call.

## Damage reports

The client publishes `ClientEvent::Damage` for what it skipped, and
`RtspClientConfig::damage_policy` decides whether a report also ends the session
(`Error::Damage`).

Reported: junk between interleaved frames (scanned past to the next `$` frame,
with its byte range), a response with no `CSeq` or one that matched no pending
request, an unusable `Session`/`Transport` header, and every media section left
out of a play plan — an `a=control` on another authority, a section over the
track budget, or a `SETUP` the server refused (`PlayPlan::refuse_setup`, with
the section's position). `start_play` drops a refused section and plays the
rest.

What stays an error: an inbound head over the framing cap, a state-table
violation (the request sequence can no longer be correlated), and a play flow in
which no media section could be set up.

## RTSP 2.0

The feature `rtsp2`, on by default, adds `rtsp_runtime::v2`, with a client engine, a server engine and a typed value for each structured header of RFC 7826 that playback uses, and `rtsp_runtime::auto` with `AutoClient`, one client that chooses the version for one connection (`RtspVersionPolicy`: `Rtsp1Only`, `Rtsp2Preferred`, `Rtsp2Only`; it probes with an unauthenticated RTSP 2.0 `OPTIONS`, plays 2.0 when answered in 2.0, goes on in 1.0 on the same connection when answered in 1.x or 505, and reports `again` when the probe got no answer), `KnownServers` for what a server answered, and `auto::drive::AsyncAutoClient` (with `tokio`: the same client over the shared `broadcast_net::driver::Driver`, given the host's connect function; the example `play` plays from a URL). Almost nothing in the field speaks 2.0: no IP camera is known to. `v2::Client` and `v2::Server` speak 2.0 only, `ClientSession` and `ServerSession` 1.0 only; choosing between them is the application's job: `v2::Probe` asks a server which it speaks (a typed `V2`, `V1` or `NoAnswer`, never a silent downgrade, and an attacker on the path can force the last two), and `v2::Router` reads the first line of an accepted connection and hands it, every byte included, to a `ServerSession` or the `v2::Server`, answering 505 in the right version for the other.

### Client

```rust
# #[cfg(feature = "rtsp2")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use broadcast_core::{Profile, stage::Instant};
use rtsp_runtime::v2::{
    AcceptRanges, Client, ClientConfig, InterleavedChannels, PlayRequest, RangeFormat, Rtsp2Limits,
    Rtsp2Timings, RtpProfile, Security, SetupRequest, Startup, TransportOffer, TransportSpec,
};

let url = url::Url::parse("rtsp://example.com/movie/")?;
let limits = Rtsp2Limits::for_profile(Profile::Device).with_max_sessions(1);
let mut client = Client::new(ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826())?);

let now = Instant::from_millis(0);          // the host's clock; the engine never reads one
client.on_connected(Security::Plain, now)?; // the host opened the connection

// SETUP and PLAY go out together, before the server has named the session.
let session = client.open(Startup::Pipelined)?;
let channels = InterleavedChannels::new(0, 1)?;
let offer = TransportOffer::new([TransportSpec::interleaved(RtpProfile::Avp, channels)])?;
let setup = SetupRequest::new(offer, AcceptRanges::new([RangeFormat::Npt])?);
client.setup(session, &url.join("video")?, setup, now)?;
client.play(session, &url, PlayRequest::new(), now)?;

let mut requests = 0;
while let Some(action) = client.poll(now) {
    requests += 1; // write `Action::Send` to the connection
}
assert_eq!(requests, 2);
// Then `on_data` with what arrives, `next_event` for what it means, and `on_deadline` at
// `next_deadline`, which keeps the session alive. The client implements
// `broadcast_net::connection::Connection` (docs/ENGINES.md): what the server, the network, the time or
// the damage policy does is one `Event::Disconnected`, the last event of the connection.
# Ok(())
# }
# #[cfg(not(feature = "rtsp2"))]
# fn main() {}
```

Works: DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, OPTIONS, SET_PARAMETER, GET_PARAMETER, with parameters in a body of `text/parameters` (`ParameterRequest::with_names`, `with_parameters`, `Answer::parameters`); pipelining with `Pipelined-Requests`; several sessions on one connection, bounded by the caller; the App. B state of each, with a request that cannot succeed refused before it is sent; keep-alive by SET_PARAMETER at half the session timeout, or OPTIONS where that is refused; sessions that outlive the connection; answers paired by `CSeq` in any order; Digest anywhere, Basic and Bearer only on a connection the host marks as TLS; interleaved media. UDP and multicast are signalled, and the sockets are the host's.

The server asks too, and the client answers before the host hears of it:

| The server sends | The client answers | The host gets |
|---|---|---|
| PLAY_NOTIFY: end of stream, new media properties, new scale | 200; 465 for another reason | `Event::Notified` with every header, typed, and for the end of a stream the `RequestId` of the PLAY that ended |
| REDIRECT for a session, or for the connection and every session on it | 200 | `Event::Redirected`, then `Event::SessionEnded` when it takes effect: at once, or at the server's `time` less the server's `Date` on the host's monotonic clock, when the client also sends TEARDOWN |
| TEARDOWN of a session, or of everything (`*`) | 200; 460 for one stream of several | `Event::TornDownByServer` with the reason, then `Event::SessionEnded` |
| OPTIONS | 200 with `Public` | nothing |
| SET_PARAMETER, GET_PARAMETER, anything else | 501 with `Public` | a report |

An unknown session is answered 454, an unmet `Require` 551 with `Unsupported`, a request without `CSeq` 400, one in RTSP 1.0 505. The client never goes to the `Location` of a REDIRECT: nothing proves who sent it (§19.1), and its credentials are for one server. The answers take no place among the client's own requests. `Rtsp2Limits::max_unwritten_answers_per_session` caps those the host has not polled, and a server that goes over it loses the connection, not the sessions.

Which version a server speaks is found out by `v2::Probe`. Missing: following redirections (the application gets the `Location` and makes a client for it); a `tokio` adapter; SRTP and MIKEY, which RFC 7826 §21.2.2 requires of an agent that supports RTP, so this is not a fully conforming implementation.

What the client reports as `Event::Damage`, and plays on: junk between messages, a response that no request waits for, a header that is broken or mandatory and missing, a changed session timeout, frames that were not written when the connection ended, a stream whose transport it cannot use (§18.54 has a specification with an unknown parameter ignored), a request of the server that was refused or that lacks a header RFC 7826 wants in it, a message cut off by the end of the connection. What stays an error and ends the connection, not the sessions: a header block or backlog over the caller's limit, and a message the codec refuses. `rtsp-types` keeps the last of several lines of a header that is not a list, so such a repetition is not seen.

Checked against GStreamer 1.28.10, the one independent RTSP 2.0 peer that was found: two interleaved streams, pipelined and one by one, held while playing and while paused for several session timeouts, and continued on a new connection. No peer was found for PLAY_NOTIFY, REDIRECT, a TEARDOWN by the server, UDP addressing, `Media-Range` or feature tags. Those rest on the text of the RFC and its examples (§13.5, §13.10, App. A).

Read from the connection in pieces of a bounded size, and read the events in between: a flood of empty `$` frames makes about 16 bytes of events for each byte received, and the engine does not cap them.

### Server

```rust
# #[cfg(feature = "rtsp2")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use broadcast_core::{Profile, stage::Instant};
use rtsp_runtime::v2::{
    ConnectionId, DescribeAnswer, Rtsp2ServerLimits, Rtsp2ServerTimings, Security, Server,
    ServerConfig, ServerEvent,
};

let limits = Rtsp2ServerLimits::for_profile(Profile::Server).with_max_connections(100);
let mut server = Server::new(ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826())?);

let now = Instant::from_millis(0);
let viewer = ConnectionId::new(1); // the host's own number
server.on_accept(viewer, "192.0.2.53:40000".parse()?, Security::Plain, now)?;
server.on_data(viewer, b"DESCRIBE rtsp://example.com/movie RTSP/2.0\r\nCSeq: 1\r\n\r\n", now)?;

// The engine asks only what the host alone knows, one request of a connection at a time.
while let Some(event) = server.next_event() {
    if let ServerEvent::Describe { request, .. } = event {
        server.respond(request, DescribeAnswer::new("application/sdp", "v=0\r\n")?, now)?;
    }
}
assert!(server.poll(now).is_some()); // `(ConnectionId, ServerAction::Send)` to write to the connection
# Ok(())
# }
# #[cfg(not(feature = "rtsp2"))]
# fn main() {}
```

Works: every method a client may send, over many connections with one table of sessions; the server's own requests (below); sessions that end when their client is silent; parameters in a body of `text/parameters`, which the host reads and sets (451 and 458 name those that are wrong); the App. B states and the statuses that follow from them (454, 455 with `Allow`, 459, 460, 464); answers in the order of the requests, a bounded backlog that asks the host to stop reading, and a 100 every five seconds; `Pipelined-Requests`; sessions that go on over another connection; interleaved media on channels that do not clash; UDP and multicast signalling; `Require` and `Supported`, with `play.basic` always there; conditional requests (`DescribeAnswer::with_validators`, `SetupAnswer::with_validators`: 304 and 412 are the engine's); Basic (over TLS), Digest and Bearer through a `broadcast_auth::Verifier`; 505 for another version. The host's answers are typed, and one without a header that RFC 7826 makes mandatory cannot be built.

The server asks its client too. Each request has one outcome, `ServerEvent::Answered` with the status or `ServerEvent::Unanswered`:

| The host calls | The client is sent | What it does to the session |
|---|---|---|
| `Server::notify` with a `Notice`: end of the stream, new media properties, new scale | PLAY_NOTIFY | nothing: it stays in Play |
| `Server::redirect`, `redirect_connection` | REDIRECT, for one session or for the connection and every session on it | without a time it ends with the 2xx, or when no answer comes in time; with one the client ends it then |
| `Server::terminate`, `terminate_connection` | TEARDOWN, likewise | it is over at once |

The constructors take the headers RFC 7826 makes mandatory. A request goes out over the connection that named the session last, at once or never: without one the call fails and nothing is sent later (§10.2). How many may be unanswered (`max_unanswered_requests_per_session`) and for how long (`response_timeout`, and `response_limit` for a client that puts its answer off) is the caller's. A session can always be ended, however little its client answers.

A session ends (`SessionEnd::TimedOut`) when its client gives no sign of life for the timeout of `ServerConfig::with_session_timeout`, 60 seconds without one, and `Rtsp2ServerTimings::session_grace`. A request that names the session is a sign of life, and so is RTCP on its interleaved channel; report RTCP over UDP with `Server::mark_alive`. Media that goes out through `Server::send_rtp` stands in for one when every stream of the session is interleaved; a stream over UDP, or a host that sends nothing, needs the client. So a host has to close a connection that takes no data: only it sees that. The time does not count while the host owes the client an answer.

Missing: SRTP and MIKEY, as in the client, and GET_PARAMETER, SET_PARAMETER and OPTIONS from the server to the client.

Media goes to the client's own address or to a multicast group the host agrees to; every other destination is 463. With a verifier a session belongs to the user who made it, and to anybody else it is not there (454). Without one the session identifier is the only protection: it has 128 random bits and is in no event and no `Debug`, but lets whoever knows it control the session from any address, unless `ServerConfig::with_session_access` ties sessions to the address that made them; only TLS hides it on the network. A request is let in or refused by its head, and the body of one that is refused is not kept. A message whose end two readers could see in different places is answered with 400 and ends the connection.

Checked against the client of GStreamer 1.28.10, which sets up two streams in a pipeline, plays past the session timeout, pauses and plays again; against a model written from the RFC; and together with `v2::Client`, both asking and losing connections at random, against a referee written from the RFC, each over 20,000 random runs. GStreamer sends `Pipelined-Requests` of up to ten digits where the RFC allows eight, and the server takes them. Its client answers every request of the server with `RTSP/1.0 200 OK`, which the server takes too, and does nothing that it is asked. While it is paused it shows no sign of life, so give its sessions a long timeout. No peer that acts on PLAY_NOTIFY, REDIRECT or a TEARDOWN of the server was found: those rest on the RFC and its examples.

### Headers

```rust
# #[cfg(feature = "rtsp2")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use broadcast_core::Profile;
use rtsp_runtime::v2::{HeaderLimits, Reading, TransportAnswer};

let limits = HeaderLimits::for_profile(Profile::Device).with_max_list_items(16);
let received = "RTP/AVP/TCP;unicast;interleaved=0-1;ssrc=4D12AB92;server_port=9";

// A client keeps what it can use and is told what it could not.
let answer = TransportAnswer::parse(received, &limits, Reading::BestEffort)?;
assert_eq!(answer.value().to_string(), "RTP/AVP/TCP;unicast;interleaved=0-1;ssrc=4D12AB92");
assert_eq!(answer.reports().len(), 1);

// A server refuses, naming the header.
let refused = TransportAnswer::parse(received, &limits, Reading::Strict).unwrap_err();
assert_eq!(refused.to_string(), "invalid Transport header: transport parameter: not understood");
# Ok(())
# }
# #[cfg(not(feature = "rtsp2"))]
# fn main() {}
```

`TextParameters` is the format `text/parameters` (App. F) with the caller's `ParameterLimits`. The headers: `Accept-Ranges`, `Connection`, `CSeq`, `Date`, `If-Match`, `If-Modified-Since`, `If-None-Match`, `Last-Modified`, `Media-Properties`, `Media-Range`, `MTag`, `Notify-Reason`, `Pipelined-Requests`, `Proxy-Supported`, `Range`, `Request-Status`, `Require`, `Retry-After`, `RTP-Info`, `Scale`, `Seek-Style`, `Session`, `Speed`, `Supported`, `Terminate-Reason`, `Timestamp`, `Transport`, `Unsupported`. `examples/v2_headers.rs` carries the headers of a SETUP and a PLAY from one side to the other.

`RTP/SAVP` offers and RTP over its own TCP connections are read as specifications to ignore.

What the header reader reports (`HeaderReport` with the position in the list, which converts to a `Damage`): in best-effort reading every parameter, list element or property that breaks the grammar and is left out; in both modes a legal part it cannot use, a `Date` whose weekday is wrong (the date is kept), and an `ssrc` in a `Transport` offer. What stays an error: a value over a `HeaderLimits` cap, one that is not UTF-8 or holds a control character, a broken single value, a list with no usable element, and a `Transport` answer for a transport that is not implemented. The error names the first fault and keeps the reports.

A header on several lines is one value: `HeaderName::join_lines` combines them, and refuses to for a header that is not a list.

## Design notes

Sans-IO: the core never reads a clock or a socket (the caller passes `Instant` for timeouts and supplies the session-id source). `Error` is `#[non_exhaustive]`. The `Session` id comparison is constant time. Message framing is bounded (header and message size caps). Tests include golden wire transcripts and real-loopback integration tests (OPTIONS to TEARDOWN, fragmented interleaved media, Digest, a TLS handshake with a self-signed certificate). A lexical `no_handroll_guard` test enforces the allowlist.

## Related crates

Builds on `rtsp-types` and `sdp-types` (codecs) and `broadcast-auth`. Pair with `rtp-packet` (RTP and RTCP) for the interleaved payloads. `multimux` uses it for RTSP input and push, and `transmux` for RTP depacketising.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
