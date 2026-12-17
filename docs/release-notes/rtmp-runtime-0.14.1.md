# rtmp-runtime 0.14.1

_Released 2026-12-17._

This release implements **Enhanced RTMP v2** (Veovera E-RTMP, v2-2026-11-22-r2, #4534): the `ExVideoTagHeader`/`ExAudioTagHeader` bodies with FourCC codecs, every packet type, `ModEx` with nanosecond timestamp offsets, all three multitrack forms and `colorInfo`; capability negotiation in `connect` (`ertmp::EnhancedCaps`, with `check_publish`/`select_publish` deciding what a server offered); reconnect requests; and publishing FourCC codecs and further tracks as `OneTrack` multitrack messages. Chunk reassembly of a burst of small messages is about 175 times faster. Two new fuzz targets cover the server past the handshake and the E-RTMP tags.

`SoundFormat` 9 is now `SoundFormat::ExHeader` rather than `Reserved(9)`, which a caller matching on it sees as a change.

## Changes in detail

### Added

- New fuzz target `sec_rtmp_server_post_hs` drives `ServerSession` past a valid handshake into `connect`/`createStream`/`publish` before feeding arbitrary chunk bytes, with the `dict.rtmp` command dictionary and a shared entry point used by the crate regression test (#4944).

- Enhanced RTMP v2 (Veovera E-RTMP, release v2-2026-11-22-r2, #4534): `flv::ExVideoTag` and `flv::ExAudioTag` parse and serialize the `ExVideoTagHeader`/`ExAudioTagHeader` bodies (FourCC codecs, every packet type, `ModEx` with `TimestampOffsetNano`, `OneTrack`/`ManyTracks`/`ManyTracksManyCodecs` multitrack, command frames, `MultichannelConfig`), and `flv::VideoTag`/`flv::AudioTag` choose between the legacy and the enhanced layout (an empty audio message is `AudioTag::Silence`). `flv::ColorInfo` reads the `colorInfo` metadata frame. `ertmp::EnhancedCaps` reads and writes the `connect` capability properties; the client states them through `RtmpClientConfig::with_enhanced` and reads the server's with `ClientSession::server_caps`, the server reads the client's with `ServerSession::peer_caps` and states its own with `RtmpServerConfig::with_enhanced`. `ServerSession::reconnect_request` sends `NetConnection.Connect.ReconnectRequest` and the client reports `ClientEvent::ReconnectRequest`. `PublishTrack::EnhancedVideo`/`EnhancedAudio` open a publish of a FourCC codec, and `onMetaData` states its FourCC codec id. New fuzz target `rtmp_ertmp_tags`.

### Changed

- `SoundFormat` 9 is `SoundFormat::ExHeader` (E-RTMP), no longer `Reserved(9)`.
- A further track of a media type opens as an E-RTMP `OneTrack` multitrack message (`publish_open`, `track_ids`; a legacy AVC/AAC track uses `avc1`/`mp4a`) and `onMetaData` describes it in `videoTrackIdInfoMap`/`audioTrackIdInfoMap`. `PublishTrack::Mp3` is the legacy MP3 track. `EnhancedCaps::check_publish` (with `NotOffered`) tells whether a server's `_result` offered what a publish sends, and `EnhancedCaps::select_publish` (a `PublishSelection`) keeps the tracks it offered and names each dropped one (a server that states nothing is legacy only); `AsyncRtmpClient::server_caps` exposes it. A FourCC info map's wildcard adds to a codec's own flags (the specification's example). The E-RTMP serializers refuse a reserved or unknown spelling of a listed value, so a written message parses back equal. `ColorInfo::to_values` writes `colorInfo`, and `publish_open_with_color` sends a video track's `colorInfo` metadata frame before its first frame. A reconnect request needs `level` `status`.

- Chunk reassembly defers dropping the consumed input prefix until it is more than half the pending buffer or more input is fed, making a 1 MiB burst of 128-byte messages about 175x faster (283.58 ms to 1.62 ms) with identical messages, damage and byte accounting.

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `rtmp-runtime-v0.14.1`.
