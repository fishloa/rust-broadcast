# dvr-runtime 0.4.0

_Released 2027-01-01._

For archives used by live DVR and catch-up: a catch-up request for an old segment no longer reads the whole archive (#5225), a catch-up playlist can be planned one period at a time so its memory does not follow the window (#5192), and a scan no longer clears the playlist cache of other readers. The crate has no API break of its own apart from `ArchiveError::EmptySegment`, which is removed; it takes a new minor version because it now builds on `media-plane` 0.17 and a segment without bytes no longer fails the recording.

## What is new

- `FsArchive::survey`, `advance`, `plan_catchup` (`fs::CatchupSurvey`, `fs::CatchupPlan`) and `period_in_passing`: plan a catch-up playlist over the archive or a window from the period index and write it one period at a time, with the same text as `read::merge`, `read::window` and `read::render_catchup` (#5192).
- `read::PeriodSummary` with `PeriodPlaylist::{summary, summary_from, segment}`, `read::CatchupSummary::observe_period`, `read::CatchupFold::{starting_at, skip}`; `FsArchive::indexed_periods`, `FsArchive::reads` (`fs::ArchiveReads`). `read::PlaylistError` and `read::ReadError` are now `Clone`.

## Fixed

- The cost of a catch-up request no longer follows the number of periods (#5225): 3 to 5 ms at 1000 periods and 90 to 300 ms at 40 000 are now under 0.1 ms. The directory listing is kept while its modification time stays the same; a period taken within 2 s of that time is not reused.
- `FsArchive::find` reads at most the playlist of the period that holds the number; an index entry is kept for every period (#5192).
- A damaged period is scanned once until its playlist or media file changes (#5192).
- A walk over the archive no longer empties the parsed-playlist cache for other readers (#5192).

## Behaviour changes

- A period that the archive already knows is not looked at again for a number above the one it starts at; damage to it later in place is found when one of its own numbers, or a playlist that lists it, is asked for (#5225).

## After an outage

A recording of a programme that lost its picture, its sound or both now keeps the time of the loss: segments and the playlist state it as time without media instead of one segment as long as the loss (#5267, #5310). The timeline (`timeline_position`, decode times, `EXT-X-PROGRAM-DATE-TIME`) goes on later by the time for which the source had no media; it stayed behind by every outage. A jump of the source's clock without an outage moves nothing.

What to do: none. `media-plane` 0.17 hands the segmenter the new rules; this version reads and writes the archive as before.

## Upgrading

This version requires `media-plane` 0.17 (which requires `caption-convert` 0.12): move `media-plane` 0.17, `hls-runtime` 0.19, `dash-runtime` 0.10, `dvr-runtime` 0.4 and `smooth-runtime` 0.7 together. One breaking change of this crate: a segment without bytes, which stands for time without media (a pause of the video), no longer fails the recording with `ArchiveError::EmptySegment`, and the variant is removed; the segment is not recorded, `WriterEvent::WithoutMedia` reports it, and the next segment opens a new period at its own time. The archive format is unchanged (#5310).

---

Published from tag `dvr-runtime-v0.4.0`.
