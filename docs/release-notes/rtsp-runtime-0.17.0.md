# rtsp-runtime 0.17.0

_Released 2027-01-01._

For servers and clients that build on the RTSP runtime, including `broadcast-client` and `multimux`. The RTSP 1.0 and 2.0 clients and servers now share one engine contract with a tokio driver, RTSP 2.0 headers gain typed values and conditional requests, a server now runs sessions to their timeout and sends requests itself, the 1.0 client answers server requests, and SDPs and requests are bounded. RTSP 2.0 is now built in by default, and a new `auto` client chooses between RTSP 1.0 and 2.0 for each connection. One signature changes: the two paced-send methods of `AsyncRtspClient` lose a const parameter, because `buffering-runtime` 0.8 no longer has a clock rate in the type of its RTP pacer.

## Headline changes

- **RTSP 1.0 engines (`v1`, always built)**: `v1::Client` and `v1::Server` drive the existing `ClientSession` and `ServerSession` over the engine contract (`broadcast_net::connection::Connection`). Keep-alives, the 401 retry and the session timeout run inside the engine. Timers are `v1::Timings`, the queue is bounded by `v1::Bounds`. Events: `v1::ClientEvent::{Response, ServerRequest, Media, Damage, Disconnected}` and `v1::ServerEvent::{Session, Damage, Disconnected}`. `ClientSession`, `ServerSession` and the tokio adapter stay.
- **`v2` behind the feature `rtsp2`, which is on by default** (`default = ["rtsp2"]`; `--no-default-features` builds RTSP 1.0 only, and a crate that takes the dependency with `default-features = false` names `rtsp2` itself if it wants 2.0): typed RTSP 2.0 header values (`Accept-Ranges`, `CSeq`, `Date`, `Media-Properties`, `Media-Range`, `Notify-Reason`, `Pipelined-Requests`, `Range`, `Require`, `RTP-Info`, `Scale`, `Session`, `Speed`, `Transport`, `Unsupported` and more), with `Reading::Strict` and `Reading::BestEffort` (`HeaderReport`, `HeaderError`, `HeaderLimits`). The feature brings `jiff`.
- **`v2::Client`**, **`v2::Server`**, **`v2::Probe`** and **`v2::Router`** (feature `rtsp2`) implement the engine contract. The server answers what the protocol decides and asks the host for the rest; sessions end on their own timeout (`SessionEnd::TimedOut`); it sends PLAY_NOTIFY, REDIRECT and TEARDOWN to clients. Conditional requests (`If-Match`, `If-None-Match`, `If-Modified-Since`, `MTag`, `Last-Modified`) are typed headers; `v2::TextParameters` handles `text/parameters` bodies.
- **`auto`, the client that chooses the RTSP version** (RFC 2326 or RFC 7826) for one connection. `AutoClient`, on the `broadcast_net::connection::Connection` contract, begins with an unauthenticated RTSP 2.0 `OPTIONS` probe when its `RtspVersionPolicy` allows 2.0. It plays in 2.0 when answered in 2.0, goes on in 1.0 on the same connection when answered in 1.x or 505, and reports `AutoEvent::Disconnected { again: Some(reason), .. }` when the probe got no answer, so the host connects once more in 1.0. `AutoEvent::VersionChosen` reports the version and why; `AutoEvent::VersionUnavailable` reports the policy `Rtsp2Only` failing. `AutoAnswer` gives the answer of either version in one shape (`transport`, `rtp_info`, `controls`). `KnownServers` is what the host keeps between connections: what a server answered, one version per scheme, host and port; a 1.0 connection after an unanswered probe is remembered by the host at its first sample. `RtspVersionPolicy`, `Rtsp2Settings` (with `probe_timeout`, 2 s in the preset), `RtspVersionReason`, `RtspVersionChosen`, `RtspNotice` and `RtspWithheld` live in `auto::version`.
- **`auto::drive::AsyncAutoClient`** (feature `tokio`) runs `AutoClient` over the shared `broadcast_net::driver::Driver`: the host gives a connect function, called again after `again`, and gets `describe`, `setup`, `play`, `next_event` and `teardown`; `DriveError` is its error. `AsyncAutoClient` calls `AutoClient::on_connected` itself. `DriveError::ConnectionEnded` says the connection ended before a request could be sent or answered. The example `play` (features `rtsp2` and `tokio`) plays from an RTSP URL, reads a login from the URL's user information and prints the version it plays in and the frames; the password is never printed.
- **`auto::AutoConfig`** is `#[non_exhaustive]`, built with `AutoConfig::new(server, profile)` and `with_limits`, `with_timings`, `with_bounds`, `with_policy`, `with_known`, `with_again` and `with_credentials`. Whether the connection is over TLS follows from the scheme of `server` (`rtsps`). `AutoClient::new` only makes the client, with the configured credentials (nothing is sent with them before the version is known; `AutoClient::set_credentials` stays for logins learnt later); `AutoClient::on_connected(now)` starts it on its engine (the probe, 2.0 or 1.0), and the errors of that start (`AutoError::Limits`, `AutoError::Probe`) come from `on_connected`. The probe's `probe_timeout` therefore runs from the instant the host's connection stands, not while the host is still connecting; a client that was given no `on_connected` sends nothing. A host that drives `AutoClient` itself calls `on_connected` once the connection stands, and `AsyncAutoClient` keeps them across its reconnect in 1.0. `AutoClient` never writes user information (`user:password@`) of the server or of a request URI on a request line; `AutoError::Server` reports a URL whose user information cannot be removed.
- **The tokio adapter** (`AsyncRtspClient`, `AsyncRtspServer`) drives `v1::Client` / `v1::Server` through `broadcast_net::driver::Driver`; its public methods, errors and bounds are unchanged. `AsyncRtspClient::teardown` now ends the connection gracefully, and `send_interleaved` on an ended connection is an error instead of `Ok(())` (#5315).

## Upgrading

**Breaking: `AsyncRtspClient::queue_interleaved_paced` and `pump_interleaved_paced` take a `RtpSendPacer<P>` without the rate parameter.** The rate is now a value given to `RtpSendPacer::new` (see `buffering-runtime` 0.8). The calls read the same; what breaks is the pacer you pass (and any call that names the rate with `::<_, 90_000>`). Move `buffering-runtime` to 0.8 in the same step, since the pacer type is `buffering-runtime`'s.

```rust
// before
let mut pacer = RtpSendPacer::<Vec<u8>, 90_000>::new(core, spread)?;
client.queue_interleaved_paced(&mut pacer, packets, send_ts, now)?;
client.pump_interleaved_paced(channel, &mut pacer, now).await?;

// after
let mut pacer = RtpSendPacer::<Vec<u8>>::new(core, spread, RTP_DEFAULT_CLOCK_RATE)?;
client.queue_interleaved_paced(&mut pacer, packets, send_ts, now)?;
client.pump_interleaved_paced(channel, &mut pacer, now).await?;
```

The `rtsp2` feature is on by default, so a build that took the defaults now compiles RTSP 2.0 (and `jiff`). To stay on 1.0 only, use `default-features = false`. Code that uses the tokio adapter keeps working. Code that drives `ClientSession` / `ServerSession` directly is unaffected. Code that used the `rtsp2` API from git sees the following signatures change (`rtsp2` is on by default now):

- `v2::Client`: `Err` is only for a caller's mistake; what the server, network, time or damage policy does is one `Event::Disconnected(reason)` (`Disconnect::Unreadable`, `Disconnect::Damage`, `Disconnect::Limit`, `Disconnect::Closed`). `ClientError::Connection` is removed.
- `Disconnect` and `Event` no longer implement `PartialEq`.
- `v2::Probe`'s outcome is its one event (`v2::ProbeEvent::Outcome`); the old outcome accessors are gone.
- `v2::Router`'s `on_closed` and `poll` take the clock; `v2::Server::poll(now)` returns `(ConnectionId, Action)`; `StopReading` / `ResumeReading` are `PauseRead` / `ResumeRead`.
- `auto::AutoClient::new` no longer starts the client; call `AutoClient::on_connected(now)` when the connection stands (`AsyncAutoClient` does). `auto` is new in 0.17.0, so against 0.16.1 this is not a break (`cargo semver-checks` against 0.16.1 finds no break in this crate's own API; the one break is the pacer type above).
- `v2::Action` is now the shared `Action` type of `broadcast_net::connection` carrying `RequestBytes`; `poll(now)` takes the clock.

## Behaviour changes

- **A lost connection leaves no second close** (#5348): `v1::Client`, `v1::Server` and `v2::Probe` queue their sends and events in `broadcast_net::connection::Outbox`, which `rtmp-runtime` shares. `v2::Probe::on_closed` after the probe gave up now cancels the `Action::Close` still to be polled, as the engine contract says and `v2::Client` and the 1.0 engines already did.
- **The platform certificate check of `rtsps://` no longer holds up the other tasks** (#5370): `TlsRoots::Platform` asks the operating system while the handshake runs, which on a multi-thread tokio runtime now goes through `tokio::task::block_in_place`; one such check blocked an unrelated request for 5.6 s on macOS. The same certificates are accepted and refused. A current-thread runtime still waits for it.
- **`rtsps://` uses rustls 0.23.49**, still with *ring* (#5317). rustls prefers P-384 for the key exchange since 0.23.48, so the first connection to a peer that takes only X25519 or P-256 costs one more round trip.
- **The RTSP 2.0 client keeps a session through a `503` with a very long `Retry-After`** (#5347): the hold the server asked for ends a quarter of the session timeout before the session would expire, so the next keep-alive still arrives in time (RFC 7826 section 10.7, 17.5.4).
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

Published from tag `rtsp-runtime-v0.17.0`.
