# rtmp-runtime

[![crates.io](https://img.shields.io/crates/v/rtmp-runtime.svg)](https://crates.io/crates/rtmp-runtime)
[![docs.rs](https://img.shields.io/docsrs/rtmp-runtime)](https://docs.rs/rtmp-runtime)

Sans-IO RTMP 1.0 publish engine, both ends: an ingest server that receives a live push from OBS or ffmpeg, and a publish client that pushes to a remote RTMP server. An optional `tokio` adapter provides sockets.

The [crate-root guide](https://docs.rs/rtmp-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

## Engines on the engine contract

The engines to start with are `engine::Client` and `engine::Server`: they implement
`broadcast_net::connection::Connection` (the contract of `docs/ENGINES.md`). A command
(`send_video`, `reconnect_request`, ...) takes the clock last, queues its bytes for `poll` and
returns `engine::EngineError` only for a mistake of the caller; what the peer does is
`engine::ClientEvent::Disconnected(engine::Disconnect)` (the server's `engine::ServerEvent`
likewise), the last event, then `Action::Close`. A client sees only `ClientEvent` (the session's
events as `ClientEvent::Session(..)`) and a server only `ServerEvent`. Timers come from the
caller as `engine::Timings` (`for_profile`, `with_*`), the queued bytes are bounded by
`engine::Bounds`, and a command over it is `EngineError::QueueFull`, checked before the session
is asked to encode anything. The handshake and read-idle timers were `Timeouts::handshake` and
`Timeouts::read_idle` of the async adapter.

Also there, unchanged: `client::ClientSession` and `server::ServerSession`, the present sessions
that return `(bytes, events)` from `handle_data`; the engines own one of these and drive it, so no
protocol logic is written twice. `io::AsyncRtmpServer` and `io::AsyncRtmpClient` (feature `tokio`)
still drive those sessions over sockets.

## What it does / what it does not

**Does:** own the RTMP wire layer for both publishing and playing, and the FLV tag-body syntax an RTMP media message carries (`flv::VideoTagHeader`, `flv::AudioTagHeader` and their AVC/AAC packet headers, the signed `CompositionTime`, and the `onMetaData` script body), the Enhanced RTMP v2 bodies (`flv::VideoTag`/`flv::AudioTag` choose between the legacy layout and `flv::ExVideoTag`/`flv::ExAudioTag`: FourCC codecs HEVC, AV1, VP9, VP8, AVC, VVC, Opus, FLAC, AC-3, E-AC-3, MP3 and AAC, every packet type, `ModEx` with `TimestampOffsetNano`, the three multitrack forms, command frames, `MultichannelConfig` and `colorInfo`), plus `flv::publish_open`, the ordered messages a publisher sends before its first frame (`PublishTrack::EnhancedVideo`/`EnhancedAudio` for the FourCC codecs). The E-RTMP `connect` capabilities (`ertmp::EnhancedCaps`: `fourCcList`, `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`) are stated by either side and read from the other (`ServerSession::peer_caps`, `ClientSession::server_caps`), and a server can ask a client to reconnect (`ServerSession::reconnect_request`, `ClientEvent::ReconnectRequest`). That is the handshake, chunk-stream assembly and writing, protocol control messages, AMF0 commands, and the `connect`, `createStream`, `publish` flow on the server/publish side, plus a sans-IO client in `ClientMode::Play` that runs `connect` -> `createStream` -> `SetBufferLength` + `play` and reports `ClientEvent::Playing`, `ClientEvent::Media { flv }` (FLV tags, first chunk prefixed with the FLV file header), `ClientEvent::StreamEnded` and `ClientEvent::Error`. The server hands the received audio, video and data back as **FLV bytes** (feed them to `transmux`'s FLV demuxer); the client play mode hands the same FLV bytes back through `ClientEvent::Media`.

**Does not:** run the complex (HMAC) handshake, support RTMPE/RTMPS, or implement AMF3 beyond decoding AMF3-encoded command messages. RTMPS and the complex handshake are defined by neither Adobe RTMP 1.0 nor Enhanced RTMP v2, so they stay out until two agreeing sources and a real capture ground them; E-RTMP makes AMF3 optional ("Enabling AMF3 in RTMP/FLV"), so the AMF0 path carries every E-RTMP property and metadata frame. There are no sockets in the core: you feed bytes in and write the returned bytes out.

Typical users: a live-ingest origin (`multimux`'s RTMP input and push output), test publishers, capture tooling.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| Adobe RTMP 1.0 (Dec 2012) | Simple handshake (§5.2), chunk stream with all four header forms, 1/2/3-byte chunk stream ids and extended timestamps (§5.3), protocol control messages (§5.4), message format and message types (§6, §7.1), publish and play command flows (§7.2); a server session that accepts publishers and a client session that plays | client and server | The complex (HMAC) handshake; shared object messages (types 16 and 19); Data-AMF3 messages (15); RTMPE and RTMPS (neither is in the text). Unverified field by field: the text uses its own section numbering in the transcription |
| Adobe AMF0 (the `[AMF0]` text is not held separately) | Number, Boolean, String, Long String, Object, ECMA Array, Strict Array, Date, Null, Undefined; commands (name, transaction id, arguments); AMF3-encoded commands (type 17) are decoded like AMF0 | both | The markers movieclip, reference, unsupported, recordset, XML document, typed object and the AMF3 switch are refused with a typed error |
| Adobe FLV file format v10.1, Annex E | File header, tag framing and `PreviousTagSize`; the video tag header and AVC packet header, the audio tag header and AAC packet header, composition time, the `onMetaData` script body | both | The bytes of the media inside a tag are the caller's; demux with `transmux` |
| Veovera Enhanced RTMP v2 (2026-11-22 r2) | Extended video and audio tag headers with FourCC codecs (HEVC, AV1, VP9, VP8, AVC, VVC, Opus, FLAC, AC-3, E-AC-3, MP3, AAC), every packet type, `ModEx`, multitrack, command frames, multichannel configuration, `colorInfo`, the `connect` capabilities, the reconnect request. Every tag of the spec authors' E-FLV lab files and ffmpeg 8.1.2 HEVC, VP9, AV1 and Opus output round-trips byte for byte; live interop with ffmpeg and mediamtx | both | AMF3 is optional in the text and is only decoded in commands |

By design: sockets are the caller's; bytes go in and come out.

Verified against a real ffmpeg publish capture (`../fixtures/rtmp/obs-publish.bin`, provenance in `../fixtures/rtmp/PROVENANCE.md`), replayed whole and in small chunks, and decoded by `transmux` into an H.264 plus AAC `Media`.

## Features

| Feature | Default | Description |
|---|---|---|
| `serde` | no | `Serialize` on `ServerEvent` and `RtmpServerConfig` (write-only); `Serialize`/`Deserialize` on `Amf0Value`, `Command`, limits and FLV wire types. |
| `tokio` | no | `io::AsyncRtmpServer`, `RtmpConnection`, `io::AsyncRtmpClient`, `io::Timeouts` and `target::RtmpTarget` (`rtmp://host[:port]/app/key`, parsed with `url`). |
| `target` | no | `target::RtmpTarget` and the `rtmp[s]://` URL grammar without sockets. Implied by `tokio`. |

The sans-IO core is `no_std` + `alloc`; `tokio` or `target` brings in `std`. There is no async runtime in the core; it has `#![forbid(unsafe_code)]`.

## Quick start

Replay the real ffmpeg capture through the server session:

Every bound is yours: the crate supplies no limit, so a session is built from the numbers you
pass.

```rust
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::chunk::ChunkLimits;
use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerLimits, ServerSession};
use std::io::Read;

let limits = ServerLimits::for_profile(broadcast_core::Profile::Server)
    .with_chunk(ChunkLimits::for_profile(broadcast_core::Profile::Server)
        .with_max_chunk_size(1 << 20)
        .with_max_message_len(1 << 20)
        .with_max_csids(64)
        .with_max_in_progress_bytes(1 << 22))
    .with_amf0(Amf0Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_depth(16)
        .with_max_values(1024))
    .with_max_command_len(16 * 1024)
    .with_max_failed_publish_attempts(3);
let mut capture = std::fs::File::open("../fixtures/rtmp/obs-publish.bin").unwrap();
let mut session = ServerSession::new(RtmpServerConfig::for_profile(broadcast_core::Profile::Server).with_limits(limits).with_chunk_size(4096).with_window_ack_size(2_500_000).with_peer_bandwidth(2_500_000));
let mut flv = Vec::new();
let mut published = false;
// Replayed in 1400-byte reads, as a socket would deliver it.
let mut chunk = [0u8; 1400];
loop {
    let read = capture.read(&mut chunk).unwrap();
    if read == 0 {
        break;
    }
    let (_reply, events) = session.handle_data(&chunk[..read]).unwrap();
    for ev in events {
        match ev {
            ServerEvent::Connected { app } => assert_eq!(app, "live"),
            ServerEvent::Publish { stream_key, .. } => {
                assert_eq!(stream_key, "testkey");
                published = true;
            }
            ServerEvent::Media { flv: bytes } => flv.extend_from_slice(&bytes),
            _ => {}
        }
    }
}
assert!(published && flv.starts_with(b"FLV"));
```

Or connect the two roles in memory (a publisher and an ingest server, no socket):

```rust
use std::time::Duration;

use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::chunk::ChunkLimits;
use rtmp_runtime::client::{ClientEvent, ClientLimits, ClientSession, RtmpClientConfig};
use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerLimits, ServerSession};

let chunk = ChunkLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_chunk_size(1 << 20)
    .with_max_message_len(1 << 20)
    .with_max_csids(64)
    .with_max_in_progress_bytes(1 << 22);
let amf0 = Amf0Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_depth(16)
    .with_max_values(1024);
let mut config = RtmpClientConfig::for_profile(broadcast_core::Profile::Server).with_limits(ClientLimits::for_profile(broadcast_core::Profile::Server) .with_chunk(chunk) .with_amf0(amf0)).with_chunk_size(4096).with_window_ack_size(2_500_000).with_play_buffer(Duration::from_secs(3));
config.app = "live".into();
config.stream_key = "key".into();
let mut client = ClientSession::new(config);
let server_limits = ServerLimits::for_profile(broadcast_core::Profile::Server)
    .with_chunk(chunk)
    .with_amf0(amf0)
    .with_max_command_len(16 * 1024)
    .with_max_failed_publish_attempts(3);
let mut server = ServerSession::new(RtmpServerConfig::for_profile(broadcast_core::Profile::Server).with_limits(server_limits).with_chunk_size(4096).with_window_ack_size(2_500_000).with_peer_bandwidth(2_500_000));

let mut to_server = client.start();
let (mut publishing, mut accepted) = (false, false);
for _ in 0..32 {
    let (to_client, sevents) = server.handle_data(&to_server).unwrap();
    accepted |= sevents.iter().any(|e| matches!(e, ServerEvent::Publish { .. }));
    let (next, cevents) = client.handle_data(&to_client).unwrap();
    publishing |= cevents.iter().any(|e| matches!(e, ClientEvent::Publishing));
    to_server = next;
    if publishing && accepted && to_server.is_empty() { break; }
}
assert!(client.is_publishing() && accepted);
```

With the `tokio` feature, `io::AsyncRtmpServer` binds a listener and drives one `ServerSession` per connection, and `io::AsyncRtmpClient` publishes to an `RtmpTarget` URL. See the `ingest_to_flv`, `publish_loopback`, `parse_target` and `capture_publish` examples.

## What is implemented

- **Handshake** (`handshake`): C0/S0, C1/S1, C2/S2, simple form (interoperates with ffmpeg and OBS).
- **Chunk stream** (`chunk`): all four `fmt` header forms, extended timestamps, incremental `ChunkAssembler` (header inheritance, `SetChunkSize`, partial input), `ChunkWriter`.
- **Messages** (`message`): protocol control (SetChunkSize, Abort, Acknowledgement, WindowAckSize, SetPeerBandwidth), User Control events, the message type catalogue.
- **AMF0** (`amf0`): `Amf0Value` and `Command` encode and decode.
- **`server::ServerSession`**: `connect`, `createStream`, `publish`, plus the OBS extras `releaseStream` and `FCPublish`; replies `_result`, StreamBegin and `onStatus`; acknowledgement accounting; optional `expected_stream_key` gate. Events: `Connected`, `Publish`, `Media`, `Eof`, `Unsupported`.
- **`client::ClientSession`**: client handshake and the auto-advancing publish flow, then `send_audio`, `send_video`, `send_metadata`.
- **Security defaults:** `RtmpServerConfig::expected_stream_key = None` admits any publisher, so a server reachable from untrusted networks must set a key (compared in constant time). `Debug` never prints the stream key. In-progress message size is capped by the `max_in_progress_bytes` you pass in `ChunkLimits`; the crate chooses no limit.

## Damage reports

A session never loses content silently: `ServerEvent::Damage` (ingest) and
`ClientEvent::Damage` (publish/play) carry the one report, in wire order with
the events around it, and the session's `damage_policy` decides whether a report
also ends it (`RtmpError::Damage`).

Reported: a message an interrupting header or an `Abort` discarded, a message
whose declared length exceeds what the session will buffer (consumed without
being held, never a connection-ending error), media on a stream id the session
never opened or before `publish`, a message type, user control event or command
this engine does not decode, an AMF0 ECMA-Array whose declared count disagrees
with its contents, an aggregate sub-message whose framing does not hold (the
good ones before it are delivered), and input that ends inside a message. The
tolerant FLV reader's `ResyncWalk::damage` reports the spans it jumped and the
tail it lost.

What stays an error: a chunk stream that cannot be framed at all, a chunk size
outside the protocol's range, an unsupported handshake, and the unparsed-input
backstop.

## Design notes

Bytes-in, (bytes-out, events) engine with partial-input buffering, so it runs on any transport. Wire structures implement symmetric `Parse`/`Serialize`; a chunk `message length` over 24 bits is rejected (`FieldOverflow`) instead of truncated. `RtmpError` is `#[non_exhaustive]`.

## Related crates

Depends on `broadcast-core`, `broadcast-common` and `broadcast-net`; `transmux` (a dev-dependency here) demuxes the FLV the server emits. `multimux` builds its RTMP input and push on this crate; `rtsp-runtime` is the sibling sans-IO client and server engine.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
