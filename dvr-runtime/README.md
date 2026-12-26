# dvr-runtime

[![crates.io](https://img.shields.io/crates/v/dvr-runtime.svg)](https://crates.io/crates/dvr-runtime)
[![docs.rs](https://docs.rs/dvr-runtime/badge.svg)](https://docs.rs/dvr-runtime)
[![license](https://img.shields.io/crates/l/dvr-runtime.svg)](#license)

Sans-IO DVR archive for a live origin: the on-disk period format, the writer's
roll/retention state machine, and catch-up read planning. No I/O, no async, no
clock reads in the core; the `fs` feature adds the blocking `std::fs` adapter.

The [crate-root guide](https://docs.rs/dvr-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

## The format

One directory per archive, one period per media file:

```text
<archive_root>/<archive_name>/
  pN.m4s | pN.ts   period media file
  pN.m3u8          period playlist (the index)
```

The playlist is a standard HLS Media Playlist (RFC 8216 / RFC 8216bis):
`PLAYLIST-TYPE:EVENT`, one segment record appended at a time, closed with
`#EXT-X-ENDLIST`, every segment an `EXT-X-BYTERANGE` into the period's single
media file. The fMP4 init is the media file's head, so a raw `pN.m4s`/`pN.ts`
is playable on its own. Two vendor tags carry the archive's own facts:

| Tag | Level | Attributes |
|---|---|---|
| `#EXT-X-RUSTBROADCAST-ARCHIVE` | playlist | `VERSION=2,CONTAINER=FMP4\|TS,PERIOD=<N>,DISCONTINUITIES=<count>` |
| `#EXT-X-RUSTBROADCAST-TIMING` | segment | `SEQ=<s>,DTS=<t>,DUR=<d>,TIMESCALE=<ts>` |

RFC 8216bis §4.1 makes every `#EXT` line a tag and §6.3.1 requires clients to
ignore unknown tags, so a standard player skips both. Programme identity is an
`EXT-X-DATERANGE` (§4.4.5.1) with `CLASS="io.github.fishloa.rust-broadcast.programme"`
and the `X-DVB-*` attributes.

Every line is produced and read by [`broadcast-hls`]; this crate never
assembles tag text by hand.

## The writer is a plan, not a file

`ArchiveWriter` turns each decision into an ordered `Plan` of `StoreOp`s. The
host executes it and calls `complete(PlanOutcome)`; only a `Done` commits
state. A failed roll therefore leaves the recorder unchanged, and a partial
write resynchronises its offset from the length the store reports, and
`last_input_consumed` tells the host whether the failed input still needs
retrying or was repaired in place. The whole roll/retention state machine is
testable without a disk.

A period rolls on: the first segment; a sequence gap; a segment longer than
the playlist's target duration; the per-period byte budget; a playlist that
would exceed the HLS size bound; an fMP4 init change; the configured period
duration on the caller's monotonic clock; and a programme transition. A
period opened by any of those rolls repeats the current programme's
`EXT-X-DATERANGE` on its first segment, so the programme is findable on every
period it covers.

## The reader plans catch-up

`read::parse_period_playlist` reads one period with the torn-line rule and
typed validation, and `read::merge` combines the archive with the live
window's still-unarchived tail into one ascending sequence, marking every
sequence jump discontinuous; `read::window` cuts that to the trailing DVR
window and `read::checked_range` verifies a recorded byte range against the
media file. `read::ArchiveScan` is one pass over every period: its
`unreadable` periods, and its `SeqConflict`s where a restarted run claimed an
archived sequence (the earlier period's record wins). `recover` rescans an
fMP4 period's init and fragment spans when a playlist is lost.

Periods that cannot be read are a typed error, never an empty archive: a
route that cannot list its archive or cannot read a period playlist must not
number itself from `0` over it.

## The `fs` adapter

`fs::FsRecorder` executes the writer's plans on `std::fs` and is the only
driver of the writer: `poll(now, now_wall)` passes monotonic time and the wall
clock, and takes the fMP4 inits and the EIT bytes the ingest side queued on its
`RecorderFeed` (no I/O there, so an async task can feed it while a poll
writes). `fs::RecorderSlot` owns one archive's recorder through its life: it
takes the directory's exclusive `.lock` on a poll, backs off by the caller's
`LockRetry` while another recorder holds it (pinning nothing on the Trunk
meanwhile), finishes with final polls and an `#EXT-X-ENDLIST`, and hands the
lock to the next run of the same archive without releasing it.
`fs::enforce_retention` prunes an archive no recorder writes any more.
`fs::FsArchive` is the read half with its own parsed-playlist cache, bounded
by the caller's `CacheLimits`, and a small index entry for every period, so a
segment lookup reads at most one playlist however long the archive is. It
lists the directory again only when that changed.

## Features

| Feature | Adds |
|---|---|
| `fs` | `fs::FsRecorder` (executes plans on `std::fs`), `fs::RecorderSlot` (the recorder's lock, backoff, handover and final flush), `fs::enforce_retention`, and `fs::FsArchive` (the read half plus a per-archive parsed-playlist cache bounded by the caller). Blocking. |

The core is `std` but performs no I/O. No tokio, tracing, metrics, serde or
JSON, and no clock reads: every instant is an argument (with `fs`, the archive
reader compares the directory's modification time with the system clock).

## Quick start

```toml
[dependencies]
dvr-runtime = { version = "0.3", features = ["fs"] }
```

The core has no I/O and no clock: the host supplies the instant, the wall
clock and the cursor items its `media_plane::Trunk` publishes, and executes
the plan.

```rust,no_run
use std::num::NonZeroUsize;
use std::time::Duration;
use broadcast_core::stage::Instant;
use dvr_runtime::{
    ArchiveConfig, ArchiveContainer, ArchiveName, ArchiveWriter, Plan, PlanOutcome, RetentionLimits,
    Step, StoreOp,
};
use media_plane::trunk::SegmentCursorItem;

# struct Cursor;
# impl Cursor {
#     fn poll(&mut self) -> Option<SegmentCursorItem> { None }
# }
# struct Store;
# impl Store {
#     fn execute(&mut self, _op: &StoreOp) -> std::io::Result<()> { Ok(()) }
#     fn outcome(&self, _plan: &Plan) -> PlanOutcome { PlanOutcome::Done }
# }
# fn host() -> Result<(), Box<dyn std::error::Error>> {
# let (mut cursor, mut store) = (Cursor, Store);
# let (now, wall) = (Instant::from_micros(0), None);
let retention = RetentionLimits::unlimited()
    .with_periods(NonZeroUsize::new(8).unwrap());
// Every number is the host's: retries per segment, queued init generations, playlist size.
let config = ArchiveConfig::for_profile(broadcast_core::Profile::Headend, ArchiveContainer::Ts, Duration::from_secs(2)).with_retention(retention).with_store_retries(3).with_max_queued_inits(NonZeroUsize::new(4).unwrap()).with_max_playlist_bytes(1 << 20)
.with_period_duration(Some(Duration::from_secs(3600)));
let _name = ArchiveName::new("cam-1").unwrap();
let mut writer = ArchiveWriter::new(config).unwrap();

// The host loop: hand over one cursor item, execute the plan it returns, report.
loop {
    let Some(item) = cursor.poll() else { break };
    let step = writer.on_item(now, wall, &item).unwrap();
    let Step::Execute(plan) = step else { continue };
    for op in &plan.ops {
        store.execute(op)?;                  // create_new data file, append, sync, ...
    }
    let outcome = store.outcome(&plan);      // Done, or Failed { at_op, failure }
    writer.complete(plan.id, outcome).unwrap();
    if !writer.last_input_consumed() {
        // keep `item` and retry it, or record a `SegmentCursorItem::Gap { skipped: 1 }`
    }
}
# Ok(())
# }
```

With the `fs` feature the loop is `FsRecorder::poll(now, now_wall)`, which
builds and executes the plan for you.

## Examples

```text
cargo run -p dvr-runtime --example plan_in_memory
cargo run -p dvr-runtime --example record_ts_file --all-features -- fixtures/ts/h264-aac.ts
cargo run -p dvr-runtime --example list_programmes --all-features -- fixtures/ts/tnt-5w-12732v-isi6-10s.ts
```

## Spec

- HLS Media Playlist: RFC 8216 / RFC 8216bis §4.1, §4.2, §4.4.4, §4.4.5,
  §6.3.1 (transcription in the private repo at
  `private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`).
- Programme boundaries: ETSI EN 300 468 §5.2.4 (EIT present/following),
  decoded by `dvb-si`.

## License

MIT OR Apache-2.0.
