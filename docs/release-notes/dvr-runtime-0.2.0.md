# dvr-runtime 0.2.0

_Released 2026-12-04._

This release follows `dvr-runtime` 0.1.0 and is breaking. Archive format version 2 records discontinuity counts explicitly, damage recovery is sans-IO and bounded, and every retention, cache, playlist and retry number is supplied by the caller. It also fixes sequence-floor repair after a damaged newest period and dates backlogged segments from when they closed. Upgrade with an archive-format migration plan; version 1 archives remain readable.

## Highlights

- **Exact discontinuity sequence.** Each period marker carries `DISCONTINUITIES`, the count of discontinuous segments in older periods including evicted ones, so live catch-up playlists can carry an exact, non-decreasing `EXT-X-DISCONTINUITY-SEQUENCE`. Missing counts in version 1 are rebuilt once and reported in `ArchiveScan::rebuilt_bases`.
- **Bounded recovery.** `Fmp4Scan` reads box headers only and asks the caller for each next span; a period file is never held in memory. A `uuid` box no longer ends the scan.
- **Repair instead of failure.** A rejected newest period's sequence floor is rebuilt from the longest playlist prefix that parses and the media file, never below the true last sequence, and reported as `FloorRepair`/`LifecycleEvent::FloorRepaired`. The damaged playlist is untouched.
- **Recorder lifecycle as data.** `RecorderSlot`, `RecorderFeed`, `Handover` and `LifecycleEvent` model lock retries, handover, retirement and the host's logging decisions.
- **Correct wall-clock dating.** `EXT-X-PROGRAM-DATE-TIME` is anchored from the newest closed Trunk segment at first poll, so a late-starting recorder dates backlog correctly.

```rust
use dvr_runtime::fs::FsArchive;

let floor = archive.seq_floor()?;
let _repair = floor.repair;
```

## Breaking changes and migration

