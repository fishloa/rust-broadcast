# rtmp-runtime 0.14.3

_Released 2027-01-01._

For servers and clients that serve RTMP to this workspace (`broadcast-client`, `multimux`): the RTMP 1.0 client and server now have engines on the shared engine contract, and a publishing connection's idle timeout is restarted only by media, so a publisher paused longer than `read_idle` is dropped and has to reconnect.

## Behaviour changes

- **A publisher paused longer than `Timeouts::read_idle` with its connection still open is dropped** with `TimedOut` and has to reconnect (#5217). Once `publish` is accepted, only media bytes restart the idle timeout: not events, pings, acknowledgements or other control traffic. Before `publish` nothing changes, and the client adapter is unchanged. A large frame that arrives steadily is not cut.
- The `tokio` adapter (`AsyncRtmpClient`, `RtmpConnection`, `AsyncRtmpServer`) drives `engine::Client` / `engine::Server` through `broadcast_net::driver::Driver`. Public methods, errors and bounds are unchanged; when the driver fails after the engine gave events, the events are handed out first and the error on the next call.
- `AsyncRtmpClient::close_publish` ends the connection gracefully: it shuts the write side and reads the server's answers until it closes, within `Timeouts::write` (#5315).
- A `Metadata` (`colorInfo`) frame of a video track other than the first is sent as a one-track `Multitrack` message naming the track (#5283).

- `engine::Client` and `engine::Server` queue their sends and events in `broadcast_net::connection::Outbox`, which `rtsp-runtime` shares; no public item changes (#5348).
- Code tables are declared once, one row per code; `name()` of these enums is now a `const fn`. `flv::CodecId` and `flv::SoundFormat` are two of them: names, codes, labels and `Display` are unchanged, and `Reserved` is now declared last, which only matters to a serde format that stores a variant's position.

## What is new

- **`engine`**: `engine::Client` and `engine::Server` on `broadcast_net::connection::Connection` (#5315). Commands take the clock last and queue bytes for `poll`; what the peer or time does is `Disconnected(engine::Disconnect)` (`Closed`, `Protocol`, `Timeout`, `Damage`). Events: `engine::ClientEvent` and `engine::ServerEvent`. Timers are `engine::Timings`, the queue is bounded by `engine::Bounds`. Example `engine_loopback`; fuzz targets `rtmp_engine_client` and `rtmp_engine_server`. `ClientSession`, `ServerSession` and the adapter stay.
- `AsyncRtmpClient::service` and `io::ServerStatus`: a publishing client reads and answers its connection (pings, acknowledgement window, chunk size) while it sends and between sends; a server error status, `_error` or close ends the publish with an `io::Error` whose source is `ServerStatus` (#5227).
- `ClientSession::media_bytes_received`, `ServerSession::media_bytes_received`, `ChunkAssembler::media_bytes_received` and `MessageTypeId::carries_media`: a count of media payload bytes that only grows, to tell media progress from pings (#5213).

## Upgrading

No API break. Raise `read_idle` for publishers that may pause longer than the default.

---

Published from tag `rtmp-runtime-v0.14.3`.
