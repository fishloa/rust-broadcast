# media-plane 0.15.0

_Released 2026-12-04._

This release follows `media-plane` 0.14.0 and is breaking. It moves file playout to bounded, demand-driven sessions for TS, FLV, MP4, Program Stream and Matroska, puts every ring size and segmenter bound in the caller's hands, and publishes loss in the workspace's one `Damage` vocabulary instead of logging and carrying on silently. `broadcast-core` 0.1 supplies the stage clock, error kinds and damage type. Upgrade with a constructor pass over `TrunkConfig`, `IngestConfig`, `SegmenterConfig` and `FileStreamLimits`; existing config files should keep their values because `multimux` owns the numbers.

## Highlights

- **No whole-file path.** `StreamingFileSession` reads the bytes it demands, handles rewind and ranged MP4 reads, loops with bounded state, and reports a changed container when a looping file is replaced. TS, FLV, MP4, PS and Matroska all stream; the old `ParsedFile` sample collection moved to test code.
- **Loss in band.** `SessionEvent::Damage`, `SegmenterEvent::Damage`, `take_damage()` on cursors, followers, retention and ingest, and `IngestDriver::take_damage()` publish what a ring, an archive pin or a reader lost, with the media-time span and programme where known.
- **Discontinuities users can see.** A source-clock break closes a segment and marks the next one discontinuous, so LL-HLS/TS-HLS playlists carry `EXT-X-DISCONTINUITY` and DASH opens a new Period; TS-HLS PCR gaps past the caller's bound are marked instead of filled.
- **Deferred programme establishment.** `ProgramTracker::with_deferred_establishment` holds samples until `tracks_resolved` for sources with no programme declaration of their own (FLV, WebRTC); RTMP and WHIP drives use it.
- **One part index.** `broadcast_hls::PartIndex` replaces the crate's own `PartIndex` and the type used by the playlist model and `hls-runtime`.

```rust
use media_plane::ingress::IngestDriver;

for report in driver.take_damage() {
    let _ = report;
}
```

## Breaking changes and migration

