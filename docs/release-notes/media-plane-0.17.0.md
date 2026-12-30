# media-plane 0.17.0

_Released 2026-12-30._

For live origins built on this crate, and for the cursor and segmenter that feed HLS, DASH and TS outputs: a video track can be replaced mid-stream, audio and video come back together after a gap, a discontinuity is marked on every output once, a long-lived program tracker no longer grows without bound, and paced file playout no longer stalls after a fixed number of samples.

## Headline fixes

- **The segmenter goes on when the source replaces its video track** (#5265). Removed tracks leave the running segmenter, audio goes on while the new video waits for its keyframe, and a re-announced track set continues numbering and time with a discontinuity mark.
- **Audio and video come back together after a gap in either** (#5260). When one track had no media, its next samples are placed by the source's own decode times; `SegmentEntry::without_media` (and `with_time_without_media`) states the part of a segment's duration without media, and `ProgramSegmenter` leaves that time out when the tracks have drifted apart. A stream without a gap comes out byte for byte as before. A programme with audio in its own rendition behaves as before.
- **A discontinuity is one mark per output** (#5239): `SessionEvent::Discontinuity`, `ProgramTracker::discontinuity`, `TrunkWriter::mark_discontinuity`, `SampleCursorItem::Discontinuity` and `PartEntry::discontinuous` carry it to every output, including separate audio and subtitle renditions. Two jumps in one `pump` are two marks; jumps found by both the cursor and the sample times are one.
- **A programme's state is released with its last track** (#5188): `ProgramTracker` keeps only the `ProgramId`, so a TS that renumbers its programme 65 000 times costs 0.2 s instead of 23 to 27 s. `IngestDriver` at `max_programs` gives the place of the programme longest without tracks to a new one instead of refusing every new programme.
- **Paced file playout**: a session no longer stops for good once `max_samples_per_drain` samples are due between two feeds (#5191); a pass releases no sample before its wall-clock start; a looped file whose pass has no length ends with a `Damage` instead of replaying without end.

## What is new

- `Trunk::segment`: one closed segment by sequence number, its bytes and `timeline_position` (#5314).
- `ProgramSegmenter` reports each segment's start as its earliest presentation time (the lowest PTS of the leading track); with B-frames the served event time was a composition offset off (#5314).
- `SessionEvent::Discontinuity`, `ProgramTracker::discontinuity`, `TrunkWriter::mark_discontinuity`, `PartEntry::discontinuous` (`with_discontinuous`), `TsIngestSession::damage` (#5239, #5187).
- `SegmentEntry::without_media`, `with_time_without_media` (#5260).

## Behaviour changes

- A displaced programme that returns has its old `ProgramId` and a new `Trunk`; compare `IngestDriver::trunk` with the value you hold (#5188).
- `SessionEvent::TracksChanged` with no track is announced only just before the next `NewProgram`, so a PMT change or a PAT that omits a programme for one repeat changes nothing for a viewer.
- A stream with a gap can produce one segment that lasts as long as the gap.

## Known issues

- After a source clock jump, sound and picture can stay apart where a track had late or missing media (#5298, #5310). Both issues exist in earlier versions.

## Upgrading

No API break. Outputs that marked discontinuities differently may now mark them once per output instead of twice.

---

Published from tag `media-plane-v0.17.0`.
