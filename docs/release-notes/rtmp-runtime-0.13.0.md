# rtmp-runtime 0.13.0

_Released 2026-12-04._

This release follows `rtmp-runtime` 0.12.0 and is breaking. FLV tag syntax now lives here, chunk and AMF0 bounds are caller-supplied, and malformed but usable input is reported as damage instead of ending the session. RTMP timestamps wrap at 32 bits as the specification requires. Upgrade for the new damage path and FLV ownership; plan a constructor change for every session and assembler.

## Highlights

- **FLV syntax and publish planning.** `flv` now owns `VideoTagHeader`, `AudioTagHeader`, `OnMetadata` and the script body; `flv::publish_open` plans the messages a publisher sends between `publish` and its first frame, and `flv::PublishTarget::parse` splits an `rtmp://host/app/stream-key` URL.
- **Damage instead of disconnects.** A mid-message header, over-length or over-budget message, malformed aggregate sub-message and discarded in-progress payload are reported rather than terminating a still-framable connection.
- **Incremental FLV resync.** `flv::resync_decision(input, at_eof)` answers `Tag`, `Need(n)` or `Skip(n)` from the bytes at the front of a streaming buffer, so a demuxer holds at most one candidate tag.
- **32-bit timestamps.** Chunk timestamps and deltas wrap at 32 bits, with `Timestamp::wrapping_add` and `ids::TIMESTAMP_SPACE` carrying the circle through `broadcast_common::modular::Unwrapper`.

```rust
use rtmp_runtime::chunk::{ChunkAssembler, ChunkLimits};

let limits = ChunkLimits { max_chunk_size, max_message_len, max_csids, max_in_progress_bytes };
let assembler = ChunkAssembler::new(limits);
let _damage = assembler.take_damage();
```

## Breaking changes and migration

**Caller-supplied bounds (#4386, audit 25).** `ChunkAssembler::new(ChunkLimits)` replaces `new()`/`with_limits`/`Default`, and `ChunkLimits` gains `max_chunk_size` adopted through `ChunkAssembler::adopt_peer_chunk_size`. `RtmpServerConfig::new(ServerLimits, chunk_size, window_ack_size, peer_bandwidth)` and `RtmpClientConfig::new(ClientLimits, chunk_size, window_ack_size, play_buffer)` replace `Default`; `ServerLimits` carries `max_command_len` and `max_failed_publish_attempts`. The tokio adapter's configs take the session config and `Timeouts`. Every `MAX_*`, `DEFAULT_*` and `with_max_in_progress_bytes` is gone, replaced by `limits` and `with_limits` (#4707).

**ParseWith and metadata (#4707).** `Amf0Value` and `Command` implement `broadcast_core::ParseWith` over `&Amf0Limits`: call `Amf0Value::parse_with(bytes, &limits)` and `Command::parse_with(payload, &limits)`. `Parse for Amf0Value`, `Parse for OnMetadata` and `amf0_parse_values` are gone. `OnMetadata::new` and `OnMetadata::with_session` take `&[PublishTrack]`; `OnMetadataTrack` is deleted. `amf0_parse_values_with` and the `*_with_diagnostics` forms return `(values, Vec<Damage>)`, and an AMF0 Date with a non-zero time zone is kept as `Amf0Value::ZonedDate` and written back as read. `flv::ResyncWalk` gains `bad_previous_tag_sizes`, and `FlvTag::parse_tolerant` is the tolerant form. `AudioTagHeader::first_byte` returns `Result<u8, RtmpError>`.

**Shared contract and errors.** `Parse`, `Serialize`, `stage::Instant` (nanoseconds), damage and error kinds follow `broadcast-core` 0.1. Serialisers use `wire::Writer`, so `OutputBufferTooSmall.what` names the field, and a field wider than its nibble or bits is `FieldOverflow` instead of being masked. `ServerEvent` derives only `Serialize`; its `Damage` cause is write-only. Runtime modules come from `broadcast-net`, `broadcast-common` is back for `modular` only, and struct-like error variants need `..` in a pattern.

## Fixed

- **Timestamps (#4707):** a Type 0 chunk at or above 2^31 followed by Type 3 no longer ends the session with `FieldOverflow`.
- **Memory (#4707):** an aborted or discarded message returns its payload allocation; `ChunkAssembler::retained_payload_bytes` reports what is held, and an over-limit message is dropped as chunks arrive.
- **FLV and AMF0 (#4707):** the tolerant walk keeps a tag with a wrong `PreviousTagSize` and reports it; an aggregate delivers only audio, video and data sub-messages; `resync_decision` consumes a damaged tail at end of input.
- **Serialisation (#4624, #4463, #4464):** `VideoTagHeader::to_bytes` no longer skips serialisation in release builds, `CompositionTime` stays in signed 24-bit range, and `OnMetadata` re-serialises its retained body and writes `filesize` as a Number.
- **Publisher metadata (#4477):** `@setDataFrame`/`onMetaData` properties are one ECMA array, matching `fixtures/rtmp/obs-publish.bin`.

## Full changelog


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

---

Published from tag `rtmp-runtime-v0.13.0`.
