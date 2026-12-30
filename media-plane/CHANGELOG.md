# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **Breaking:** `AudioFollower::on_part_cuts` takes the leader's parts as `&[LeaderPart]`, each cut with the time the leader's part states, in place of `Vec<PartCutReady>`. `LeaderPart` is `Debug` and `Clone` (#5310).
- The parts a program segmenter serves last 85% to 100% of the part target for a stream with reordered pictures, cut inside a reorder group where no closed boundary gives that (transmux, #5355).

### Added

- `SegmentEntry::break_after` (`with_break_after`): the source's timeline breaks after this segment, and the time for which the source had nothing before the next one. A segmenter publishes it with the segment the break closes, so a reader knows of the break before the next segment has a part (#5267).
- `file_stream::StreamContainer::reads_by_range`: whether the container's bytes are reached by absolute range (MP4 and Matroska); the one owner of that predicate, used by the file reader in `multimux`.
### Added

- `Trunk::segment`: one closed segment by its sequence number, as the bounded segment log holds it — its bytes and its `timeline_position` — or `None` once it has rolled off the log (#5314).
- `ProgramSegmenter` reports each segment's start on the source's 90 kHz clock as its earliest presentation time, the lowest PTS among the leading track's samples (previously the anchor's PTS plus the decode time elapsed, which for reordered pictures is not a picture's presentation time); with B-frames the served event time and the segment attribution were a composition offset off (#5314).
- `SessionEvent::Discontinuity` and `ProgramTracker::discontinuity`: a session says that a programme's timeline breaks before its next sample; `TrunkWriter::mark_discontinuity` states it in the `Trunk`, where every cursor reports it as `SampleCursorItem::Discontinuity` (#5239).
- `PartEntry::discontinuous` (`with_discontinuous`): the first part of a segment that opens a new timeline says so before the segment closes (#5239).
- `TsIngestSession::damage`: a transport reports content it lost before the session saw it (#5187).

### Changed

- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Fixed

- An audio rendition of its own after a hole of every track (#5267): its last sample before the hole lasts as long as a frame (it lasted through the hole, so the sound's fragment before the discontinuity reached to the media behind it), and its samples stand on their own side of the discontinuity, whichever track returns first and however late the sound comes. The rendition's timeline goes on later at the segment that the break opens.
- The time a break states as lost is no longer than the time for which the track that broke had nothing. A source that had fallen behind real time stated its delay as an outage at every later break, also at a jump of its clock without any outage (#5267).
- With an audio rendition of its own: pictures from before a loss of the video that the demuxer hands on only when the video is back (MPEG-TS: the last one or two) are left out of the video playlist and reported as damage when the sound has led the parts over their time already. They stood in a part of the time where the video came back, and hls.js 1.7.5 shifted picture and sound by the difference and waited as long. In a muxed playlist they are served, and the last one lasts through the loss.
- A stream that loses its picture, its sound or both for a while (#5310): the viewer goes on hearing the sound while the picture is missing, in LL-HLS parts no longer than the part target and segments no longer than the target duration, and the picture comes back inside the running segment (no extra short segment, no new DASH Period; players stalled on both). When picture and sound are lost together, playback goes on as soon as media is back: the returning picture is no longer kept waiting for sound that never comes (about a second on a transport stream; players lost that second on top of the loss, dash.js with low-latency DASH more than ten). A short loss beside sound that arrives late can still make one part longer than the part target, as before. The last picture of a stream lasts as long as its source says. Time for which no track has media is served as segments without media, which the playlists list as gap segments and a recording leaves out; a hole shorter than a part is stated by the part after it, as before. Pictures that arrive late for time already served add no duration, also when the tracks change while they are late and at the end of the stream. A gap longer than the segmenter may cut into parts in one go (`SegmenterLimits::pending`) is stated by the part after it, as before.
- A source that loses picture and sound together (#5267): the segment ends at its last media and the next one follows a discontinuity, whatever the source and however its samples are delivered; nothing is put in for the time lost, and no part or segment is longer than its target. For most sources the time was cut out without a mark; from a demuxer that makes a picture last until the next one (MPEG-TS, RTMP, RTP) the last picture before the loss made one part and one segment as long as the loss, 2.04 s in a part with a part target of 0.5 s, at which AVPlayer stopped.
- Pictures that come seconds apart beside sound without a hole, as from a screen share (#5267): no time is taken out or added and nothing is marked a discontinuity. Each picture after a long one was taken for a step of the source's clock; the time between them is now led by the sound from the moment the next picture comes.
- A discontinuity is stated when the host reports one, when the jump rule (`TimelineJumpConfig`) finds a jump of the source's clock, or when the programme's clock took a step out of every track and more than a part target passed for it (an outage). A hole shorter than a part target is no break: the playlist states the source's time. The jump rule is not asked of a sample before which another track had samples while its own had none: a loss of the picture alone of about the rule's slack (5 s), through MPEG-TS, was a jump or not by the timing of delivery, and as a jump made a discontinuity and an LL-HLS part longer than the part target (0.58 s at 0.5 s, at which AVPlayer stopped) (#5267).
- After a discontinuity that follows time for which the source had nothing, the timeline goes on that much later, measured by arrival: `SegmentEntry::timeline_position` and the decode times of the media jump by it, in every rendition, so PROGRAM-DATE-TIME and a recording keep the time of the media; the segment before the break carries the time in `SegmentEntry::break_after`. They stayed behind by every outage for good. A source clock that jumps while the samples keep coming leaves no hole (#5267).
- An audio rendition of its own states, part for part, what the main playlist states: each of its LL-HLS parts lasts as the main playlist's part of the same number, and a part in which it has no sound is listed without media (`PartEntry::bytes` empty). The part in which the sound ends lasts as long as its sound, and the rest is listed without media. The segments without sound are listed before the first part of the segment in which the sound returns; that segment stood in their place, with another date, until it closed. The parts of a segment add up to its duration and are numbered without a hole; the two playlists drifted apart by the rounding of each part and by every loss (#5310).
- `ProgramSegmenter`: the time a held picture lasts through is not reported as time without media (`SegmentEntry::without_media`), which opened a DASH Period at a time that did not match its media (#5310).
- `ProgramSegmenter` (fMP4): a picture that lasts longer than the part target, beside another track with a clock, no longer makes a part that long. Demuxers that state a sample's duration as the distance to the next one (MPEG-TS, RTMP, RTP with reordered pictures) hand a loss of video over as one long picture, and an encoder that pauses or a still does the same; the part that holds it states time up to the part grid, the time it goes on lasting is cut into parts and segments like lost time, with the sound of that time, and the picture is written with its whole duration, so the video track has no hole. A stream whose pictures all fit a part is cut as before, and so is one with video alone (#5310).
- `ProgramSegmenter` (fMP4): a gap in the video no longer stops the LL-HLS parts or makes one long segment. When the clock finds the gap, the time is cut into parts and segments without the video, in the muxed playlist and, with an audio rendition of its own, in both playlists with the same numbers and durations (the video playlist's segments of that time are gap segments). A video that joins later than the sound (after a change of tracks, waiting for its key frame) no longer makes the first segment that much longer: the sound before it is a segment of its own. For a source that the caller calls a live multiplex (`SegmenterConfig::live_multiplex`, `with_live_multiplex`; off at the start) the same parts are cut while the video is silent, as the time passes, when no video sample arrived for `SegmenterLimits::anchor_wait` (new; 750 ms on every profile, `with_anchor_wait`) and the sound is further ahead of the video than this delivery has had it by more than a part target. A source that delivers each track in pieces of its own may deliver its video later and is waited for. (#5267). The video that comes back after a gap waits until the other tracks of its segments have come as far, or it spans a segment, so that the parts for the end of the gap hold the sound of that time whichever arrives first. An audio rendition's segment of a number that the video playlist cut without video lasts as long as the video playlist's, whatever audio it holds, so the two playlists state the same time.
- `ProgramSegmenter` starts every track as far from the others as the source has it, in muxed fMP4, an audio rendition of its own, TS-HLS and DASH (#5339). Before, the first sample of every track was served at the same time, so that a multiplex whose sound is behind its picture when the first key frame comes was out of step by that much for good. Sound that came before the opening picture and is timed after it is now kept. Sound timed before the first picture is served before it in a transport stream, whose first segment then holds as much sound as picture, and is not served in fMP4, where the picture stays at time zero. A programme whose tracks start together is served byte for byte as before.
- A track that goes on after samples dropped at a track change (the wait for a key frame) is
  placed with their time left out at once; it was served early by that time until the other track got
  there. A step at a track change is judged like any other, and a track that steps to where the other
  one already is leaves a gap however far behind it usually is (#5310).
- `ProgramSegmenter` keeps audio and video together over a clock jump with a gap in one track, over a track that takes a new id at a jump or inside a gap of the other, and in an audio rendition of its own (#5310, #5298). One clock of the programme places every sample: a step in a track's times is judged when its sample arrives, the sample that stepped waits for the next one of its track (one frame) and its gap goes before it, and the clock outlives a segmenter that is built anew. The gap rule that came two seconds late, did not apply beside an audio rendition and started again with every rebuild is gone. Where tracks come back after the set was empty and the audio flows before the video's key frame, the video starts that much later in the first segment, which is longer by it.
- `ProgramSegmenter`: a classic TS output goes on when the source replaces its video track (#5265); it cut no further segment. Removed tracks are taken out of the running segmenter, and the audio does not wait for the new video's key frame.
- Audio goes on in a classic TS output while a video track that joins it waits for its key frame (#5265). It stopped until that frame, and was early from then on.
- When the same tracks are announced again, the TS segmenter that `ProgramSegmenter` rebuilds goes on after the last segment, its number and its time, and is marked (#5265). Its first segment had the number of the last old one and was lost, and time started again at zero without a mark.
- `ProgramSegmenter` brings audio and video back together when one of them had a gap (#5260). It put the first sample after the gap where the last one before it ended, so everything after came early against the other tracks, for good: by 10 s after 10 s without video. It now reads the source's own decode times. When a track and another one have gone on beside each other for 2 s after a step, neither with a new one, and they are more than 0.4 s apart by then, the time the track lost is left out in it: in fMP4 and in TS, for the video at its next key frame. Time is left out only when that brings the tracks nearer to where the source has them. An event, and a WebVTT cue on screen, stay with the media of their time. Until then the media stays where it was put before this change, and so does what is never certain: a wrong time stamp, jitter, a step that the whole source takes, a track whose times are wrong from one sample on. The segment in which time is left out lasts that much longer; once its last sample is published the next fragment starts later. A stream without a gap comes out byte for byte as before. A track never leaves out more than its own last steps, and a change of the audio or video tracks starts the account anew. A programme with its audio in a rendition of its own is served as before (#5298).
- `SegmentEntry::without_media` (`with_time_without_media`): the part of a segment's duration for which the track that times it had no media (#5260).
- The time of samples that a segmenter refuses because a track holds all it may is kept (#5260). It was lost, so a video that was gone for minutes left the audio early.

- `ProgramSegmenter` marks the next segment discontinuous when a cursor reports `SampleCursorItem::Discontinuity` (#5239). It ignored the item, so a jump that took as long as it was far looked like lost media. The report and a jump found from the sample times are one mark.
- Two timeline jumps read by one `pump` are two marks; the second was dropped (#5239).
- A separate audio or subtitle rendition carries the discontinuity on the segment with the same number as the video's (#5239); it had none.
- Two video tracks that jump together are one mark; read in separate `pump` calls they were two (#5239).
- A programme goes away once its last track has gone and its place is needed (#5188). `ProgramTracker` releases a programme's state with its last track and keeps only its `ProgramId`, so the same `program_number` coming back is the same programme; it looks programmes up in constant time. A TS that renumbers its programme 65 000 times costs 0.2 s and 1.3 MB instead of 23 to 27 s and 369 MB. The loss of the tracks is announced, as a `SessionEvent::TracksChanged` with no track, only just before the next `NewProgram`, so a PMT change, an encoder restart or a PAT that omits the programme for one repeat changes nothing for a viewer.
- `IngestDriver` at its `max_programs` gives the place of the programme that has been without tracks longest to a new one, instead of refusing every new programme for the rest of the session (#5188). A programme with tracks is never displaced. A displaced programme that returns has its old `ProgramId` and a new `Trunk`, so a host that keeps state per programme compares `IngestDriver::trunk` with the one it holds. A repeated `NewProgram` that names no track no longer clears the programme's track set.
- `StreamingFileSession`: a paced session no longer stops for ever once `max_samples_per_drain` samples are due between two feeds (#5191). A drain that stops at the cap starts the next with a fresh budget, with no feed, and `next_due` answers the current clock time while the cap, not the clock, holds samples back, so a host wakes at once and never spins. An ordinary H.264 + AAC FLV or a low-bitrate TS played 8 parts and then nothing.
- A paced session releases a sample only once the pass's wall-clock start has been reached; a second pass whose start lay ahead of the clock released its first sample early, so a looped file of one frame replayed as fast as the host could poll. The first sample of a pass is now due at the start of its pass (`next_due` says so before it is released), and a pass takes the wall-clock time of its media.
- A looped file whose pass has no length (every sample at one time and no sample duration: a single FLV or TS frame, or all `stts` deltas zero) ends its loop after the first pass with a `Damage` (`TimelineRepaired`, degraded) instead of replaying without end.

## [0.16.2] - 2026-12-19
### Changed

- Examples follow the live default (#5053): the TS demux bounds in the examples use `UnitLossPolicy::DeliverFlagged` instead of `Drop`.

## [0.16.1] - 2026-12-17
### Fixed

- An audio follower states whole audio frames covering the leader's own part target when the leader's is longer than the configured one (a reorder group longer than the target, transmux #4980), so its parts, cut at the leader's, stay within its `PART-TARGET`: `AudioFollower::set_leader_part_target`, called by `ProgramSegmenter` with each batch of leader part boundaries, and `take_part_target` hands out a new target when that changes it (#4982).
- The streaming file reader maps a Matroska demuxer refusing every track to `FileReaderError::NoPlayableSamples`, keeping the file-source error contract.

### Removed

- The unused optional `serde` dependency is gone; the feature remains a no-op so enabling it does not break the current epoch. Its only user was the already-removed `TsHlsIdrFallback` `Deserialize` impl (#4566).
### Added
- `MergePolicy::Hitless2022_7 { bounds }`: SMPTE ST 2022-7 seamless protection switching in `ByteMerge` (#4536), over `st2022::seamless::SeamlessMerger`. Each source is a path; the merged messages are the reconstructed RTP stream in sequence order. `ByteMerge::take_damage` returns each run of packets no path delivered and each message the merger skipped; `ByteMerge::finish` gives up the holes still waited on at the end of input. A hitless merge counts the packets it holds against `max_queued` (`MergeConfigError::HitlessQueueTooSmall` when the queue cannot hold `MergeBounds::max_waiting(num_sources) + 1`); reports are kept apart, at most `max_queued` of them, the oldest dropped and counted by `ByteMerge::damage_dropped` when `take_damage` is not called, so an unread report never blocks the stream. `MergeConfigError::Hitless` carries a bounds error from the merger. Depends on `st2022`.

### Documentation

- examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.16.0] - 2026-12-08
### Changed

- Technically breaking: `FileStreamLimits`, `PublishQueueLimits`, `AudioFollowerLimits`, `SegmenterLimits`, `TrunkLimits`, `HeldLimits`, `TsSessionLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `IngestConfig::new` is crate-private (use `IngestConfig::for_profile(profile, handshake)` and its setters). `FileStreamLimits::for_profile(profile)` builds the Matroska stage's configuration from the profile (`with_matroska` replaces it). `SegmenterLimits::ts` (a `transmux::TsHlsTimings`) replaces `ts_max_pcr_fill` and `ts_catch_up_hold`; their setters still set them.

## [0.15.1] - 2026-12-05

### Added

- `for_profile(Profile)` presets and a typed `with_*` setter per field on `TrunkLimits`, `SegmenterLimits`, `AudioFollowerLimits`, `PublishQueueLimits`, `HeldLimits`, `TsSessionLimits` and `FileStreamLimits` (which also takes the Matroska stage's `MatroskaDemuxConfig`), and `IngestConfig::for_profile(profile, handshake)` with `with_handshake`. Every preset number is a documented constant; `Embedded` values are measured over the Embedded paths against the 256 MiB budget (#4834).
- `TrunkConfig` and `IngestConfig` derive `PartialEq` and `Eq` (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- The `ts_hls` codec gate keeps refusing HEVC: `TsHlsRejection::Hevc` now names the fMP4 route (LL-HLS or CMAF HLS) and cites `private/specs-verified/hls/apple/hls-authoring-spec.md` section 1.5. AV1 stays refused (#4837).
- `HeldLimits::bytes` on Embedded and Device is 64 MiB (was 8 and 32 MiB), enough to hold one 4K access unit before the programme is announced (#4809).
- The held-media preset is one `UNIT_BYTES_4K` value, not a select over four equal values (#4809).
- `SegmenterLimits::for_profile` IDR hold is 64 MiB on every profile (was 4/16/32/64 MiB) and `FileStreamLimits::for_profile` start window is 64 MiB (was 4/16/16/16 MiB), so a 4K file stream never stalls on a small profile (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: Pacing, publish-queue and segmenter-timeline clocks come from the caller's `broadcast_core::stage::Instant`: `StreamingFileSession` uses the `Stage::feed` now, `IngestDriver::now` carries it to segmenters, and `next_due` returns a stage instant. `WallClock` is deleted. A new `deadlines` guard rejects unreviewed host-clock reads in this crate and `dvb-ci-runtime`; the one blocking `SegmentWriter::publish_segment` wait is documented and allowlisted (#4801).

## [0.15.0] - 2026-12-04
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

## [0.14.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-hls` 0.8 -> 0.9, `caption-convert` 0.7 -> 0.8, `container-probe` 0.5 -> 0.6, `dvb-si` 15 -> 16, `scte35-splice` 7 -> 8, `timed-metadata` 0.11 -> 0.12, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `Trunk`/`SegmentEntry` types it hands out carry those versions' sample types.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- README documents `push_session::PushSession` (`PushDecision`, `ReconnectCause`, `FlushResult`, `PushCounters`) and corrects the `PushEgress` row: `multimux` drives it through `push_session` over its push transports (#4011).

### Added

- `push_session::PushSession`, an additive sans-IO decision core for push outputs (feature `std`, issue #3927): it owns the connected `PushEgress` and answers one typed `PushDecision` per drained `SampleCursorItem` or host outcome (`needs setup`, `connected`, `reconnect` with its cause, `backoff`, `stop`), with `PushCounters` for samples sent/dropped and connections. Send errors are classified through the new `PushErrorKind` bound (`PushErrorClass::DropItem` / `Reconnect`), which is required only on this module's impl block, so `PushEgress` and every existing implementation are unchanged. No async, no clock and no I/O: the host keeps the connect/setup/flush awaits and closes every egress handed back in a decision.
### Tests
- `push_session::PushSession`, an additive sans-IO decision core for push outputs (feature `std`, issue #3927): it owns the connected `PushEgress` and answers one typed `PushDecision` per drained `SampleCursorItem` or host outcome (`needs setup`, `connected`, `reconnect` with its cause, `backoff`, `stop`), with `PushCounters` for samples sent/dropped and connections. Send errors are classified through the new `PushErrorKind` bound (`PushErrorClass::DropItem` / `Reconnect`), which is required only on this module's impl block, so `PushEgress` and every existing implementation are unchanged. No async, no clock and no I/O: the host keeps the connect/setup/flush awaits. Every egress handed to the session comes back in a decision for the host to close: `Reconnect`, `Stop`, `Backoff` (a connect-time negotiation that failed or was refused) and `Redundant` (an `on_connected` while an egress is already connected or pending setup, #3987). `PushDecision` is `Debug` when the egress and its error are (#4002).
### Fixed
- `push_session`'s module docs name the transcriptions behind the transport close they leave to the host (SRT shutdown, RTSP `TEARDOWN`) under `private/specs-verified/` (#3997).
- `SubtitleFollower` is pinned end to end against the committed TSDuck capture: `try_new` needs a free segment writer (and a track with no subtitle page builds no follower), `set_start_time(2 s)` moves `X-TIMESTAMP-MAP` to `MPEGTS:180000` and the first segment's timeline/discontinuity, a cue at cut+1 s renders at local `00:00:01.000`, and two leader cuts plus `finish` publish two ordered subtitle segments (audit 23 finding 116, #3410).
- WebVTT segment boundaries are pinned: a cue touching either range edge (equal end or equal start) or zero-length is excluded while an overlapping cue is included, `local_of`/`raw_of_local` round-trip across the 33-bit wrap, closed spans are published once in order with exact offsets/durations and are never re-closed, `finish` publishes the trailing partial segment, and a cue ending exactly at the boundary is consumed (audit 23 finding 115, #3409).
- The teletext-to-WebVTT adapter is pinned against the committed TSDuck `test-012.ts` capture: `ticks_duration` scales 90000 ticks to 1 s, the whole page 889 decodes to its nine cues with the first cue's exact start/end/text, and an in-progress cue is reported by `open()` with its real start and text (audit 23 finding 114, #3408).
- Teletext subtitle discovery is pinned: only subtitle and hearing-impaired subtitle pages classify, a page's number and identity are its wire magazine/page plus language and `std`/`sdh`, `teletext_pages` keeps the eligible pages in descriptor order (skipping a non-subtitle page, a language with no BCP 47 form and a duplicate), caps at `max_pages`, and ignores a descriptor on a non-data track (audit 23 finding 113, #3407).
- Audio rendition source resolution is pinned: two declared selectors map to their own source tracks, a duplicate selector is ignored, an out-of-range index matches nothing while the last index is kept, mapping every muxable track is refused (the leader needs an anchor), and `leader_tracks` keeps everything but the mapped rendition (audit 23 finding 112, #3406).
- `AudioFollower`'s body is pinned end to end: the rendition tag, the once-sized part target, the origin comparison, the 8192-sample hold cap, `caught_up`, held-versus-released and queue-cap cuts, start-time offset plus discontinuity, the tail flush and gap fill to the leader's last, and publishing a closed segment's own part (audit 23 finding 111, #3405).
- Leader-to-follower plumbing is pinned: a live audio follower publishes the leader's three segment sequence numbers with non-zero durations, `leader_parts` pairs each cut with its own `(msn, part index)` part and not another rendition's, `note_leader_segments` remembers durations and bounds history at 512, and `queue_segment` marks a discontinuity from either the segment or the pending flag (audit 23 finding 110, #3404).
- Mid-stream track changes, gap entry and timescale moves are pinned: `timescale_moves` names only a track whose declared timescale differs, classic TS admits a new track in place (no gate re-arm) while an unchanged re-announce and an fMP4 addition rebuild (advancing the generation), `enter_gap` publishes exactly one empty segment and remembers the duration only when a follower needs it, and `last_queued_segment` sees both queued and closed segments (audit 23 finding 109, #3403).
- The caption scan window and `PART-TARGET` publication are pinned: no declaration at 9.9 s, `CLOSED-CAPTIONS=NONE` (an empty detection) at exactly 10 s, a later `cc_data` detection replacing it, `PART-TARGET` published once and again only on change, and never for classic TS (audit 23 finding 108, #3402).
- The IDR-fallback state machine is pinned: `idr_wait_applies` is exactly classic-TS + `idr_only` + not yet fallen back, the hold starts only on a sync video sample then takes every later sample, is cleared at one byte past the 32 MiB cap (kept at exactly the cap), and each exhaustion call counts and reports `FellBack`/`Awaiting` while only the fall-back route flips the TS segmenter (audit 23 finding 107, #3401).
- `pump`/`pump_batch` totals and the per-item dispatch are pinned: a classic-TS run returns exactly its three segments and no parts, a 512-item batch reports `backlogged`, the cumulative counters add both batches, a stale or equal in-band track marker never rebuilds, the start gate stays open for later non-sync samples and never opens on audio, and a teletext PES sample reaches its own subtitle follower's decoded cues (audit 23 finding 106, #3400).
- `ProgramSegmenter::continue_after_reconnect` (and its two inner forms) is pinned to move the published timeline to the resumed 5 s and mark the first segment after it discontinuous; `try_new` builds a valid track set and refuses an empty or classic-TS-unmuxable one with the typed rejection; `init_segment` is the non-empty `ftyp` init for fMP4 and absent for classic TS; and `try_new_with_siblings` records leader part cuts for an audio-only and for a subtitle-only follower set (audit 23 finding 105, #3399).
- The TS-HLS start gate is pinned per codec: with `idr_only` a non-IDR sync sample must not open it and a real IDR slice must (AVC/HEVC/VVC), the fallback-active and non-TS/`any_rap` routes use the sync flag, the codec gate rejects HEVC and AV1, and the window/const/`round_secs_u32` values are literal (audit 23 finding 104, #3398).
- `AnySegmenter`'s per-container delegation is pinned by tests: fMP4 has an init segment (`ftyp`), a part target, parts and part cuts; classic TS has none of those, admits a new track in place and reports that fMP4 needs a rebuild; `set_start_time` moves the first fMP4 `tfdt` and the first classic-TS PTS to 10 s (audit 23 finding 103, #3397).
- `SegmenterConfig`'s builders, `resolve_audio_sources` and the unit `SiblingTrunks` are pinned by tests: every `with_*` setter stores its argument, two declared audio renditions map to their own source tracks, and a segmenter built with the unit siblings still cuts (audit 23 finding 101, #3395).
- The file reader's loop pacing maths, demuxer selection and probe-error mapping, and the `FileIngestSession` lifecycle are pinned by tests: the loop frame period is asserted to be the minimum positive PTS gap (not the declared duration or the last gap), `secs_to_duration`/`ticks_to_duration` are asserted at their non-representable and rounding edges, every ISOBMFF layout maps to exactly one demuxer (an undetermined one is refused), `Ambiguous`/`Insufficient` probes map to their own typed errors, a `TrackUpdated` reaches the collected `Media`, and `drained`/`next_due`/the refill baseline/`demand` are asserted (audit 23 findings 91–93, #3385/#3386/#3387).
- `HealthState` equality, the `IngestDriver`/`ListenDriver` bounds, per-session refusals and trunks, and `AdmittedDriver`'s wrappers, feed delivery, live count and per-session clock retention across a reap are pinned by tests, so a hardcoded bound, a dropped termination, a lost clock origin or an inverted equality cannot ship unnoticed (audit 23 findings 94–96, #3388/#3389/#3390).
- The publish queue's stalled-pin retry, the TS tracker's held-backlog drop observer and byte/count bounds, mid-stream `ProgramId` allocation, the TS session's surfaced reader errors and silent-PID settle time, and the egress/byte-tap/byte-merge labels, warm default, transmit default and emptiness are pinned by tests (audit 23 findings 97–100, #3391/#3392/#3393/#3394).
- `MAX_COLD_WINDOW`'s literal value, the exact accept/refuse edges, `RetentionConfigError`'s label and Display text, and `RetentionDriver::pending_len` are pinned by tests (audit 21 findings 49 and 50, #2944/#2945).
- **A slow `Trunk` cursor's loss report is checked against its own position, and a pin's release is observed.** The `Lagged`/`Degraded`/`HandoversLagged` `skipped` counts, the `StallIngest` expiry predicate and `Drop for SegmentCursor` were only exercised from a cursor that had read nothing, where `base - consumed` and `base + consumed` agree and a leaked or wrongly-terminated pin is invisible: a cursor that had read part of a ring could report a nonsense skip count (or jump past live data), `expire_stalled_pins` could terminate a pin that had already caught up (or leave the blocking one), and a dropped pinning cursor could hold retention forever, with every test green. The trunk tests now lag a cursor that has already consumed part of each ring, terminate exactly the blocking `StallIngest` pin of three, observe the pin table emptying on `Drop`, and assert `generation()` advances and a pre-registered `listen()` wakes exactly once (audit 21 finding 58, #2953).

## [0.13.0] - 2026-11-17
### Changed
- BREAKING: `RetentionDriver::new` returns `Result<Option<Self>, RetentionConfigError>` instead of `Option<Self>`: a `cold_window` longer than the new `MAX_COLD_WINDOW` (30 days) is `RetentionConfigError::ColdWindowTooLong { cold_window, max }` rather than a ledger that can never expire anything (`handed_off_at.checked_add(Duration::MAX)` does not fit the clock, so no entry ages out and the ledger grows without bound). Migration: `.expect("Tiered builds a driver")` on the `Result`, then on the `Option` (#2845).

### Fixed
- `RetentionDriver::locate` binary-searches the cold ledger, which is ascending by sequence number, instead of scanning it linearly on every playback request (#2845).

## [0.12.0] - 2026-11-15
### Dependencies
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: durations are `Duration` instead of bare seconds/floats (part of #2731): `SegmenterConfig::target_duration_secs: f64` is `target_duration: Duration` (set with `with_target_duration(Duration)`), `file_source::PassRange::span_secs`/`frame_secs` are `span`/`frame: Duration`, `segmenter::LeaderDurations` maps a leader segment number to a `Duration`, `segmenter::subtitle::LeaderPart::duration_secs` is `duration: Duration`, and `segmenter::audio::AudioFollower::try_new` takes its target duration as a `Duration`. A `Duration` cannot be negative, NaN or infinite, so `SegmenterConfig`'s former non-finite/negative check is now a zero check. Migration: `.with_target_duration_secs(1.0)` -> `.with_target_duration(Duration::from_secs(1))`, `range.span_secs` -> `range.span` (a `Duration`).
- BREAKING: `SegmenterEvent::OutputFailed(String)` is `SegmenterEvent::OutputFailed(TsHlsRejection)` — a typed `TsHlsRejection::{Hevc, Av1}` with `name()`/`reason()` — instead of a formatted message, so a host branches on the rejected codec rather than its text (#2734).
- BREAKING: the subtitle follower's internal segment number is a `broadcast_hls::MediaSequence` (and its part index a `PartIndex`), matching the cuts a leader hands it; `LeaderDurations` keeps its `u32` key, since it holds a segment duration per leader segment for every follower, not a playlist number (#2699).
- BREAKING: `ProgramSegmenter::continue_after_reconnect` takes the media start as a `Duration` (it was `media_start_ns: u64`), `SegmenterConfig::part_target_ms: u32` is `part_target: Duration` (constructed with `with_part_target(Duration)`), `SiblingTrunks::build_audio_followers` takes that `Duration`, and `SegmenterEvent::PartTargetMs(u32)` is `SegmenterEvent::PartTarget(Duration)`. Migration: `continue_after_reconnect(ns)` becomes `continue_after_reconnect(Duration::from_nanos(ns))`, `.with_part_target_ms(250)` becomes `.with_part_target(Duration::from_millis(250))`, and a host matching `PartTargetMs(ms)` matches `PartTarget(d)`.
- BREAKING: `ByteMerge::new` returns `Result<Self, MergeConfigError>` instead of panicking; the three assertions it made are now the typed variants `MergeConfigError::ZeroSources`, `MergeConfigError::ZeroMaxQueued` and `MergeConfigError::FailoverOutOfRange`. Migration: `ByteMerge::new(policy, 2, 8)` becomes `ByteMerge::new(policy, 2, 8).expect("counts are valid")`; a config-file count is checked with `if n == 0 { .. }` or by matching the error (#2659).
- BREAKING: `ingress::ReconnectPolicy` is `broadcast_common::backoff::ReconnectPolicy` (`backoff` + `max_attempts: Option<NonZeroU32>`); its old `new(max_attempts: NonZeroU32)` is `ReconnectPolicy::default().with_max_attempts(nonzero)`, and a `DialSupervisor` reads the bound through `ReconnectPolicy::exhausted` (#2690).
- BREAKING: `ByteTap::new` returns `Result<Self, TapError>` instead of panicking, and the failure is a typed `TapError::ZeroCapacity` (exposed as `media_plane::TapError`): a zero-capacity ring is reported rather than asserted, so the same call works from a configuration validator (#2733).

#### Fixed
- `epoch_ms_to_media` floors its media tick like `TimeAnchor::media_to_epoch_ms` now does instead of truncating toward zero, so a UTC instant just before a millisecond the forward direction floors onto no longer resolves to an inconsistent tick (issue #2724).
- Cold-ledger expiry adds the retention window with `checked_add`: an entry whose expiry does not fit the host clock stays in the ledger (it is never expired) rather than expiring at a saturated instant (#2685).

## Added
- `AudioFollower::with_rendition` and `AudioFollower::rendition`: the declared rendition a follower serves, so a host pairs it with its serving by identity (#2637).


## [0.11.0] - 2026-11-14
### Removed
- BREAKING: the four-positional `IngestDriver::new(session, trunk_config, handshake, max_programs)` and `ListenDriver::new(listener, ..)`; both take `(session_or_listener, IngestConfig)` (#2514).
- BREAKING: `TrunkConfig::new` (five positional `NonZeroUsize`, any reorder compiled). Start from `TrunkConfig::default()` (64 timed, 16 sparse, 8 segment, 64 event, 64 part entries) and set what differs with `with_timed_capacity`, `with_sparse_capacity`, `with_segment_capacity`, `with_event_capacity`, `with_part_capacity` (and the existing `with_waiter_capacity`) (#2514).

### Changed
- The `test-support` feature (the `ts_session::test_support` helpers for a host's tests) is documented in the README feature table (#2582).
- The docs of `SegmentWriter::publish_segment`, `ProgressListener::wait_deadline` and `SlotFreedFuture::wait_deadline` state that they park the calling thread and must not run on an async worker (issue #2533).
- BREAKING: `Trunk::waiter_slot_freed` takes `&Arc<Trunk>` and returns the new `SlotFreedFuture` (a `Future` with `wait_deadline`, replacing the re-exported `EventListener` alias): a woken waiter that answers without taking the slot wakes the next parked one, so one freed slot drains every parked waiter.

### Added
- `segmenter::program` (feature `std`): `ProgramSegmenter`, `SegmenterConfig`, `SegmenterEvent`, `SiblingTrunks`, `TsHlsIdrFallback` and `TsHlsIdrStatus`, the per-program segmenter that cuts a `Trunk`'s samples into parts and segments, moved from multimux (#2554). `SegmenterConfig` is `#[non_exhaustive]`: build it from `SegmenterConfig::default()` and the `with_*` setters.
- `segmenter::subtitle` (feature `std`): the teletext-subtitle rendition follower moved from multimux. `teletext_pages` lists a program's subtitle pages (bounded by the caller's `max_pages`), `SubtitleFollower` turns the page's teletext PES data fields into WebVTT parts and segments cut where the leader cut and publishes them into its sibling `Trunk`, with `TeletextPage` and `LeaderPart`. `caption-convert` and `dvb-si` are now optional dependencies behind `std` (issue #2554).
- `segmenter::audio` (feature `std`): the separate-audio-rendition follower moved from multimux. `AudioFollower` cuts one audio track where the video leader cut and publishes into its sibling `Trunk`; the host serves its init segment (`take_init`) and the part target its first sample fixes (`take_part_target_ms`) instead of the follower driving an HLS origin. `resolve_sources` maps rendition selectors to source tracks, `leader_tracks` keeps the primary playlist's tracks, with `LEADER_DURATION_HISTORY` and `LeaderDurations` (issue #2554).
- `publish_queue` (feature `std`): the non-blocking publish queue a segmenter uses, moved from multimux. `PendingPublish` (a part or a finished segment, in stream order), `part_entry`, and `drain_publish_queue`, which hands queued items to a `SegmentWriter` as far as it takes them and force-expires a stalled `StallIngest` pin once the queue has waited `PENDING_PUBLISH_MAX_WAIT` or holds `PENDING_PUBLISH_QUEUE_CAP` segments (issue #2554). `tracing` is now an optional dependency behind `std`.
- `publish_queue` (feature `std`): the non-blocking publish queue a segmenter uses, moved from multimux. `PendingPublish` (a part or a finished segment, in stream order), `part_entry`, and `drain_publish_queue`, which hands queued items to a `SegmentWriter` as far as it takes them and force-expires a stalled `StallIngest` pin once the queue has waited `PENDING_PUBLISH_MAX_WAIT` or holds `PENDING_PUBLISH_QUEUE_CAP` segments (issue #2554). `tracing` is now an optional dependency behind `std`.
- `file_source` (feature `std`): the sans-IO core of linear file playout moved from multimux. `probe_and_demux` identifies a whole file with `container-probe` and demuxes it (`select_demuxer`, `DemuxerKind`, `demux_identified`) into a `ParsedFile`; `ParsedFile::build_playout` merges its tracks into one paced publish order; `FileIngestSession` replays it as `SessionEvent`s, looping on one monotonic per-track timeline and handing out at most `MAX_SAMPLES_PER_DRAIN` due samples per drain (`FILE_TIMED_RING` sizes the ring); `FileReaderError` names every failure (issue #2554). `container-probe` is now an optional dependency behind `std`.
- `ts_session` (feature `std`): the shared MPEG-2 TS ingest session moved from multimux. `TsIngestSession` feeds `transmux::StreamingTsDemux` and translates its events into `SessionEvent`s, `ProgramTracker` (public) tracks which `ProgramId` owns each track and holds pre-resolution samples within `MAX_HELD_SAMPLES`/`MAX_HELD_BYTES`, `SILENT_PID_SETTLE`, `MAX_TS_READ`, and a backlog-drop observer (`with_backlog_drop_observer`) in place of the multimux metric. Feature `test-support` adds `ts_session::test_support` (muxed TS bytes and configs) for a host's tests (issue #2554).
- `ingress::IngestConfig` (`new(handshake)`, `with_trunk`, `with_max_programs`): the handshake bound, the per-program `TrunkConfig` and the per-session program bound an ingest driver is built from. A new type rather than fields on `TrunkConfig`, because the deadline and the program bound belong to a connection, not a ring, and callers vary the three independently (#2514).
- `benches/trunk_parked_readers`: publish cost and wake latency with 1 to 1024 readers parked on `SampleCursor::next` (#2515).
- `Trunk::generation`: a counter bumped by every part, segment, event, track-set, segment-start and time-anchor publish (never a sample), for caching a render keyed by the state it was made from.
- `ServedEgress::is_warm` and `ServedEgress::prepare` (default always warm / no-op): an egress with heavy first-use work says so, so an async host runs `prepare` on a blocking thread instead of on the worker that woke the request.
- `TrunkConfig::waiter_capacity` (default `DEFAULT_WAITER_CAPACITY`, set with `TrunkConfig::with_waiter_capacity`): the bound on concurrent `Trunk::listen` registrations is its own setting instead of `part_capacity`, so a programme is no longer limited to 64 parked blocking-reload requests (#2523).
- `SampleCursor::next` and `Trunk::data_listener`: a sample, event, track-set change or writer hand-off notifies the trunk once, and a consumer awaits it instead of polling; an idle cursor takes no trunk lock (#2524).
- `Trunk::tracks_with_generation` and `Trunk::subscribe_from_backlog_with_tracks`: the track generation and set (and, for the latter, a backlog cursor) read under one lock acquisition.
- `ingress::AdmittedDriver`: the bookkeeping every concurrently-admitting push-ingest loop had hand-written — one `IngestDriver` per admitted session (`accept`/`accept_with`/`register`), each session's clock measured from its own admission rather than the route's start, `feed`/`finish` plus a release-then-reap step that frees the session's `max_sessions` slot, and an idle clock (`touch`/`idle_deadline`) measured only from input the session actually took in. The multiplexing WHIP and RTMP ingest loops now share it instead of each carrying a copy.
- `ingress::ListenDriver::listener`: read access to the listener a driver owns.
- `Trunk::open_segment`: the lowest segment above the last closed one that has resident parts.

### Fixed
- Track-change markers are evicted by the `Timed` ring rather than by their own small log: a marker stays until the oldest retained sample is at or past the next, so a cursor starting anywhere in the retained window reads each sample under its governing marker, never the oldest retained one (audit A11-2). `TRACK_CHANGE_LOG_CAPACITY` is now a 1024-entry hard cap for pathological flapping; a cursor that needed a marker it evicted gets the new `SampleCursorItem::TracksLagged { skipped, generation, tracks }`, which drops the ungoverned samples and carries the current track set.
- A `SampleCursor` that fell more than the track-change log behind is now handed the oldest retained `SampleCursorItem::TracksChanged` at once instead of reaching it only after the samples before its position, so it learns a complete track set rather than missing the evicted changes silently (audit A10-4).
- `SampleCursorItem::TracksChanged { generation, tracks }`: `TrunkWriter::set_tracks` is now an in-band event in the `Timed` stream, so a consumer switches track set exactly between the last sample published under the old set and the first under the new one, instead of racing `Trunk::track_generation` against the ring (audit A9-4).
- `AdmittedDriver::with_session`/`session_parts` now check admission before touching `progress`, so an unknown/reaped id returns `None` without inserting a progress entry.
- `SampleCursor`: back-to-back writer re-issues with no data between them report exactly one `Discontinuity`, as documented.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `timed-metadata` 0.9 -> 0.10, `transmux` 0.30 -> 0.31.
- New sibling dependencies: `broadcast-hls` 0.7, `caption-convert` 0.6, `container-probe` 0.4, `dvb-si` 14.

## [0.10.0] - 2026-11-07
### Added
- `ids::Generation`, the init-segment generation newtype, next to `SegmentSeq`/`PartIndex` (c2 L5).
### Removed
- BREAKING: `Trunk::sparse_len` and `Trunk::event_len` are now test-only (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `timed-metadata` 0.8 -> 0.9, `transmux` 0.29 -> 0.30. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.9.0] - 2026-11-03

### Changed
- Builds against `transmux` 0.29 (was 0.28); no functional change in this crate.

## [0.8.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`transmux` 0.27 -> 0.28, `timed-metadata` 0.7 -> 0.8). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Changed
- Dependency `parking_lot` 0.12 -> 0.13.

### Added
- `Trunk::segment_start_time(&self, seq) -> Option<MediaTime>` — reported start of a segment on the 90 kHz source clock (issue #1423 B1); `None` when never reported or evicted from the bounded table.

## [0.7.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Fixed
- `IngestDriver::programs()` iterates in ascending `ProgramId` order (the program map is a `BTreeMap`, was a `HashMap`), so the order in which a caller drives per-program work is reproducible across processes.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `scte35-splice` 3 -> 4, `timed-metadata` 0.6 -> 0.7, `transmux` 0.26 -> 0.27). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed

- **BREAKING (#1188):** new `media_plane::ids::{SegmentSeq, PartIndex}` newtypes (checked `checked_next`/`checked_add`/`checked_sub`/`checked_distance_from`, explicit `wrapping_next`/`saturating_next`, no operator impls that could overflow silently). `SegmentEntry::sequence_number`, `PartEntry::segment_number`/`part_index` (and their `new` arguments), `EventAnchor::Segment { segment_number }`, `Trunk::part_bytes`/`parts_in_segment`/`events_in_segment`/`last_closed_segment`, `SegmentWriter::next_sequence_number`/`note_segment_start`, `RetentionDriver::locate` and `NonMonotonicSequenceNumber::{attempted, last_published}` use them instead of `u32`, so a swapped segment/part argument is a compile error. At `u32::MAX` `next_sequence_number` saturates and a further segment is rejected (pinned by `segment_sequence_at_u32_max_saturates_and_rejects_the_next`).

- **BREAKING (#1159):** `TrackSelection::track_ids`, `TrunkWriter::publish(track_id, ..)`, `SampleCursorItem::Timed { track_id }` and `SessionEvent::Sample { track_id }` use `transmux::TrackId` instead of `u32`.

## [0.6.0] - 2026-10-13

### Changed
- Dependency epoch bump: optional `transmux` 0.25 → 0.26 (the `transmux` feature). No other change.

## [0.5.0] - 2026-10-05

### Added
- `Trunk::time_anchor()` — public getter for the wall-clock anchor the
  trunk's event log has been given via `SegmentWriter::set_time_anchor`,
  returning `None` until one has been set. Needed by `hls-runtime` 0.7.0
  to build a `timed_metadata::Timeline` for `EXT-X-DATERANGE` rendering
  (issue #965).

- `Trunk::waiter_slot_freed() -> Option<SlotFreedFuture>` — resolves the next
  time a `Trunk::listen` waiter slot is freed (its `ProgressListener` dropped),
  or `None` when a slot is free now. Lets a caller that got `None` from
  `listen()` park on the event (raced with its own cancellation) instead of
  sleep-polling for a slot; `WaiterSlot::drop` now notifies it (W2b-1 B10b).
  `event_listener::EventListener` is re-exported as `SlotFreedFuture` so the
  return type is nameable without a direct dependency; because that puts a
  third-party type in the public API, an `event-listener` MAJOR bump would be a
  `media-plane` MAJOR-class change.
  `WaiterSlot::drop` notifies a DEDICATED `slot_freed` event (never the shared
  `progress` event — doing so woke every waiter and caused a ping-pong
  wake-storm), and only as many waiters as slots freed.
- `SegmentWriter::try_publish_segment` — non-blocking alternative to
  `SegmentWriter::publish_segment` for the one case that can stall
  (`ArchiveOverrun::StallIngest`); returns `Err` instead of blocking or
  losing the entry (issue #1082).
- `SegmentWriter::next_sequence_number` — the `sequence_number` a fresh or
  re-issued `SegmentWriter` must resume numbering from (issue #1082).
- `SegmentWriter::expire_stalled_pins` — non-blocking: forces every
  `ArchiveOverrun::StallIngest` pin currently blocking eviction to give up
  (terminated, the same signal the bounded blocking wait already uses),
  for a caller with its own non-blocking retry queue that tracks its own
  elapsed wait rather than making one blocking call (issue #1082).
- `SampleCursorItem::Discontinuity` — reported once, positioned between a
  dropped `TrunkWriter`'s last sample and its replacement's first, when the
  write handle is re-issued after a source reconnect. Never reported for a
  handover a given cursor could not have observed any continuity across
  (one recorded at or before that cursor's own subscribe position), and
  gated per-class so neither `Timed` nor `Sparse` data from the new writer
  can overtake it (`SampleCursorItem` is `#[non_exhaustive]`, so this is
  additive) (issue #1082).
- `SampleCursorItem::HandoversLagged { skipped }` — a cursor that falls more
  writer hand-offs behind than the (small, fixed) backlog retains now
  reports it distinctly instead of silently catching up and losing the
  report entirely (issue #1082).
- `IngestDriver::session_mut` — mutable access to the driver's session, for
  an out-of-band signal a `Stage` has no input variant for (`dash_pull`
  uses it to abandon a live-edge segment whose tolerated-`404` retries ran
  out) (issue #1083).
- `benches/trunk_contention` (criterion): 1 publisher x N = 1, 4, 16, 64 cursors.
- `tests/no_handroll_guard.rs`.

### Changed
- `Trunk`'s state lock and the `StallIngest` back-pressure `Condvar` are now `parking_lot` (no poisoning; `lock_state` is now a one-line passthrough, the poison-recovery logic is gone). No public API change.
- Measured the single-lock contention with the new `trunk_contention` criterion benchmark; numbers and the lock-split decision are in `benches/RESULTS.md`: the pre-registered rule said SPLIT, a sample-group / segment-event-part-group split was implemented and measured (16 readers: 574 ns -> 1104 ns per publish), missed the >= 30 % gain bar and was reverted.
- Tests observe a parked `StallIngest` publisher directly (test-only probe) instead of sleeping or waiting a fixed 200 ms.

### Changed (breaking)
- `Trunk::writer`/`Trunk::segment_writer` are now **re-issuable**: the
  returned `TrunkWriter`/`SegmentWriter` releases its slot on `Drop`, so a
  later call succeeds again instead of permanently returning `None` after
  the first — previously a dropped writer orphaned every already-subscribed
  `SampleCursor`/`SegmentCursor` forever (nothing would ever publish into
  their rings again) (issue #1082).
- `SegmentWriter::publish_segment`/`SegmentWriter::try_publish_segment` now
  return `Result` and reject a `sequence_number` that is not strictly
  greater than the last one this `Trunk` accepted
  (`NonMonotonicSequenceNumber`/`TryPublishSegmentError`) — segment numbers
  are monotonic across every `SegmentWriter` a `Trunk` ever issues,
  including after a re-issue: an HLS media sequence number must never go
  backwards, and a restarted segmenter renumbering from 1 again previously
  made every query keyed on `sequence_number` alone
  (`Trunk::part_bytes`/`Trunk::parts_in_segment`/`Trunk::events_in_segment`/
  `RetentionDriver::locate`) resolve ambiguously. Use
  `SegmentWriter::next_sequence_number` to pick a valid number after a
  re-issue (issue #1082).
- `ReconnectPolicy::max_attempts` and `ReconnectPolicy::new` now take
  `NonZeroU32` instead of `u32`: the zero policy used to `assert!`-panic in
  the constructor, a hazard for a value that arrives from a config file; it
  is now unrepresentable (#1082).
- **Behaviour change:** `ByteMerge` `MergePolicy::Failover` now fails over
  from a primary that never spoke: the silence clock runs from the first
  message of either named source (`primary` or `secondary`; a third source
  does not count) until `primary` has spoken, so `next_deadline` is armed
  and, once `silence_timeout` elapses, `on_deadline` switches to `secondary`
  and its traffic is forwarded. Previously secondary was dropped forever
  and `next_deadline` stayed `None` (#1082).

### Fixed
- `RetentionDriver::locate` no longer reports a produced-but-not-yet-drained
  segment as `Evicted` — it compared against `Trunk::last_closed_segment`
  (which reports anything ever produced) instead of this driver's own
  pin-drain progress, so a segment still resident and pin-protected in the
  hot ring, simply not yet looked at by `drive`, was reported gone (issue #1056).
  The segment stuck in flight behind a `Busy` sink was still reported
  `Evicted` (its sequence is folded into the drain progress when polled); it
  is now `Hot` until handed off (#1056).
- Replaced 25+ `.expect("... poisoned")` call sites in `trunk.rs` (including
  one in a `Drop` impl) with a poison-recovering lock helper: a panic in one
  consumer while it held the trunk's state lock no longer poisons every
  later writer/reader call on the same `Trunk` (issue #1082).
- `SegmentWriter::publish_segment`'s `ArchiveOverrun::StallIngest` block is
  now bounded instead of unconditional — previously an unconditional
  `Condvar::wait` could deadlock a caller whose own thread also drives the
  `RetentionDriver` that would release the pin. If the bound elapses, the
  still-blocking pin is now **terminated** (`ArchiveOverrun::Terminate`'s
  own signal, reused) rather than silently falling back to ordinary `Gap`
  loss, which would have hidden that a pinned DVR consumer's stronger
  guarantee was broken (issue #1082).
- `SegmentWriter::try_publish_segment` no longer marks an
  `ArchiveOverrun::Terminate` pin terminated for an eviction that, because
  a *different* pin (`ArchiveOverrun::StallIngest`) forced the call to
  return `Err`, never actually happened this call (issue #1082).
- `EventLog`'s segment-boundary lookups (`try_resolve`'s `Segment` arm and
  `Trunk::events_in_segment`'s start boundary) now resolve a reused
  `segment_number` against its most recently recorded boundary instead of a
  stale, earlier one with the same number; `events_in_segment`'s end
  boundary is now the first start positionally after the chosen one, not a
  number lookup that could resolve to a stale, chronologically-earlier
  entry and invert the range (issue #1082).
- `Trunk::part_bytes`/`Trunk::parts_in_segment` now resolve a reused
  `segment_number` to its current, most-recently-published parts instead of
  a stale earlier round mixed in or returned outright (issue #1082).
- `IngestDriver::feed`/`IngestDriver::finish` now drain queued
  `SessionEvent`s before entering `HealthState::Failed` on error, instead of
  dropping events the session had already queued as part of the same call
  that ultimately failed it (issue #1082).
- `Trunk::parts_in_segment` no longer isolates "the current run" by scanning
  from the back of the part ring and stopping at the first non-matching
  entry. That approach assumed a segment's parts are always one contiguous
  run at the tail, which a live LL-HLS producer can legitimately violate —
  it may publish part `(N+1, 0)` while segment `N` is still open, landing
  it after `N`'s own parts in the ring. The from-the-back scan then hit
  `(N+1, 0)` first and reported *zero* parts for the still-open segment
  `N`, silently dropping its `#EXT-X-PART` tags from a served playlist.
  Now a plain filter over the whole ring, matched by `segment_number`
  alone.
- `ByteMerge::feed` no longer mutates failover state for a message it
  rejects with `QueueFull`: a rejected primary message used to reset the
  silence clock and reclaim the active source, so back-pressure on a
  discarded primary stream prevented failover (#1082).
- A `splice_schedule`-style `EventAnchor::Utc` instant earlier than the
  `TimeAnchor`'s timeline origin (or beyond `u64` ticks) is no longer
  clamped to a fabricated media time `0`/`u64::MAX`: the entry stays
  `EventAnchor::Utc` (unresolved), so a stale or replayed schedule can no
  longer appear "at the start of the stream" in `events_between` /
  `events_in_segment` (#1082).
- `egress` module docs no longer claim `Trunk` has no reader-side notify
  primitive or snapshot queries for parts/segments; they now point at
  `Trunk::listen`, `part_bytes`, `parts_in_segment` and `last_closed_segment`
  (#1082).
- `Trunk::part_bytes`/`Trunk::parts_in_segment` no longer scan the whole
  part ring under the trunk's state mutex on every call: a per-segment
  position index makes each touch only the requested segment's own parts,
  so a viewer's request rate no longer scales the ingest writer's lock hold
  time with `part_capacity` (#1082).
- Cursor ring indexing no longer uses wrapping `as usize` casts on
  `consumed - base` (checked `ring_offset`), and two `expect`s on pin lookups
  in `SegmentCursor::poll` became non-panicking `if let`s (#1134, #1082).

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.3.0] - 2026-08-05

### Added
- `TrunkWriter::set_tracks` now wakes `Trunk::progress` listeners (issue #781),
  so a `Trunk::listen` registration is notified when a track-set change arrives
  mid-stream — the same wake channel `SegmentWriter::publish_part`/`publish_segment`
  already use. Previously, `set_tracks` bumped `track_generation` but did not
  notify waiters, so a consumer polling on `listen()` could stall indefinitely
  through a mid-stream track addition.

### Changed
- Requires `transmux` 0.23 (epoch-pure caret bump from ^0.22; the
  `TrackSpec::program_number` field added in 0.23.0 is part of this
  crate's public API via `Trunk`).

## [0.2.0] - 2026-08-02

### Changed

- Requires `transmux` 0.22, which moved M3U8 playlist syntax out to the new
  `broadcast-hls` crate. **No API or behaviour change in this crate** — the
  bump exists because `transmux` crossed a pre-1.0 caret boundary (`^0.21` ->
  `^0.22`), and a dependent that keeps the old requirement lets a consumer
  resolve two incompatible `transmux` copies into one graph (issue #858).

## [0.1.2] - 2026-07-30

### Fixed
- Floor `timed-metadata` to `0.4.1`. The `^0.4` bucket also contains 0.4.0,
  which is built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [0.1.1] - 2026-07-30

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.1.0] - 2026-07-28

### Changed (pre-1.0 hardening)
- **`TapItem` is now `#[non_exhaustive]`.** It was the only public enum in this
  crate without it, while its two closest analogues — `SampleCursorItem` and
  `SegmentCursorItem`, the same shape of data interleaved with in-band loss
  reports — both carry it. The sample ring already distinguishes ordinary
  `Lagged` from escalated `Degraded`, so a second loss class on the tap is a
  plausible near-term addition, and adding a variant to a published exhaustive
  enum is breaking. Free to fix before 0.1.0 ships; not afterwards.
  - Note for downstream matchers, including **examples and integration tests
    of this crate itself**: those compile as separate crates, so the attribute
    applies to them exactly as to an external consumer. This crate's own
    `byte_tap_wire_observer` example and its fuzz target both needed a
    catch-all arm — each `panic!`s on an unrecognised variant rather than
    absorbing it, since silently counting a future loss class as delivered
    data (or as nothing) is precisely the miscount `TapItem` exists to
    prevent.

### Added (issue #808)
- **`Trunk::subscribe_from_backlog`**: a [`SampleCursor`] seek-to-past variant
  next to `Trunk::subscribe`, for a consumer built *after* samples it needs
  have already landed in the ring (e.g. a segmenter reacting to the very
  `feed` batch that also announced its program — MPEG-TS routinely carries
  the PMT and the first PES samples together). Starts each retention class
  (`Timed`/`Sparse`) independently at that ring's own current `base` (the
  oldest entry still resident), so replay is bounded by ring capacity, never
  unbounded, and never double-reports data already evicted before the
  subscribe call as this cursor's own loss. `Lagged`/`Degraded` still fire
  in-band for any loss *after* subscribing, exactly as for `subscribe`'s
  cursor. Carries the same fan-out warning as `subscribe` (writer cost is
  O(N) in cursor count — a cursor is per distinct consumer, never per peer).

### Changed (BREAKING — plan step 5a, round 3)
- **`IngestSession` no longer pins `Stage::In` to `&'a [u8]`, and gains an
  associated `Request` type.** The supertrait bound relaxes from
  `for<'a> Stage<In<'a> = &'a [u8], Out = SessionEvent> + Send` to
  `for<'a> Stage<Out = SessionEvent> + Send`, and `poll_transmit` now returns
  `Option<Self::Request>` rather than `Option<Bytes>`. `IngestDriver::feed`
  becomes generic over `S::In<'_>`; `IngestDriver::poll_transmit` returns
  `Option<S::Request>`. `ListenDriver::feed` deliberately keeps its `&[u8]`
  input (behind a `where L::Session: for<'a> Stage<In<'a> = &'a [u8]>`
  bound): every `Listener` implementor is a push accept over a byte-stream
  transport, never a pull source (which dials out via `Dialer`).
  - **Migration** (every implementor, one line): a byte-stream source adds
    `type Request = bytes::Bytes;` — no behaviour change. A pull source
    (`multimux::source::{hls_pull, dash_pull, smooth_pull}`) states its own
    honest shape instead, e.g. `type In<'a> = (HlsFetchId, &'a [u8]);
    type Request = ll_hls_runtime::client::Action;`.
  - **Why `Request` is opaque to the plane, and why an `Inbound` enum was
    rejected**: recorded in full in `ingress`'s module docs under
    *"Pull sources need a typed request/response identity (round 3)"*,
    replacing round 2's *"Known seam"* section. The short version: a
    per-source escape-hatch method would leave `Stage::feed` never called on
    a pull session while the trait bound still advertises it as the way in —
    **a type that lies about the contract it implements**; and a fixed
    `Inbound { Bytes, Response { id, .. } }` enum would force every stream
    source to match a variant that cannot occur for it *and* bake pull
    vocabulary (`ResourceId`/`Action`) into `media-plane`, which is exactly
    the protocol knowledge this crate exists to stay free of.
- **`IngestDriver::session()`** (new): read-only access to the driven
  session, for state a driver loop must observe that `SessionEvent`/
  `HealthState` cannot carry. Concretely: a pull source knows it has reached
  true end-of-stream from its own protocol bookkeeping (an `#EXT-X-ENDLIST`
  with every named fetch accounted for; a static MPD/manifest with every
  plan exhausted), whereas a byte-stream transport's "ended" signal is
  external and already known to the driver loop. `SessionEvent` gains no
  `Ended` variant for this, per its own "no variant without a correct
  producer" discipline.

### Added
- New crate: `media-plane`, the media-plane integration layer (plan step 3a-i).
- `ByteStage`: the pre-demux byte-to-byte stage contract, defined as
  `Stage<In<'a> = &'a [u8], Out = Bytes>` rather than a second drive trait
  (per the 2026-07-27 revision of `docs/superpowers/specs/2026-07-26-media-plane-architecture.md`
  §1.1). Validated to compile at MSRV 1.86.
- `no_std` + `alloc` crate skeleton with a `std` feature, mirroring `transmux`.
- `ByteTap` (plan step 3a-ii): a positional, non-blocking observer of bytes
  in the byte layer, yielding `(Bytes, Timestamp)` exactly as received —
  including bytes a demuxer will reject (bad sync byte, TEI set, bad CRC,
  unaligned framing) — via a bounded ring. The producer (`record`) never
  blocks and never grows the ring past its configured capacity; a slow
  consumer instead observes an in-band `TapItem::Lagged { skipped }` from
  `poll`, which cannot be missed the way a side-channel counter could be.
  `TapPoint::{Wire, PostTransform}` is descriptive metadata only. Not a
  `Stage` — it is fed and polled by different callers, not driven as one
  contract.
- `ByteMerge` (plan step 3a-ii): the one bounded multi-input primitive in the
  byte layer — `N` byte sources reduced to one output stream of discrete
  messages (never an undelimited byte soup). `MergePolicy::FirstArrival`
  interleaves every source in arrival order; `MergePolicy::Failover` prefers
  a primary source, switches to a secondary after a configurable silence
  timeout (reset by any primary message, so a single late arrival does not
  cause a spurious switch), and switches back to primary the instant it is
  heard from again. `MergePolicy` is `#[non_exhaustive]`; ST 2022-7 hitless
  switching (`Hitless2022_7`) is deliberately **absent, not stubbed** — it
  needs RTP sequence-number semantics this layer does not have and lands
  with #752. Per-source state and the output queue are both bounded
  independently of call volume (`MergeError::QueueFull` rejects outright
  once the queue is at its cap, rather than growing or evicting silently).
- `Trunk`, `TrunkWriter`, `SampleCursor` (plan step 3b-i, `std`-only): the
  sample path of the `Trunk` — the bounded sample ring, its single writer,
  and the cursor(s) that read it. Two independent retention classes,
  `RetentionClass::Timed` (regular-cadence media, ordinary count-bounded
  eviction) and `RetentionClass::Sparse` (irregular, semantically-critical
  entries such as SCTE-35 cues), each with its **own** capacity so a flood of
  `Timed` publishes can never evict a still-live `Sparse` entry. A `Trunk`
  has exactly one `TrunkWriter` (`Trunk::writer()` returns `None` on every
  call after the first); `TrunkWriter::publish` never blocks or rejects — a
  full ring evicts its oldest entry rather than waiting on a slow reader.
  `Trunk::subscribe()` returns a `SampleCursor` starting from "now"; loss is
  reported in-band via `SampleCursorItem::Lagged` (ordinary, `Timed`) or
  `SampleCursorItem::Degraded` (escalated, `Sparse` — the consumer's derived
  state is now wrong, not merely gapped), following `ByteTap`'s `TapItem`
  precedent so loss can never be skipped past via a side channel. Adds a
  `transmux` (`Sample`) dependency, `std`-gated: `spikes/trunk-bench`
  (spec §3.1) showed writer cost is O(N) in cursor count, so `subscribe()`
  documents — at the call site, not only in the module docs — that a cursor
  is for one distinct consumer of the stream, never one per peer of a
  one-to-many protocol; supported reader count is single-digit by design.
  Payload fan-out is a `Bytes` refcount bump on the production path (no
  `.slice()`/copy anywhere in this module), verified by pointer-identity
  assertion, not content equality.
- `SegmentEntry`, `SegmentCursor`, `ArchiveOverrun` (plan step 3b-ii,
  `std`-only): the segment log — a bounded, append-ordered log of finished
  media segments in playlist order, recorded alongside the sample ring on
  the same `Trunk`/`TrunkWriter`/one-`Mutex` shape. `SegmentEntry` reuses
  `transmux::SegmentMeta` for the discontinuity bit (embedding the whole
  type rather than copying the field out, so a future `SegmentMeta` field is
  picked up automatically) and adds the three fields nothing in `transmux`
  computes: `sequence_number`, wall-clock `duration`, and the segment's
  `timeline_position` on the trunk's absolute clock.
  `Trunk::subscribe_segments()` gives an ordinary, lossy-on-overflow cursor
  (`SegmentCursorItem::Lagged`, exactly `RetentionClass::Timed`'s contract);
  `Trunk::pin_segments(on_overrun)` gives a **pinning** cursor for a
  DVR/archive consumer that must not miss a segment. Resolves the DVR
  contradiction (a recording must not have a hole, but the writer must never
  block) as **losslessness from retention, not back-pressure**: a pinning
  cursor holds every not-yet-consumed segment retained up to
  `TrunkConfig::segment_capacity` — the same bound ordinary eviction uses,
  not a second independent knob — and when that bound is finally hit, the
  caller's chosen `ArchiveOverrun` decides what gives: `ArchiveOverrun::Gap`
  (default) evicts and reports `SegmentCursorItem::Gap` (a hole in the
  recording, stream survives); `ArchiveOverrun::StallIngest` applies real
  back-pressure — the *one* place in this design a reader may block the
  writer, opt-in and never the default; `ArchiveOverrun::Terminate` drops
  the cursor (`SegmentCursorItem::Terminated`) instead of gapping or
  stalling. Segment bytes are shared, not copied, across cursors on the
  production path, on the same terms and with the same pointer-identity
  test discipline as the sample ring's payload sharing. `SegmentEgress`/
  tiered `Retention` (plan steps 3d/3e) are not built here;
  `Trunk::pin_segments` is their documented attachment point.
- `EventAnchor`, `EventEntry`, `EventCursor` (plan step 3b-iii, `std`-only):
  the 90 kHz event log, completing the `Trunk` per
  `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §1.2 and
  resolving the architecture audit's **blocking finding B1** — rev 1's false
  claim that every event fits one absolute `i64` in track timescale, which
  is untrue for SCTE-35 `splice_schedule.utc_splice_time` (GPS-epoch UTC,
  not a media timestamp) and `emsg` v0's `presentation_time_delta`
  (segment-relative, unresolvable until the segmenter owns a boundary). The
  event log's reference clock is **90 kHz absolute**
  (`timed_metadata::MediaTime`), not any one track's timescale — a `Media`
  with several tracks at several timescales has no single track clock an
  event log could borrow. It carries `timed_metadata::TimedEvent` (owned,
  lossless, `#[non_exhaustive]`, already published at 0.4.0) verbatim rather
  than a parallel type; `mp4_emsg::EmsgBox<'a>` is borrowed and cannot be
  stored, `timed_metadata::SourcePayload::Emsg` already is its owned form.
  **The B1 fix itself is `EventAnchor`**: every entry is `Media` (already on
  the trunk's clock), `Segment { segment_number, delta }` (an `emsg` v0,
  stays exactly this variant — addressable by segment number only — until
  `TrunkWriter::note_segment_start` reports *that* segment's own start, and
  resolves against it specifically, never against whichever segment happens
  to be open), or `Utc { utc_epoch_ms }` (a GPS/UTC-only `splice_schedule`
  cue, stays exactly this variant, with **no fabricated media time**, until
  `TrunkWriter::set_time_anchor` gives the log a `timed_metadata::TimeAnchor`
  to translate through). Addressable **both** by media time
  (`Trunk::events_between`, half-open `[from, to)`) and by segment
  (`Trunk::events_in_segment`, via a small boundary table bounded by the
  same `TrunkConfig::event_capacity` rather than a second knob — the same
  "no second capacity knob" precedent `TrunkConfig::segment_capacity`
  already set for pinning) — both queries only ever return `Media`-resolved
  entries. `Trunk::subscribe_events()` gives a streaming `EventCursor` on the
  same one-`Mutex`, single-digit-reader-by-design, in-band-`Lagged`,
  writer-never-blocks shape the sample/segment cursors already established.
  Reuses `timed_metadata::Timeline`'s 33-bit PTS wrap-unroll rather than
  hand-rolling it; `timed-metadata` becomes a real (non-dev) dependency of
  `media-plane`.
- `Dialer`, `Listener`, `IngestSession`, `run_dial`/`run_listen` (plan step
  3c, `std`-only, new `ingress` module): the ingress traits and the generic
  drivers that pump them into a `Trunk`, so no protocol reimplements its own
  feed/poll/dispatch loop (every one of `multimux`'s nine sources hand-rolls
  this today). `IngestSession` is a `Stage<In<'a> = &'a [u8], Out =
  SessionEvent>` specialisation plus a `poll_transmit` hook, implemented
  explicitly (**not** blanket like `ByteStage`, which adds nothing — a blanket
  impl would make `poll_transmit`'s default impossible to override, breaking
  the handshake mechanism it exists for; documented on the trait).
  - **Establishment is sans-IO, through the ordinary pump.** `Dialer::dial`
    performs **no I/O and completes no handshake** — it constructs a session
    in a not-yet-established state along with its first outbound request. The
    handshake then completes through the same feed/poll pump as everything
    else: `poll_transmit` out, `Stage::feed` in, until the session emits
    `SessionEvent::Established`. This mirrors `rtsp-runtime`'s existing
    driveable `ClientSession` (request builders return bytes to send,
    `handle_data` consumes replies and returns events, phase readable via
    `state()`) rather than inventing a second pattern, and keeps tokio out of
    the layer: an earlier revision had `dial()` "perform the whole
    connect/handshake", which only ever fit sources whose connect is purely
    local and would have forced an executor bridge for RTSP/SRT-caller/TS-UDP.
    A separate `PendingSession` type was considered and rejected (it would
    duplicate `feed`/`poll_transmit`/`next_deadline`/`on_deadline` for one bit
    of state; `rtsp-runtime` does not do it either) — the phase is visible as
    `HealthState::Establishing` vs `Live`.
  - **The handshake is bounded** by `HandshakePolicy::establish_by`, an
    absolute caller-supplied `Timestamp`; past it a still-establishing session
    terminates as `HealthState::HandshakeTimedOut { deadline }` and, in a
    `ListenDriver`, is **reaped**, freeing its `max_sessions` slot — so a flood
    of half-open connections cannot squat the bound. A deadline rather than an
    attempt/pump-iteration cap because the failure mode is wall-clock (matching
    `multimux`'s already-proven `IngestTimeouts::connect`) and because a real
    RTSP handshake is DESCRIBE + SETUP × N + PLAY with N unknowable up front,
    so any fixed iteration cap is either too small for a real multi-track SDP
    or too large to bound anything. `IngestDriver::next_deadline` surfaces it
    while establishing; per this crate's sans-IO rule there is no internal
    timer.
  - **B5 (the program dimension)**: `SessionEvent::NewProgram` may be
    announced at any point in a session's lifetime, not only at the start.
    `IngestDriver`/`ListenDriver` mint a fresh `Trunk` per `ProgramId` the
    instant it is announced — including a second program on an already-live
    connection — closing the gap `multimux::source::ts_udp::TsUdpSession`
    has today (a post-connect `DemuxEvent::TrackAdded` is only logged and
    dropped).
  - **EOF vs failure**: `HealthState<E>`
    (`Establishing`/`Live`/`Ended`/`Failed(E)`/`HandshakeTimedOut`) fixes the
    bug that made `ll_hls_runtime::server::store::HealthState::Failed`
    unproducible — `multimux::origin::supervisor::supervise` today folds a
    clean `run_pipeline` EOF and a real error into the same `Reconnecting`
    transition. `Stage::finish` returning `Ok(())` drives `Ended`;
    `feed`/`finish` returning `Err` drives `Failed`, carrying the concrete
    error rather than a formatted string. `HandshakeTimedOut` is deliberately
    *not* folded into `Failed`: a handshake that never progressed produced no
    session error to carry, so inventing an `E` would mean fabricating one.
  - **`max_sessions` is a hard bound, enforced by `ListenDriver`**, not by
    each `Listener` implementation: once `max_sessions` sessions are
    admitted, every further accepted connection is dropped immediately,
    before being fed a single byte — never queued, never buffered.
  - **Reconnect is bounded and caller-chosen**: `ReconnectPolicy` bounds how
    many times `DialSupervisor` retries `Dialer::dial`; it never sleeps or
    decides backoff duration itself (`DialAttempt::Exhausted` is an `O(1)`
    no-op once `max_attempts` is spent — a permanently-failing dialer cannot
    spin or grow).
  - **Known seam, recorded not solved**: `multimux`'s HLS/DASH/Smooth *pull*
    sources are request-driven (playlist reload timer + whole-object GETs), not
    stream-driven. `feed(&[u8])` is fine for them (`Stage` says nothing about
    chunk size), and `next_deadline`/`on_deadline` already *is* a reload timer;
    the real gap is that `poll_transmit() -> Option<Bytes>` cannot express
    "GET this URL". That wants a request-*addressing* type, not a second drive
    model or a pull-shaped sibling trait — deferred to Step 5, when the first
    real caller exists.
- `ServedEgress`, `PushEgress`, `SegmentEgress` (plan step 3d, `std`-only, new
  `egress` module): the three egress traits, kept separate rather than unified
  because they are structurally different operations — resolve a request
  (`ServedEgress`), stream existing samples (`PushEgress`), consume finished
  segments (`SegmentEgress`) — not three configurations of one interface (see
  the module docs for why a merge attempt forces an unreachable branch either
  way).
  - **`ServedEgress::resolve` takes no `&Trunk`**, correcting the architecture
    spec's pseudocode after reading `ll-hls-runtime/src/server/`: the segment
    log has only a moving `SegmentCursor`, no snapshot/random-access query the
    way the event log has `events_between`, so every real implementation would
    ignore a passed-in `&Trunk` and consult its own synced cache instead
    (exactly what `MediaStore` already does, fed by `add_segment`/`add_part`
    separately from its `resolve_*` read side). `resolve` is bounded instead by
    `AwaitPolicy`/`EgressResponse::Await`, mirroring
    `HandshakePolicy::establish_by`'s absolute-deadline shape; `Trunk` has no
    reader-side notify primitive today (only a writer-side `Condvar` for
    `ArchiveOverrun::StallIngest`), so an adapter must poll-with-backoff bounded
    by the same policy — recorded as a gap for Step 4 to decide on, not solved
    here.
  - **`EgressResponse::Await` is bounded by construction**: `AwaitPolicy::expired`
    and `EgressResponse::pending` are real, mutation-tested code (not a
    documented convention) that turns "not ready" into `Await` before a
    caller-chosen deadline and `NotFound` after it — a hostile client asking
    for a part that never arrives cannot park a request forever.
  - **`PushEgress`** owns exactly one `SampleCursor` (never one per peer,
    matching `Trunk::subscribe`'s O(N)-in-cursor-count finding) and `send`
    takes one `&SampleCursorItem` per call (including `Lagged`/`Degraded`),
    reusing the cursor's own item type rather than inventing the architecture
    spec's unimplemented `TrackBatch`. `poll_transmit` mirrors
    `IngestSession::poll_transmit`'s `None`-default exactly.
  - **`PushEgress::renegotiate`** is the mechanism issue #781 needs (a
    mid-stream track addition currently cannot reach a running segmenter):
    given the current `&[TrackSpec]`, it returns `NegotiationOutcome::Accepted`
    with the new selection, or `NegotiationOutcome::Refused { reason }` when
    the output cannot honour the change without breaking an already-established
    peer contract (an answered WHEP SDP offer, an already-published DASH
    `Period`) — a truthful, in-band refusal rather than a silent drop or a
    fabricated `Accepted`.
  - **`SegmentEgress::on_segment`** takes `&SegmentCursorItem` verbatim,
    reusing 3b-ii's pinning/`ArchiveOverrun` rather than reimplementing it; the
    architecture spec's sketched `on_manifest(&ManifestSnapshot)` is
    deliberately not included — no concrete DVR/MABR/ROUTE/Smooth producer
    exists yet to shape a single `ManifestSnapshot` type honestly.
- `Trunk` live-part log and reader-wake primitive (plan step 3b-iv,
  `std`-only): the two gaps step 3d found while reading
  `ll-hls-runtime/src/server/` before finishing the egress traits, closed so
  Step 4 can actually render blocking-reload decisions from `&Trunk` instead
  of keeping `MediaStore` as a parallel store.
  - **`PartEntry`/`TrunkWriter::publish_part`**: a fourth bounded ring
    (`TrunkConfig::part_capacity`) holding parts of the segment currently
    being written — RFC 8216bis §4.4.4.9's independently-fetchable CMAF
    chunks — addressed directly by `(segment_number, part_index)` via
    `Trunk::part_bytes`/`Trunk::parts_in_segment` (the live-part
    counterparts of `Trunk::events_between`/`events_in_segment`), not a
    moving cursor: a `ServedEgress` resolves *random* part requests, it does
    not stream every part ever produced. `Trunk::last_closed_segment` closes
    the companion gap (distinguishing "segment N is closed" from "segment N
    merely has live parts", RFC 8216bis's bare-`_HLS_msn` condition).
  - **Segment close does not touch the part log** — a deliberate choice,
    not an oversight: `TrunkWriter::publish_segment` never evicts or
    transforms that segment's parts, so a client requesting a just-rolled
    part gets exactly the same `Some(bytes)` answer as before the close,
    closing the exact preload-hint race `ll_hls_runtime::server::MediaStore`'s
    `recent_parts` buffer exists to patch — without `MediaStore`'s
    second, independently-tuned "recently closed" bound chained after the
    first. A part is reclaimed only by `part_capacity`'s ordinary
    evict-oldest bound, whether its segment is open or closed.
  - **`Trunk::listen`/`ProgressListener`**: a bounded reader-wake primitive
    wrapping `event_listener::EventListener` — the same runtime-agnostic
    primitive `ll_hls_runtime::server::MediaStore::listen` already returns,
    reused rather than hand-rolled, so a `ServedEgress` adapter ports
    mechanically (`.await` under any executor, or
    `ProgressListener::wait_deadline` with none). `publish_part`/
    `publish_segment` wake registered listeners via `Event::notify`, which
    never waits for a listener to actually resume — the writer-never-blocks
    invariant holds for the wake channel exactly as it does for every data
    ring in this module. `Trunk::listen` refuses (`None`) once
    `part_capacity` concurrent registrations are outstanding — reusing that
    bound rather than adding a sixth, independent one — deliberately sized
    for "one registration per distinct consumer" (mirroring
    `Trunk::subscribe`'s fan-out rule), not one per remote peer; an adapter
    serving many viewers takes one registration and fans the wake-up out to
    its own peers itself.
  - `TrunkConfig::new` now takes a fifth `part_capacity` argument
    (**breaking**, pre-1.0).
- **`TrunkConfig`'s five capacities are now `NonZeroUsize`, not `usize`**
  (**breaking**, pre-1.0 — both the `TrunkConfig::new` signature and the five
  public struct fields, so a zero cannot be reintroduced by field assignment
  after construction). `Trunk::new`'s five `assert!(… > 0)` panics are
  **removed**: a zero capacity is now unrepresentable rather than rejected at
  run time.
  - Fixes an inherited inconsistency with `transmux::ProgressiveDemux::new`,
    which was deliberately changed from panicking-on-zero to fallible
    construction — the opposite rule two crates over made the API feel
    arbitrary.
  - Fixes a real operational hazard, not just a style point: `multimux` takes
    its routes from a JSON config file, so once trunk capacities become
    operator-configurable (Step 5) a stray `0` would have panicked the server
    process. A `serde` deserialize of `0` into a `NonZeroUsize` field instead
    fails as an ordinary config/deserialization error at the parse boundary,
    with no hand-written check anywhere.
  - `NonZeroUsize` was chosen over a fallible `TrunkConfig::new -> Result`
    because `TrunkConfig` (unlike `ProgressiveDemux`) has no error type and
    does not otherwise return `Result`, so `Result` would mean inventing a
    construction error and threading `?`/`unwrap` through every call site to
    encode one bit the type system carries for free — and the invariant lives
    in the signature, where a reader sees it without reading the docs.
  - The five `zero_*_capacity_panics` tests are **deleted** rather than
    rewritten: they asserted a panic that can no longer occur, and a rewritten
    version would only be asserting that `NonZeroUsize::new(0)` returns `None`
    (a `core` property, not this crate's).
- `Retention`, `SegmentSink`, `RetentionDriver`, `SegmentLocation`, `SinkOutcome`
  (plan step 3e, `std`-only, new `retention` module): the hot/cold archive
  policy layered on top of the segment log — the last functional piece of the
  plane (step 3f is acceptance furniture only).
  - **`SegmentSink` is sans-IO**: `offer(&SegmentEntry) -> SinkOutcome` touches
    no filesystem, socket, or executor; a real disk/object-store adapter (Step
    5) does its actual I/O entirely behind that synchronous boundary.
  - **`Retention::Tiered { on_overrun, cold_window }` reuses `ArchiveOverrun`
    verbatim**, not a parallel enum: `RetentionDriver` is built directly on
    `Trunk::pin_segments(on_overrun)`, so the same three-way Gap/StallIngest/
    Terminate trade 3b-ii already proved governs this layer too. Only
    `cold_window` (a `Duration`, not a `NonZeroUsize` — it bounds an eviction
    deadline, not a ring's structural capacity) is genuinely new state; the
    plan sketch's `hot`/`cold` fields are `ArchiveOverrun` (reused) and
    `SegmentSink` (supplied separately, at `RetentionDriver::new`, since a
    sink is a caller-supplied handle, not `Copy` policy data) respectively.
  - **A failing or slow sink cannot stall ingest**: `TrunkWriter::publish_segment`
    has no reference to `SegmentSink` at all — a structural guarantee, not a
    race defended against — and `RetentionDriver::drive` holds at most one
    `SegmentEntry` awaiting hand-off (`RetentionDriver::pending_len` is always
    `0` or `1`), never polling its pinning cursor for the next segment while
    one is stuck on `SinkOutcome::Busy`. No second bounded queue was added for
    this: everything still queued behind a stuck hand-off stays inside the
    trunk's segment log, already bounded by `segment_capacity` and already
    governed by `on_overrun`.
  - **Cold segments stay addressable — "cold, ask the sink"** (issue #746,
    DVR/catch-up): `RetentionDriver::locate(sequence_number, now)` resolves to
    `SegmentLocation::Hot` (still, or not yet, on the trunk's ordinary hot-ring
    path), `SegmentLocation::Cold` (handed off and still inside `cold_window`
    — this crate does not hold the bytes; the caller resolves them through its
    own sink), or `SegmentLocation::Evicted` (gapped before hand-off, or aged
    out of the cold window). Reuses `Trunk::last_closed_segment` for "has this
    sequence number even been produced yet" rather than tracking a second,
    parallel high-water mark.
  - The cold-tier ledger is bounded by `cold_window` itself (purged on every
    `drive`/`locate` call), the temporal analogue of `segment_capacity`'s
    count-based bound on the hot ring — not a second, independently-tuned
    count knob.
- Step 3f: `docs/CRATE-ACCEPTANCE.md` furniture — no behaviour change.
  - Three fuzz targets in the shared `fuzz/` crate: `media_plane_byte_merge`
    (arbitrary `feed`/`poll`/`on_deadline` sequences under both
    `MergePolicy` variants, asserting the output queue bound holds),
    `media_plane_byte_tap` (arbitrary `record`/`poll` interleavings,
    asserting the ring bound holds and every recorded item is accounted for),
    and `media_plane_ingest_driver` (a fuzzer-scripted `IngestSession`
    driving `IngestDriver`'s program/track dispatch). Each ran >=1M
    executions with zero crashes.
  - `tests/label_coverage.rs` (issue #204 drift-guard): every current public
    enum in this crate is either a `thiserror` error or a data-carrying ADT,
    not a decoded external-spec token, so the skip-list is comprehensive and
    documented per-enum; `CachePolicy` (already labelled) is the one
    exception.
  - Two real-fixture examples (`examples/ingest_trunk_playback.rs`,
    `examples/byte_tap_wire_observer.rs`), both reading the shared
    `fixtures/ts/h264_aac.ts` real broadcast capture via `std::fs`, not
    `include_bytes!` or synthetic bytes.
  - `.github/workflows/release-media-plane.yml`: this crate's own release
    lane, modelled on `release-transmux.yml`.
  - `[package.metadata.docs.rs]` now sets `rustdoc-args = ["--cfg",
    "docsrs"]`, and `src/lib.rs`/`#[cfg(feature = "std")]` items gained
    `doc(cfg(...))` pills, so docs.rs shows which API needs `std` instead of
    silently building only the byte layer's docs.
  - Crate-root docs and README corrected to reflect that this crate is now
    functionally complete through step 3e (previously stale text still said
    ingress/egress/retention were "later steps... deliberately absent"), and
    to state plainly that only the byte layer is `no_std` + `alloc` — `Trunk`
    and everything built on it require `std`.
- **`SessionEvent::TracksChanged` — mid-stream track-set changes now reach
  the `Trunk` (issue #781, closing the ingress→`Trunk` half).** A new
  `#[non_exhaustive]`-preserving variant, `TracksChanged { program:
  ProgramId, tracks: Vec<TrackSpec> }`: `tracks` is the **complete
  replacement set**, not a delta (a PMT carries the whole elementary-stream
  list on every version bump, so a full snapshot is idempotent and immune to
  delta-ordering bugs — a consumer diffs against the previous
  `Trunk::tracks()` snapshot itself if it needs to know which track
  appeared). `transmux::DemuxEvent::TrackAdded`/`TrackRemoved`/`TrackUpdated`
  already own the finer-grained, demux-layer shape; this layer deliberately
  does not mirror them.
  - `Trunk` gains a current track set (`Trunk::tracks() -> Arc<[TrackSpec]>`,
    a cheap `Arc` clone) and a monotonic `Trunk::track_generation() -> u64`,
    bumped by exactly one on every write, so a consumer can detect "the track
    set may have changed" by comparing two `u64`s instead of diffing two
    `Vec<TrackSpec>`s.
  - `TrunkWriter::set_tracks(Vec<TrackSpec>)` (new): the write side —
    replaces the set wholesale, bumps `track_generation`, and wakes any
    `Trunk::listen()` registration through the same broad `progress` channel
    `SegmentWriter::publish_part`/`publish_segment` already use.
  - `IngestDriver`'s internal `drain()` now seeds a freshly-minted `Trunk`'s
    track set from `NewProgram`'s own `tracks` field (**previously
    discarded** — the match arm bound it with `..` and a `Trunk`'s track set
    stayed permanently empty) and applies a later `TracksChanged` to the
    already-admitted `Trunk` for that program. A `TracksChanged` for an
    unannounced program is a dropped contract violation, not a panic —
    exactly `SessionEvent::Sample`'s existing "unannounced program" path,
    reused rather than duplicated.
  - Strictly ingress→`Trunk` plumbing: whether/when to admit a newly-appeared
    track into an egress manifest (LL-HLS/DASH rendering) is a separate,
    deliberate decision left to its own issue.
### Fixed
- **A repeat `SessionEvent::NewProgram` no longer strands existing
  subscribers or discards the DVR window.** `IngestDriver::drain()`'s
  `NewProgram` arm called `Trunk::new` unconditionally, so re-announcing an
  already-admitted program replaced that program's entry in the driver's map.
  Because `Trunk` is a cloneable `Arc` handle, nothing errored: every cursor
  already issued to consumers kept reading the **orphaned** `Trunk` the writer
  no longer targets, so the stream silently stopped — far harder to diagnose
  in production than a crash — and whatever the old `Trunk` still buffered
  (samples, segments, parts, and therefore the DVR window) went with it. A
  re-announcement is a restatement of a program's tracks, not a new program,
  so it now defers to the same in-place update path `TracksChanged` uses.
  Covered by a test that asserts continuity from the *subscriber's* side (a
  cursor subscribed before the re-announcement must still receive samples
  published after it) — a track-set assertion alone would not catch it.
- **`max_programs`: bound the number of `Trunk`s `IngestDriver`/`ListenDriver`
  will mint per session** — the fifth unbounded-allocation vector shipped
  from this codebase. `SessionEvent::NewProgram` previously minted a fresh
  `Trunk` (five bounded rings) for every distinct `ProgramId` a session
  reported, with no cap on how many distinct ids one session could report;
  every ring was bounded, but the *count of `Trunk`s* was not, so a malformed
  or hostile multiplex announcing thousands of programs allocated thousands
  of trunks. `IngestDriver::new`/`ListenDriver::new`/`run_dial`/`run_listen`/
  `DialSupervisor::try_dial` now take a `max_programs: NonZeroUsize`,
  enforced in exactly one place (`IngestDriver`'s internal `drain()`),
  mirroring where `max_sessions` is already enforced — structural, not a
  per-`IngestSession`-implementor discipline. The `(max_programs + 1)`th
  program is **refused, not fatal**: it gets no `Trunk` (no `Trunk::new` call
  happens for it at all) and its later `Sample`s are dropped via the
  already-existing "sample for an unannounced program" path, while every
  already-admitted program keeps flowing — refusing was chosen over failing
  the whole session so a 200-program hostile/malformed multiplex cannot take
  down ingest for the programs a real caller asked for. The refusal is
  **reported**, via a new monotonic `IngestDriver::refused_program_count()` /
  `ListenDriver::refused_program_count(id)` counter (never a stored list of
  refused `ProgramId`s, which would just move the same unbounded-growth shape
  from `Trunk`s to a `Vec`) — never a silent drop. `DEFAULT_MAX_PROGRAMS`
  (`64`) is provided as a documented, justified default (real DVB MPTS run
  single-digit to low-tens of programs; ATSC/cable can run higher) rather
  than requiring every caller to invent their own bare literal.
### Breaking
- `Trunk`'s single write handle is split by **ring group**, fixing a design
  hole found while porting real ingest sources: `Trunk::writer()` (one
  `TrunkWriter`, single-take) made it *structurally impossible* for anything
  other than the ingest driver to ever publish a segment or a part, because
  the whole `Trunk` had exactly one writer — so a segmenter (a component
  that needs to *read* samples via a `SampleCursor` and *write* the
  segments/parts it derives from them, at the same time) could not exist.
  The original doc's justification ("a second concurrent writer would
  silently interleave two unrelated publish sequences into one ring") is
  true, but only protects ordering *within a ring* — samples, segments,
  parts, and events live in different rings, so the single-writer rule was
  broader than its own reason.
  - `TrunkWriter` (via `Trunk::writer`, unchanged signature) now covers only
    the **samples + events** ring group: `publish`/`publish_event`. Held by
    the ingest driver, as before.
  - New `SegmentWriter` (via the new `Trunk::segment_writer`, also
    single-take via its own `AtomicBool`) covers the **segments + parts**
    ring group: `publish_segment`/`publish_part`/`note_segment_start`/
    `set_time_anchor` — moved off `TrunkWriter`. Held by whoever owns
    segmentation. `note_segment_start`/`set_time_anchor` are grouped here
    rather than split onto `TrunkWriter` because neither *appends* to the
    event ring (both resolve an already-published `EventAnchor::Segment`/
    `EventAnchor::Utc` entry in place), so this does not create a second
    appender for `TrunkWriter::publish_event`'s ring; `note_segment_start`
    specifically must live wherever segmentation lives, since only the
    segmenter can honestly report a segment's start (the literal B1 fix).
  - Uniqueness is unchanged in kind, only in scope: each ring group still has
    exactly one writer, guarded by the same `compare_exchange` pattern —
    two concurrent *sample* writers remain exactly as impossible as before.
  - The module docs are rewritten to state the invariant as it actually is
    ("one writer per ring group", not "one writer per `Trunk`") and to
    answer, rather than leave implicit, whether the split can let a
    consumer observe a segment before the samples that produced it: it
    cannot, because every ring still lives behind the one `Mutex<TrunkState>`
    this module has always used — splitting the write *handle* did not
    split the *lock* — see `trunk`'s module docs, "One writer per ring
    group, not one writer per `Trunk`".
  - Any caller matching on `TrunkWriter`'s method set (rather than calling
    `Trunk::writer()`/`.publish()`/`.publish_event()` directly) needs to
    take a second handle via the new `Trunk::segment_writer()` for
    `publish_segment`/`publish_part`/`note_segment_start`/`set_time_anchor`.
