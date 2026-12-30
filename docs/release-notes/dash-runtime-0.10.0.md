# dash-runtime 0.10.0

_Released 2026-12-30._

For anyone playing live DASH, and for origins and ingest servers built on this crate. The headline fix: a live `SegmentTimeline` without `@startNumber` (common with `$Time$`) no longer stops after about three segments (#5252), and live playback now recovers from clock steps, restarts inside a Period, duplicate Period `@id`s, a stream that fails at the live edge, and every other stall listed below. The origin (`server`) now serves a track per `AdaptationSet` so browsers play DASH with sound, and Interface 2 recovery after 401/403 and Interface 1 takeover are new. The crate has no API break of its own; it takes a new minor version because the `server` feature now builds on `media-plane` 0.17.

## Headline fixes

- **A live `SegmentTimeline` without `@startNumber` plays on** (#5252). The attribute is 1 when absent, so each refresh gave the segments new numbers and the client took a new segment for one it had. A segment is now known by its place on the Period's timeline. `ResourceId::Segment::number` is still the `$Number$` while it grows, otherwise one more than the last requested.
- **Live Segment Sequences (`S@k`) play on**, with or without `@startNumber` (#5252).
- **A packager that restarts within its Period** (media time goes back, a new `@timescale` or `@presentationTimeOffset`, a moved `Period@start`) plays on with one `Output::Discontinuity` (#5258, #5299). A repeated Period `@id` is told apart by its start.
- **A clock set back**, or an MPD listing Periods going back below the one played, no longer replays what was accepted (#5193, #5296). A confirmed backward clock joins the live edge again or goes on after the last output segment with `Output::Discontinuity`. Doubt about a reading is bounded by the new `DashConfig::max_doubt` (2 minutes on every profile). An MPD older than the one held is taken after `max_doubt`; a `425` counts as failed after the same time; the clock is looked at again while segments are missing every `DashConfig::forced_resync_min_gap`.
- **One stream that fails at the live edge no longer holds up the others** (#5275). A stream leaves one place for every other one; every stream failing for longer than the time-shift buffer recovers; runs of failed segments are one `Output::Discontinuity`.
- **Alternate `BaseURL`s are kept** (#5286): a relative `BaseURL` of a Period, Adaptation Set or Representation is reached through every alternative above it, so a second CDN is used when the first fails. An imported MPD of a list presentation with an `@availabilityEndTime` is refused only once that time has passed.
- **A `@queryTemplate` with an opening `$` and no closing `$`** drops the Representation with cause `unusable_url` instead of being requested (#5294).

## Behaviour changes for users

- An MPD in which two Periods share an `@id` is now read, not refused; it is what "live playback goes on" needs.
- A repeated CMAF header that describes the same tracks is accepted as a repeat in Interface 1 sessions instead of being refused as `HeaderChanged` (#5224).
- An oversized object sent to Interface 1 ingest is answered `400` instead of `413` (#5224), in line with Interface 2.
- `Representation@bandwidth` in the origin's MPD is now the highest bit rate of the track's segments instead of always `1` (#5276).
- The origin opens a new Period after a segment that lasted longer than its media (`SegmentEntry::without_media`), so a player that joins after a gap finds the live edge (#5260).
- A segment requested again after a refresh is named as the new MPD names it; when its URL now names another segment, `DashClient::retry` reports `Output::SegmentLost` and returns `false` (#5252).
- `DashConfig::max_doubt` and `DashConfig::forced_resync_min_gap` are new; every profile sets both.

## What is new

- **Origin (`server`)**: a multiplexed program is one `AdaptationSet` per audio and video track when the host says it serves single tracks (`DashServing::serves_tracks`, `PeriodDocument::with_serves_tracks`), with names `track-{track_id}-{name}` (#5276). The source's first audio track gets `@selectionPriority="2"`.
- **`ingest::takeover`** (feature `server`): `Takeover` and `TakeoverTimings` decide when an Interface 1 source that restarted with other settings replaces the running session; `DashifIngestSession::{resume_segment, timeline}`, `SegmentHandle::{media, timeline}`, `SegmentStart`, `SegmentMedia`, `Timeline` (#5224).
- **`Sender::restart` and `CmafSender::restart`**: the Interface 2 sender starts a session again after `Stopped` (a 401 or 403): what waited is forgotten, the next init or header, media and manifest go up first (#5223).
- **`DashConfig::max_doubt`** (and `DashTimings`, `with_max_doubt`) (#5193).
- **`mpd::list::importable_at`**: `importable` at a known time (#5286).
- **`PeriodAnchor::without_media_ns`**, `PeriodCursor::time_without_media`, `DashState::rates`, `TrackRates::measure_tracks`.

## Other fixes

- An initialization segment the Interface 2 sender gave up is sent again with the next segment; it was never offered again (#5223).
- The Interface 2 receiver's eviction, playlist reference removal, the Interface 1 `mdat` scan and the Interface 2 upload offset lookup are now linear or faster: measured 11 s to 1.2 ms, 6.1 s to 0.12 s, 2.25 s to 10 ms, 5.7 s to 0.07 s (#5185, #5189).
- `selection::select` no longer copies inherited Segment information per Representation (up to 25.7 s for a hostile MPD, #5179); `resolve_segment_info_borrowed` gives the borrowed form.
- Representation switches with no poll in between no longer keep drained Representations (#5179).
- A clock reading that jumped and was corrected is followed; a late server, a smaller drift and the end of the presentation are not jumps (#5193).
- CMCD `nor` and the missing-last-segment test use the current MPD (#5252).

<!-- TODO(dash): DASH segment times (dash-runtime): headline and behaviour change, once the branch is merged -->

## Upgrading

No API break of its own. With the `server` feature this version requires `media-plane` 0.17 (which requires `caption-convert` 0.12): move `media-plane` 0.17, `hls-runtime` 0.19, `dash-runtime` 0.10, `dvr-runtime` 0.4 and `smooth-runtime` 0.7 together. Existing `DashConfig` defaults add `max_doubt` (2 minutes) from the profile. Hosts that implement `DashServing` get the old single-AdaptationSet MPD unless they return `true` from `serves_tracks`.

---

Published from tag `dash-runtime-v0.10.0`.