**Archive format (#4711, R11-a).** A restarted recorder passes `ArchiveConfig::discontinuity_base` / `with_discontinuity_base` to keep counts across restarts. `read::window` returns `Windowed { segments, dropped_discontinuities }`, `CatchupKind::Live` gains `discontinuity_sequence`, `ArchiveScan` gains `leading_discontinuities` and `rebuilt_bases`, and `PeriodPlaylist` gains `discontinuities_before`. The `p4.m3u8` golden changed on the marker line only.

**Caller-owned policy.** `ArchiveConfig::new` takes `max_playlist_bytes`, `max_queued_inits` and `store_retries`; `fs::FsArchive::open` and `fs::family_seq_floors` take `fs::CacheLimits`; `FsRecorder::finish(attempts, ..)` states its final-poll attempts; `Fmp4Scan::new(file_len, max_fragments)` and `recover_spans(period, max_fragments)` take the fragment cap. `RetentionLimits::unset()` replaces `new()`/`Default`, and `RecorderFeed` has no `Default` (#4583, #4489, #4362). `ProgrammeService::new` takes the programme-change queue cap, and `ProgrammeLatch` is the one EIT tracker (#4560).

**Types and renamed APIs.** `ByteRange` from `broadcast-core` replaces `broadcast_net::range::ByteSpan` in `read::ArchivedSegment::span`/`init`, `checked_range`, `FsArchive::read_init`, `RecoveredBox` and `RangeBeyondFile`; an empty range is `ReadError::EmptyRange` (#4672). `FsArchive::seq_floor` returns `fs::SeqFloor { floor, repair }`, not `Option<SegmentSeq>`. `LiveSegment` and `CatchupSegment` no longer carry `start`. `FsRecorder::poll(now, now_wall)` takes inits from `RecorderFeed`; `feed_si`, `on_programme`, `with_cursor`, `succeed` and `DvrConfig::media_ext` are gone. `fs::FsArchive` methods take `&self` and cache parsed playlists behind a short lock. `recover::scan_fmp4_data` is replaced by `Fmp4Scan` (#4057).

**Shared contract.** `Parse`, `Serialize`, `stage::Instant` (nanoseconds), damage and error kinds follow `broadcast-core` 0.1; struct-like error variants need `..` in a pattern, and `UnsupportedVersion::found` is `u32` (#4485, #4513).

## Fixed

- **Sequence floors (#4681):** the TS repair counts one segment per 188-byte packet, not per byte, so a large unindexed tail no longer overflows; `find` caches a rebuilt floor and no longer reports an out-of-period number as a period error.
- **Damaged periods (#4637, #4622, #4623):** an unreadable period is no longer treated as "segment not found", and the newest period's floor is no longer skipped for an older one.
- **Writer and lifecycle (#4364, #4486, #4454, #4455):** retention works on the live ledger; a store-retry gap is carried to the next poll; a handover reports everything left unwritten; a successor starts with the retained init generations.
- **Recovery (#4057):** `FsArchive::recover_spans` seeks over box headers instead of reading the period file into memory.
- **Untimed segments (#4216):** a segment without `EXT-X-RUSTBROADCAST-TIMING` is read with `timed = false`, rather than refused.

## Full changelog

### Breaking

- Archive format version 2 (#4711, R11-a): each period's `EXT-X-RUSTBROADCAST-ARCHIVE` marker carries `DISCONTINUITIES`, the count of discontinuous segments in every older period (evicted ones included). Version 1 archives stay readable: a playlist with no count has it rebuilt once from the older periods and reported in `ArchiveScan::rebuilt_bases`. `ArchiveConfig::discontinuity_base` / `with_discontinuity_base` carry the count into a restarted recorder (`FsArchive::discontinuity_total`). `read::window` returns `Windowed { segments, dropped_discontinuities }`; `CatchupKind::Live` gains `discontinuity_sequence`; `ArchiveScan` gains `leading_discontinuities` and `rebuilt_bases`; `PeriodPlaylist` gains `discontinuities_before`. A live catch-up playlist that removes leading segments carries an exact, non-decreasing `EXT-X-DISCONTINUITY-SEQUENCE`. The `p4.m3u8` golden is re-pinned for the marker line only.
- `recover::BOX_HEADER_MAX` is 32 (a `uuid` box's usertype): recovery steps over a top-level `uuid` box instead of ending the scan (R11-i, #4711).
- `ArchiveConfig::validate` refuses a zero `max_playlist_bytes` as the new `ConfigError::ZeroMaxPlaylistBytes`; with it every segment rolled a new period file (#4702, R6-7).
- `read::ReadError::FloorBeyondSequenceSpace { period, counted, cause }` is returned when the floor rebuilt for a damaged period does not fit the 32-bit sequence space, naming the playlist error that caused the repair (#4681).
- `read::ArchivedSegment::span`/`init`, `read::checked_range`, `fs::FsArchive::read_init`, `recover::RecoveredBox` and `ReadError::RangeBeyondFile` use `broadcast_core::range::ByteRange` (was `broadcast_net::range::ByteSpan`). `checked_range` refuses an empty range with the new `ReadError::EmptyRange` (an archive never records one), and the `RangeBeyondFile` message names the range as `bytes 10..15` (was `10-14`). (#4672)
- `FsArchive::seq_floor` returns `fs::SeqFloor { floor, repair }` (was `Option<SegmentSeq>`) and `fs::family_seq_floors` maps each archive to a `SeqFloor`. A rejected newest period no longer fails the floor when one can be shown: it is rebuilt from the longest playlist prefix that parses and the media file (fMP4: the fragment count from box headers; TS: one segment per unindexed byte, an upper bound), never lower than the true last sequence, and reported as `fs::FloorRepair` / `LifecycleEvent::FloorRepaired`. The damaged playlist is left untouched. An unreadable playlist or media file, or a header that cannot be read, still fails (#4626).
- `read::LiveSegment` and `read::CatchupSegment` no longer carry `start`: `merge`, `window` and `render_catchup` never read it (a segment's own start restarts after every reconnect), and the one caller filled it with 90 kHz ticks read as nanoseconds. `LiveSegment::new`, `LiveSegment::from_trunk` and `CatchupSegment::new` drop their `start` argument. An archived segment's `start` is unchanged.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `RetentionLimits` no longer implements `Default` and `RetentionLimits::new()` is renamed `RetentionLimits::unset()` (no axis set; add one with `with_periods`/`with_bytes`) (#4583).
- `DvrConfig::media_ext` is removed: nothing used it; read the container's extension from `ArchiveContainer`.
- `ProgrammeService::new(service_id, change_queue_cap, section_gate_capacity, resync)` takes the programme-change queue cap that `dvb_si::epg::PRESENT_CHANGE_QUEUE_CAP` used to fix at 16 (#4560).
- `ArchiveConfig::new` takes `max_playlist_bytes` (the ceiling that rolls a period and bounds a read), `fs::CacheLimits::new` takes the `broadcast_hls::limits::Limits` a period playlist is read under, and `read::parse_period_playlist` takes those limits: `broadcast-hls` no longer holds a default (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403).
- `Fmp4Scan::new(file_len, max_fragments)` and `FsArchive::recover_spans(period, max_fragments)` take the fragment cap from the caller; `recover::DEFAULT_MAX_FRAGMENTS` and `Fmp4Scan::with_max_fragments` are deleted (#4489).
- `ArchiveConfig::new` takes `max_queued_inits` (new field `ArchiveConfig::max_queued_inits`) and `RecorderFeed::new` takes it as its second argument: the init generations a feed holds while the recorder is not polling are capped at the caller's number, the oldest dropped first and reported as `WriterEvent::InitsDropped` (`RecorderFeed::inits_dropped`, `ArchiveWriter::note_inits_dropped`). `RecorderFeed` no longer implements `Default` (#4362).
- The shared error kinds changed under this crate's error type: `UnsupportedVersion::found` is `u32`.
- `ArchiveConfig::programme_service` is an `Option<ProgrammeService>` carrying the service id, the EIT section-gate bound and the `ResyncConfig`; `with_programme_service` takes a `ProgrammeService` and `ProgrammeLatch::new` takes one. `mpeg-ts` is now a normal dependency (#4384, #4399).
- The library no longer chooses its own policy numbers. `ArchiveConfig::new`
  takes `store_retries` (the new `ArchiveConfig::store_retries`: how many
  times the `fs` recorder retries a segment whose store failed before it is a
  counted gap; it was a fixed 3). `fs::FsArchive::open` and
  `fs::family_seq_floors` take an `fs::CacheLimits` (most cached playlists,
  most cached segments); `fs::INDEX_CACHE_MAX_ENTRIES` and
  `fs::INDEX_CACHE_MAX_SEGMENTS` are deleted. The recorder's lock backoff is
  the caller's `fs::LockRetry` and its final-poll count the `attempts` of
  `RecorderSlot::finish`. None has a default.
- `FsRecorder::poll(now, now_wall)` replaces `poll(now, wall, inits)`: inits
  come from the recorder's `RecorderFeed` (`FsRecorder::feed`), and the
  `EXT-X-PROGRAM-DATE-TIME` of each segment is placed by the recorder from one
  anchor, taken at its first poll: the end of the Trunk's newest closed segment
  is `now_wall`. A backlog drained by a recorder that started late is dated by
  when its segments closed, no longer by the poll.
- `FsRecorder::feed_si` and `FsRecorder::on_programme` are deleted, with the
  recorder's second EIT tracker: the one tracker per programme is the feed's
  `ProgrammeLatch`, and the period roll a programme change causes runs in the
  next `poll`. A roll that fails is retried by the next poll and reported as
  the new `FsError::Programme`.
- `FsRecorder::with_cursor` and `FsRecorder::succeed` are deleted: a host
  that pinned a cursor before the recorder could take its lock, or hands the
  lock to the next run, uses `fs::RecorderSlot`. `FsRecorder::needs_poll`
  takes only the newest closed segment (a queued init or programme change
  counts).
- A segment with no `EXT-X-RUSTBROADCAST-TIMING` tag is read, not refused
  (#4216): `read::ArchivedSegment::timed` is `false`, its duration is its
  `EXTINF` and its start follows the previous segment's end (zero for the
  first), and `read::PeriodPlaylist::untimed_segments` counts them. More
  than one tag on a segment is `PlaylistError::DuplicateTiming` (was
  `MissingTiming`, which also covered the missing tag); a malformed tag is
  still `MalformedTiming`.
- `fs::FsArchive` methods take `&self`: the parsed-playlist cache sits behind
  a short lock that is never held across file I/O or a parse, so a host needs
  no outer lock and a segment read does not wait for a playlist read.
  `find` tries the newest period first, and `seq_floor` reads only the newest
  period that holds a segment (sequence numbers rise with the period number).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `recover::scan_fmp4_data` is replaced by the sans-IO `recover::Fmp4Scan`
  (`step`/`supply`), which reads box headers only: each `step` names the next
  header to read and `supply` answers it, so a caller seeks over the payloads
  and recovery never holds the period file (#4057).
- `FsRecorder`/`RecorderSlot::{needs_poll, retry_at}`, `ArchiveWriter::{on_tick, on_item}` and the read-side segment `new`/`start` take and carry `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `RetentionLimits` and `CacheLimits` are no longer `#[non_exhaustive]` (a caller builds a `*Limits` value struct as a literal).

### Added

- `lifecycle` (feature `fs`): the recorder's life as typed events. `RecorderSlot::poll_guarded` (panic fails closed, a failed creation stops the slot, a locked directory, a failed programme roll and a failed poll leave it to retry), `finish_guarded`, `adopt` (a predecessor's lock passes only to a slot of the same archive), `Handover::{loss_event, retire_event}` and `prune_unrecorded` return `LifecycleEvent`/`Verdict`/`PollReport`/`FinishReport`; the host logs and counts them and holds no `FsError` classification (#4277).
- `layout::ProgramArchive::select(program_number, dvb_service_id, multi_program)`: the one rule for which archive a program records into and is read from (#4442); `layout::parse_init_file_name`, the inverse of `init_file_name` (#4443).
- `read::{CatchupFold, CatchupSummary, CatchupWriter}`: the catch-up playlist built one chunk (one period) at a time, byte-identical to `render_catchup`; `merge` is now `CatchupFold` over whole lists. `FsArchive::periods` is public (#4358).
- `fs::enforce_retention(root, name, config)` and `Handover::retire`: bring
  an archive no recorder writes any more within its retention limits (whole
  periods, oldest first, every period counting as closed), under the
  directory's lock; a missing archive is not created. Built on the new
  `ArchiveWriter::on_retention`, the writer's eviction plan without a segment.
- `fs::RecorderSlot` (with `fs::LockRetry`, `fs::Handover`
  and `fs::ArchiveMismatch`): one archive's recorder through its whole life.
  `new` does no I/O; `poll(now, now_wall)` creates the recorder when due and
  polls it (`is_started`, `retry_at` and `is_failed` say where it is), returning `FsError::Locked` for a refused attempt and backing off by
  the caller's `LockRetry`; `finish(attempts, now, now_wall)` runs up to
  `attempts` final polls, closes the open period with `#EXT-X-ENDLIST` and
  returns a `Handover` (the directory lock, plus what was lost);
  `take_over(handover)` records from that lock without releasing it (another
  archive is an `ArchiveMismatch`); `retarget` moves the slot to another
  archive. A slot that cannot take the lock holds no Trunk pin, so it never
  stalls publication under `ArchiveOverrun::StallIngest`: it reads a
  non-pinning cursor, archives what the live ring still holds once it starts,
  and reports what the ring evicted meanwhile as one `WriterEvent::Gap`.
- `ArchiveWriter::on_close`: close the open period without opening another.
- `RecorderFeed` (with `ProgrammeLatch`): the ingest side's handle on one
  recorder. `on_init` queues an fMP4 init (the same bytes again are ignored;
  the first init covers every segment from sequence `0`) and `feed_ts` feeds
  the TS bytes the EIT programme is tracked from, each under one short leaf
  lock with no I/O, so a host calls them from an async task while the recorder
  writes on a blocking pool and no EIT byte is dropped. The latch keeps the
  newest change not yet taken.
- `writer::archive_seq` and `read::LiveSegment::from_trunk`: the one function that
  numbers a Trunk segment in the archive (`seq_offset` plus the Trunk's number,
  `ArchiveError::SeqOverflow` past `u32`), used by the writer and by a host
  listing the live tail of a catch-up playlist, so the two cannot disagree.
- `fs::family` and `fs::family_seq_floors` (with `fs::FamilyError`): the program
  archives of one route found under an archive root, and the highest archived
  sequence of each (the default archive always present). An unlistable root and
  an unreadable member are typed errors, never an empty family or a zero floor.
- `layout::ProgramArchive`: the program archive naming and selection the host
  used to keep — `dir_name` (`<route>` / `<route>@<program_number>`),
  `from_dir_name` (case-insensitive route prefix, canonical decimal, `None`
  for lookalikes and for the default archive) and `MAX_ROUTE_NAME_LEN`; plus
  `layout::init_file_name`, the `init-p{N}.mp4` name a catch-up playlist
  addresses an archived period's init as.
- `read::render_catchup` over `read::CatchupUris` (the caller's segment and
  `#EXT-X-MAP` URIs; the map is `Option`, so an init with no URI of its own
  lists the segment without a map, never with an empty URI) and
  `read::CatchupKind`: a windowed `CatchupSegment` list rendered as a Media
  Playlist, its playlist type and `#EXT-X-ENDLIST` decided here
  (`Live { removes_leading }` is `EVENT` unless something removes leading
  segments, `Period { closed }` is `VOD` with an endlist or `EVENT`).
  `CatchupSegment` converts from an `ArchivedSegment`.
- `fs::FsArchive::period` (one period's parsed playlist), `period_init` (one
  period's init bytes), `period_is_closed` (its playlist ends with
  `#EXT-X-ENDLIST`, or a later period exists) and `scan_tail` (the newest
  periods that cover a trailing window): a catch-up request reads the periods
  it answers from, not the whole archive.
- `RecoverError::TooManyFragments` and `RecoverError::UnexpectedSupply`; `recover::BOX_HEADER_MAX`; the cap a corrupt period file cannot grow the recovered span list past is the caller's `max_fragments`.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).
- A period playlist is read through the workspace's one bounded read under `broadcast_common::bounded::Limit`, and an over-limit file now fails with the new `PlaylistError::TooLarge { limit_name, limit_bytes }` naming the limit instead of being truncated at `MAX_PLAYLIST_BYTES + 1` and rejected later by the parser.

### Fixed

- The TS floor repair counts one segment per 188-byte packet of the unindexed tail instead of one per byte: a multi-GiB tail no longer overflows the sequence space and blocks a restart, and a restart no longer skips megabytes of numbers (#4681).
- `FsArchive::find` stops at the first readable period whose lowest sequence is at or below the one asked for (older periods hold lower numbers), and remembers a damaged period's rebuilt floor keyed on the playlist's and media file's stamps, so a live-tail request after a restart over a damaged period no longer re-reads and re-repairs it (bounded by `CacheLimits::entries`) (#4681).
- `FsArchive::find` no longer reports a damaged period's error for a number that was never in it: a period whose playlist is rejected is bounded above by its rebuilt floor, so a number above that bound (the live tail after a restart over damage) is `Ok(None)`, while a number the period may hold, an unreadable period (I/O, oversize) and a damage with no provable bound stay errors. The rule is in `docs/dvr-runtime/DESIGN.md` (#4637).
- `layout::parse_init_file_name` and the period parse share `broadcast_net::canonical::decimal` (#4622).
- `ArchiveWriter` evaluates retention on the live closed-period ledger instead of cloning it for every planned segment (#4364).
- The `fs` recorder handles the step the writer returns for the gap it records when a segment's store retries are exhausted, and carries it to the next poll when it cannot complete; the error is no longer discarded (#4486).
- `RecorderSlot::finish` (and so `retarget`) no longer reports a clean flush while an item waits for a retry or the cursor was not drained: it retries within its attempts, otherwise every unwritten segment is counted in `Handover::lost` and the period is not closed as complete (#4454).
- A recorder that starts on a feed another recorder already consumed (the successor after an archive move) starts with the feed's current programme and every retained init generation, so its backlog is archived against the init each segment closed under (#4455). The feed keeps the init generations the Trunk's segment ring can still need, no more.
- `FsArchive::recover_spans` no longer reads the period file into memory: it
  opens the file, seeks between box headers and reads only those, so a large
  period costs the same memory as a small one (#4057).
- `FsArchive::find` no longer reports a period whose playlist cannot be read, or is not a valid archive period, as "segment not found": when no readable period holds the number it returns that period's error (a vanished period is still skipped) (#4623).
- `FsArchive::seq_floor` no longer skips a newest period whose playlist is rejected (not an archive, bad timing) and reads the floor from an older one, which let a restarted route reuse the unreadable period's sequence numbers; any playlist error but a vanished file now fails the floor (#4622).

---

Published from tag `dvr-runtime-v0.2.0`.
