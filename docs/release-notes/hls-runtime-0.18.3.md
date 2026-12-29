# hls-runtime 0.18.3

_Released 2026-12-29._

For live HLS with and without low latency, and for origins that serve live HLS. The client no longer repeats segments from an older copy of a playlist, stops for good after an origin restart or when deltas return HTML, or requests an `EXT-X-GAP` segment; the origin now lists the right date ranges and marks the open segment correctly. In-band SCTE-35 events land at the right time on the served timeline.

## Behaviour changes for client users

- **An older copy of a live playlist is left alone** while newer media comes (#5222). A list is an old copy when every segment of it is remembered, it does not start where the memory starts, it is as long as the list held and at most `max_copy_lag` behind. Undated copies that came back a whole window behind or overlapped the newest window are never played (#5193). After `max_older_list_targets` without new media an older list that moves on is played, so an origin restart, a failover or an edge that stays behind is joined at most one Target Duration later than before.
- **An origin that restarts is joined again with one `Output::Discontinuity`** (#5193): a new timeline that restarts at an earlier time, or with an earlier date and lower Media Sequence Numbers. A segment on its way is fetched again when the new timeline names its number by another URI, byte range or key (#5222).
- **An origin that renames all its segments every two to three Target Durations plays** even when a segment takes that long to arrive (#5254).
- **An LL-HLS delta that cannot be applied** (after an outage) is followed by the full playlist at once (#5222); after `max_delta_refusals` refusals in a row, or delta answers of HTML, only full playlists are asked for.
- **A segment under `EXT-X-GAP` is not requested**; playback goes on with the next one and any discontinuity it carries comes first (#5286).
- **A playlist whose first request comes after the first segments have left the origin's ring begins without `EXT-X-DISCONTINUITY`** (#5254).
- **A playlist that hints the next part and its map gets both asked for ahead** (#5286); `HlsClient::awaits(id)` says whether a Part or Segment was asked for and has not come.
- **`VIDEO-RANGE` follows the alternative transfer characteristics SEI message**: a BT.2020 VUI with a preferred transfer of 18 is announced `HLG` (#5283). An AV1 HDR10+ track is announced with `SUPPLEMENTAL-CODECS` (`cdm4`), as an HEVC one (#5283).
- **Open segments**: the open segment of a low-latency playlist carries its `EXT-X-DISCONTINUITY` from its first part on (#5239).

## Behaviour changes for origin users

- `RECENTLY-REMOVED-DATERANGES` of an `_HLS_skip=v2` answer lists the date ranges that left the playlist within `CAN-SKIP-UNTIL` seconds (it listed the ones still in the playlist) (#5286).
- A date range whose span reaches into the window stays listed after its segment leaves, until its range ends before the window start (#5294); a range with unknown duration never ends.
- Inband SCTE-35 `emsg` boxes carry the event's time on the served timeline: the segment's earliest presentation time, read from the segment's own bytes, plus the event's distance from it (#5314). `segment_event_boxes_of` takes the segment bytes; a segment whose start is unknown gets no box.

## New

- `SUPPLEMENTAL-CODECS` with `cdm4` for AV1 HDR10+ (#5283).
- `ClientBounds::max_copy_lag` (2 minutes), `ClientBounds::max_remembered_segments` (256 on Embedded and Device, 1024 on Server and Headend), `ClientBounds::max_older_list_targets` (2), `ClientBounds::max_delta_refusals` (2), each with a `with_*` setter (#5193, #5222).
- `HlsClient::on_playlist_at(bytes, now)` and `HlsClient::awaits(id)` (#5222).

## Fixed

- While one stream's fragments fail the manifest is still refreshed for the others.
- A segment that leaves the window while on its way keeps its key (#5222).
- A Low-Latency playlist that is not further than the last one is followed by a wait (#5222).

## Upgrading

No API break. The new `ClientBounds` fields take their values from the profile. An origin that relied on `RECENTLY-REMOVED-DATERANGES` listing all dropped ranges will now see only those that actually left.

## Known issues

- After a source clock jump, sound and picture can stay apart where a track had late or missing media (#5298, #5310). Both issues exist in earlier versions.
- A gap in the video is published as one LL-HLS part longer than PART-TARGET (#5267). This exists in earlier versions.

---

Published from tag `hls-runtime-v0.18.3`.
