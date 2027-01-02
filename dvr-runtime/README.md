# dvr-runtime

[![crates.io](https://img.shields.io/crates/v/dvr-runtime.svg)](https://crates.io/crates/dvr-runtime)
[![docs.rs](https://img.shields.io/docsrs/dvr-runtime)](https://docs.rs/dvr-runtime)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Records a live stream to disk as HLS playlists plus one media file per period, and plans catch-up reads from that archive. The core decides what to write and does no I/O; the `fs` feature adds a blocking `std::fs` recorder.

```toml
[dependencies]
dvr-runtime = { version = "0.4", features = ["fs"] }
broadcast-core = "0.1"
broadcast-hls = "0.11"
media-plane = "0.17"
bytes = "1"
```

## Quick start

Record three TS segments into one period with an in-memory store, close it, and read the playlist back:

```rust
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::read::parse_period_playlist;
use dvr_runtime::writer::{PlanOutcome, Step, StoreOp};
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveWriter, PeriodNum, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentCursorItem, SegmentEntry};

let config = ArchiveConfig::for_profile(broadcast_core::Profile::Headend, ArchiveContainer::Ts, Duration::from_secs(2))
    .with_retention(RetentionLimits::unlimited().with_periods(NonZeroUsize::new(8).unwrap()))
    .with_period_duration(Some(Duration::from_secs(3600)));
let mut writer = ArchiveWriter::new(config).unwrap();
let mut playlist = String::new();
let mut media = Vec::new();
let mut run = |writer: &mut ArchiveWriter, step: Step| {
    let Step::Execute(plan) = step else { return };
    for op in &plan.ops {
        match op {
            StoreOp::CreatePlaylist { text, .. } | StoreOp::AppendPlaylist { text, .. } => {
                playlist.push_str(text)
            }
            StoreOp::AppendData { bytes, .. } => media.extend_from_slice(bytes),
            _ => {}
        }
    }
    writer.complete(plan.id, PlanOutcome::Done).unwrap();
};

for seq in 1..=3u32 {
    let now = Instant::from_nanos(u64::from(seq) * 2_000_000_000);
    let segment = SegmentEntry::new(
        Bytes::from(vec![0x47; 188]),
        SegmentSeq::new(seq),
        Duration::from_secs(2),
        now,
        false,
    );
    let step = writer.on_item(now, None, &SegmentCursorItem::Segment(segment)).unwrap();
    run(&mut writer, step);
}
let step = writer.on_close().unwrap();
run(&mut writer, step);

let limits = broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Server);
let period =
    parse_period_playlist(PeriodNum::new(0), ArchiveContainer::Ts, playlist.as_bytes(), &limits)
        .unwrap();
assert_eq!(period.segments.len(), 3);
assert!(period.closed);
assert_eq!(media.len(), 3 * 188);
```

With the `fs` feature the host loop is `FsRecorder::poll(now, now_wall)`, which builds and executes each plan on `std::fs`.

## What it does

- Defines the on-disk format: one directory per archive, one period per media file (`pN.m4s` or `pN.ts`), indexed by an HLS Media Playlist (`pN.m3u8`) with two vendor tags and a programme `EXT-X-DATERANGE`. [Format][format]
- `ArchiveWriter` turns each input into an ordered `Plan` of `StoreOp`s that commits only on `complete(Done)`, and rolls a period on a first segment, sequence gap, target duration, byte budget, playlist size, init change, period duration and programme transition. [Writer][writer]
- `read` parses a period, merges the archive with the live tail, cuts the DVR window and checks byte ranges; `recover` rescans an fMP4 period after a lost playlist. [Reader][reader]
- With `fs`: `FsRecorder`, `RecorderSlot` (directory lock, retry, handover, final flush), `enforce_retention` and `FsArchive` (cached reads). [The fs adapter][fs]
- Every playlist line is produced and read by `broadcast-hls`; this crate never assembles tag text by hand.

## What it does not do

- The core does no I/O, no async and no clock reads: every instant is an argument. (`FsArchive` compares a directory's modification time with the system clock.)
- No tokio, tracing, metrics, serde or JSON.
- It chooses no limit or retry count; the caller supplies them (`ArchiveConfig::for_profile` is a preset).
- A period it cannot read is a typed error, never an empty archive.

## Standards

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| RFC 8216 and `draft-pantos-hls-rfc8216bis` (the vendored editions) | The archive's period index is an HLS Media Playlist (`EVENT` type, one byte-range segment per record, closed with `ENDLIST`) with a private marker tag and timing tag; catch-up playlists over the archive (sections 4.1, 4.2, 4.4.4, 4.4.5, 6.3.1) | both | every tag the archive does not use (playlist syntax comes from `broadcast-hls`) |
| ETSI EN 300 468 (edition as used by `dvb-si`), section 5.2.4 | Programme boundaries from EIT present/following of one configured service (`ProgrammeService`), decoded by `dvb-si`; a programme change starts a new period | read | EIT schedule and other-TS tables are not used |

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `fs` | no | `FsRecorder`, `RecorderSlot`, `enforce_retention`, `FsArchive` (blocking) | yes |

The crate itself is `std`.

## Examples

```text
cargo run -p dvr-runtime --example plan_in_memory
cargo run -p dvr-runtime --example record_ts_file --all-features -- fixtures/ts/h264-aac.ts
cargo run -p dvr-runtime --example list_programmes --all-features -- fixtures/ts/tnt-5w-12732v-isi6-10s.ts
```

## Related crates

Depends on `broadcast-hls`, `media-plane`, `broadcast-core`, `dvb-si` and `mpeg-ts`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0.

## Licence

MIT OR Apache-2.0, at your option.

[format]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FORMAT.md
[fs]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/FS.md
[reader]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/READER.md
[writer]: https://github.com/fishloa/rust-broadcast/blob/main/dvr-runtime/docs/WRITER.md
