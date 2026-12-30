# rtsp-runtime 0.16.2

_Released 2026-12-30._

For servers and clients that build on the RTSP runtime, including `broadcast-client` and `multimux`. The RTSP 1.0 and 2.0 clients and servers now share one engine contract with a tokio driver, RTSP 2.0 headers gain typed values and conditional requests, a server now runs sessions to their timeout and sends requests itself, the 1.0 client answers server requests, and SDPs and requests are bounded.

## Headline changes

- **RTSP 1.0 engines (`v1`, always built)**: `v1::Client` and `v1::Server` drive the existing `ClientSession` and `ServerSession` over the engine contract (`broadcast_net::connection::Connection`). Keep-alives, the 401 retry and the session timeout run inside the engine. Timers are `v1::Timings`, the queue is bounded by `v1::Bounds`. Events: `v1::ClientEvent::{Response, ServerRequest, Media, Damage, Disconnected}` and `v1::ServerEvent::{Session, Damage, Disconnected}`. `ClientSession`, `ServerSession` and the tokio adapter stay.
- **`v2` behind the new feature `rtsp2` (off by default)**: typed RTSP 2.0 header values (`Accept-Ranges`, `CSeq`, `Date`, `Media-Properties`, `Media-Range`, `Notify-Reason`, `Pipelined-Requests`, `Range`, `Require`, `RTP-Info`, `Scale`, `Session`, `Speed`, `Transport`, `Unsupported` and more), with `Reading::Strict` and `Reading::BestEffort` (`HeaderReport`, `HeaderError`, `HeaderLimits`). The feature brings `jiff`.
- **`v2::Client`**, **`v2::Server`**, **`v2::Probe`** and **`v2::Router`** (feature `rtsp2`) implement the engine contract. The server answers what the protocol decides and asks the host for the rest; sessions end on their own timeout (`SessionEnd::TimedOut`); it sends PLAY_NOTIFY, REDIRECT and TEARDOWN to clients. Conditional requests (`If-Match`, `If-None-Match`, `If-Modified-Since`, `MTag`, `Last-Modified`) are typed headers; `v2::TextParameters` handles `text/parameters` bodies.
- **The tokio adapter** (`AsyncRtspClient`, `AsyncRtspServer`) drives `v1::Client` / `v1::Server` through `broadcast_net::driver::Driver`; its public methods, errors and bounds are unchanged. `AsyncRtspClient::teardown` now ends the connection gracefully, and `send_interleaved` on an ended connection is an error instead of `Ok(())` (#5315).

## Upgrading

Code that uses the tokio adapter keeps working. Code that drives `ClientSession` / `ServerSession` directly is unaffected. Code that used the `rtsp2` API from git sees the following signatures change; enable the `rtsp2` feature and adapt:

- `v2::Client`: `Err` is only for a caller's mistake; what the server, network, time or damage policy does is one `Event::Disconnected(reason)` (`Disconnect::Unreadable`, `Disconnect::Damage`, `Disconnect::Limit`, `Disconnect::Closed`). `ClientError::Connection` is removed.
- `Disconnect` and `Event` no longer implement `PartialEq`.
- `v2::Probe`'s outcome is its one event (`v2::ProbeEvent::Outcome`); the old outcome accessors are gone.
- `v2::Router`'s `on_closed` and `poll` take the clock; `v2::Server::poll(now)` returns `(ConnectionId, Action)`; `StopReading` / `ResumeReading` are `PauseRead` / `ResumeRead`.
- `v2::Action` is now the shared `Action` type of `broadcast_net::connection` carrying `RequestBytes`; `poll(now)` takes the clock.

## Behaviour changes

- **A server's requests are answered** (#5286): `OPTIONS` and empty `GET_PARAMETER` / `SET_PARAMETER` get `200`, one asking for parameters gets `451`, other methods `501`. `AsyncRtspClient` writes the answer itself; a `ClientSession` driver writes the `response` of the new `ClientEvent::ServerRequest`.
- **`interleaved=6`** is read as one channel and written back unchanged; it was written `interleaved=6-6` (#5294).
- **A 401 without `WWW-Authenticate`** answering a request already retried is reported as the answer instead of `MissingAuthChallenge` (#5276).
- **An `AsyncRtspClient` request waits at most `Timeouts::read_idle`** for its response, whatever the server sends meanwhile (#5227).
- **`v2::Server` linger and message limits**: the linger runs from the accept or the last accepted request; a half-received message is bounded on a connection without a session by `Rtsp2ServerTimings::message_limit` (#5183).
- **`v2::Client` Digest `auth-int`** includes the request body in the digest (#5276).
- **Input parsing is bounded** (#5146): a line over `max_head_bytes`, a message over `max_inbound_bytes` or `max_message_bytes` is refused however the read is split; junk no longer discards the messages behind it.
- **Debug output** of `v2` types prints lengths or `redacted` instead of message bodies, payloads, parameters, credentials, URLs or session ids. `InterleavedFrame` prints the payload length.

## What is new

- `v1::ClientEvent::Response` (one boxed `v1::Response` with Location, `Content-Base`, `WWW-Authenticate`, Transport, `RTP-Info`), `v1::ClientEvent::AuthRetry`, `ClientSession::rtp_info`, `Error::timeout(what)`.
- `ClientSession::play_with_range` and `record_with_range`, `range` / `take_range`; `TransportSpec::interleaved_single` (#5294).
- `RtspLimits::max_sdp_bytes` (`with_max_sdp_bytes`), `SdpDescription::parse_limited`, `PlayPlan::from_describe_limited`, `from_description`, `SdpParseError::TooLarge { limit, size }` (#5195). `SdpDescription::parse` and `PlayPlan::from_describe*` are unchanged and unbounded; use the limited forms for bytes from outside.
- `AsyncRtspClient::from_stream_after` (for the `leftover` of a `v2::Probe`).
- Example `v2_driver` (features `rtsp2`, `tokio`); fuzz targets `rtsp1_engine_client`, `rtsp1_engine_server`, `rtsp2_server` and `rtsp2_router`.

## Fixed

- `RedirectAnswer` quotes a `Location` with a comma or a semicolon (#5276).
- Documentation builds without the `tokio` feature.

---

Published from tag `rtsp-runtime-v0.16.2`.
