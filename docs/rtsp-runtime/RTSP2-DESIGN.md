# RTSP 2.0 (RFC 7826) in `rtsp-runtime`

Status: accepted design for issue #5136. `§n` and `App. X` mean RFC 7826, transcribed one file per section in
`private/specs-verified/rtp/rtsp2/`. RTSP 1.0 means RFC 2326, which `rtsp-runtime` implements today.

## Who speaks RTSP 2.0, and is it worth building?

**Almost nobody. One independent implementation was found that runs: GStreamer, partial on both sides.** Checked
2026-12-24:

| Party | Evidence | RTSP 2.0? |
|---|---|---|
| IP cameras | [ONVIF Streaming Specification 26.06](https://www.onvif.org/specs/2606/ONVIF-Streaming-Spec-v2606.pdf) §5.2.2 requires RTSP per RFC 2326 of every device and client. RFC 7826 appears only as further reading on keep-alive. | No |
| European IPTV | ETSI TS 102 034 V2.1.1 (`private/specs/etsi_ts_102_034_v02.01.01_dvb_mpeg2_ts_over_ip.pdf`) profiles RFC 2326. It predates RFC 7826 by some months, and no later edition was looked for. | No |
| mediamtx 1.21.1 / gortsplib | [gortsplib's README](https://github.com/bluenviron/gortsplib) lists RFC 7826. Run here, it closes the connection on any `RTSP/2.0` request, with no response. | No |
| retina (Rust client) | [README](https://github.com/scottlamb/retina): the RTSP/2.0 box is unticked. | No |
| GStreamer 1.28.10 | Run here, client and server play to each other over 2.0. 2.0 is opt-in in `rtspsrc` (`default-rtsp-version`, default 1.0). | Partly (see "Test plan") |

For a camera, IPTV or broadcast user the feature adds no reachable device today. What it does buy: interoperation with
GStreamer-based systems that opt in, one round trip less at start-up, notifications a 1.0 server cannot send, and
readiness if ONVIF ever moves. That supports a small, conforming playback core behind an opt-in feature. It does not
support proxies, caching, MIKEY, or changing any default from 1.0.

Inside this workspace only the client half has a user (`broadcast-client`). `multimux` pushes with ANNOUNCE and RECORD,
which 2.0 removed (App. I.1), so its push stays on 1.0 for good, and no crate serves RTSP playback. The server half is
justified by the issue and by testing: no independent peer covers the server-to-client half of the protocol.

## 1. Structure: separate engines over shared parts

**Decision: a new `v2` module with its own client and server engines. The 1.0 engines keep their API and behaviour.**

A version parameter was rejected because the two engines have different shapes, not different constants:

| | 1.0 engine today | 2.0 requires |
|---|---|---|
| Unit | one session = one connection | sessions outlive connections, and a connection carries several (§10.2, §18.49) |
| Direction | server requests are ignored by the client | both sides send and answer requests at any time (§10.2, §13) |
| States | Init, Ready, Playing, Recording | Init, Ready, Play, plus the number of streams (App. B) |
| Server answers | built by the engine alone | need content facts: Media-Properties, Range, Seek-Style, RTP-Info (§13.3, §13.4) |

Shared, each with one implementation used by both versions:

- **Inbound framer** (extracted). `$` frames are identical in both versions (§14). Today the loop exists twice, in the
  client and in the tokio server codec. It becomes one crate-private `Framer`: head cap, resynchronisation, parse once.
- **Field lexer** (`lex`). The `token` set and LWS rules are the same (§20.1). A quoted-pair is
  not: 2.0 escapes only `\` and `"`, so its `scan` module reads quoted-strings itself.
- **Message codec** `rtsp-types`; `Method`, `StatusCode`; `RtspLimits`; `broadcast-auth`; TLS; `sdp`; `interleaved`.
- **401 retry**, extracted so that both clients call it.
- **Receive loop of a client** (`Inlet`, extracted in PR 3): the buffer over the framer, junk runs and byte offsets.

The 2.0 server does not read through the `Framer`. It shares the search for the end of the head, the buffer, the `$`
frames and the one call of `Message::parse`, and has its own rules for the rest, because it has to answer what the
framer gives up on (505 before the codec sees the version, 400 with the `CSeq`, 413, 414), to see repeated header lines,
of which `rtsp-types` keeps one, and to be stricter about where a message ends (section 5).

Deliberately not shared: `SessionState`, `TransportSpec`, `SessionHeader`, `SessionId` (64-bit hex, where §4.3
recommends 128 bits) and `PlayPlan`'s base-URI rule. `PlayPlan` appends a slash to a request-URL base as a 1.0 interop
choice; 2.0 mandates plain RFC 3986 resolution (App. D.1.1). The rest of the plan is reused, with the base rule passed in.

**Public API.** Everything new is under `rtsp_runtime::v2`, behind a cargo feature `rtsp2`, on by default (`--no-default-features` builds RTSP 1.0 only). It adds one
dependency, `jiff`, for `Date` and UTC media times, so a 1.0-only user compiles nothing new. Outside `v2` nothing
changes: the caps on sessions and streams are in `v2::Rtsp2Limits`, which holds an `RtspLimits`, because new
`RtspLimits` fields would change the API of a build without `rtsp2`. A `Method::PlayNotify` variant would do so too, so
there is none: `v2` knows the method by its name, and the host never sees it as a method but as a typed event.

**Semver: additive, so a 0.16.z release with no epoch break for dependants.**

### Engine shape

Both engines are sans-IO and follow [API-CONVENTIONS](../API-CONVENTIONS.md) and the engine contract of
[ENGINES.md](../ENGINES.md): clock last, `next_deadline`/`on_deadline`, `poll(now) -> Option<Action>` and
`next_event()`.

As built for #5315, the contract is `broadcast_net::connection::Connection`:

- `v2::Client`, `v2::Probe` and `v2::Router` implement `Connection`; `v2::Action`, `ProbeAction` and `RouterAction`
  are `broadcast_net::connection::Action<..>` (`Send`, `PauseRead`, `ResumeRead`, `Close`). `v2::Server` does not
  implement the trait (one engine, many connections): `Server::poll(now)` returns `(ConnectionId, Action)`, and its
  `ServerAction` is the same shared action.
- `Err` is only a mistake of the caller. What the peer, the network, the time or the damage policy does is an
  `Event::Disconnected(Disconnect)`, the last event of that connection: `Unresponsive`, `ServerCloses`,
  `ServerTerminates`, `Redirected`, `Unreadable(Box<Error>)` (what cannot be parsed), `Damage(Box<Damage>)` (a report
  the policy refuses), `Limit(Box<LimitExceeded>)` (a limit the caller set the server exceeded: a head, a message,
  an inbound backlog, or more requests than the caller lets wait unanswered, §10.2; the name is in
  `LimitExceeded::what`) and `Closed` (the host said `on_closed`). `on_closed(now)` and `on_deadline(now)` return
  nothing; `ClientError::Connection` is gone, and `on_connected` no longer returns an error for what the peer did.
  `Action::Close` follows the last event when the client or the server ended the connection, and does not follow a
  host's own `on_closed`; an `on_closed` after the client gave up only cancels a pending `Close`, and adds no second
  `Disconnected`. A keep-alive that cannot be sent is an `Event::KeepAliveNotSent { session, error }`. `Disconnect`
  and `Event` have no `PartialEq`.
- **The answer timer starts at poll.** `poll(now)` takes the clock: a request's answer timer (§10.4) counts from the
  moment the host takes the bytes to write them, as it does for `v2::Server` (which has taken `now` since #5136), and
  not from the call that made the request. Before, a request made and not yet polled could already time out, and a
  test could make a request, never poll it, and expect the timeout. What changed for a host: `next_deadline` names no
  answer deadline before the request is polled; the request must be polled for the timer to run. The tests that pin
  timing poll the request first (`giving_up_keeps_the_order_of_the_actions`, `an_old_close_does_not_close_the_new_connection`,
  `the_oldest_request_decides_when_the_server_is_unresponsive`, `frames_that_were_not_written_are_reported`,
  `a_redirect_outlives_the_connection`).
- `v2::Probe`'s outcome is its one event, `ProbeEvent::Outcome(Box<ProbeOutcome>)`, given by `next_event`
  (`take_outcome`/`has_outcome` are gone), and `Action::Close` follows it.

- `v2::Client`: one server, at most one live connection, many sessions. A request names a caller-held `SessionKey`,
  because a pipelined session has no id yet. Inputs: `on_connected`, `on_data`, `on_closed`. Sessions survive `on_closed`.
  `open(Startup)` says beforehand whether a session is pipelined, because the first SETUP already has to carry
  `Pipelined-Requests`. A request is named by a `RequestId`, which a retry after a 401 keeps, where its `CSeq` changes.
- `v2::Server`: many connections and one session table, because a session may be driven from a new connection (§10.2).
  Inputs: `on_accept(conn, peer, security, now)`, `on_data(conn, bytes, now)`, `on_closed(conn, now)`. `security` is
  there because Basic and Bearer may come over TLS only (§19.1). The host names connections; sessions and streams have
  handles of the server's, so that the identifier on the wire, which is a secret, is in no event. Each question says who
  asks (`Requester`: the peer, and the user if there is a verifier). No `Debug` output of either engine prints a message
  body, a media payload, the value of a parameter or a session identifier, only how long it is. A URI hides its user
  information and its query, because a signed URL has its signature there. `debug_output` prints every public type that
  can hold one of these, and fails for a new one that is not in its table.
- The server answers protocol questions itself. For DESCRIBE, SETUP, PLAY, PAUSE and parameters it emits an event with a
  request handle, and the host replies through typed answers (`SetupAnswer`, `PlayAnswer`, ...). Their constructors take
  the headers the RFC makes mandatory, so an answer without them cannot be built. What depends on the session or the
  request (a `Media-Range` for live media, the format of a `Range`) is checked by `respond`, which refuses the answer and
  leaves the request open. An event names the time format the answer should have, and an answer in that format is never
  refused for it: the format is that of the request, else that of the last PLAY (§13.4.1), else one that the client named
  or has used itself. OPTIONS about a resource is asked too, since only the host knows whether the resource is
  there and which methods it allows (§13.1).
- An error to a PLAY has to tell the position of the session (§13.4.1: `Range`, and `Media-Range` for media that is
  retained), which only the host knows. So a PLAY that the engine refuses in an existing session is an event as well,
  `PlayRefused`, answered with a `Position` in one of the formats it lists, and the host's own errors to a PLAY are a `PlayErrorAnswer` with one.
- Wall time enters through `set_wall_clock(utc, now)`. At the client it only gives requests and answers their `Date`,
  which §18.21 recommends to whoever has a clock; until it is set there is none. A message of the server that must carry
  `Date` (§13.5.2, §13.10) is a typed error until it is set.

## 2. Choosing a version

**Client: the caller chooses; the library has no default and never downgrades silently.** `v2::Probe` sends
`OPTIONS <resource URI> RTSP/2.0` without credentials. The absolute URI asks the server, where `*` would ask the next
hop (§7.1).

| Answer | Result | Basis |
|---|---|---|
| `RTSP/2.x`, any final status but 505 | `V2`: the connection becomes a `v2::Client` | App. H, §4.1 |
| `RTSP/1.x`, any final status, or 505 in any version | `V1`: the caller may continue on this connection with a 1.0 `ClientSession` | App. H, §4.1 |
| Another major version, any final status but 505 | `NoAnswer(Unreadable)`: neither engine speaks it | not covered by the RFC |
| Closed or reset (the host must say so with `on_closed`), or silent until the caller's timeout | `NoAnswer`: only the caller decides whether to reconnect with 1.0 | not covered by the RFC |

`NoAnswer` is not theoretical: mediamtx closes the connection at once, and GStreamer's 2.0-preferring client then fails instead of
falling back. An on-path attacker can force `V1` or `NoAnswer`, which re-enables Basic over plaintext, so the outcome is
a typed value the host sees and can refuse.

**Server: one accept router reads the first start line, bounded by the head cap, and gives the connection to the 1.0 or
2.0 engine.** `AcceptVersions` names which are served. It must run before `rtsp-types`, whose parser accepts only
`RTSP/1.0` and `RTSP/2.0` and turns anything else into a framing error, so a 505 cannot be produced after it.

- A version not served gets 505 with a text body naming the served versions (§17.5.6), and no session is created. The
  connection stays open, so a probing client can continue.
- A 1.0 request never gets a 2.0 response (App. H), so its 505 says `RTSP/1.0`. Any other unserved major gets the highest
  version served.
- Major and minor are separate integers and leading zeros are ignored (§4.1). A minor above 0 with major 2 is 2.0.
- The first request that is not refused fixes the connection's version. A later request in the other version gets 505.

The bare 1.0 `ServerSession` is unchanged: it answers a 2.0 request with an `RTSP/1.0` status line, which App. H already
defines as "use 1.0".

### As built (PR 7)

- **Composition.** A `Router` is per connection and owns no session. The host keeps a router for each accepted
  connection, a `ServerSession` for each connection the router gave to 1.0 (a 1.0 session is its connection) and one
  `v2::Server` for all (a 2.0 session outlives its connection, §10.2). `RouterEvent::Chosen(V2)` is the host's cue for
  `Server::on_accept`; after it the router only forwards bytes (`Rtsp2Bytes`), the later 1.0 request on that connection
  is the server's to answer with its own `RTSP/1.0 505`. After `Chosen(V1)` the router frames requests through the shared
  `Framer` and hands them to `ServerSession::handle_request` one at a time (`Rtsp1Request`, `Rtsp1Frame`); a later 2.0
  request gets the router's `RTSP/2.0 505` and is skipped with its body. `examples/v2_router.rs` shows both.
- **`RTSP/1.x`.** RFC 7826 defers version syntax to HTTP, and says nothing about a minor above 0 of 1. Major 1 is served
  as 1.0 and the request line is rewritten to `RTSP/1.0` (the 1.0 engine and `rtsp-types` know no other); major 2 is 2.0
  whatever the minor; any other major is refused. The probe and `v2::Client` read versions the same way. The bare 1.0
  `ClientSession` is unchanged and reads `RTSP/1.0` only.
- **The version of a refusal.** A 505 or 400 is in the version the line shows, also when it is no request line
  (`OPTIONS RTSP/1.0`) or longer than the head cap, as far as the version is within the cap. Where nothing shows it, the
  answer is `RTSP/1.0`: App. H forbids a 2.0 answer to a 1.0 request and does not forbid the reverse.
- **Bytes before the first request.** Blank lines and `$` frames are passed over, kept, and handed to the engine that is
  chosen; those of a refused request, with its body, are dropped. A first line that is not a request line (junk, a
  response, HTTP) is a 400 and the end of the connection. The head of a refused request is read by the code of the 2.0
  server; when that cannot tell its length (`Content-Length` twice or malformed, a line that is no header) the request is
  answered and the connection ends.
- **Bounds.** The head cap holds for every line of a 1.0 connection, not only the first. The caller gives the number of
  refusals a connection survives; the next one is answered and ends it.
- **Time.** One caller-given silence bound, absolute from `new`, restarted only by a refusal, none once a version is
  chosen; bytes never move it, so a trickle cannot hold a connection that says nothing useful. After that time is the
  host's: a 1.0 client may be silent while its session lives, and `Router::is_in_a_request` tells such a client from one
  that never finishes a request.
- **Probe.** It drives a real `v2::Client` for the request, so the CSeq belongs to one counter. A 1.0 answer and a 505
  without a CSeq count (a server that cannot read our request cannot echo it); any other answer must carry ours, and 1xx
  are ignored in every version. `V2` replays the bytes up to the answer into the client and then the rest, whose damage the
  client reports in its own way; the verdict never depends on them, nor on how the bytes were cut. No more than
  `max_inbound_bytes` are looked at. Once there is an outcome every call is `Over`.

### As built (PR 8)

`broadcast-client` always builds `rtsp-runtime/rtsp2` and adds `Config::rtsp_version`, an
`RtspVersionPolicy` (`Rtsp1Only` from `Config::new`, `Rtsp2Preferred` with the profile's preset from
`Config::for_profile`, `Rtsp2Only`). The design of the client side is in
[`docs/broadcast-client/DESIGN.md`](../broadcast-client/DESIGN.md) (BC-4b).

- **Downgrade.** `V1` continues on the same connection with a 1.0 `ClientSession` started at `next_cseq` and fed the
  `leftover` bytes; `NoAnswer` closes and one new connection is 1.0 without a probe. Both are reported in
  `Event::RtspVersion` with the reason, `Rtsp2Only` turns them into `ErrorKind::RtspVersionUnavailable` (fatal for an
  answer, retried by the reconnect rules for `NoAnswer`).
- **Memory.** What a server answered is kept for that server (scheme, host, port), until a connection to it fails before
  a sample. `NoAnswer` is not kept by the probe itself, since silence proves nothing; the client keeps the server as 1.0
  once the 1.0 connection that followed has produced a sample, so a server such as mediamtx costs one probe and one more
  connection once rather than at each reconnect. The probe waits `Rtsp2Settings::probe_timeout` (2 s, at most
  `start_timeout`). The written rule is in `broadcast_client::rtsp_version`.
- **Reuse.** One engine per connection, sequential startup. Track selection, SETUP channels, the depacketiser, the
  aligner and the timers are the 1.0 source's; only the requests and the reading of answers differ. RTP-Info is matched
  by the resolved stream URI. REDIRECT is never followed, it ends the pull with `ErrorKind::RtspRedirected`.
- **Changes in this crate.** `Answer::www_authenticate()` (the challenge of a 401), needed to ask the host for
  credentials with the one 401 flow of the client; `Client::set_credentials_for()`, which answers a challenge of an earlier
  connection, for a server that closes after each 401; `Answer::rtp_info_1_0()`, the RTP-Info of RFC 2326 that GStreamer's
  server writes in 2.0.
- **Evidence.** Against GStreamer's server, H.264+AAC and H.265+AAC give the same stamps within a track, sizes, key flags
  and payload hashes over 1.0 and 2.0, and the same placement of the tracks (`AvSync::RtpInfo`) to one tick of the audio track,
  which is the rounding of their offset: every run starts at random RTP timestamps; Digest plays in 2.0 and wrong credentials end as in 1.0. Against mediamtx, which closes the connection on a 2.0
  request, `Rtsp2Preferred` plays in 1.0 and asks again on a reconnect, `Rtsp2Only` ends in the typed error.

## 3. State machine

One pure function implements App. B, called by the server to decide and by the client to predict (App. B reads the client
as tracking the server). Inputs: state, event, number of streams, and whether the URI is the aggregate or a stream.
It is public, `v2::SessionState::on_event`. The client applies it to the requests in the order they were sent, and
refuses a request that cannot succeed if all before it do. When a server accepts what the tables forbid, the server is
right.

§12 has a server answer in the order of the requests, and out-of-order answers come only from different servers behind a
proxy (§10.2). Pairing is by `CSeq` all the same (§18.20), and the session comes out right in any order: a TEARDOWN of
one stream that is answered before an earlier request waits for that one's answer to decide whether it was the last.
A random test against a server written apart from the client checks both orders.

A SETUP is refused (`SessionEnding`) while a TEARDOWN is unanswered that may end the session: the server would make a
new session of it (§18.33), which nobody would know. For the same reason a 401 does not make the client send a request
again whose session is gone, or a SETUP that would now arrive behind such a TEARDOWN.

| Topic | 1.0 | 2.0 |
|---|---|---|
| ANNOUNCE, RECORD | supported | removed: 501 with `Public` (App. I.1, §13, §18 Figure 3) |
| PLAY in Play | keeps state | replaces the current range at once, or extends it when the start is implicit (§13.4.3) |
| PAUSE in Ready | 455 | 200 with the pause point (§13.6) |
| PLAY, PAUSE or TEARDOWN with a URI that is not in the session | not checked | 404 (§17.4.5). Which URI is the aggregate the host says in its answer to the first SETUP; without one the session takes one stream and a second SETUP gets 459 (§13.3) |
| PLAY when the connection of an interleaved stream is gone | n/a | 464 (§17.4.28), until a SETUP gives the stream another transport |
| PLAY or PAUSE on one stream of several | accepted | 460 (§13.4.2, §13.6); with one stream both URIs work (App. A.5) |
| SETUP in Play | accepted | new stream: 455. Known stream: the host allows a transport change or 455 (§13.3.1) |
| TEARDOWN of one stream | ends the session | Ready: removes the stream. Play with several: 455 (App. B) |
| End of session | the method decides | the missing `Session` header in the answer decides (§13.7.1). A successful TEARDOWN of the aggregate, or of the only stream, ends it all the same when the header is there, as GStreamer has it: the same section says that such a request destroys the session |
| 3xx | resets to Init | same, except 304, which changes nothing (App. B.4). The client also tears an established session down: §17.3 says it SHOULD, and App. B is informative. It uses the aggregate control URI if a PLAY or PAUSE with it has succeeded; otherwise it tears the streams down one after another, each after the answer to the one before |
| 455 | no extra header | must carry `Allow` (§17.4.19) |
| End of media | not modelled | stays in Play, reported by PLAY_NOTIFY (App. B.4) |

**Server-to-client requests** are answered by the client engine, then reported:

- PLAY_NOTIFY: 200 and an event for the three defined reasons, 465 for an unknown one (§13.5). `Request-Status` names a
  PLAY by its `CSeq`, which the host never sees, so the event has the `RequestId` too, for the last PLAY that succeeded.
- REDIRECT: 200 and an event. Without a `time` the session ends at once, and without a TEARDOWN: the server takes the 200
  for the end (§13.10). With one, the deadline is `time` minus `Date`, both the server's, added to our monotonic clock, so
  clock skew does not matter; then the client sends TEARDOWN (App. B, "RedP reached"). It outlives the connection, so
  `next_deadline` can name it while there is none. The last REDIRECT counts. The engine never follows it by itself: these
  requests are unauthenticated (§19.1), so the target is the host's decision.
- REDIRECT without `Session` is for the connection and every session on it, one the server names later included. An
  immediate one gives unanswered requests back as lost, since §13.10 has them redirected too.
- The client closes a redirected connection, as §13.10 asks, once no session is left and no request is unanswered.
- TEARDOWN: ends the named session. With `*` and no `Session` it ends every session on the connection, the unanswered
  requests and the connection (§13.7.2). For one stream of several it is 460, since the RFC does not allow it.
- "On the connection" are the sessions the server has heard of on it. After a reconnection that is not all of them until
  each has had its keep-alive.
- OPTIONS: `Public`. SET_PARAMETER and GET_PARAMETER: optional for a client (Table 7), so 501, which carries `Public` too
  (§18, Figures 3 and 5).
- Refusals, in this order: 400 without a usable `CSeq`; 505, in RTSP/1.0, for a 1.0 request (App. H); 501; 551 for a
  `Require` that the features the host announces do not meet, 400 for one that cannot be read whole; 454 for a `Session`
  that is unknown, unreadable, or missing where it is mandatory (§17.4.18 has all three); 400 for a PLAY_NOTIFY without a
  usable `Notify-Reason`. An unreadable `Session` never passes for none, which would widen a REDIRECT or TEARDOWN to
  everything.
- Any other missing header is a report, and the request is obeyed: the RFC has the server send them and no status for the
  client to answer their absence with, and refusing would lose the news. A `time` without a usable `Date` cannot be placed,
  so that redirection is immediate, which is in time whatever the server meant.
- An answer repeats `Timestamp` and `Proxy-Supported`, answers `Supported`, and has the `Session` of the request, except in a
  454 and after a TEARDOWN, where §13.7.1 has its absence say that the session is over.
- A request that comes again is another request (§10.1 forbids repeating one): a second TEARDOWN is a 454.
- The answers bypass the client's own request queue and its cap. Those the host has not polled are capped by
  `Rtsp2Limits::max_unwritten_answers_per_session`, preset to the 10 per session that §10.2 recommends as the most outstanding
  requests, and as many for none. A session that an answer has ended keeps its share until all are polled, so that a
  server can end every session by its own TEARDOWN in one go. One more ends the connection and keeps the sessions. Dropping a request instead would
  leave the server without an answer, and holding it back would hold back the answers behind it.
- A server that ends a session while the rest of its pipeline is on the way begins another for it, because the binding of
  §18.33 went with the session. The client tears that one down.

**Liveness (§10.5).** The client sends SET_PARAMETER with no body, which every server must support, at half the session
timeout as today. If a server refuses it, the engine sends OPTIONS with `Session` at once and from then on. It waits
longer only when a 503 has `Retry-After` (§17.5.4). A changed `timeout` in an established session is ignored and
reported; the first one named is taken from whichever answer has it. Ending a live but idle session is policy, so it is
a host call of the server, `terminate(session, reason)`.

*When a session of the server ends by itself.* At the last sign of life plus the timeout of the SETUP answer (60 seconds
without one) plus the caller's `session_grace`, which is zero in the preset, since the RFC has none. The session is gone
and the host gets `SessionEnded` with `TimedOut`. The client is not told, and its next request gets 454: the TEARDOWN
with `Session-Timeout` of §13.7.2 is for a session that is kept alive and does nothing.

- Signs of life are those of §10.5: any request that names the session, whatever becomes of it, from the moment it
  arrives and not when its turn comes; RTCP on the RTCP channel of an interleaved stream; and what the host reports with
  `mark_alive`, for UDP. Not RTP from the client, a DESCRIBE, a request that is refused by its head, or an answer to a
  request of the server.
- **Media that goes out inside the connection stands in for a sign of life**, if every stream of the session goes that way.
  §10.5 also has "any other used media-transport protocol capable of indicating liveness", and TCP is one as long as
  something is sent: it fails when nobody takes it. The engine sees only what it is given to send, so when the time of a
  session is up and `send_rtp` was used since the last look, the time starts anew, and otherwise the session ends. A host
  that sends nothing has no TCP to tell it anything, and gets no exemption. Nor does a session with one stream over UDP:
  the silent interleaved stream beside it says nothing of an address that may have nobody behind it any more.
- What only the host can see is that TCP fails: it has to close a connection that takes no data, or a client that has gone
  keeps its session for as long as there is media. `examples/v2_server.rs` does so by the bytes that wait.
- When the end of all the media is told, or the connection of the media ends, media that went out until then counts once
  more, so that the client has a whole timeout for what it does next.
- Our own client needs none of this: it sends its keep-alive at half the timeout while it plays over TCP too.
- The time does not count while the server itself keeps the client waiting: while the host has a question of the session,
  and beyond the timeout when there is input behind a full queue that was not looked at, which may hold a sign of life.
- Whenever the time begins to count again it starts anew.

*What the client counts as a sign of life.* The RFC says two things: §13.3 and §10.5 have any request with the `Session`
header count, §13.8 and §13.9 say the timer has been updated when the answer is 200. The client takes the narrower
reading, since being wrong costs one small request, and the other way round costs the session: a request counts from
when it was sent, for as long as it is unanswered or once it has succeeded, and not once it has failed. (The server side
takes the wider one, as said above.) An answer is never a sign of life itself. A keep-alive that failed is tried again
after a quarter of the timeout, which is once more before the timeout.

*Its URI.* §13.1 wants "the media or the aggregated control URI". That is the aggregate once a PLAY or PAUSE with it has
succeeded, else the first stream of the session that no TEARDOWN is taking away.

## 4. Headers

**Decision: `rtsp-types` keeps the message (start line, header block, body). `v2` owns every structured header it uses,
over the one lexer.** Findings are from reading `rtsp-types` 0.2.0 (MIT); PR 2 turns each into a test.

| `rtsp-types` 0.2.0 | Verdict for 2.0 |
|---|---|
| `Require`, `Supported`, `Unsupported`, `Scale`, `Speed`, `Accept`, `Content-Type`, `Content-Length` | Correct for our use |
| Every literal name and value | Wrong: compared by exact case, but ABNF strings are case-insensitive (§20) |
| `Transport` | Wrong: cannot parse `ssrc=A/B`, which its own serializer writes and App. A.6 uses. One bad spec fails the whole list, where §18.54 says to ignore that spec. Addresses are untyped strings |
| `Range` | Wrong: white space around `=` is refused or misrouted; `npt=1:2:3:4-` is accepted with the `:4` dropped; `smpte` is documented as non-drop, where §4.4.1 makes it 30 drop |
| `Media-Range`, `Media-Properties`, `RTP-Info` | Wrong: an empty value, the GET_PARAMETER query form, cannot be written, and the last two cannot be parsed |
| `Media-Properties` | Also wrong: numbers accept `inf`, `NaN` and `1e3` |
| `RTP-Info` | Also wrong: a relative URL fails the header (§18.45 allows it, relative to the request URI) |
| `Session` | Wrong: `Timeout=` and `timeout = 60` are silently lost |
| `Terminate-Reason`, `Request-Status`, `Connection`, `Timestamp`, `Retry-After`, `Date`, `Proxy-Supported` | Missing: header names only |
| Message framing | White space before the colon is legal (§20.1) but refused. The shared framer normalises it, as it does bare LF today |

`rtsp-types` also sorts headers by name and merges duplicates, so a whole message cannot be reproduced byte for byte.
The round-trip rule is therefore the one the 1.0 headers use: parse, serialize, parse gives an equal value, and the
serialized form is a fixed point.

Typed model, all with private or checked fields:

| Header | Type |
|---|---|
| `Transport` | Offer: list of `Understood(TransportSpec)` or `Ignored { raw, reason }`. Answer: exactly one spec |
| `TransportSpec` | `profile` (AVP, AVPF), `delivery` (required), `route`, `ttl` and `layers` (multicast only), `ssrc: Vec<u32>`, `rtcp_mux`. `mode` is checked and not stored: PLAY, the default, is the only value §18.54 defines |
| `route` | `Interleaved` (one or two channels) or `Udp { dest, src }`. App. C.1.1 forbids mixing them, so the type does |
| Address | a port and an optional host (IPv4, IPv6 or name), one or two per direction. App. C.1.2 makes the port mandatory for RTP |
| `Session` | `SessionToken` and optional timeout. We create 128-bit random ids (§4.3) and accept the ABNF's 1 to 256 characters |
| `Range`, `Media-Range` | `TimeRange { format, start, end }`, format NPT, SMPTE (three types), clock or extension. No start and no end is the query form. NPT is exact seconds and nanoseconds, or `now` |
| `Media-Properties` | One optional value per group (random access, content, retention), `scales`, unknown values kept |
| `RTP-Info` | Per stream: the URL as written, then per SSRC `seq` and `rtptime`. `resolve(request_uri)` makes the URL absolute on demand: resolving while parsing copied the request URI into every stream |
| `Scale`, `Speed` | Exact decimals, never `f64`; zero refused |
| `Pipelined-Requests` | `PipelineId`, at most 8 digits |
| `Accept-Ranges`, `Seek-Style`, `Notify-Reason`, feature tags | Enum with an extension token, `name()` and `Display`. Feature tags keep their case: they are names from a registry, not literals of the grammar |
| `Terminate-Reason`, `Request-Status`, `Retry-After`, `Connection`, `Date`, `Timestamp` | One small type each; `Timestamp` is echoed verbatim (§18.53) |
| Any UTC time | Every calendar date of the years 0 to 9999, and leap seconds. The conversion to `jiff::Timestamp`, which holds neither a leap second nor the end of 9999, is fallible |
| Repeated header lines | `HeaderName::join_lines` makes the one value of §5.2, and refuses a header that is not a list |

A client reads best-effort: a missing or unusable header becomes a `Damage` report and playback continues. That is
needed in practice; see the GStreamer deviations below. A server refuses a malformed request with the RFC's status.

The server reads one header more loosely than the grammar: `Pipelined-Requests` may have up to 19 digits, where
§20.2.3 has `1*8DIGIT`. GStreamer 1.28.10 sends a random 32-bit number, so nine or ten digits nine times out of ten, and
all that a server does with it is to compare it. A header that is not a list and comes twice is 400 if the server acts
on it, `Session` 454 (§17.4.18), `Content-Length` 400 with the end of the connection.

Both are one parser, and the line between the modes is the grammar. Text outside it goes through one function, which
records it in `Reading::BestEffort` and returns it as the error in `Reading::Strict`. A part inside the grammar that
cannot be used (a value out of range, a second value for one property) is left out and reported in both, so a server
never answers 400 to a legal request over one element. For a name RFC 7826 defines, the grammar is that name's own rule:
`ttl=many` is a syntax error although the generic extension rule would match it. An error names the first fault and
keeps the reports made before it, and a report says which list element it is about. In `Transport`:

- A specification of an offer that is legal and cannot be used becomes `Ignored` with its reason, in both modes. One
  outside the grammar is an error in strict reading, and `Ignored` with a report in best effort.
- `RTP/AVP;unicast;interleaved=0-1` is interleaved: App. C.1.1 has the parameter itself indicate it. Naming UDP as well
  contradicts App. C.2, so that specification is `Ignored`.
- An answer has only the one specification, so best effort drops a parameter it cannot use, reports it and keeps the
  rest. The client then does what §18.54 says for an *unknown* parameter: the specification is ignored, so the answer
  has no transport and the stream is reported as lost. An answer has no other specification to fall back on, but what an
  unknown parameter changes about the transport is what the client does not know. A *broken* known parameter is left out
  and the rest is used, as in A.2: its absence has a defined meaning. A transport that was not offered is not used either.
- `ssrc` in an offer is dropped and reported as informational, since §18.54 has the server ignore it.

The caps are `v2::HeaderLimits` (value bytes, list elements, parameters), a value of their own rather than new
`RtspLimits` fields, so that a build without `rtsp2` keeps its public API. The engine configurations hold one.

## 5. Connections, pipelining and feature tags

- **Pipelining (§12, §18.33).** The client can queue SETUP, SETUP, PLAY under one `PipelineId`, unique per connection, and
  switches to `Session` once the id is known. The server binds the id on the first successful SETUP, drops the binding
  with the session, and ignores the header when `Session` is present. If a pipelined SETUP fails, the PLAY still runs:
  the client reports each outcome and does not send PAUSE by itself.
- **Order (§12).** The server handles one request per connection at a time and answers in order. While the host works on
  one, later requests wait: up to `max_queued_requests` are taken up, and what comes behind them stays among the bytes
  received. The host is asked to stop reading (`StopReading`) when queued and unread bytes together reach
  `max_inbound_bytes`, not when the queue is full, and a host that goes on to twice that loses the connection. The same
  order holds for a session: a request in one that the host is working on for another connection waits in the line of
  that session. One is let go on at a time, first come first served, so that each is looked at twice at most, however
  many wait. Every request that waits gets a 100 at five seconds and every five after (§10.4), not only the first, because
  a client counts its ten seconds for each; but none while the host has not yet taken what was written before.
- **Responses behind a full queue.** Responses to our own requests bypass the queue, or both sides could deadlock
  (§10.2). When the queue is full the engine scans past the requests that are not taken up yet, by their
  `Content-Length`, takes the responses out from between them, and leaves the requests and frames where they are. It does
  so up to `max_inbound_bytes`, and only there does the reading stop. The time an answer has does not count while it is
  stopped, since none can come, up to `response_limit`.
- **Admission.** Everything that decides whether a request is let in is in its head: `CSeq`, the URI, `Timestamp` and the
  credentials. So the engine decides when the head is complete, and passes over the body of a request it refuses without
  keeping it. A stranger can make it hold one head. No verifier here needs the body: they do not offer `qop=auth-int`.
- **Where a message ends.** A proxy in front of the server may read the same bytes. So the server takes CRLF only as a
  line end (§5), and answers a head with another one, with a line that is no header, or with a `Content-Length` that is
  repeated or no plain number, with 400 and closes. Any other fault is answered and the connection goes on (§10.3).
- **A connection that ends.** A request without its answer has not happened: the host gets `Cancelled`, and a first
  SETUP leaves no session. A connection without a session is closed after the linger of §10.3, also one that never had
  any. The linger runs from the accept or from the last request that was let in (and from its answer, when the host
  gives it later), never from the last byte and not from a refused request, so a byte or a bad request now and then
  keeps no place. A message that is half received is timed by `message_timeout` between its pieces, and on a connection
  without a session also by `message_limit` from its first byte to its last (§10.3: "completion of a message"), so a
  client that drips a valid request holds a slot for at most that limit. The preset takes the largest message any
  profile reads (256 KiB) at 1 KiB/s: 300 seconds. Without the limit the hold was the head limit times
  `message_timeout`: 16 KiB (Embedded) or 64 KiB (Device, Server, Headend) times 10 s, 1.9 or 7.6 days, and with a body
  up to `max_message_bytes` (32, 128, 128, 256 KiB) 3.8, 15.2, 15.2 or 30.3 days. A connection with a session keeps
  `message_timeout` alone, and one with a request being worked on is never idle.
- **`CSeq`** is one series per direction and connection (§18.20). The client pairs by number, never by order.
- **Reconnect (§10.4).** Unanswered requests are returned to the caller as lost, never resent by the engine. On a new
  connection the engine sends one keep-alive per session, so the server learns which connection to use.
- **Server requests** go to the connection that last carried the session. With none, the call fails and nothing is
  queued (§10.2), nor when the client has said `Connection: close`. `notify` sends PLAY_NOTIFY, `redirect` and
  `redirect_connection` REDIRECT, `terminate` and `terminate_connection` TEARDOWN. The constructors of what they send take
  what the RFC makes mandatory (§13.5.1 to §13.5.3, §13.10); what depends on the session is checked when it is sent: the
  state, the time format, that `RTP-Info` names every stream it is about, and `Media-Range` and `Media-Properties` for
  time-progressing media. The engine adds the `Request-Status` number of the last PLAY that succeeded and a scale other
  than 1. OPTIONS, GET_PARAMETER and SET_PARAMETER to a client are optional (Table 7), and there is no use for them here.
- **Their answers** are paired by number on the connection the request went to, and each request has exactly one outcome,
  `Answered` with the status or `Unanswered`. No answer within `response_timeout` (§10.4), from when the host took the
  request out to write it, is `Unanswered`, and the
  connection goes on: closing it would hurt its other sessions, so that is the host's. A 100 gives a PLAY_NOTIFY its whole
  time again, and no other request. Whatever a client does, `response_limit` from when the request was sent is the end:
  interim answers do not move it, nor does a host that never writes the request, nor a client that asks so much that the reading is stopped nearly all the time,
  which would put a REDIRECT off for ever otherwise. The RFC has no number for it; the preset has the 60 seconds after
  which §18.49 lets a server give up a session. An answer that is late, comes twice or
  has a wrong number is `Damage`. One in RTSP/1.0 is taken, and reported, because GStreamer has no other.
- **What the answers change.** A TEARDOWN has ended the session when it is sent, whatever the client says. An immediate
  REDIRECT ends it with the 2xx (§13.10), and also without an answer, as §13.10 allows "against misbehaving clients"; a
  client that says no keeps it, and so does one that uses it over another connection by then. A REDIRECT that the host has
  not taken out by `response_limit` was never sent, so it is taken back (`NotWritten`) and ends nothing. One with a `time` changes
  nothing: the client tears down when the time has come, and a host that wants to be sure calls `terminate` then. The
  same holds for a whole connection, which the server closes when the client has answered, or did not in time. Its
  sessions are the ones it controls and those that a request names which was received on it and still waits (§13.7.2:
  "all sessions and pending requests being managed via the connection"). After a `TEARDOWN *` nothing the client asks is
  answered, and a session it names there ends too.
- **How many** requests may be unanswered is the caller's, for a session and, from that, for a connection. A TEARDOWN
  has as many places of its own and is never refused, so that a session of a client that answers nothing, or puts every
  notice off, can still be ended. One more than that gives up the oldest TEARDOWN (`NoAnswer::Displaced`): its session is
  over whatever the client says.
- **Over TLS or not at all (§19.3.1).** What is about a session that was made over TLS is only sent over TLS. When its
  client used it last over a connection without, the call fails as it does without a connection. A request for a whole
  connection is about each of its sessions, so without TLS it fails as soon as one of them was made over TLS
  (`NeedsTls`, which names it). It cannot be about the others only: `*` has no way to say so, and the client ends all it
  has there. The host can `forget` that session, or `disconnect`. The client in turn takes no connection without TLS
  while it has a session made over TLS, whatever the scheme of its server.
- **Bodies (§5.3, §9.2).** We always send `Content-Type` and `Content-Length` with a body. A server answers 415 to an
  unsupported parameter format, a missing `Content-Type` or a `Content-Encoding` (§18.15), and discards an unexpected
  body.
- **`text/parameters` (App. F)** is a codec of its own, `TextParameters`, with the caller's `ParameterLimits`. The server
  reads it strictly (400 for a broken body, 413 for one over the limits) and the client best effort. White space around a
  value is no part of it: the RFC's own examples have a space behind the colon. The host knows the parameters, so
  GET_PARAMETER and SET_PARAMETER with a body are questions. The answer to the one has a value for every name, and none
  else; the other succeeds without a body, for all parameters or for none. 451 and 458 list the parameters that are wrong
  in the same format, and no other body goes out (§13.9: "Otherwise, a body MUST NOT be returned").
- **Feature tags (§11).** An unknown `Require` tag gets 551 with `Unsupported`, and `Supported` is answered whenever it
  is received. The server always accepts and advertises `play.basic`, which App. A.1 to A.3 require. `play.scale`,
  `play.speed` and `setup.rtp.rtcp.mux` are offered only when the host adds them. The client sends `Supported`, not
  `Require: play.basic`, because GStreamer refuses it.
- **Conditional requests (§18.24 to §18.27).** The host says in its answer which version of the presentation it is about
  (`Validators`: `MTag` and `Last-Modified`), and the engine compares it with the `If-*` headers of the DESCRIBE, SETUP or
  GET_PARAMETER: a success goes out, or a 304 or 412 in its place. An answer that is no success stays as it is. A SETUP
  that fails this way has changed nothing, and the host is told to undo its own part (`Cancelled`); one that wants to
  know before it prepares anything asks `Conditions::unmet`. Without a date in the answer nothing counts as unmodified,
  because a 200 is always right and a 304 is not. A `Last-Modified` later than the message becomes its `Date`, and is left
  out when the server has no clock. `If-Modified-Since` in a GET_PARAMETER is where the RFC differs with itself: the
  second table of §18 allows it, and §18.25 says what it does for DESCRIBE and SETUP only. So the host gets it in the
  `Conditions`, and the engine sends no 304 for it. Beside an `If-None-Match` that matches it counts as in every method,
  because §18.26 names none: with a date before the last change the request is carried out. The client takes no weak tag for a SETUP (§16.1.3), and one of the two tag headers.
- **Destinations (§18.54, §21.2.1).** A unicast `dest_addr` host other than the connection's peer gets 463. There is no
  override, and one such specification is enough, whatever else is offered: §18.54 says MUST. A multicast specification
  has to name a group, or gets 463 as well. Whether the media may go to that group the host decides: App. A.6 has the
  client repeat the group of the description, and the engine does not know the description.
- **Whose a session is (§21.1).** With a verifier a session belongs to the user who made it, on whatever connection, and
  so does a `Pipelined-Requests` number. A request of another user that names it is answered 454, word for word as if
  there were no such session: 401 or 403 would confirm that the identifier is good. It does not count as a sign of life
  and the host does not hear of it but as `Refused`. A Bearer token and a signed URL name nobody, so all who have one are
  the same user. Without a verifier the identifier is the only protection, as in the RFC. A host that knows its clients
  do not move can add `SessionAccess::SameAddress`, and any host can compare the peer of a question with `owner`.
- **What the cap on sessions of one connection counts.** The sessions made over a connection, wherever they are
  controlled from by now, and those it has taken over, each once and until it is over. It is looked at when a connection
  asks for another session. Naming a session is never refused, or a client that lost its connection could not have its
  sessions back. A client that makes sessions and reconnects starts anew, so one client that keeps doing that can take
  every session there is: `max_sessions` is the only bound, and a host that wants one for each address or user keeps it
  itself. For clients that do not, each preset has room for twice as many sessions as connections.
- **Authentication (§19.1).** The 2.0 client refuses to send Basic credentials on a connection the host has not marked as
  TLS. The count of a Digest nonce goes on across the retries of a pipeline and when the server comes back to a nonce.
  A server that offers nothing but `qop=auth-int` gets it over the body of the request (RFC 7616 §3.4.3).
- **Media.** `Event::Media` names the session and stream that had the channel when the frame arrived; by the time the
  host reads the event the channel may be another's.
- **End of a connection.** `Action::Close` is given out only after the last event has been read, so a host that stops
  there has missed nothing. Until then `next_deadline` is in the past.

## 6. Scope

**In:** DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, OPTIONS, PLAY_NOTIFY, REDIRECT, SET_PARAMETER and GET_PARAMETER; RTP/AVP
and RTP/AVPF, interleaved, over UDP and multicast (signalling only, since the host owns the sockets); sections 1 to 5.

**Out:**

| Left out | Reason |
|---|---|
| Proxy role (§15), `Via`, `Proxy-Require` (§18.37: its tags are for proxies, never for an endpoint), proxy TLS and `Accept-Credentials`, `Connection-Credentials`, 470 to 472 (§19.3) | We are an endpoint. As a server we still echo `Proxy-Supported` (§18.38) |
| Caching (§16): `Cache-Control`, `Expires` | No cache in the workspace; optional for an endpoint. Conditional requests are in |
| SAVP, SAVPF and MIKEY (App. C.1.4) | No SRTP playback in the workspace and no peer. **§21.2.2 requires both of agents that support RTP, so we would not be fully conforming, and the README must say so.** Such specs are ignored or get 461 |
| RTP over its own TCP connections (App. C.2.2) | Needs RFC 4571 framing and has no known user. Ignored or 461 |
| Executing Scale and Speed | The host's job; the headers are typed and passed through |
| RTCP-driven rate adaptation (App. C.1.6.3) | Belongs to the media sender |
| RTSP over UDP, `rtspu` | Undefined in 2.0; 501 (§4.2) |
| Tokio adapter for 2.0 | `broadcast-client` drives the sans-IO engine; add one when a user needs it |

### What `play.basic` stands for

§11.1 gives the tag to an implementation of everything that is normative for the setup and control of playback, without a
list. This is ours for the server: what it does, and the test that would fail without it (in `tests/it/v2/`, and in
`server_requests` where no file is named). Appendices count only where a main section requires them.

| Section | What the server does | Test |
|---|---|---|
| §4.1, §17.5.6 | 505 for another major version | `server_requests`: `another_version_is_505_and_the_connection_goes_on`, `a_version_of_the_same_major_number_is_served` |
| §4.2 | Host mandatory, default ports, `rtspu` is 501, literal IPv6 | `a_request_that_is_wrong_and_whole_does_not_end_the_connection`, `a_port_that_is_the_schemes_own_may_be_left_out`; `server_security`: `an_ipv6_client_is_known_by_its_address` |
| §4.3, §21.1 | Random session identifiers | `server_security`: `identifiers_have_128_random_bits_and_come_from_the_server_only` |
| §4.4 | Every time format, `Accept-Ranges` on 456 | `appendix`, `syntax`; `server_requests`: `the_time_format_of_a_play` |
| §4.6, §16.1, §17.3.5, §17.4.11, §18.24 to §18.27, §18.31 | Conditional requests | `server_conditions`, all |
| §5.1, §5.2, §8.2 | Empty lines skipped, repeated lists joined, folding, unknown headers ignored | `empty_lines_between_messages_are_ignored`, `a_header_may_be_folded_and_have_space_before_its_colon`, `a_header_that_may_be_there_once_is_refused_twice` |
| §5.3, §5.4, §9.2 | `Content-Length` and `Content-Type` with a body, none where none belongs | `a_body_where_none_belongs_is_discarded`; `server_security`: `heads_and_bodies_have_their_size` |
| §10.1 | Nothing is sent again | `server_asks`: `a_request_without_a_connection_is_never_sent` |
| §10.2 | Sessions over any connection, one at a time; requests both ways at once, answered in any order | `server_connections`: `a_session_goes_on_over_a_second_connection_when_the_first_is_gone`; `server_asks`: `a_request_goes_to_the_connection_that_was_used_last`, `answers_come_in_any_order`, `answers_are_found_behind_a_full_queue`; `server_pair` |
| §10.3, §10.4 | When a connection is closed; 100 every five seconds, then a final answer | `server_connections`: `a_connection_with_a_session_is_never_idle_and_one_without_ends`, `a_100_goes_out_every_five_seconds_for_each_request_that_waits` |
| §10.5, §18.49 | The timeout, told in SETUP only, and SET_PARAMETER as keep-alive | `server_expiry`, all; `server_requests`: `a_session_timeout_is_told_in_setup_only` |
| §11, §13.1, §18.43, §18.51 | `Public`, `Supported`, 551 with `Unsupported` | `options_about_the_server_and_about_a_resource`, `the_common_headers`; `server_appendix`: `play_basic_is_always_there` |
| §12, §18.33 | Requests in order; `Pipelined-Requests` | `server_connections`: `answers_come_in_the_order_of_the_requests_while_the_host_takes_its_time`, `a_pipeline_is_bound_by_the_setup_that_makes_the_session` |
| §13.2 | DESCRIBE | `what_the_host_sees_of_a_describe` |
| §13.3 | SETUP: mandatory headers, 459, change of a transport | `an_answer_without_its_mandatory_headers_cannot_be_built`, `a_setup_without_a_common_time_format`; `server_state`: `a_session_without_an_aggregate_takes_one_stream`, `a_transport_may_change_while_playing_if_the_host_does_that` |
| §13.4, §13.6, App. B | PLAY and PAUSE in every state, with the position on errors | `server_state`: `every_row_of_the_state_tables_and_every_gap_in_them`; `an_error_to_a_play_has_the_position_of_the_host` |
| §13.5, §13.10, §13.7.2 | PLAY_NOTIFY, REDIRECT, TEARDOWN to the client | `server_asks`, all |
| §13.7.1 | TEARDOWN of a session or a stream | `server_state`, `server_connections`: `a_stream_that_was_taken_out_can_come_back` |
| §13.8, §13.9 | GET_PARAMETER, SET_PARAMETER | `the_values_of_headers_can_be_asked_for`; `server_parameters`, all |
| §14 | Interleaved frames, one packet each, free channels | `server_connections`: `channels_do_not_clash_whatever_the_clients_ask_for`, `media_goes_out_in_play_only_and_on_channels_that_exist` |
| §17.3, §18.28 | 3rr with a `Location` that names a resource, and no body | `a_redirection_leads_to_a_resource` |
| §17.4.6, §17.4.19 | 405 and 455 with `Allow` | `an_error_has_the_header_its_status_needs`; `server_state`: `a_455_of_the_host_has_the_methods_of_the_state` |
| §18.20, §18.21, §18.53 | `CSeq`, `Date`, `Timestamp` | `the_common_headers`; `server_users`: `a_timestamp_is_a_number` |
| §18.45 | `RTP-Info` names the streams as their SETUPs did, and has values in Play only | `an_rtp_info_is_about_the_streams_of_the_session`; `server_asks`: `a_notice_has_to_fit_the_session` |
| §18.46, §18.50 | `Scale` and `Speed` told by a server that has them | `scale_and_speed_are_told_by_a_server_that_has_them` |
| §18.54, §21.2.1 | The choice among the transports, 461, 463 | `server_security`: `media_goes_to_the_client_or_the_setup_is_463`, `an_answer_keeps_to_the_offer`, `unusable_transports_are_passed_over` |
| §19.1, §21.1 | 401, Basic over TLS only, a session is its user's | `server_security`: `every_request_needs_credentials`, `basic_and_bearer_are_for_tls`; `server_users`: `a_session_belongs_to_the_user_who_made_it` |
| §19.3.1 | Requests about a TLS session over TLS only | `server_asks`: `a_session_made_over_tls_is_told_nothing_without` |

Only the host can do the rest, and the tag is true for a host that does: TLS itself and its certificates, and 301 to the
`rtsps` URI where a resource needs it (§19.2); the length of a `Retry-After`, longer under more load and never the same
for all (§10.7); a new `MTag` for every version, equal to an `a=mtag` in the description (§4.6, §18.31); what a range,
a position and a seek policy come to in the media (§13.4, 457); the media, and its `Media-Properties`.

**SRTP is the open point.** §21.2.2 demands SRTP with MIKEY of an agent that supports RTP, and this one has none (above).
The note in §11.1 says that the tag mandates no delivery protocol, RTP included, so we take the demand as one on support
for RTP and not on the tag. Whoever reads it the other way has to call the tag wrong.

**Every number is the caller's.** `v2::Rtsp2Limits` has the caps on sessions and on streams per session, each scaled by
the profile presets, and holds the `RtspLimits` (head, backlog, unanswered requests, 401 retries) and the
`HeaderLimits` (section 4), and the cap on answers that wait to be written (section 3). `Rtsp2Timings` holds the response
timeout (§10.4); its one named preset cites that section.
`Rtsp2ServerLimits` holds an `Rtsp2Limits` and adds the caps on connections, sessions of one connection, queued requests
and unanswered requests to the client, and the `ParameterLimits`. Its presets have their own numbers for sessions, head,
message and backlog, which follow the profile: a client talks to one server and a server to thousands of clients.
`Rtsp2ServerTimings` has the 100 Continue interval, the response timeout (§10.4) and its limit, the time for the next part of a
message and the linger (§10.3, from the last request let in), and the grace of a session. Events are not capped: the host reads them after every call,
and one call makes them from the bytes the host gave it, about 16 bytes of events for a byte of empty `$` frames. So a
host reads the connection in pieces of a bounded size.

## 7. Test plan

**App. A as fixtures.** App. A holds 61 RTSP messages in seven exchanges. Tests read them at run time from the private
transcription through `test_fixtures::spec_string`, so no RFC text enters the public tree, and unfold the RFC's layout.
The examples contain errors the RFC never corrected (its only erratum, 8371, is unrelated and rejected). Each is pinned by
message with its expected outcome, so a parser cannot pass by being lax:

| Defect | Where | Best effort (client) | Strict (server) |
|---|---|---|---|
| `Content-Length` shorter than the printed SDP | DESCRIBE answers of A.1 (271 for 283), A.2 (271 for 280), A.3 (271 for 282), A.6 (183 for 188) | Not a header fault. The framer believes the header, and 12, 9, 11 and 5 bytes are left over | same |
| Unclosed quote in `Transport` | A.2 CSeq 3 | `dest_addr` reported and dropped, `src_addr` and `ssrc` kept | `UnterminatedQuote` |
| Unclosed quote in `Transport`, with SRTP | A.3 CSeq 4 | Refused: `RTP/SAVP` is not understood | `UnterminatedQuote` |
| Trailing `;` | A.1 CSeq 3 (`Transport`), A.3 CSeq 5 (`RTP-Info`) | Reported, nothing lost | `EmptyElement` |
| `Accept-Range` instead of `Accept-Ranges` | SETUP answers of A.1 CSeq 3, A.2 CSeq 3, A.3 CSeq 4 | Another header: `Accept-Ranges` is missing | same |
| `seq` of more than five digits | A.4 (two answers), A.5 | `seq` reported and dropped, `rtptime` kept | `Syntax("seq")`. Five digits above 65535 are legal text, so both modes drop them |
| Time-progressing answers without `Media-Range` (§13.3, §18.30) | A.6 SETUP and PLAY | No header is wrong; `MediaProperties::is_time_progressing` tells the engine what to miss | same |
| The request for a single stream names `example.com`, every other message of the section `foo.example.com` | A.5, the second PLAY | The client cannot send it: one client, one server. The test compares it with the host put right | not applicable |
| `RTP-Info` names SSRCs the SETUP answers did not | A.1, A.2, A.3, A.5, A.6 | Both headers read clean, so a client must not drop a stream over it | same |

Examples outside App. A have errors too, pinned the same way:

| Defect | Where | Best effort | Strict |
|---|---|---|---|
| `Date` calls a Tuesday a Thursday, a Monday a Tuesday | REDIRECT in §13.10, PLAY_NOTIFY in §13.5.2 and §13.5.3 | `Conflict("day-name")` reported, the date kept | same: the text is legal |
| `Time-Limited` without `Z` | answer in §18.54 | reported, that property dropped | `Syntax("utc-time")` |
| `Time-Limited=20141224T1500Z`, without seconds | §4.4.3 | the same | the same |
| `seq=232433` | PLAY answer in §14 | as App. A | as App. A |

**Client against server.** Both engines run in memory over every row of the App. B tables, with bytes split at every
offset. In `server_pair` they ask each other at random, legally and not, over connections that delay, cross and lose
what they carry, and after every step a referee written from the RFC says what each side has to believe. Where one side
cannot know what the other did (a request that was lost and carried out, a session that ended while there was no
connection) only each side by itself is compared. The referee works out by itself which session a question is about, which
SETUPs hold a place, and when a connection is behind or not read, and compares that with what the engine does; a request
that nobody answers and nobody works on fails the run. Now and then a REDIRECT is refused in place of our client, which
never does. What the referee takes from the test and not from the engines are the moods of the host. What it takes from
the server's engine is which sessions identifiers are given to, and that a connection is closed for being idle, of which
it only checks that nothing was on it. Outside of it are the wording of the messages, RTCP, UDP, users, conditions and
100s: other tests have those. This cannot catch a misreading both halves share, which is what App. A
and GStreamer are for.

**Independent peer: GStreamer, and it is partial.** Verified on macOS arm64 with the official PyPI wheels
(`gstreamer_libs`, `gstreamer_plugins`, `gstreamer_python` 1.28.10) in a virtual environment, driven by a short script of
our own (`rtsp-runtime/tests/oracle/gstreamer/server.py`). It is LGPL and is only run, never read or linked. PyPI has no
Linux wheels. The external-oracles job installs the Ubuntu 24.04 packages (GStreamer 1.24.2:
`gir1.2-gst-rtsp-server-1.0`, `gstreamer1.0-plugins-good`) instead; that is **not yet verified**, because no Docker
daemon was running for PR 3 either. If they do not work, the job has to run on macOS.

| Observed with GStreamer 1.28.10 | Usable for |
|---|---|
| OPTIONS, DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN in 2.0; `*`; 460; 551 | Client and server basics |
| Pipelined SETUP, SETUP, PLAY accepted by the server; pipelined SETUPs sent by the client | Pipelining both ways |
| A session whose media goes over the connection never expires while it plays, sign of life or not; a paused one does, at its timeout plus some seconds of grace that can be set to 0 | Keep-alive, but only of a paused session |
| A session outlives its connection; SET_PARAMETER on a new one is accepted, and a new SETUP gives new channels | Reconnection |
| `Connection: close` in the answer to the TEARDOWN of the last session | The end of a connection announced by the server |
| UDP SETUP with `dest_addr` answered with the 1.0 parameter `server_port` | Interleaved only, not UDP |
| No `Accept-Ranges`, `Media-Range` or `Seek-Style`; `Range: npt=now-` in a PLAY answer; 1.0-style `RTP-Info`; no `Range` after PAUSE; `Session` kept after TEARDOWN | Proves the client's best-effort reading. 1.0-style `RTP-Info` has no SSRC and no quotes, so it is refused whole |
| As a client: SETUPs in a pipeline with a `Pipelined-Requests` of up to ten digits, then PLAY with the `Session`, all four formats of `Accept-Ranges`, no `Range` | The server's reading of a real client |
| As a client: SET_PARAMETER with the `Session` well within the timeout (every 2, 3 and 8 seconds for one of 3, 4 and 10), and RTCP on the RTCP channels, while it plays | Expiry |
| As a client, paused: nothing at all, so its session ends at the timeout. A server for it needs a long one | Expiry, and what a real client does |
| As a client: `RTSP/1.0 200 OK` with the `CSeq` and the `Session` to PLAY_NOTIFY, REDIRECT and TEARDOWN, for a session and for `*`. It does none of what they ask, and reports no error | That the requests do not disturb it, and that an answer in 1.0 has to be taken. Not what they mean |
| 551 for `play.basic`; `Supported` unanswered; 400 to GET_PARAMETER header queries and to RECORD | Not feature tags or queries |

Its [implementation record](https://bugzilla.gnome.org/show_bug.cgi?id=781446) says PLAY_NOTIFY, the new REDIRECT and
server TEARDOWN were left out. **So no independent peer was found for PLAY_NOTIFY, REDIRECT, server TEARDOWN, UDP
addressing, Media-Range or capability negotiation.** Those rest on the RFC text and our own two halves, and the README
must say so. mediamtx is the real `NoAnswer` peer for the version probe.

**Memory.** `tests/v2_server_memory.rs` measures what the server holds while its clients do the worst they can. With every
connection of the preset full (sessions, unanswered notices, a request made of empty tags at the host, and as much behind
it as the server takes) one connection costs about twice its `max_inbound_bytes`: 118 KiB of 64 KiB for `Embedded` and
515 KiB of 256 KiB for `Device`. The reason is the buffer, which doubles as it grows. A host that reads on after
`StopReading` can bring it to four times, where the connection is closed. `Rtsp2ServerLimits::engine` says both. It is all given back when they are gone.

Also: a fuzz target for the 2.0 headers and one for each engine's `on_data`.

## 8. Pull requests

Each merges alone. In every PR the 1.0 goldens in `fixtures/golden/rtsp/` must pass without `GOLDEN_UPDATE`.

| # | Content | Exit criteria a wrong implementation fails |
|---|---|---|
| 1 | Extract `Framer`, the 401 retry and the start-line version reader; rename the lexer | Public API identical. `Message::parse` is called in one non-test place. Replaying the goldens and an interleaved stream split at every byte offset gives the same events as unsplit, for client and server. `RTSP/2.13`, `RTSP/02.0`, `RTSP/3.0` and `RTSP/12.3` classify correctly |
| 2 | `v2` header types | All App. A headers match hand-written expected values, not only a round trip. Every defect above gives exactly its pinned outcome. Every "wrong" row of section 4 has an input that `rtsp-types` mishandles and we do not; the test asserts both, so an upstream fix is noticed. Two rows have no such input here: the non-drop `smpte` is only documentation there, and white space before the colon is the framer's (PR 1). Fuzz target runs |
| 3 | `v2::Client`: requests, pipelining, state, keep-alive, reconnect | Fed the server side of A.1, A.2, A.4 and A.5, it emits requests equal to the RFC's by parsed value. Against a real GStreamer server it plays two interleaved streams pipelined and sequentially, receives RTP on both negotiated channels, and outlives the session timeout with RTCP withheld: playing, and paused, since only a paused session would expire there without the keep-alive (a control test shows that it does) |
| 4 | Client answers to PLAY_NOTIFY, REDIRECT, TEARDOWN, OPTIONS, and the client's `Date` | The §13.5 and §13.10 examples produce the stated answers. REDIRECT with `time` fires at `time` minus `Date` with our wall clock set an hour wrong. An unknown reason gives 465. A server request between two pipelined answers disturbs neither |
| 5 | `v2::Server`: requests, sessions across connections, ordering, limits, tags | Every App. B row, legal and illegal, is asserted with its status and mandatory headers from a table written from the RFC, not from the code. GStreamer's client plays from it. A session continues from a second connection. A foreign `dest_addr` gives 463. Two peers that both have full request queues still make progress |
| 6 | Server-initiated requests, expiry, `text/parameters` (done) | Client and server agree on state after every step of a random legal and illegal sequence. Expiry happens at the timeout, not before, and RTCP on the RTCP channel prevents it while RTP-channel data does not. A server request with no connection fails and is never sent later |
| 7 | `Probe` and the accept router (done) | Against mediamtx: `NoAnswer`, then 1.0 plays on a new connection. Against GStreamer: `V2`. A 1.0 client and a 2.0 client play from one listening port. A 1.0 request to a 2.0-only server gets an `RTSP/1.0 505` |
| 8 (done) | `broadcast-client`: a caller-set RTSP version policy | With the policy at 1.0 only, the bytes sent equal today's. The existing mediamtx end-to-end test is unchanged. The same sample sequence comes out of GStreamer over 1.0 and 2.0 |

GStreamer tests skip loudly when it is absent and hard-fail in the external-oracles CI job (`REQUIRE_GSTREAMER`,
`RUST_BROADCAST_GST_PYTHON`). PR 3 adds the installation there; its first run on Linux is the job itself.

After PR 4 the client works by itself against a server known to speak 2.0.

## Decisions

Settled 2026-12-24:

1. **Scope.** The owner chose the whole design, client and server: PRs 1 to 8.
2. **SRTP and MIKEY** stay out, which breaks a MUST in §21.2.2. The README says so. Taken from this design's
   recommendation; no peer was found that uses them.
3. **`play.basic`** is advertised, since PR 6, because every SETUP in App. A.1 to A.3 requires it. Section 6 lists what
   it stands for. Also taken from the recommendation.
