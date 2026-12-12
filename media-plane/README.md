# media-plane

[![Crates.io](https://img.shields.io/crates/v/media-plane.svg)](https://crates.io/crates/media-plane)
[![docs.rs](https://img.shields.io/docsrs/media-plane)](https://docs.rs/media-plane)

The ingress and egress spine of a live media origin. Protocol adapters dial or listen for sources, pass bytes through `ByteStage` work, and feed an `IngestSession`; demuxed samples, segments and timed events land in a per-program `Trunk` that egress consumers read through bounded cursors. It sits on `broadcast-core` and, under `std`, `transmux`, `timed-metadata` and `broadcast-hls`; `multimux` and `hls-runtime` build on it. It opens no sockets and muxes no containers.

## Quickstart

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

## Modules

Byte layer (`no_std` + `alloc`): `byte_merge`, `byte_stage`, `byte_tap`, `ids`.
Ingress (`std`): `ingress`, `ts_session`, `file_source`, `file_stream`.
Shared state (`std`): `trunk`, `publish_queue`, `retention`.
Egress and segmentation (`std`): `egress`, `push_session`, `segmenter`.

## Features

`std` (default) enables the trunk and everything above the byte layer; `test-support` supplies TS transport test builders; `serde` derives `Deserialize` for `TsHlsIdrFallback`.

## Spec citations

Architecture crate, no wire fields of its own. Stored timestamps use the ISO/IEC 13818-1 90 kHz time base, teletext pages follow ETSI EN 300 468 §6.2.43, and event values come from `timed-metadata`.

Full implementation coverage, damage semantics, design notes and MSRV/licence details: [docs/COVERAGE.md](docs/COVERAGE.md).
