# rtmp-runtime 0.14.2

_Released 2026-12-19._

### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

### Added

- `ClientSession::close_publish` and its async adapter half `AsyncRtmpClient::close_publish` (plus the sans-IO `AsyncRtmpClient::encode_close_publish`): the client ends a publish with the closing command sequence on the connection's command chunk stream — `FCUnpublish` (the stream key, numbered with the connection's next transaction id as `FCPublish` is), then `deleteStream` (the allocated stream id as its stream-id argument, Adobe RTMP 1.0 §7.2.2.3) — so a server learns the stream ended before the socket closes (#5028). Both commands are sent on message stream 0, as ffmpeg and librtmp send them; `ServerSession` accepts either message stream id. The session is no longer publishing afterwards; `close_publish` outside `Publishing` or without the stream id `createStream` allocated is `RtmpError::UnexpectedState`.

---

Published from tag `rtmp-runtime-v0.14.2`.