**Caller-owned rings, bounds and limits (#4380, #4379, #4377, #4378, #4334, #4339).** `TrunkConfig::new(TrunkLimits { .. })` takes six named capacities and has no `Default`; `IngestConfig::new(handshake, trunk, max_programs)` takes the per-programme trunk and bound. `SegmenterConfig::new(SegmenterLimits)` replaces `Default` and takes `SegmenterTargets { target_duration, part_target, window_segments_cap }`, IDR-hold bytes, the start-gate valve, caption scan window, pump batch and pending-publish bounds. `TsSessionLimits`, `HeldLimits`, `FileStreamLimits` and `PublishQueueLimits` are required literals; the `MAX_*`, `PENDING_*`, `DEFAULT_*` and `FILE_TIMED_RING` constants are gone. `SegmenterLimits` and `AudioFollowerLimits` carry `transmux::segmenter::PendingLimits`; `FileStreamLimits::new(mp4)` and its `flv`, `ps`, `matroska`, `ts` and `max_samples_per_drain` fields name every demux bound. `RetentionDriver::new` takes `max_cold_window`. `multimux` holds today's numbers.

**File playout and source shapes (#4353, #4057, #4377, #4378).** `file_source::{ParsedFile, ParsedTrack, FileIngestSession, probe_and_demux, demux_identified}` and the whole-file `PublishItem` path are gone; use `file_stream::StreamingFileSession` with `FileInput`, `FileDemand::{BytesAt, Rewind, Eof}` and `FileStreamLimits`. `FileReaderError::FileTooLarge` and `FileReaderConfig::max_file_bytes` are deleted. `StreamContainer::{Mp4, MpegPs, Matroska}` stream through the matching `transmux` demux stages. `StreamingFileSession::new` takes `Looping::{Once, Passes(n), Forever}` instead of two loop fields. `probe_prefix` takes `max_prefix`, and `ts_session::test_support::mux_ts` is test-only.

**Segmenter, ingest and trunk APIs.** `segmenter::subtitle::teletext_pages` returns `(pages, damage)`; `SegmenterLimits::ts_max_pcr_fill` and `ts_catch_up_hold` replace fixed PCR gaps, and `SegmenterTargets` carries `ts_idr_fallback` and an `Option<TimelineJumpConfig>`. `TsHlsIdrFallback::{After, Never}` replaces `Auto`/`Targets` and the fixed constants. `DialAttempt::Connected` carries `Box<IngestDriver<S>>`. `ids::PartIndex` is deleted: use `broadcast_hls::PartIndex` throughout. `ProgramId`, `SessionId` and `SourceId` build with `new(n)` and read with `get()`. `FileReaderError` no longer carries the file-route errors now on `MultimuxError`. `NalCodec`, `access_unit_is_idr` and `annexb_to_length_prefixed` come from `broadcast-bitstream`.

**Shared contract and moved runtime types.** `Parse`, `Serialize`, `len`, `bits`, `error`, `wire`, damage and error kinds come from `broadcast-core`, not `broadcast-common` (#4403 for `broadcast-net` runtime modules). `broadcast_core::stage::Instant` (nanoseconds) replaces `broadcast_common::stage::Timestamp` in `ByteMerge`, `ByteTap::record`, ingest, retention, `Trunk::last_closed_segment_end` and `timeline_position`; constructors and arithmetic are the same (#4485, #4513). `Stage::on_deadline` returns `Result`; `IngestDriver::on_deadline` turns a session error into `HealthState::Failed` after draining queued events. `ReconnectPolicy` comes from `broadcast_net::backoff` and has no `Default`. Struct-like error variants need `..` in a pattern.

## Fixed

- **Subtitles (#4731):** an extreme leader DTS no longer panics; overflowing leader cuts, failed teletext PES parses, missing languages and over-slot pages become `Damage`; an audio follower with no leader boundary publishes no gap padding.
- **Ring and pin accounting (#4729):** retention reports lost segments; `IngestDriver` reports a `TracksChanged` for an unadmitted programme and bounds the remembered pairs; `took_input` reads true; an `ArchiveOverrun::Terminate` pin ends only after eviction is committed.
- **Segmenter (#4489, #4346, #4363):** leader duration history is pruned on the gap path, unparseable caption SEI is reported as `Damage`, and finished TS-HLS segments share `Bytes`.
- **Protection (#4599):** the TS-HLS IDR gate reads clear NAL headers or the container flag, never ciphertext.

## Full changelog


### Breaking

- `segmenter::subtitle::teletext_pages` returns `(pages, damage)` instead of just `pages`: a page with no BCP 47 language and a page past the caller's slot count are now reported to the caller rather than only logged (#4731).
- `segmenter::program::SegmenterLimits::ts_max_pcr_fill` is the largest PCR gap a TS-HLS segment fills with PCR-only packets; a larger gap is marked discontinuous and reported as `SegmenterEvent::Damage` (#4668).
- `file_stream::FileStreamLimits::flv` is a `transmux::FlvDemuxLimits` (the AMF0 bounds and the damaged-header resync bound) in place of `Amf0Limits` (#4648).
- `ids::PartIndex` is deleted: a part's index within its segment is `broadcast_hls::PartIndex` (RFC 8216bis §4.4.4.9, the type the playlist model and `hls-runtime` already used), so `Trunk::part_bytes`, `PartEntry::part_index`, `PartInfo` and the part ring take that type and no conversion between two part-index types remains. `broadcast-hls` is the owner because the concept is the playlist's; this crate only numbers it.
- `ProgramId`, `SessionId` and `SourceId` keep their numbers private: `new(n)` and `get()` replace the tuple constructor and `.0`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `IngestDriver::on_deadline` turns a session's `on_deadline` error into `HealthState::Failed` after dispatching what the session queued, as `feed` does.
- `file_stream::StreamingFileSession::new` takes one `file_stream::Looping` (`Once`, `Passes(n)`, `Forever`) in place of `loop_file: bool` and `max_loops: Option<u32>`, so an unbounded replay is a stated choice, not a `None` (#4583).
- `ingress::ReconnectPolicy` and the root re-export are deleted; use `broadcast_net::backoff::ReconnectPolicy` (#4560).
- `segmenter::program::SegmenterTargets` carries `ts_idr_fallback` and `timeline_jump` (an `Option<transmux::TimelineJumpConfig>`; `None` turns detection off): the segmenter no longer hard-wires `TimelineJumpConfig::default()` and the IDR fallback default. `TsHlsIdrFallback` is `After(IdrWaitBound)` / `Never(IdrWaitBound)` with the caller's `targets` and `floor`; `Auto`, `Targets`, `IDR_FALLBACK_TARGETS`, `IDR_FALLBACK_MIN`, `Default` and the `serde` feature (the enum was its only user) are gone (#4560).
- `file_stream::FileStreamLimits` gains `flv: rtmp_runtime::amf0::Amf0Limits` (the FLV stage's AMF0 bounds); `ingress` follows `broadcast-net`'s `RetryLimit` for `ReconnectPolicy`.
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). `ReconnectPolicy::default()` is gone: pass `ReconnectPolicy::new` or `ReconnectPolicy::doubling`.
- `SegmenterConfig::new` takes a `SegmenterTargets { target_duration, part_target, window_segments_cap }`; the 1 s, 250 ms and eight-segment starting values are gone. `TsSessionLimits` gains the required `read_bytes`, and `ts_session::MAX_TS_READ` is deleted. `ArchiveOverrun` no longer implements `Default`: the pinning cursor's overrun policy is always chosen. #4489
- The remaining library-chosen bounds are the caller's (#4380): `TrunkLimits` gains `handover_log_capacity`, `track_change_log_capacity` and `stall_ingest_max_wait`; `SegmenterLimits` gains `leader_duration_history` (`audio::LEADER_DURATION_HISTORY` is deleted); `FileStreamLimits` gains `max_samples_per_drain` (`file_source::MAX_SAMPLES_PER_DRAIN` and `FILE_TIMED_RING` are deleted); `RetentionDriver::new` takes `max_cold_window` and `retention::MAX_COLD_WINDOW` is deleted.
- `DialAttempt::Connected` carries a `Box<IngestDriver<S>>` (the larger `IngestConfig` made the variant oversize).
- Every ring bound is the caller's (#4380): `TrunkConfig` has no `Default` and `TrunkConfig::new(TrunkLimits { .. })` takes six named capacities; `IngestConfig::new(handshake, trunk, max_programs)` takes the per-program trunk and the `max_programs` bound, and `DEFAULT_MAX_PROGRAMS` and `DEFAULT_WAITER_CAPACITY` are deleted; `segmenter::program::SegmenterLimits` carries `trunk: TrunkLimits`, the ring bounds a `SegmenterConfig` starts with. `multimux` holds today's numbers (64 timed, 16 sparse, 8 segment, 64 event, 64 part, 65,536 waiters, 64 programs).
- `segmenter::program::SegmenterLimits` and `segmenter::audio::AudioFollowerLimits` carry `pending: transmux::segmenter::PendingLimits`, the un-cut sample and byte bound of every segmenter they build (#4379).
- `segmenter::program::SegmenterConfig` no longer implements `Default`: `SegmenterConfig::new(SegmenterLimits)` takes the IDR-hold byte cap, the start-gate valve, the caption scan window, the pump batch size and the pending-publish bounds from the caller (`PUMP_BATCH_ITEMS` is gone). `AudioFollower::try_new` takes `AudioFollowerLimits` and `SubtitleFollower::try_new` takes `PublishQueueLimits`; `publish_queue::{PENDING_PUBLISH_QUEUE_CAP, PENDING_PUBLISH_MAX_WAIT}` are replaced by `PublishQueueLimits` and `drain_publish_queue` takes it. `file_source::probe_prefix` takes the caller's `max_prefix` (`PROBE_PREFIX_MAX` is gone) (#4380).
- `ts_session`: `ProgramTracker::new` takes `HeldLimits` and `TsIngestSession::new` takes `TsSessionLimits` (demuxer bounds, `HeldLimits`, `silent_pid_settle`); `ProgramTracker` no longer implements `Default` and `MAX_HELD_SAMPLES`, `MAX_HELD_BYTES` and `SILENT_PID_SETTLE` are gone: the pre-programme hold and the silent-PID wait are the caller's (#4380).
- The whole-file playout reference path is gone from `file_source` (`FileIngestSession`, `ParsedFile`, `ParsedTrack`, `PublishItem`, `probe_and_demux`, `demux_identified`): it holds every sample of a file in memory and only tests used it, so it moved to `test_harness::file_playout`. `file_source::{ADJACENT_PAIR_LEN, ticks_to_duration}` are public for it. The `bounded_input` guard bans the names in production source (#4353).
- `file_stream::FileStreamLimits` no longer implements `Default` and the library holds none of its numbers (queued bytes, read-ahead, interleave skew, start window, PTS window, and the TS, PS, MP4 and Matroska bounds): every field is the caller's (#4380).
- `FileStreamLimits::new(mp4)` replaces `FileStreamLimits::default()`: the MP4 stage's `Mp4DemuxConfig` carries the caller's `isobmff::Limits` (#4377).
- `TsIngestSession::new(limits)` takes the TS demux bounds (`transmux::TsDemuxLimits`); its `Default` and `with_max_pes_unit_bytes` are removed. `file_source::probe_and_demux` and `demux_identified` take them too, and `FileStreamLimits` gains `ts` (default: no PES ceiling, 4 MiB per PID, no total, 4 MiB unattributed: the values the demuxer used before) (#4378).
- `FileStreamLimits::matroska` defaults to `MatroskaDemuxConfig::new(64 MiB)`, the bound on Blocks held behind a silent earlier track (#4339).
- `FileStreamLimits` gains `ps: PsDemuxLimits`, the Program Stream bounds (`StreamingPsDemux` now takes them from its caller). Its default keeps the values the demuxer used before: a 1 MiB probe, 4096 samples or 256 MiB held per stream, a 64 MiB largest access unit (#4334).
- `NalCodec`, `access_unit_is_idr` and `annexb_to_length_prefixed` now come from `broadcast-bitstream`, the new codec-bitstream layer below the muxing hub; the crate gains that dependency.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `FileReaderError::FileTooLarge` is deleted: no container is read whole, so
  nothing raised it. `FileReaderConfig::max_file_bytes` is gone from
  `multimux`.
- `file_source` owns its collected track shape: `ParsedFile::tracks` is now
  `Vec<ParsedTrack>` (`spec` + `samples`) instead of `Vec<transmux::Track>`;
  `transmux` no longer has a whole-track type.
- `ts_session::test_support::mux_ts`, which took a whole `transmux::Media`, is
  now test-only (`#[cfg(test)]`); `build_ts_bytes` feeds the TS muxer stage one
  sample at a time, so the `test-support` feature no longer exposes a
  whole-media mux helper.
- The classic TS-HLS segmenter now speaks the muxer stage vocabulary:
  `ProgramSegmenter` drives `transmux::StreamingTsHlsSegmenter` through
  `Stage::feed(MuxInput::Sample)`/`Stage::poll` and normalises each
  `SegmentOut` summary instead of the deleted `TsSegment` (#1024, Phase 4).
- `FileStreamLimits` gained a required `mp4: transmux::mp4_demux::Mp4DemuxConfig` field and a required `matroska: transmux::matroska_demux::MatroskaDemuxConfig` field (each stage's caller policy: hostile-input caps and total length). A struct literal must now name them or spread `..FileStreamLimits::default()`. The read window stays unset by default.
- `ByteMerge::{feed, poll, next_deadline, on_deadline}`, `ByteTap::record`, the ingest session's `feed`, `next_deadline`, `on_deadline` and `now`, `AwaitPolicy`'s `deadline`/`establish_by` (`new`, `pending`, `expired`), the retention `drive` and `locate` calls, `Trunk::last_closed_segment_end` and the `timeline_position` field take and carry `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513). Every `Stage` implementation here receives it as the `Stage::feed` clock argument.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `FileReaderError` loses the variants only `multimux` produces (`Read`, `WriterUnavailable`, `NotARegularFile`, `FileChangedContainer`, `Cancelled`) and their constructors (`read`, `file_changed_container`, and the misspelt `not_aregular_file`); they live on `multimux::MultimuxError` (`FileRead`, `FileWriterUnavailable`, `FileNotRegular`, `FileChangedContainer`, `FileReaderCancelled`). Every variant left (probe, selection, demux, pacing, offsets, input shape) is produced inside this crate.
- `segmenter::program::SegmenterLimits` gains `ts_catch_up_hold`, the longest a TS-HLS cut is held for lagging audio (passed to `transmux::TsHlsTimings`).

### Added

- Feature `serde`: `segmenter::program::TsHlsIdrFallback` deserialises (`"auto"`, `"never"`, `{"targets": N}`); `IDR_FALLBACK_TARGETS` and `IDR_FALLBACK_MIN` are public, and `TsHlsIdrStatus` is documented and displays as its token. multimux uses these types directly (#4439).
- The WebVTT subtitle segmenter writes its document header and `X-TIMESTAMP-MAP` through `caption_convert::write_mapped_document` instead of formatting them itself; the output is unchanged.
- `Trunk::last_closed_segment_end`: where the newest closed segment ends on
  the trunk's timeline, so a DVR recorder that starts late can place the
  backlog it drains at the right wall-clock time.
- `ProgramTracker::with_deferred_establishment` and
  `ProgramTracker::holds_samples`: a source with no programme declaration of
  its own (FLV, WebRTC) decides when its track set is complete and calls
  `tracks_resolved` then. Until that call nothing is queued, not even
  `Established`, and every sample is held; the call queues `NewProgram`,
  `Established` and the held samples of the declared tracks, and closes the
  track set (a later `TrackAdded` is ignored). The RTMP and WHIP ingest
  sessions in `multimux` drive it instead of their own copies of that gate.
- `SampleCursorItem::damage`/`SegmentCursorItem::damage` and
  `SampleCursor::take_damage`: a cursor that fell behind a ring (timed,
  sparse, writer handovers, track markers, the segment log) or across an
  archive pin's gap is the same loss in the workspace's one report vocabulary,
  with the media-time span it covers when the ring can name both ends. The
  in-band item keeps its exact count, so nothing is lost.
- `SegmenterEvent::Damage`: the segmenter reports a cursor it fell behind and a
  source-clock break it re-anchored on, alongside the manifest discontinuity
  and segment output it already emits.
- `ProgramTracker::damage`: a reader that reports through the workspace's one
  report vocabulary queues the same `SessionEvent::Damage`, attributed to the
  programme that owns the track the report names.
- `ParsedFile::damage` and the file session's publication of it: a reader's
  report is no longer discarded by the whole-file path, and reaches the host
  before the content it describes.
- `IngestDriver::take_damage` hands the host every `SessionEvent::Damage` the
  session published since the last call, in order and with the program its
  track belongs to, so a host can log or meter what an input lost instead of
  only counting it. A sample for a program that was never admitted (a refused
  program, or a session that named a program it never announced) is reported
  once per track as a dropped track rather than dropped in silence, and the
  streaming file session forwards the reader's own reports instead of
  discarding them.
- `SessionEvent::Damage` carries the one `broadcast_core::damage::Damage`
  report through ingest, with the program the damaged track belongs to when
  it is known. `IngestDriver::damage_report_count` (and the
  `ListenDriver` counterpart) counts how many a session produced, so a host
  can see how damaged an input is without holding every report.
- `file_stream::StreamContainer::Matroska` streams a Matroska/WebM file by
  absolute byte ranges through `transmux::matroska_demux::MatroskaDemux`, so a
  Matroska file is no longer read whole or bounded by
  `FileReaderConfig::max_file_bytes` (which now applies to nothing).
- `file_stream::StreamContainer::MpegPs` streams an MPEG-1/2 Program Stream
  through `transmux::StreamingPsDemux`, so a PS file is no longer read whole or
  bounded by `FileReaderConfig::max_file_bytes`.
- `file_stream::StreamContainer::Mp4` streams an MP4 file by absolute byte ranges through `transmux::mp4_demux::Mp4Demux` (issue #4057): the session gained `FileDemand::BytesAt { offset, len }`, `FileInput::At { offset, bytes }` and `FileDemand::Eof`, `FileStreamLimits::mp4` carries the stage's `Mp4DemuxConfig` (read window unset by default), and `FileReaderError::WrongInput` reports an input shape the container cannot consume. `StreamingFileSession::rewound` acknowledges a seek before the next range demand.
- `file_source::DemuxerKind::Mp4` names the one streaming MP4 stage for an ISOBMFF file whose fragmented/progressive layout the bounded probe cannot settle (a progressive `mdat` longer than the prefix); the split `Fmp4`/`Progressive` selections keep their tokens for a settled layout.
- `file_stream::StreamingFileSession`, a sans-IO bounded-memory TS/FLV file playout session (issue #4057): the caller feeds 64 KiB-scale reads it asks for (`FileInput`), answers `FileDemand::Rewind` by seeking to 0, and drains `SessionEvent`s; tracks are merged across a bounded window, paced against the wall clock when configured, and looped with per-track 33-bit PTS offsets. Memory is a function of `FileStreamLimits`, never of the file's length.
- `file_source::probe_prefix`, the bounded-prefix companion of `probe_and_demux` (issue #4057): the caller starts at `container_probe::DEFAULT_BUDGET`, follows `ProbeStep::NeedPrefix` up to `PROBE_PREFIX_MAX`, and gets the selected `DemuxerKind` without reading the whole file.
- `FileReaderError::FileChangedContainer`, raised when a looping streaming playout re-probes its file and finds a different container (issue #4057).

### Changed

- `ProgramSegmenter` now records a source-clock break: the jump it already
  detected for SCTE-35 attribution closes the open segment and marks the next
  one discontinuous, so the served LL-HLS/TS-HLS playlists carry
  `EXT-X-DISCONTINUITY` and the DASH MPDs open a new `Period`. It used to keep
  the jump to itself, so a live viewer never learned the timeline broke.
- `demux_identified`/`probe_and_demux` no longer demux MP4: an ISOBMFF file is streamed by `StreamingFileSession` over `Mp4Demux`, so the whole-buffer arm for it returns `FileReaderError::UnsupportedFormat` (#4057). The Program Stream and Matroska arms are removed for the same reason: PS streams through `StreamContainer::MpegPs` / `StreamingPsDemux`, Matroska through `StreamContainer::Matroska` / `MatroskaDemux`; no container takes the whole-file path.

### Fixed

- `segmenter::subtitle` places a leader part whose decode time is more than `i64` away from the timeline origin by skipping it instead of subtracting with overflow; an extreme `start_dts` panicked in debug and wrapped in release (#4731).
- `segmenter::subtitle` reports an overflowing leader cut, a failed teletext PES parse, a page with no BCP 47 language and a page past the caller's slot count as `Damage` through `SubtitleFollower::take_damage()` (or the page-selection caller), which the program segmenter forwards as `SegmenterEvent::Damage`; they were only logged or skipped in silence (#4731).
- `AnySegmenter` reports a refused new track, a failed track update and a failed init build as `SegmenterEvent::Damage` (`TrackDropped` and `MediaUnitDamaged`); the media of a refused track was dropped with only a log line (#4731).
- `segmenter::audio::AudioFollower` reports held-sample eviction, a failed sample push and a failed leader part cut as `Damage` through `take_damage()`, which the program segmenter forwards as `SegmenterEvent::Damage`; all three were only logged, so a host counting lost rendition content saw nothing (#4731).
- `RetentionDriver` surfaces the segments its pin loses before it can offer them: `lost_segment_count()` (running total), `take_damage()` (one coalesced report, its ordinal the running count) and `is_terminated()`. It discarded the `Gap`/`Lagged` counts and the termination (R13-9, #4729).
- `IngestDriver` reports a `TracksChanged` for a program that was never admitted (`DamageKind::TrackDropped`), and remembers the (program, track) pairs it has reported only up to `max_programs`, the oldest forgotten first, so a session cycling refused programs no longer grows the set with its input; a pair forgotten and seen again is reported again (R13-10, #4729).
- `IngestDriver::took_input` and `AdmittedDriver::took_input` read true after a feed to a running session; they were false after every `feed` (R13-5, #4729).
- `segmenter::audio::AudioFollower::finish` publishes no gap padding for a follower no leader boundary ever anchored; it published one empty segment for every segment number the leader had reached (R13 extra read, #4729).
- `SegmentWriter::publish_segment` terminates an `ArchiveOverrun::Terminate` pin only once the eviction is committed, as `try_publish_segment` does; it terminated it while a `StallIngest` pin still held the publisher parked (R13-4, #4729).
- `StreamingFileSession` delivers the samples still queued for a track the container removes before it drops the track and re-announces the programme; they were discarded without a report (R13-3, #4729).
- The TS-HLS IDR gate decides a protected sample from its readable NAL headers or the container's sync flag, never from ciphertext (#4599).
- The segmenter's leader duration history is pruned on the gap-placeholder path too, so repeated gaps cannot grow it past `SegmenterLimits::leader_duration_history`. #4489
- A finished TS-HLS segment reaches the trunk as the segmenter's shared `Bytes` instead of a copy (#4363).
- `ProgramSegmenter` reports the caption SEI structures it could not parse as `SegmenterEvent::Damage` with the sample, instead of the caption detector keeping them for the life of the stream (#4346).

---

Published from tag `media-plane-v0.15.0`.
