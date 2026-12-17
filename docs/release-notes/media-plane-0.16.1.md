# media-plane 0.16.1

_Released 2026-12-17._

`ByteMerge` gains `MergePolicy::Hitless2022_7`: SMPTE ST 2022-7 seamless protection switching over `st2022`'s `SeamlessMerger`, merging redundant RTP paths into one stream in sequence order and reporting each run no path delivered as `Damage` (#4536). An LL-HLS audio follower sizes its parts to the leader's actual part target, so they stay within `PART-TARGET` when the leader's reorder groups raise it (#4982), and a Matroska file whose every track is refused maps to `FileReaderError::NoPlayableSamples`. The unused optional `serde` dependency is gone; the feature stays as a no-op so enabling it still builds.

## Changes in detail

### Fixed

- An audio follower states whole audio frames covering the leader's own part target when the leader's is longer than the configured one (a reorder group longer than the target, transmux #4980), so its parts, cut at the leader's, stay within its `PART-TARGET`: `AudioFollower::set_leader_part_target`, called by `ProgramSegmenter` with each batch of leader part boundaries, and `take_part_target` hands out a new target when that changes it (#4982).
- The streaming file reader maps a Matroska demuxer refusing every track to `FileReaderError::NoPlayableSamples`, keeping the file-source error contract.

### Removed

- The unused optional `serde` dependency is gone; the feature remains a no-op so enabling it does not break the current epoch. Its only user was the already-removed `TsHlsIdrFallback` `Deserialize` impl (#4566).
### Added
- `MergePolicy::Hitless2022_7 { bounds }`: SMPTE ST 2022-7 seamless protection switching in `ByteMerge` (#4536), over `st2022::seamless::SeamlessMerger`. Each source is a path; the merged messages are the reconstructed RTP stream in sequence order. `ByteMerge::take_damage` returns each run of packets no path delivered and each message the merger skipped; `ByteMerge::finish` gives up the holes still waited on at the end of input. A hitless merge counts the packets it holds against `max_queued` (`MergeConfigError::HitlessQueueTooSmall` when the queue cannot hold `MergeBounds::max_waiting(num_sources) + 1`); reports are kept apart, at most `max_queued` of them, the oldest dropped and counted by `ByteMerge::damage_dropped` when `take_damage` is not called, so an unread report never blocks the stream. `MergeConfigError::Hitless` carries a bounds error from the merger. Depends on `st2022`.

### Documentation

- examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

---

Published from tag `media-plane-v0.16.1`.
