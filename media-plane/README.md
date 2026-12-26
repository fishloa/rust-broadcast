# media-plane

[![crates.io](https://img.shields.io/crates/v/media-plane.svg)](https://crates.io/crates/media-plane)
[![docs.rs](https://img.shields.io/docsrs/media-plane)](https://docs.rs/media-plane)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

The hub of a live media origin: sources are read into a per-program `Trunk` (samples, segments, timed events), and any number of readers consume it through bounded cursors.

```toml
[dependencies]
media-plane = "0.16"
broadcast-core = "0.1"
bytes = "1"
```

## Quick start

Merge two byte sources into one bounded stream, then poll the messages in arrival order:

```rust
use broadcast_core::stage::Instant;
use bytes::Bytes;
use media_plane::{ByteMerge, MergePolicy, SourceId};

let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 64).unwrap();
merge.feed(SourceId::new(0), Bytes::from_static(b"ts-packet"), Instant::ZERO).unwrap();
merge.feed(SourceId::new(1), Bytes::from_static(b"next-packet"), Instant::ZERO).unwrap();
assert_eq!(&merge.poll().unwrap().0[..], b"ts-packet");
assert_eq!(&merge.poll().unwrap().0[..], b"next-packet");
```

## What it does

- Defines the four-layer shape every protocol adapter plugs into: `Dialer` or `Listener`, then `ByteStage`s, then an `IngestSession` that demuxes, then a `TrunkWriter` into the `Trunk`.
- A `Trunk` is bounded everywhere: its rings evict the oldest entry rather than block the writer, and a slow reader is told in-band (`Lagged`), never silently dropped. Writer cost grows with the number of cursors, one per distinct consumer.
- Three egress shapes: `ServedEgress` (with `EgressResponse::Await` for blocking reload), `PushEgress` and `SegmentEgress`; tiered retention with DVR pinning.
- `ProgramSegmenter` cuts a programme into LL-HLS or TS-HLS parts and segments.
- `ByteMerge` reduces several byte sources to one, including ST 2022-7 hitless merging.
- Bounded file inputs for TS, FLV, MP4, PS and Matroska (`StreamingFileSession`).

## How do I...

- Observe raw bytes without blocking a source? `ByteTap`, `TapPoint`, `examples/byte_merge_observer.rs`.
- Reduce several byte inputs to one stream? `ByteMerge`, `MergePolicy`, `examples/byte_merge_observer.rs`.
- Merge two redundant ST 2022-7 RTP paths without a switch-over gap? `MergePolicy::Hitless2022_7`, `ByteMerge::take_damage`, `st2022::seamless`.
- Drive a protocol session into a trunk? `IngestDriver`, `ListenDriver`, `AdmittedDriver`, `IngestSession`, `examples/listen_admitted.rs`.
- Publish and read samples and segments? `Trunk`, `TrunkWriter`, `SegmentCursor`, `SampleCursor`, `examples/segment_egress_retention.rs`.
- Cut a programme into parts and segments? `ProgramSegmenter`, `examples/program_segmenter.rs`.
- Serve a request from a trunk? `ServedEgress`, `SegmentEgress`, `examples/segment_egress_retention.rs`.
- Read a bounded file input? `StreamingFileSession`, `FileInput`, `examples/file_stream_playout.rs`.
- Reclaim old segments into storage? `RetentionDriver`, `SegmentSink`, `examples/segment_egress_retention.rs`.

Layers, damage semantics and design notes: [docs/COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/media-plane/docs/COVERAGE.md).

## What it does not do

- It opens no sockets and speaks no wire protocol; `rtsp-runtime`, `rtmp-runtime`, `srt-runtime` and `multimux` supply the `IngestSession` implementors.
- It muxes no containers; that is `transmux`.
- Only the byte layer (`byte_stage`, `byte_tap`, `byte_merge`, `ids`) is `no_std`. `Trunk` and everything above it need `std`.
- It chooses no limit: capacities and timeouts come from the caller (`TrunkLimits::for_profile` is a preset).

## Standards

Architecture crate with no wire format of its own; the table is the standards it touches (the detail is in [docs/COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/media-plane/docs/COVERAGE.md)).

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ISO/IEC 13818-1 (edition not recorded) | The 90 kHz time base of the event log, with 33-bit PTS wrap-unroll through `timed-metadata` | convert | no container parsing (`transmux`) |
| ANSI/SCTE 35, DASH `emsg`, HLS `EXT-X-DATERANGE` | Timed events stored as `timed_metadata::TimedEvent`, anchored by media time or segment, never given an invented time | both | the conversions are `timed-metadata`'s |
| SMPTE ST 2022-7:2019 | `MergePolicy::Hitless2022_7` hands each message to `st2022`'s `SeamlessMerger`; `ByteMerge::take_damage` reports lost packets | merge | the merging is `st2022`'s; this crate maps sources to paths and bounds the queue |

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | `Trunk`, ingress, egress, retention, segmenter and their dependencies | yes |
| `test-support` | no | `ts_session::test_support` builders for a host's tests; implies `std` | implies `std` |
| `serde` | no | Nothing: a no-op kept for compatibility | no |

## Related crates

Depends on `broadcast-core`, `transmux`, `timed-metadata`, `broadcast-hls` and `st2022`. Used by `hls-runtime`, `multimux`, `smooth-runtime` (its `server` flag) and `compliance-probe`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. The byte layer is in the CI bare-metal (`no_std`) build list.

## Licence

MIT OR Apache-2.0, at your option.
