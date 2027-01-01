# Changelog

All notable changes to `rtmp-runtime` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres
to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.14.3] - 2027-01-01
### Changed

- `flv::CodecId` and `flv::SoundFormat` are written with `spec_enum!`: names, codes, labels and `Display` are unchanged; `Reserved` is now declared after `Unknown`, and `from_code` is `const`.
- `engine::Client` and `engine::Server` queue their sends and events in `broadcast_net::connection::Outbox`, which `rtsp-runtime` shares; no public item changes (#5348).
- Technically breaking: the `tokio` adapter (`io::AsyncRtmpClient`, `io::RtmpConnection`, `io::AsyncRtmpServer`) now drives `engine::Client` / `engine::Server` through `broadcast_net::driver::Driver`; its own socket loop is gone. When the driver fails after the engine gave events (a write error while the peer hung up with an answer in flight), the events are handed out first and the error on the next call. `AsyncRtmpClient` and `RtmpConnection` keep `UnwindSafe`/`RefUnwindSafe`: the pending error is kept as its kind and message. The public methods, errors (`TimedOut`, `InvalidData`, `ServerStatus`) and bounds (`Timeouts`) are unchanged. `engine::Client::write_frame` and `session_mut` added for the adapter. The adapter runs the engines with its real `Timeouts` as `engine::Timings` (`handshake`, `read_idle`); the read-idle rule is the engine's: time without a finished batch, once media runs only media, and input that finishes no batch does not restart it (#5315).
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- The package description says that the client plays as well as publishes.
- The idle time of a publishing `RtmpConnection` is restarted only by media bytes, a message still being reassembled included (#5217). Once `publish` is accepted, `Timeouts::read_idle` no longer restarts for an event or for pings, acknowledgements and other control traffic: a publisher that sends only Data AMF3, shared-object or unknown messages (each an `Unsupported` event) used to keep its connection for ever. Before `publish` nothing changes (any event still restarts it, and the handshake budget applies), and neither does the client adapter. A publisher paused for longer than `read_idle` with its connection still open is now dropped with a `TimedOut` error and has to reconnect; a large frame that arrives steadily is not cut.
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

### Added

- `engine`, the RTMP 1.0 client and server engines on the engine contract of `docs/ENGINES.md` (`broadcast_net::connection::Connection`): `engine::Client` and `engine::Server` own the present `ClientSession` and `ServerSession` and drive them, so no protocol logic is written twice. Commands (`send_audio`, `send_video`, `send_metadata`, `send_publish_message`, `close_publish`, `reconnect_request`) take the clock last, queue their bytes for `poll` and return `engine::EngineError` only for a mistake of the caller; what the peer, the network or the time does is `Disconnected(engine::Disconnect)` (`Closed`, `Protocol`, `Timeout`, `Damage`; a server's `Eof` is `Closed`), the last event, then `Action::Close`. `engine::ClientEvent` and `engine::ServerEvent` are per role: the session's own events as `Session(..)` and `Disconnected(..)`; `ClientEvent::Error` and `ClientEvent::ReconnectRequest` are events, the connection goes on. Timers are the caller's `engine::Timings` (`for_profile`, `with_*`): the handshake (cleared when the handshake is over: `Connected`) and the read idle of the async adapter's `Driver`; the queue is bounded by `engine::Bounds`, and a command over it is `EngineError::QueueFull` before the session is asked to encode it, while protocol answers still go out. `C0`+`C1` is queued at `Client::on_connected`. `on_closed` sends and closes nothing; `on_data` after the engine ended is ignored. Example `engine_loopback`; fuzz targets `rtmp_engine_client` and `rtmp_engine_server`. The present sessions and the `tokio` adapter are unchanged and stay.
- For receivers: a `Metadata` (`colorInfo`) frame of a video track other than the first is now sent as a one-track `Multitrack` message whose inner packet type is `Metadata` and whose `trackId` names the track (the frame type is a keyframe: a `VideoInfo` frame with packet type `Multitrack` is a video command, and a `Metadata` frame's frame type is ignored). Track 0 stays single-track. Before, such a frame failed to encode and was never sent (#5283).
- `AsyncRtmpClient::service` and `io::ServerStatus` (#5227): a publishing client reads and answers its connection (`PingRequest`, the acknowledgement window, chunk size changes) while it sends and, through `service`, while it sends nothing, and a server error status, `_error` or close ends the publish with an `io::Error` whose source is the server's `ServerStatus`. Before, the adapter read only inside `next_events`, so a caller that only sent never answered a ping. `send_audio`, `send_video`, `send_metadata` and `write_frame` now fail with that error when the server ended the publish; the closing commands of `close_publish` still do not read. Events that do not end the publish are dropped while a send is in progress.
- `ClientSession::media_bytes_received`, `ServerSession::media_bytes_received` and `ChunkAssembler::media_bytes_received`: a count that only grows of the payload bytes of audio, video, data and aggregate messages on the media stream, complete, still being reassembled or consumed over the length ceiling, with the bytes of a partly received chunk counted once as they arrive (#5213). Control and command messages never count, and neither does media the session would drop: Data AMF3, another message stream, anything before `play` or `publish` names the stream (`ChunkAssembler::set_media_stream`). A caller compares it with its last value to tell media progress from pings and acknowledgements.
- `MessageTypeId::carries_media`.
- `AsyncRtmpClient::close_publish` ends the connection gracefully: after the closing commands it shuts the write side and reads the server's answers (acknowledgements) and throws them away until the server closes, within `Timeouts::write`. A client dropped with those answers unread was reset by the kernel and media in flight was lost (#5315).

## [0.14.2] - 2026-12-19
### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

### Added

- `ClientSession::close_publish` and its async adapter half `AsyncRtmpClient::close_publish` (plus the sans-IO `AsyncRtmpClient::encode_close_publish`): the client ends a publish with the closing command sequence on the connection's command chunk stream — `FCUnpublish` (the stream key, numbered with the connection's next transaction id as `FCPublish` is), then `deleteStream` (the allocated stream id as its stream-id argument, Adobe RTMP 1.0 §7.2.2.3) — so a server learns the stream ended before the socket closes (#5028). Both commands are sent on message stream 0, as ffmpeg and librtmp send them; `ServerSession` accepts either message stream id. The session is no longer publishing afterwards; `close_publish` outside `Publishing` or without the stream id `createStream` allocated is `RtmpError::UnexpectedState`.

## [0.14.1] - 2026-12-17
### Added

- New fuzz target `sec_rtmp_server_post_hs` drives `ServerSession` past a valid handshake into `connect`/`createStream`/`publish` before feeding arbitrary chunk bytes, with the `dict.rtmp` command dictionary and a shared entry point used by the crate regression test (#4944).

- Enhanced RTMP v2 (Veovera E-RTMP, release v2-2026-11-22-r2, #4534): `flv::ExVideoTag` and `flv::ExAudioTag` parse and serialize the `ExVideoTagHeader`/`ExAudioTagHeader` bodies (FourCC codecs, every packet type, `ModEx` with `TimestampOffsetNano`, `OneTrack`/`ManyTracks`/`ManyTracksManyCodecs` multitrack, command frames, `MultichannelConfig`), and `flv::VideoTag`/`flv::AudioTag` choose between the legacy and the enhanced layout (an empty audio message is `AudioTag::Silence`). `flv::ColorInfo` reads the `colorInfo` metadata frame. `ertmp::EnhancedCaps` reads and writes the `connect` capability properties; the client states them through `RtmpClientConfig::with_enhanced` and reads the server's with `ClientSession::server_caps`, the server reads the client's with `ServerSession::peer_caps` and states its own with `RtmpServerConfig::with_enhanced`. `ServerSession::reconnect_request` sends `NetConnection.Connect.ReconnectRequest` and the client reports `ClientEvent::ReconnectRequest`. `PublishTrack::EnhancedVideo`/`EnhancedAudio` open a publish of a FourCC codec, and `onMetaData` states its FourCC codec id. New fuzz target `rtmp_ertmp_tags`.

### Changed

- `SoundFormat` 9 is `SoundFormat::ExHeader` (E-RTMP), no longer `Reserved(9)`.
- A further track of a media type opens as an E-RTMP `OneTrack` multitrack message (`publish_open`, `track_ids`; a legacy AVC/AAC track uses `avc1`/`mp4a`) and `onMetaData` describes it in `videoTrackIdInfoMap`/`audioTrackIdInfoMap`. `PublishTrack::Mp3` is the legacy MP3 track. `EnhancedCaps::check_publish` (with `NotOffered`) tells whether a server's `_result` offered what a publish sends, and `EnhancedCaps::select_publish` (a `PublishSelection`) keeps the tracks it offered and names each dropped one (a server that states nothing is legacy only); `AsyncRtmpClient::server_caps` exposes it. A FourCC info map's wildcard adds to a codec's own flags (the specification's example). The E-RTMP serializers refuse a reserved or unknown spelling of a listed value, so a written message parses back equal. `ColorInfo::to_values` writes `colorInfo`, and `publish_open_with_color` sends a video track's `colorInfo` metadata frame before its first frame. A reconnect request needs `level` `status`.

- Chunk reassembly defers dropping the consumed input prefix until it is more than half the pending buffer or more input is fed, making a 1 MiB burst of 128-byte messages about 175x faster (283.58 ms to 1.62 ms) with identical messages, damage and byte accounting.

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [0.14.0] - 2026-12-08
### Changed

- Technically breaking: `Amf0Limits`, `ChunkLimits`, `ClientLimits`, `ServerLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::RtmpClientConfig::new` and `server::RtmpServerConfig::new` are crate-private; build them with `for_profile(profile)` and the setters (`with_limits`, `with_chunk_size`, `with_window_ack_size`, `with_play_buffer`, `with_peer_bandwidth` are added where missing). `Amf0Limits`, `ChunkLimits`, `ClientLimits` and `ServerLimits` still `Serialize` but no longer `Deserialize`.

## [0.13.1] - 2026-12-05

### Added

- `ChunkLimits`, `Amf0Limits`, `ClientLimits`, `ServerLimits`, `server::RtmpServerConfig` and `client::RtmpClientConfig` carry `for_profile(broadcast_core::Profile)` presets with typed `with_*` setters (#4766, #4775). Every profile accepts any Set Chunk Size up to 16 MiB, a 16 MiB message and a 64 KiB command body: a per-unit cap is a ceiling, not an allocation, so it is the same on all four and a 4K keyframe is never dropped.

### Changed

- `RtmpTarget::parse` uses one nginx-rtmp rule for publish and play: the first path segment is the app, every later non-empty segment is part of the stream key (decoded individually and joined with `/`), and the query is appended as written (`rtmp://h/app/inst/key` names app `app`, key `inst/key`; `rtmp://h/live/a/b%20c?token=x` names app `live`, key `a/b c?token=x`). `RtmpTarget::parse_app` returns the app without requiring a key (#4783).
- Serialising an AVC or AAC tag body without its packet-type byte is `RtmpError::Malformed` instead of writing bytes that parse back with a different header and shorter data (#4782).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `flv::PublishTarget` is deleted. Parse publish URLs with `target::RtmpTarget::parse` (the one URL split, with the query and percent-decoded path); callers that need app/key separately use `RtmpTarget::from_parts` (#4783).

### Documentation

- Corrected the crate summary to state both ends: a server-side publish session and a client play mode (#4797).

## [0.13.0] - 2026-12-04
### Breaking

- `amf0_parse_values_with` returns `(Vec<Amf0Value>, Vec<Damage>)`: the defects a value carried that did not stop it being usable (an ECMA Array whose count disagrees with its entries, a Date with a time zone) are returned, not dropped; `Amf0Value::parse_with_diagnostics` and `OnMetadata::parse_body_with_diagnostics` are the single-value forms (R8-14, #4707).
- `Amf0Value` gains `ZonedDate { millis, time_zone }`, and `RtmpError::Amf0DateTimeZone` is deleted: a Date whose reserved time-zone field is not zero is kept, reported, and written back as read (R8-15, #4707).
- `flv::ResyncWalk` gains `bad_previous_tag_sizes`; `FlvTag::parse_tolerant` is the parse that accepts a wrong `PreviousTagSize` (R8-9, #4707).
- `Timestamp::checked_add` is `Timestamp::wrapping_add`, and `ids::TIMESTAMP_SPACE` is the 32-bit circle a consumer carries an `broadcast_common::modular::Unwrapper` over. The `broadcast-common` dependency is back, for `modular` (R8-2, #4707).
- `AudioTagHeader::first_byte` returns `Result<u8, RtmpError>`: a code that does not fit its field is `FieldOverflow`.
- `handshake::Version` keeps its byte private: `Version::new(byte)` and `get()`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- Every limit is the caller's (audit 25): `ChunkAssembler::new(ChunkLimits)` replaces `new()`/`with_limits`/`Default`, and `ChunkLimits` gains `max_chunk_size` (a peer's Set Chunk Size above it is refused through `ChunkAssembler::adopt_peer_chunk_size`, which the sessions call). `MAX_CHUNK_SIZE`, `MAX_MESSAGE_LEN`, `MAX_CSIDS`, `DEFAULT_MAX_IN_PROGRESS_BYTES`, `DEFAULT_CHUNK_LIMITS`, `MAX_AMF0_DEPTH`, `MAX_AMF0_VALUES`, `DEFAULT_AMF0_LIMITS`, `server::{DEFAULT_CHUNK_SIZE, DEFAULT_WINDOW_ACK_SIZE, DEFAULT_PEER_BANDWIDTH, MAX_COMMAND_LEN}` and `client::DEFAULT_PLAY_BUFFER` are gone; `ChunkSize::try_new` checks only the 31-bit wire field. `Parse for Amf0Value`, `Parse for OnMetadata` and `amf0_parse_values` are gone: use `Amf0Value::parse_with`, `amf0_parse_values_with`, and `OnMetadata::{parse, parse_body}(.., Amf0Limits)`; `OnMetadata::with_session` takes `Option<(&[u8], Amf0Limits)>` for its source.
- `RtmpServerConfig::new(ServerLimits, chunk_size, window_ack_size, peer_bandwidth)` and `RtmpClientConfig::new(ClientLimits, chunk_size, window_ack_size, play_buffer)` replace their `Default`s (and `ServerSession::with_defaults`); `ServerLimits` carries `max_command_len` and `max_failed_publish_attempts`, formerly constants. The fields `chunk_limits`/`amf0_limits` are now `limits`; `with_max_in_progress_bytes` is `with_limits`. The tokio adapter's `io::RtmpServerConfig::new` and `io::RtmpClientConfig::new` take the session configuration.
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403).
- `io::RtmpServerConfig` no longer derives `Default` and `io::RtmpClientConfig::new` takes the `Timeouts`: build them with `RtmpServerConfig::new(timeouts)` and `RtmpClientConfig::new(target, timeouts)`. The `broadcast-common` dependency is removed.
- `RtmpServerConfig` is serialize-only: `DamagePolicy` no longer deserializes.
- `OnMetadataTrack` is deleted: `OnMetadata::new` and `OnMetadata::with_session` take `&[PublishTrack]`, so one descriptor serves the `onMetaData` body and the publish sequence headers (#4426).
- Chunk and AMF0 bounds are the caller's (#4386): `ChunkLimits` (`ChunkAssembler::with_limits`) and `Amf0Limits` (`Amf0Value::parse_with`, `amf0_parse_values_with`); `Command::parse` and `Command::parse_with_diagnostics` take an `Amf0Limits`; `RtmpServerConfig`/`RtmpClientConfig` replace `max_in_progress_bytes` with `chunk_limits` and add `amf0_limits`. The sessions and the assembler take no default limits; see the entry above for the final constructor shapes.
- Serialisers write through `wire::Writer` with a field name, so a short output buffer reports which RTMP or FLV field it was filling in `OutputBufferTooSmall.what`.
- `flv::tag_body::read_si24` is deleted: read a signed 24-bit field with
  `broadcast_core::wire::Reader::i24`. The local `le_u32`, `write_u24_be`,
  `ui24`, `si24_bytes` and `check_si24` copies are gone; every wire field goes
  through the checked `broadcast_core::wire` family (owner decision Q5).
- `VideoTagHeader::serialize_into` refuses a `CompositionTime` outside the
  signed 24-bit range with `FieldOverflow` instead of truncating it (the value
  `to_bytes` already returned).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `ServerEvent` derives `serde::Serialize` only, not `serde::Deserialize`: a
  `ServerEvent::Damage` carries a `broadcast_core::damage::Damage`, whose typed
  cause wraps the workspace's shared error kinds and is therefore write-only,
  so the enum can no longer be reconstructed from JSON. `RtmpServerConfig`
  still round-trips.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `Amf0Value` and `Command` implement `broadcast_core::ParseWith` over `&Amf0Limits` (by reference, was by value): `Amf0Value::parse_with(bytes, &limits)` and `Command::parse_with(payload, &limits)` replace `Command::parse(payload, limits)`, and `Command::parse_with_diagnostics` takes `&Amf0Limits`.

### Added

- `flv` owns the FLV tag-body syntax, moved here from `transmux` (issue
  #4237): `VideoTagHeader` (`FrameType`, `CodecId`, `AvcPacketType`, the
  signed 24-bit `CompositionTime`), `AudioTagHeader` (`SoundFormat`,
  `SoundRate`, `SoundSize`, `SoundType`, `AacPacketType`), `read_si24`, and
  the `OnMetadata` script body with its typed properties and
  `OnMetadataTrack` builder. Each parses and serializes symmetrically and
  keeps a codec's own bytes opaque when this crate models no packet header
  for it.
- `flv::publish_open` plans the messages a publisher sends between `publish`
  and its first frame (`@setDataFrame`/`onMetaData`, then each track's AVC/AAC
  sequence header), each ready as a chunk-stream `Message`. The metadata
  message is the publisher's own `@setDataFrame` data message
  (`OnMetadata::publish_body`), where an FLV file writes
  `OnMetadata::script_body`: one property set, two wire forms.
  `ClientSession::send_publish_message` / `AsyncRtmpClient::encode_publish_message`
  frame one planned message on the session's own chunk and message stream.
- `flv::PublishTarget::parse` (feature `target`) splits an
  `rtmp://host/app/stream-key` publish URL into its `app` and stream key, the
  inverse of `RtmpTarget::tc_url`.
- `ServerEvent::Damage`/`ClientEvent::Damage` and a `damage_policy` on both
  configs: every message, command, user control event, AMF0 value, aggregate
  sub-message and out-of-stream media packet the session passes over is
  published as one `broadcast_core::damage::Damage`, and the caller's policy
  decides whether that report also ends the session (`RtmpError::Damage`).
- `ChunkAssembler::take_damage` reports a message an interrupting header or an
  `Abort` discarded, and a message whose declared length exceeds what the
  session will buffer (the per-message ceiling or the caller's in-progress
  budget) — such a message is now consumed without being held and reported
  rather than ending the connection.
- `amf0::Command::parse_with_diagnostics` returns the AMF0 metadata reports a
  command body produced (an ECMA-Array count that disagrees with its contents).
- `flv::ResyncWalk::damage` turns the tolerant FLV walk's skipped spans and
  truncated tail into `broadcast_core::damage::Damage` reports.
- `ServerSession::pending_len`/`ClientSession::pending_len`, and the `tokio`
  adapter now reports a stream that ends inside a message (`InputTruncated`)
  instead of treating it as a clean EOF.
- `amf0::amf0_parse_values_with`: parse a sequence of AMF0 values that fill a body, the inverse of `amf0_values`, for a caller that reads a whole script-data message rather than one value.
- `flv::resync_decision(input, at_eof) -> ResyncDecision` is the incremental form of the tolerant tag-chain rule `flv::tags_resync` walks with: given the bytes at the front of a streaming buffer it answers `Tag` (parse it normally), `Need(n)` (wait for `n` bytes in total) or `Skip(n)` (the front is damaged; skip one span to the next consistent chain). A caller keeps its own buffer and acts on the decision, so an incremental demuxer resynchronises while holding at most one candidate tag's declared size plus the bytes needed to validate the next tag header. `transmux`'s `StreamingFlvDemux` uses it; `tags_resync` remains for the whole-buffer walk that its golden pins.

### Changed

- A message header arriving mid-message on a chunk stream, an over-length and
  an over-budget message, and a malformed aggregate sub-message no longer end
  the session: the rest of the connection still frames, so only the affected
  message is lost (and reported). A chunk stream that cannot be framed at all
  is still a `ChunkStreamState` error.

### Fixed

- Chunk timestamps and deltas wrap at 32 bits (RFC 1982 serial arithmetic, per the RTMP specification) instead of ending the session with `FieldOverflow` at 2^32 ms or after a Type 0 chunk at or above 2^31 followed by a new-message Type 3 (R8-2, #4707).
- An aborted, interrupted or discarded in-progress message gives its payload allocation back, so a peer cannot make a connection keep `max_csids` x message size while the in-progress accounting reads 0; `ChunkAssembler::retained_payload_bytes` reports what is held (R8-3, #4707).
- A discarded over-limit message is dropped as its chunks arrive, so it no longer has to fit the receive buffer whole, and a caller limit of `usize::MAX` no longer overflows the backstop (R8-10, #4707).
- The tolerant FLV walk keeps a tag whose `PreviousTagSize` disagrees with its size and reports each disagreement; the strict walk still refuses it (R8-9, #4707).
- An aggregate delivers only audio, video and data sub-messages; any other type is reported as uninterpreted (R8-13, #4707).
- `FrameType`, `CodecId` and `SoundFormat` codes wider than their nibble, and `SoundRate`/`SoundSize`/`SoundType` codes wider than their bits, are refused with `FieldOverflow` when a tag header is written, not masked. `AudioTagHeader::to_bytes` no longer relies on a side effect inside `debug_assert_eq!`, so a release build writes the bytes too (#4624).
- The publisher's metadata message (`OnMetadata::publish_body`, `ClientSession::send_metadata`) sends `@setDataFrame`, `onMetaData` and the properties as one ECMA array, as a real publisher does (`fixtures/rtmp/obs-publish.bin`), instead of an object wrapping the array (#4477).
- `VideoTagHeader::serialize_into` enforces the signed 24-bit `CompositionTime` range and the stray-composition-time rule that `to_bytes` did, and `to_bytes` no longer skips its serialisation in a release build (#4463).
- `OnMetadata` serialises its retained body (an Object-form `onMetaData` re-serialises byte for byte), and a file size stated through `OnMetadata::with_session` for a track-built body is written as a `filesize` Number (#4464).
- `VideoTagHeader::to_bytes` serialized inside a `debug_assert_eq!`, so a
  release build returned zeros; it now always serializes.
- `flv::resync_decision` at end of input no longer answers `Need` forever for
  a plausible tag header whose declared body cannot arrive: it scans for a
  complete tag chain and, when none exists, consumes the damaged tail
  (`Skip`), so a streaming caller can report it and finish.

## [0.12.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).

### Fixed
- `chunk::ChunkAssembler::swap_pending` returns the previous pending buffer's unconsumed bytes (`previous[consumed..]`, not its tail) and resets the read cursor for the replacement buffer, so a caller swapping in the unparsed tail does not have its next parse start at a stale offset.

### Tests
- The client's play mode is driven end to end against a scripted server: the `play` Start argument and `SetBufferLength`, `Playing { recorded }`, audio/video/data/aggregate delivery as FLV tags, the `NetStream.Play` error/stop/complete mapping, transaction-id matching, the S2 batch coalesced with the first control and `connect` reply (and every byte split of it), Acknowledgement window and 32-bit truncation, and Abort discarding an in-progress message (audit 22, #2969-#2972).
- The async adapter's `send_audio`/`send_metadata`/`encode_audio`/`encode_metadata` are exercised against a real server and its `connect` carries the configured `tcUrl`; the handshake structs' `serialized_len` is compared with `serialize_into`, and the user-control payload guards, `name()` labels, `From` conversions and redacting `Debug` output are pinned (audit 22, #2973-#2976).
- Pin the chunk layer's numeric ceilings by value, the receive-buffer backstop, `compact`/`swap_pending`/`pending_len`, the three-byte basic header, Type 1/2/3 extended-timestamp framing and the exact error sums, AMF0 nested-container offsets/depth/truncation, and the FLV aggregate sub-message arithmetic plus the tolerant resync chain heuristics (#2932, #2933, #2934).
- `ffmpeg_publish` requires its oracle through `test_fixtures::process::require_tool`, so `REQUIRE_EXTERNAL_TOOLS=1` turns the missing-ffmpeg skip into a failure instead of a green run that never published (audit 21 finding 60).
- `server::MAX_COMMAND_LEN` and `amf0::MAX_AMF0_VALUES` are pinned literally, with an exactly-64 KiB command body dispatched and 65 537 rejected; `RtmpServerConfig::with_max_in_progress_bytes` is exercised end to end (audit 21 findings 49 and 50, #2944/#2945).

## [0.11.1] - 2026-11-17
### Fixed
- Command Messages are capped at `server::MAX_COMMAND_LEN` (64 KiB) before AMF0 parsing, and AMF0 decoding counts every value in the sequence against `amf0::MAX_AMF0_VALUES` (4096), so an 8 MiB pre-authentication body of one-byte nulls or three-byte empty-key pairs can no longer expand into millions of values and strings. Both limits report the new typed `RtmpError::CommandTooLong` / `RtmpError::Amf0TooManyValues` (#2813).

## [0.11.0] - 2026-11-15
### Changed
- BREAKING: the wire identities are typed instead of bare integers (new module `ids`): `chunk::BasicHeader::chunk_stream_id`, `chunk::Message::chunk_stream_id` and `ProtocolControl::Abort`'s field are `ChunkStreamId` (2..=65599, `basic_header_encodable()`); `chunk::Message::message_stream_id` and `chunk::MessageHeader::Type0`'s field are `MessageStreamId`; `chunk::Message::timestamp` and `Type0`/`Type1`/`Type2`'s timestamp fields are `Timestamp` (a span carried as whole milliseconds) and their deltas are `core::time::Duration`; `ProtocolControl::Acknowledgement` wraps `SequenceNumber`; `chunk::ChunkAssembler::abort` takes a `ChunkStreamId`; `message::CONTROL_CHUNK_STREAM_ID`/`CONTROL_MESSAGE_STREAM_ID` are the typed constants. A chunk stream id can no longer be passed where a message stream id belongs. Wire bytes are unchanged. Migration: `Message { chunk_stream_id: 4, timestamp: 0, .. }` -> `Message { chunk_stream_id: ChunkStreamId::new(4), timestamp: Timestamp::ZERO, .. }`, `msg.timestamp` -> `msg.timestamp.millis()` where a raw count is wanted, `abort(4)` -> `abort(ChunkStreamId::new(4))` (#2768).
- BREAKING: `UserControl::SetBufferLength`'s `buffer_ms: u32` is `buffer: core::time::Duration` (wire unchanged: whole milliseconds, a span the 32-bit field cannot hold is `RtmpError::FieldOverflow` instead of a clamped value) (#2768).
- BREAKING: `ClientSession::send_audio`/`send_video` take the message `Timestamp` instead of a `u32` millisecond count; `io::AsyncRtmpClient::send_audio`/`send_video`/`encode_audio`/`encode_video` likewise (#2768).

### Fixed
- `Command::parse` takes each argument's length from the parser that read it instead of re-serializing the parsed value and measuring that. The two agree only while every AMF0 encoding is canonical (any non-zero Boolean byte decodes to `true` but re-serializes to `0x01`), so a non-canonical argument could shift every following boundary and fail the command. `amf0_values` reports a real over-long sequence with its actual length and the addressable maximum instead of a fabricated `u64::MAX`/`u64::MAX` (#2761).

### Changed
- BREAKING: `target::RtmpTarget`'s `tc_url` is a private field now, read with `RtmpTarget::tc_url()`; it is derived from `host`/`port`/`tls`/`app`, so it can never disagree with them. Migration: `target.tc_url` -> `target.tc_url()` (#2771).
- BREAKING: `RtmpError`'s three stringly catch-alls (`Malformed { what }`, `Unsupported { what }`, `UnexpectedState { what }`) are gone for every non-wire failure: a caller can now branch on `ChunkSizeOutOfRange`, `InvalidLimitType`, `UnsupportedUserControlEvent`, `UnsupportedAmf0Marker`, `Amf0DepthExceeded`, `Amf0StringTooLong`, `Amf0DateTimeZone`, `Amf0Utf8`, `CommandNameNotString`, `CommandTransactionIdNotNumber`, `HandshakeVersion`, `TooManyChunkStreams`, `InputBudgetExceeded` and `ChunkStreamState`, each carrying the value/stream id that failed. `Malformed` stays only for "these bytes are not that structure" (`what` names the structure), and `clippy`-friendly code that matched on a `what` literal must match the variant instead. `RtmpError` derives `PartialEq` but no longer `Eq`, because two variants carry an `Amf0Value` (which holds `f64`) (#2767).
- BREAKING: `target::RtmpUrlError::Parse` wraps `url::ParseError` instead of a `String` (`#[from]`), and `RtmpUrlError::Scheme` wraps the new `target::Scheme` (`Rtmp`/`Rtmps`/`Other(String)`, `Display`) instead of a `String`, so an unsupported scheme is recognisable without matching message text (#2767).
- BREAKING: `RtmpClientConfig::play_buffer` is a `core::time::Duration` (was `play_buffer_ms: u32`) and the default constant is `DEFAULT_PLAY_BUFFER` (was `DEFAULT_PLAY_BUFFER_MS`); the value still goes on the wire as whole milliseconds in SetBufferLength (§6.7) (#2693).
- BREAKING: `flv::FlvHeader` no longer stores a `data_offset` field; the `DataOffset` it writes is derived from `FLV_HEADER_LEN + extra.len()` (§E.2) and readable with `FlvHeader::data_offset()`. A header whose field disagreed with its `extra` bytes used to serialize to an offset the parser rejects, so the serializer could emit un-parseable output (#2760). Migration: read `header.data_offset()`; to write a larger offset, set `header.extra` to that many bytes.
- The `panic_idioms` workspace guard now covers this crate. The handshake builders and acknowledgement/user-control emitters no longer `.unwrap()`/`.expect(..)` a fixed-size serialize (`let _ =` on the sized buffer), the reassembler reports a committed-but-missing chunk-stream entry and the fmt/variant mismatch as `RtmpError::ChunkStreamState` instead of `unreachable!()`/`.expect(..)`, and the acknowledgement now propagates the writer's error instead of `.expect(..)` (#2773).

#### Added
- `io::RtmpClientConfig { target, timeouts }` (`new(target)`, `with_timeouts`) and `io::RtmpServerConfig { session, timeouts }` (`Default`, `with_session`, `with_timeouts`): the same config shape as the RTSP and SRT adapters, so a host maps its timeout config once per role (#2660).

#### Removed
- BREAKING: `AsyncRtmpClient::connect(target, timeouts)` and `AsyncRtmpClient::from_stream(stream, target, timeouts)`; both take an `io::RtmpClientConfig`. Migration: `connect(&target, t)` -> `connect(RtmpClientConfig::new(target).with_timeouts(t))`, `from_stream(stream, &target, t)` -> `from_stream(stream, RtmpClientConfig::new(target).with_timeouts(t))`.
- BREAKING: `AsyncRtmpServer::bind(addr, ServerConfig).with_timeouts(t)`; `bind` takes an `io::RtmpServerConfig`. Migration: `bind(addr, RtmpServerConfig::default().with_session(cfg).with_timeouts(t))`. `with_timeouts` on the bound server is gone.
- BREAKING: `RtmpConnection::from_stream(stream, session, timeouts)` (the generic form) and `RtmpConnection::from_stream_erased`: one `RtmpConnection::from_stream(stream, RtmpServerConfig)` erases the stream type, as the server and multimux already used. Migration: `from_stream_erased(s, ServerSession::new(cfg), t)` -> `from_stream(s, RtmpServerConfig::default().with_session(cfg).with_timeouts(t))`. A connection is now always `RtmpConnection` (the erased form), not `RtmpConnection<S>` for a named `S`.

#### Changed
- BREAKING: the message type id is a typed `message::MessageTypeId` (`SetChunkSize`, `Abort`, `Acknowledgement`, `UserControl`, `WindowAckSize`, `SetPeerBandwidth`, `Audio`, `Video`, `DataAmf3`, `CommandAmf3`, `DataAmf0`, `CommandAmf0`, `Aggregate`, `Other(u8)`, `#[non_exhaustive]`, with `from_u8`/`to_u8`, `name()` and `Display`) wherever a raw `u8` stood for one: `Message::message_type_id`, `MessageHeader::Type0`/`Type1`'s field, `ProtocolControl::message_type_id()`/`from_payload()`, `ServerEvent::Unsupported::message_type_id`. The `message::msg_type` constants module is private. Migration: `message_type_id: msg_type::VIDEO` -> `message_type_id: MessageTypeId::Video`, `== msg_type::AUDIO` -> `== MessageTypeId::Audio`, `from_payload(msg_type::SET_CHUNK_SIZE, ..)` -> `from_payload(MessageTypeId::SetChunkSize, ..)`, and a byte from the wire -> `MessageTypeId::from_u8(byte)` (#2666).
- BREAKING: `client::ClientConfig` is `client::RtmpClientConfig` and `server::ServerConfig` is `server::RtmpServerConfig`, matching `RtspClientConfig`/`RtspServerConfig`/`HlsClientConfig`. Two modules can now hold a `RtmpClientConfig` (the sans-IO session's and the tokio adapter's) without a name clash; they configure different layers.
- BREAKING: `ProtocolControl::SetChunkSize` now wraps a validated `ChunkSize` newtype (1..=0x7FFF_FFFF); `to_message` is total and `try_to_message` is removed (#2659).
- BREAKING: `ChunkAssembler`/`ChunkWriter::set_chunk_size` and `ChunkAssembler::with_chunk_size` take a `ChunkSize` instead of a `u32`. A peer's `SetChunkSize` above the engine ceiling (`chunk::MAX_CHUNK_SIZE`, 16 MiB) was accepted with the size silently clamped, so every following chunk boundary was parsed at a size the peer never announced; `ChunkSize::try_new` now rejects it, and the session fails with `RtmpError::Malformed` instead of corrupting the stream (#2741). Migration: `set_chunk_size(n)` -> `set_chunk_size(ChunkSize::new(n)?)`.
- `ChunkAssembler::feed`, `next_message`, `compact`, `pending_len` and `swap_pending` are the incremental interface for a caller that applies a Set Chunk Size between messages, and `chunk::DEFAULT_CHUNK_SIZE` is a `ChunkSize` (the wire value stays as `chunk::DEFAULT_CHUNK_SIZE_VALUE`). `swap_pending` returns the bytes fed but never parsed and installs what the caller has left, so a chunk-size change inside one input buffer re-feeds exactly the unparsed tail at the new size instead of re-parsing consumed bytes.

## Changed
- Narrowed the `tokio` dev-dependency from `features = ["full"]` to the features the tests use (`net`, `io-util`, `rt`, `rt-multi-thread`, `macros`, `time`, `sync`, `test-util`).

## [0.10.0] - 2026-11-14
### Removed
- BREAKING: `io::RtmpTimeouts`; the adapters take `broadcast_common::timeouts::Timeouts` (the same four fields and defaults), shared with the RTSP and SRT adapters (#2514).

### Changed
- BREAKING: `RtmpTarget::stream_key` and `app` are percent-decoded (they were raw), and `AsyncRtmpClient::connect` refuses an `rtmps` target (plain TCP to a TLS port would leak the key; use `from_stream` over TLS) (#2588).
- **BREAKING**: `RtmpConnection`'s default stream type is now the erased `BoxStream` (a TCP socket, a TLS stream over one, or any other byte stream), so a caller naming one `RtmpConnection` no longer names its transport. `AsyncRtmpServer::accept` returns the new `AcceptedRtmpConnection` (the publisher's address, which an erased stream cannot report, plus the connection) instead of a `RtmpConnection`; call `into_connection()` for the connection itself. `RtmpConnection::peer_addr` is removed; use `AcceptedRtmpConnection::peer_addr`.
- rtmp-runtime no longer dev-depends on `transmux`; the tests that decoded its FLV output with `transmux::FlvDemux` moved into transmux's test suite (#2339).

### Added
- `target::RtmpTarget` accepts `rtmps://` (`RtmpTarget::tls`, default port `RTMPS_DEFAULT_PORT` 443, `SCHEME_RTMP`/`SCHEME_RTMPS`), percent-decodes the app and stream-key path (RFC 3986 §2.1; the query stays as written), and refuses a key that is only a query (`RtmpUrlError::PathNotUtf8` for undecodable text). A new `target` feature (implied by `tokio`) exposes the URL grammar without sockets (#2588).
- `io::RtmpStream`, `io::BoxStream` and `RtmpConnection::from_stream_erased`: wrap any connected stream, so a session can be driven over something other than a TCP socket (an in-memory pipe in a test, a TLS stream in a host) without a second connection type.
- `flv::FlvTagHeader` (`parse`, `total_len`, `Serialize`): the 11-byte FLV tag header on its own, so an incremental reader can size a tag before its body arrives. `FlvTag::parse` and the tolerant walk decode the header through it, and `transmux`'s streaming FLV demuxer uses it instead of hand-rolled `u32::from_be_bytes` reads.
- `amf0::amf0_values(&[Amf0Value]) -> Result<Vec<u8>>`: encode several bare AMF0 values as one message body (the shape an FLV `onMetaData` script tag has). `transmux`'s FLV muxer writes its script tag through it.
- `rtmp_runtime::flv`: the Adobe FLV v10.1 Annex E header and tag codec (`FlvHeader`, `TagType`, `FlvTag<'a>`, the strict `tags()` walk, `Parse`/`Serialize` with byte-exact round trips on the committed FLV fixtures), `no_std` + `alloc`. It replaces the crate-private FLV writer the server and client used, and transmux frames FLV through it, so the workspace has one FLV tag codec (#2342). A final tag whose trailing `PreviousTagSize` is cut off is accepted (the field is redundant, §E.4.1); a cut tag body is an error. New fuzz target `rtmp_flv_tags`.
- `rtmp_runtime::flv::tags_resync(input, header) -> ResyncWalk`: the tolerant walk beside the strict `tags()`, tested in `tests/it/flv_tags.rs` over the committed FLV captures (a damaged tag is skipped and its offset reported, a cut-off final tag is flagged, a header with no tags yields none). It keeps the tags after a damaged span (skipping a span whose tag chain does not hold to the next consistent one, reported in `damaged`), reports a final tag whose body overruns the input as `truncated_tail` instead of dropping the good prefix, and accepts a final tag missing only its redundant trailing `PreviousTagSize`. It is the workspace's one FLV tag walker: `transmux`'s `FlvDemux` adapts its result, and transmux's own resync logic is gone.
- The sans-IO core (handshake, chunk stream, AMF0, messages, client and server sessions) builds `no_std` + `alloc`; only the `tokio` adapter needs `std`. This lets `transmux` depend on rtmp-runtime for its RTMP spokes (#2339).
- `ChunkAssembler::feed` and `ChunkAssembler::next_message` are public: the incremental form a caller needs when one input buffer carries a Set Chunk Size followed by chunks framed at the new size (`push` uses one chunk size for the whole buffer).

### Fixed
- `flv::FlvHeader` serialize now writes the `DataOffset - 9` extra header bytes the parser skipped, so a non-standard `DataOffset` round-trips byte-exactly; `FlvTag::parse` rejects a trailing `PreviousTagSize` that disagrees with `11 + DataSize`.
- A Data-AMF0 message that begins with the AMF0 string `@setDataFrame` is forwarded as an FLV script tag that begins with `onMetaData`; the publisher-to-server handler name used to be forwarded verbatim as the script tag name.
- `ServerSession` refuses a second `connect` while publishing with `RtmpError::UnexpectedState` and keeps publishing; it used to demote the session to `Connected` and silently drop all following media (bug audit E).
- `BasicHeader` and `MessageHeader` `serialize_into` returned `RtmpError::BufferTooShort` for a too-small output buffer; they now return `RtmpError::OutputBufferTooSmall` (#2269).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.9.0] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- BREAKING: error variant `RtmpError::BufferTooShort` now wraps `broadcast_common::error::BufferTooShort` (same `need`/`have`/`what`; the message text is the shared one).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- Server and client connection adapters share one private `Driver` and `SessionCodec` over an `RtmpSession` trait; no public API change (c3 R1).
- Dropped the unused `log` dependency (c2 TH4).
### Removed
- BREAKING: Unused `ServerConfig::with_window_ack_size` and `with_peer_bandwidth` (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.8.1] - 2026-11-03
### Added
- **Play mode for the sans-IO client** (issue #1460): `ClientConfig::mode` (`ClientMode::{Publish, Play}`, default `Publish`) and `ClientConfig::play_buffer_ms` (default `DEFAULT_PLAY_BUFFER_MS`). In play mode `ClientSession` runs `connect` -> `createStream` -> `SetBufferLength` + `play` (Adobe RTMP 1.0 §7.2.2.1, §6.7) with the stream name in `stream_key`, and reports `ClientEvent::Playing` (`NetStream.Play.Start`), `ClientEvent::Media { flv }` (Audio/Video/Data-AMF0 and unpacked Aggregate messages as FLV tags, the first chunk prefixed with the FLV file header, exactly as `ServerEvent::Media`), `ClientEvent::StreamEnded` (Stream EOF or `NetStream.Play.Stop`/`Complete`) and, as `ClientEvent::Error`, `NetStream.Play.StreamNotFound`, `NetStream.Play.Failed` and any `onStatus` of level `error`. Set Chunk Size, Window Acknowledgement Size/Acknowledgement and PingRequest/PingResponse behave as on the publish side; AMF3 command messages are decoded after their marker byte. Publish mode is unchanged.
### Changed
- The FLV tag writer and the Aggregate (22) unpacking moved from `server.rs` into a crate-private `flv_bridge` module shared by the server and the client; no behaviour change.
- Builds against `transmux` 0.29 (was 0.28); no API change beyond the version.
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).

## [0.8.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `transmux` 0.26 -> 0.27). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- `UserControl::to_message` / `ProtocolControl::to_message` keep their documented panic via an explicit `expect` message (use `try_to_message` for untrusted values).

### Security (secrets and identity handling, #1142)

- `Debug` of `ServerConfig`, `ClientConfig`, `RtmpTarget`, `ServerEvent` (and therefore `ServerSession`) no longer prints the stream key; `Media` prints its length, not its bytes.
- The stream-key comparison uses `subtle::ConstantTimeEq` (new `subtle` dependency) instead of a hand-written fold.
- Documented: `ServerConfig::expected_stream_key = None` (the default) admits any publisher; deployments reachable from untrusted networks must set a key. New `tests/secret_hygiene.rs`, `tests/secret_debug_guard.rs`.

### Fixed

- **RTMP `message length` over 24 bits is rejected (#1129).** `MessageHeader::{Type0,Type1}` wrote the caller-supplied `u32` with the high byte silently dropped; `serialize_into` now returns `RtmpError::FieldOverflow`.

### Fixed
- `ServerSession::handle_data` no longer copies every post-handshake read into a scratch `Vec` before the chunk assembler buffers it (one copy instead of two; measured 246 976 -> 186 976 bytes for a 60 000-byte read) (#1085/RTMP-O1). `test-alloc` added as a dev-dependency for the allocation-count test.

## [0.7.2] - 2026-10-13
### Added

- `ProtocolControl::try_to_message` (fallible `to_message`).

### Fixed

- `ClientSession::send_metadata` and the server's connect reply (configured `chunk_size` of 0) return `Err` instead of panicking on an unserializable value.

## [0.7.1] - 2026-10-11
### Fixed
- `chunk::ChunkWriter::write` returns the new `RtmpError::InvalidChunkStreamId { chunk_stream_id }` for a `Message::chunk_stream_id` outside `2..=65599` instead of panicking. Not breaking: the signature is unchanged and `RtmpError` is `#[non_exhaustive]`.

## [0.7.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Fixed
- `publish`'s stream-key check now compares in constant time instead of a
  plain `!=`, so a mismatch cannot be distinguished by comparison timing.
- A connection is now closed after `MAX_FAILED_PUBLISH_ATTEMPTS` (3)
  `publish` attempts with a mismatched stream key, instead of allowing
  unlimited retries on the same connection.
- `chunk::ChunkAssembler` reassembled a chunked message by cloning the whole
  accumulated payload on every continuation chunk and compacting its input
  buffer once per chunk, so a message split into many small chunks (e.g. an
  8 MiB message at a 1-byte chunk size, reachable via an early, pre-`connect`
  Set Chunk Size) cost O(message_length²/chunk_size) instead of
  O(message_length). Each chunk's bytes are now appended in place to the
  owning chunk stream's own persistent buffer (never cloned), and the
  consumed prefix of the input buffer is compacted once per assembled
  message rather than once per chunk. `set_chunk_size` still accepts any
  peer-announced value from `1..=MAX_CHUNK_SIZE` unchanged (a peer's own
  chosen chunk size must be honoured exactly, or every later chunk boundary
  is misparsed) — this fix is the reassembly algorithm, not a stricter
  chunk-size floor.

- No awaited IO in the tokio adapters is unbounded (an idle or stalled peer used to hold a connection forever).
- `tcUrl` built from a bare IPv6 address and port (`rtmp://::1:1935/live`) is now bracketed (`rtmp://[::1]:1935/live`).
- **Remote panic (release audit)**: a peer-chosen publishing name of 65 518..=65 535 bytes fit the
  request's AMF0 u16 string prefix but, echoed into the `"<key> is now published."` `onStatus`
  description, overflowed it; `Command::to_body` then hit `.expect` and panicked the server. The
  session now returns an `Err` instead. The client's internal command builders no longer
  `.expect` either (a large `app`/`tc_url`/`stream_key` is an `Err`, not a panic).
- **RTMP-W1 aggregate memory budget**: nothing bounded the total bytes held across in-progress chunk
  streams (up to 512 MiB per connection). `ChunkAssembler` now reserves each new message's full
  declared length against a per-connection budget (see Added) and releases it on
  completion or abort; exceeding it is a fatal `Malformed` error for the connection (#1085).
- **RTMP-W6 aggregate messages**: Aggregate (type 22) messages are now unpacked into their FLV-tag
  sub-messages and delivered as ordinary media events, timestamps renormalised against the
  aggregate's (§7.1.6); a truncated or back-pointer-inconsistent aggregate is `Malformed` (#1085).
- **RTMP-W9 client publish sequence**: the client now sends `releaseStream` -> `FCPublish` ->
  `createStream` (the ffmpeg/OBS/FMLE order) and announces `flashVer` in `connect` (#1085).
- **#1108 (RTMP-W2)**: `Abort` (§5.4.2) was accepted and silently ignored, so a csid's
  `in_progress` flag stayed set after the sender discarded its partial message — the next Type 3
  chunk that started a genuinely new message on that csid was instead appended to the stale
  aborted payload as a continuation. `ChunkAssembler::abort` now clears the csid's in-progress
  state, and both sessions call it on `Abort`.
- **#1108 (RTMP-W3)**: a Type 1/2 chunk header arriving while a message was already in progress
  on that csid (a header interleaved mid-message, rather than at a message boundary) silently
  reset the csid's state and discarded the in-flight bytes instead of erroring. Now rejected with
  `Malformed`.
- **#1108 (RTMP-W6)**: an AMF3-encoded command (message type 17 — a leading format-marker byte,
  then an otherwise-ordinary AMF0 command body) got no reply at all; the server now decodes it
  exactly like an AMF0 command. Data-AMF3(15)/Shared-Object(16/19) messages (still
  out of scope to decode — see the crate's non-goals) now surface a
  `ServerEvent::Unsupported { message_type_id }` event instead of being silently dropped with no
  signal at all.
- **#1108 (RTMP-W7)**: `SetPeerBandwidth` (§5.4.5, limits OUR outbound bandwidth) was misapplied
  as the ack threshold (§5.4.4's `WindowAckSize` job — how often WE acknowledge inbound bytes),
  overwriting `ack_threshold` with an unrelated value and echoing it back as our own advertised
  window. Now tracked separately in `peer_bandwidth`; the client replies with its OWN configured
  window size, only when it actually changed from what it last advertised.
- **#1108 (RTMP-W8)**: the client never answered a User Control `PingRequest` (event 6 —
  FMS/Wowza liveness probe), so a server probing this way got no `PingResponse` and could drop
  the publisher. It now replies with `PingResponse`.
- **#1108 (RTMP-W10)**: `RtmpConnection::next_events` was not cancel-safe on its write half —
  `handle_data` had already consumed the input and advanced the session's state before
  `write_all(&reply)` (itself a cancellation point) confirmed the reply was sent, so a caller
  wrapping this in `tokio::time::timeout`/`select!` could lose part of the protocol reply while
  the session believed it had gone out. The reply is now queued in the `Framed` codec's write buffer
  (see Changed: `RtmpConnection` is a `Framed` over the sans-IO session) before any flush is
  attempted, so a cancelled flush leaves exactly the unsent remainder queued for the next call
  to retry.
- **#1108 (RTMP-W11)**: the C0/S0 version byte was parsed and discarded, so an RTMPE peer
  (version 6) or garbage was accepted here and only surfaced later as a confusing chunk-parse
  error. Both handshake sides now reject a version other than 3 with `Malformed`.
- `ChunkWriter::write` no longer silently truncates a 16 MiB+ (2^24) message body's 24-bit
  `message_length` field while still writing every payload byte, which misframed every later
  message on the chunk stream (#1129).
- AMF0 Object/ECMA-array key lengths and ECMA-array/strict-array/long-string counts are now
  range-checked instead of silently truncated (#1129).

### Added
- `AsyncRtmpClient` gains sans-IO `encode_video`/`encode_audio`/`encode_metadata`
  (returning the chunk-stream-framed message bytes without writing) and
  `write_frame` (writing one already-framed message under `RtmpTimeouts::write`),
  so a caller driving its own egress can frame and write separately.
  `send_video`/`send_audio`/`send_metadata` now delegate to the `encode_*` half.

- `io::AsyncRtmpClient` (feature `tokio`): the publish client adapter (`connect`, `from_stream`, `publish`, `send_audio` / `send_video` / `send_metadata`, `next_events`), bounded by `RtmpTimeouts`; `read_idle` spans the whole wait for a non-empty batch (empty chunks do not restart it). The client adapter reads inbound traffic only in `next_events`, so a send-only caller must also drive it.
- `target::RtmpTarget` / `RtmpUrlError`: `rtmp://host[:port]/app/stream-key[?query]` parsed with the `url` crate; `tcUrl` keeps IPv6 brackets and never carries userinfo, query or fragment.
- `DEFAULT_MAX_IN_PROGRESS_BYTES` (16 MiB) and `ServerConfig::max_in_progress_bytes` /
  `ClientConfig::max_in_progress_bytes`: the per-connection budget for bytes held across
  in-progress chunk streams (see Fixed, RTMP-W1).

### Changed (breaking)
- `RtmpConnection` is now `RtmpConnection<S = TcpStream>` (a `tokio_util::codec::Framed` over the sans-IO session) with `RtmpConnection::from_stream(stream, session, RtmpTimeouts)`; `AsyncRtmpServer` gains `with_timeouts`. New `io::RtmpTimeouts` (connect / handshake / read_idle / write; defaults 10 s / 10 s / 30 s / 10 s): a deadline expiry from `next_events` is `io::ErrorKind::TimedOut` and closes the connection. The `pending_write` field is removed; `next_events` stays cancel-safe through the framed write buffer (pinned by a cancellation test).
- `chunk::ChunkWriter::write` now returns `Result<Vec<u8>, RtmpError>` instead of `Vec<u8>`.
  `Error` gains a new `FieldOverflow` variant.
- **#1108 (RTMP-W1)**: `chunk::ChunkAssembler` gains a new `pub fn abort(&mut self, csid: u32)`,
  (additive).
- **#1108 (RTMP-W6)**: `server::ServerEvent` gains a new `Unsupported { message_type_id: u8 }`
  variant (additive; the enum is `#[non_exhaustive]`).
- `amf0::Command::to_body` now returns `Result<Vec<u8>, RtmpError>` instead of `Vec<u8>` (it
  panicked on an over-long AMF0 string; see Fixed).

## [0.6.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.5.0] - 2026-08-07

### Added
- `client` module — sans-IO RTMP 1.0 client publish session engine
  (`ClientSession`, `ClientHandshake`, `ClientConfig`, `ClientEvent`):
  `connect` → `createStream` → `publish` auto-advance,
  `send_audio()`/`send_video()`/`send_metadata()` for the Publishing state
  (issue #744).

## [0.4.0] - 2026-08-05

### Changed
- Requires `transmux` 0.23 (epoch-pure caret bump from ^0.21; `TrackSpec`
  is part of this crate's public ingest API).

## [0.3.0] - 2026-07-30

### Changed (Breaking)
- `LimitType`, `Fmt`, `MessageHeader` (`chunk`, `message`) now carry
  `#[non_exhaustive]` (issue #806's non_exhaustive drift-guard audit). A
  downstream `match` on any of these now needs a wildcard arm.

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).

## [0.2.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.1.0] - 2026-07-26

### Added
- `examples/capture_publish.rs` (feature `tokio`): a real-socket RTMP publish
  recorder driving `ServerSession` over a live TCP connection, used to
  capture `../fixtures/rtmp/obs-publish.bin` (a real `ffmpeg -f flv` publish).
- `tests/ingest_fixture.rs`: replays the captured fixture through
  `ServerSession::handle_data` (single-call and small-chunk reassembly) and
  feeds the emitted FLV to `transmux::FlvDemux`, asserting a decoded
  H.264+AAC `Media` — the real-fixture end-to-end ingest test.
- `serde` feature now actually derives `Serialize`/`Deserialize` on the owned
  public wire/event types (`ServerEvent`, `ServerConfig`, `Amf0Value`,
  `Command`), with a round-trip test gated on the feature.
- `ServerConfig::with_expected_stream_key`/`with_chunk_size`/
  `with_window_ack_size`/`with_peer_bandwidth` builder methods, needed now
  that `ServerConfig` is `#[non_exhaustive]`.

### Fixed
- **Remote excessive-allocation DoS**: `ChunkAssembler` no longer
  `Vec::with_capacity`s an inbound `message_length` (a fully
  attacker-controlled 24-bit wire field, up to ~16 MiB) before a single
  payload byte has arrived for it — the buffer instead grows incrementally
  as real chunk payload shows up. Added `MAX_MESSAGE_LEN` (8 MiB): a
  Type 0/1 header declaring a larger `message_length` is rejected before
  any buffer is allocated. Added `MAX_CSIDS` (64): a flood of chunks opening
  more than this many distinct, previously-unseen chunk stream ids is
  rejected rather than growing the per-csid state map without bound.
- `ServerSession::handle_data` now dispatches each reassembled message as
  soon as it is parsed, instead of collecting a whole `ChunkAssembler::push`
  batch before dispatching any of them. A client Set Chunk Size (§5.4.1)
  arriving in the same `handle_data` call as chunks already framed at the
  new size — exactly what a real `ffmpeg` publisher does — was previously
  misparsed, since the old chunk size stayed in effect for the rest of that
  batch. Caught by the real `ffmpeg` capture fixture above.
- `ChunkAssembler` gained crate-internal `feed`/`next_message` (incremental,
  one-message-at-a-time parsing) alongside the existing `push`, which
  `ServerSession` now uses for this reason.
- `ChunkAssembler`/`ChunkWriter::set_chunk_size` now also cap the negotiated
  chunk size at `MAX_CHUNK_SIZE` (16 MiB), in addition to the existing
  floor-of-1.
- `Amf0Value`, `ProtocolControl`, and `UserControl` are now `#[non_exhaustive]`
  (each models a documented subset of its spec catalogue).
- `read_utf8_short`/`read_utf8_long` (AMF0 String/Long String length
  prefixes) now use `checked_add` instead of a bare `+` when computing the
  total consumed length, guarding against `usize` overflow on 32-bit
  targets.
- `ServerSession`'s `next_stream_id` counter now uses `saturating_add`
  instead of a bare `+= 1`.
