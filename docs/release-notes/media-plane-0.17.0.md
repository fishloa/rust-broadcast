# media-plane 0.17.0

_Released 2026-12-30._

For live origins built on this crate, and for the cursor and segmenter that feed HLS, DASH and TS outputs: a video track can be replaced mid-stream, audio and video come back together after a gap, a discontinuity is marked on every output once, a long-lived program tracker no longer grows without bound, and paced file playout no longer stalls after a fixed number of samples. Sound and picture of a programme now start as far apart as the source has them. The crate has one small API break of its own (`AudioFollower::on_part_cuts`); it takes a new minor version because it now builds on `caption-convert` 0.12 (see Upgrading).

## Headline fixes

- **The segmenter goes on when the source replaces its video track** (#5265). Removed tracks leave the running segmenter, audio goes on while the new video waits for its keyframe, and a re-announced track set continues numbering and time with a discontinuity mark.
- **Audio and video come back together after a gap in either** (#5260). When one track had no media, its next samples are placed by the source's own decode times. A stream without a gap comes out byte for byte as before. A programme with audio in its own rendition behaves as before.
- **A discontinuity is one mark per output** (#5239): `SessionEvent::Discontinuity`, `ProgramTracker::discontinuity`, `TrunkWriter::mark_discontinuity`, `SampleCursorItem::Discontinuity` and `PartEntry::discontinuous` carry it to every output, including separate audio and subtitle renditions. Two jumps in one `pump` are two marks; jumps found by both the cursor and the sample times are one.
- **A programme's state is released with its last track** (#5188): `ProgramTracker` keeps only the `ProgramId`, so a TS that renumbers its programme 65 000 times costs 0.2 s instead of 23 to 27 s. `IngestDriver` at `max_programs` gives the place of the programme longest without tracks to a new one instead of refusing every new programme.
- **Paced file playout**: a session no longer stops for good once `max_samples_per_drain` samples are due between two feeds (#5191); a pass releases no sample before its wall-clock start; a looped file whose pass has no length ends with a `Damage` instead of replaying without end.
- **Sound and picture start in step** (#5339). `ProgramSegmenter` starts every track as far from the others as the source has it, in muxed fMP4, an audio rendition of its own, TS-HLS and DASH. Before, the first sample of every track was served at the same time, so a multiplex whose sound is behind its picture when the first key frame comes was out of step by that much for good. Sound that came before the opening picture and is timed after it is now kept. Sound timed before the first picture is served before it in a transport stream, whose first segment then holds as much sound as picture; in fMP4 it is not served and the picture stays at time zero. A programme whose tracks start together is served byte for byte as before.

- **Sound and picture stay in step after a clock jump** (#5298, #5310), also when one track has a gap at the jump, is delivered late, takes a new id there, or is an audio rendition of its own. One clock of the programme places every sample.

## What is new

- `Trunk::segment`: one closed segment by sequence number, its bytes and `timeline_position` (#5314).
- `ProgramSegmenter` reports each segment's start as its earliest presentation time (the lowest PTS of the leading track); with B-frames the served event time was a composition offset off (#5314).
- `SessionEvent::Discontinuity`, `ProgramTracker::discontinuity`, `TrunkWriter::mark_discontinuity`, `PartEntry::discontinuous` (`with_discontinuous`), `TsIngestSession::damage` (#5239, #5187).
- `file_stream::StreamContainer::reads_by_range`: whether the container's bytes are reached by absolute range (MP4 and Matroska). `multimux`'s file reader uses it.

## Behaviour changes

- LL-HLS parts of a stream with reordered pictures last 85 % to 100 % of the part target, as Apple's players require (`transmux` 0.35.5, #5355); the part target is no longer raised for such a stream.
- A displaced programme that returns has its old `ProgramId` and a new `Trunk`; compare `IngestDriver::trunk` with the value you hold (#5188).
- `SessionEvent::TracksChanged` with no track is announced only just before the next `NewProgram`, so a PMT change or a PAT that omits a programme for one repeat changes nothing for a viewer.
- A stream with a gap can produce one segment that lasts as long as the gap.
- A programme whose sound starts before or after its picture is no longer served with both at the same time (#5339): in TS-HLS the first segment may hold sound from before the picture; in fMP4 that sound is dropped.

## Outages

A source that loses its picture, its sound or both no longer costs the playlist one part and one segment as long as the loss (#5267, #5310). Playback goes on with what the source still delivers, and with both when they are back.

- **A loss of the video**: the sound goes on in LL-HLS parts within the part target and segments within the target duration, and the video comes back inside the running segment. The same holds for a picture that lasts longer than a part, as MPEG-TS, RTMP and RTP sources give before a loss. A still picture, as a screen share or slides have them, stays one part as long as itself: parts without video are cut only for a pause of more than four times the longest that the source's pictures had lately.
- **A loss of video and sound together**: the segment ends with its last media and a discontinuity follows. Nothing is put in for the time lost, and a hole shorter than a part target is no discontinuity. What is back first waits for the others for `SegmenterLimits::anchor_wait` (750 ms) at most and what they usually come behind; then it goes on without them, sound too while the picture never returns, and the time lost is stated without media. It does so also when the time that all of them lost is less than half of what one did.
- **After an outage** every track stands against the others as in the source, and the time stated is the source's, also when the tracks are lost or come back at different times, when one of several sounds is lost later, before the first segment has closed, with pictures of a low or uneven rate, and when the source delivers late after the outage. The tracks stood apart by the difference for good, up to the length of the loss. The last sound packet from before the outage, which a demuxer hands on only with the next one, is served before it.
- **A track whose samples are stated shorter than they are apart**, by less than 0.1 s each, stays with the others; once the difference is as long as a sample it is a gap. It added up for good: 6 s in a minute for pictures of a variable rate that are all stated to last 1/30 s.
- **The timeline after such a discontinuity** (`SegmentEntry::timeline_position`, decode times, and so `EXT-X-PROGRAM-DATE-TIME` and recordings) goes on later by the time for which the source had no media. It stayed behind by every outage. A jump of the source's clock without an outage moves nothing.
- **An audio rendition of its own** has the parts of the video playlist, with the same numbers and durations; one for which it has no sound is listed without media (`PartEntry::bytes` empty). The two playlists drifted apart by every loss. Segments without sound are listed before the one in which the sound returns, and the samples around a discontinuity are on their own side of it.
- **A subtitle rendition** states a discontinuity with the segment before it (`SegmentEntry::break_after`), as the other playlists do; its playlist had the tag only with the first part after it. Its cues lie where the pictures of the same source time lie, over several outages and jumps of the clock, however late the subtitles come; a cue that is open through an outage is in the segments on both sides of it, with its own start, and `X-TIMESTAMP-MAP` stays one value for the rendition.
- **With an audio rendition of its own**, the last pictures before a loss of the video that an MPEG-TS demuxer hands on only when the video is back are left out and reported as damage: hls.js 1.7.5 took them for the time at which they were listed and waited as long.
- **The clock of one track alone jumps**, on or back: that track stays beside the others, and nothing of it is left out. When all tracks jump, or a source starts again on another clock, each at its own time and also before all have been heard, they stay together. Where a source is fetched in pieces, a jump of one track by no more than two pieces may be taken for a loss, since nothing tells the two apart; that track is then off by the jump (#5267).
- **A classic TS output** keeps an outage as time without media in its segments, and with an IDR-only cut goes on at once; the time stays in `EXTINF`.
- **A track that goes on after samples dropped at a track change** (the wait for a key frame) is placed with their time left out at once; it was served early by that time until the other track got there. A track that steps to where the other one already is leaves a gap however far behind it usually is.
- **Two timeline jumps read by one `pump`** are two marks; the second was dropped. A separate audio or subtitle rendition carries the discontinuity on the segment with the same number as the video's; it had none. Two video tracks that jump together are one mark, also when read in separate `pump` calls.

New: `SegmenterConfig::live_multiplex` (`with_live_multiplex`; off at the start) and `SegmenterLimits::anchor_wait` (`with_anchor_wait`; 750 ms on every profile). For a source that delivers its tracks together as they are made, LL-HLS parts go on without the video once it has delivered nothing for that long while the sound went on; for other sources these parts come when the video is back. `SegmentEntry::break_after` (`with_break_after`) states that the source's timeline breaks after a segment, with the time for which the source had nothing. `SegmentEntry::media_start` (`with_media_start`) states the media time at which a segment starts; `dash-runtime` sets `@presentationTimeOffset` from it.

**Breaking:** `AudioFollower::on_part_cuts` takes `&[LeaderPart]` (each cut with the duration of the leader's part) in place of `Vec<PartCutReady>`; `LeaderPart` is `Debug` and `Clone` (#5310).

Known limits: where a source is fetched in pieces, a jump of one track by no more than two pieces may be taken for a loss, since nothing tells the two apart; that track is then off by the jump (#5267). After a loss of the video, the next one of up to four times its length is served like a still picture for a while (#5408). Pictures that come unevenly while all state the same length give short segments (#5411). In a playlist of pictures alone, beside an audio rendition of its own, the first still after moving pictures is left out where the source hands on every picture only with the next one.

What to do: a host that builds a `SegmenterLimits` from scratch sets `anchor_wait` (`SegmenterLimits::for_profile` has 750 ms) and `live_multiplex` if its source delivers both tracks together; nothing else changes.

## Upgrading

One API break of its own: `AudioFollower::on_part_cuts` (above). Raise `caption-convert` to 0.12 (and `ttml-subtitle` to 0.12 if you use it) in the same step, as this version requires `caption-convert` 0.12. `hls-runtime` 0.19, `dash-runtime` 0.10, `dvr-runtime` 0.4 and `smooth-runtime` 0.7 require this version; move them together. Outputs that marked discontinuities differently may now mark them once per output instead of twice.

---

Published from tag `media-plane-v0.17.0`.
