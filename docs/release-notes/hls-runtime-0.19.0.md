# hls-runtime 0.19.0

_Released 2027-01-01._

For live HLS with and without low latency, and for origins that serve live HLS. The client no longer repeats segments from an older copy of a playlist, stops for good after an origin restart or when deltas return HTML, or requests an `EXT-X-GAP` segment; the origin now lists the right date ranges and marks the open segment correctly. In-band SCTE-35 events land at the right time on the served timeline. A delta request that has nothing to skip is now answered with the whole playlist, so Apple's players no longer refuse a short live playlist. The crate has no API break of its own; it takes a new minor version because the `server` feature now builds on `media-plane` 0.17.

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

- **Apple's players no longer refuse a short live playlist** (#5355, #5367). A delta request (`_HLS_skip`) is answered with the whole playlist, without `EXT-X-SKIP`, when no segment lies beyond the Skip Boundary. It was `SKIPPED-SEGMENTS=0`, which Apple's players refuse with error -12642, "EXT-X-SKIP too close to live edge". A segment is omitted when its end, not its start, is further from the end of the last segment than the boundary, so a segment that reaches into the boundary stays (RFC 8216bis section 6.2.5.1).
- `RECENTLY-REMOVED-DATERANGES` of an `_HLS_skip=v2` answer lists the date ranges that left the playlist within `CAN-SKIP-UNTIL` seconds (it listed the ones still in the playlist) (#5286).
- A date range whose span reaches into the window stays listed after its segment leaves, until its range ends before the window start (#5294); a range with unknown duration never ends.
- Inband SCTE-35 `emsg` boxes carry the event's time on the served timeline: the segment's earliest presentation time, read from the segment's own bytes, plus the event's distance from it (#5314). `segment_event_boxes_of` takes the segment bytes; a segment whose start is unknown gets no box.

## New

- `SUPPLEMENTAL-CODECS` with `cdm4` for AV1 HDR10+ (#5283).
- `ClientBounds::max_copy_lag` (2 minutes), `ClientBounds::max_remembered_segments` (256 on Embedded and Device, 1024 on Server and Headend), `ClientBounds::max_older_list_targets` (2), `ClientBounds::max_delta_refusals` (2), each with a `with_*` setter (#5193, #5222).
- `HlsClient::on_playlist_at(bytes, now)` and `HlsClient::awaits(id)` (#5222).
- `client::HlsSession`, over `HlsClient`: the HLS half of a pull host. A host hands it a body or a failure per fetch and gets back the requests to make, the waits, and notices in the order things happened (error, retry, cancel, progress, output). It holds the in-flight window, delivery order, what follows a failed playlist, segment or key (retry, skip, give up, the AES-128 key 403 rule, init retry, the refused delta) and the bytes held for a resource whose turn has not come. `SessionLimits` (`for_profile`, `with_max_in_flight`, `with_max_failures`) bounds it. `HlsClient` keeps its API and drivers (#5338).
- `client::AudioChoice` (`AudioMode`, `AudioRendition`): the choice of a separate audio rendition from a `MasterSelection` (automatic or the host's mode, preferred language, active rendition). `AudioChoice::choose` answers the rendition to play and its playlist URL when it has one of its own; `MasterSelection::audio_candidates()` and `chosen_variant()` answer the candidates and the variant. The choice moved here from `broadcast-client` (#5338).

## Fixed

- While one stream's fragments fail the manifest is still refreshed for the others.
- A segment that leaves the window while on its way keeps its key (#5222).
- A Low-Latency playlist that is not further than the last one is followed by a wait (#5222).

## An origin through an outage

An origin that serves LL-HLS now publishes a loss of picture, sound or both as time without media, not as one part and one segment as long as the loss (#5267, #5310). Every part stays within the part target and every segment within the target duration.

- **`EXT-X-DISCONTINUITY` before the open segment** stands in the playlist as soon as the segment before it is closed, and its `EXT-X-PROGRAM-DATE-TIME` includes the time lost from its first part on. Both changed after the segment had been listed, at which hls.js 1.6 stopped.
- **A segment without bytes** (time the source did not deliver) lists no parts, and a request for it is not found instead of an empty 200 (RFC 8216bis section 4.4.4.7).
- **A part without bytes** is listed with `GAP=YES`, and a request for it is not found (RFC 8216bis section 4.4.4.9); it was listed as media and served as an empty 200.
- **The I-frame playlist** stays when a segment holds no picture (a gap in the video): that segment is an entry with `EXT-X-GAP`. One gap took the whole playlist away.
- **A live playlist lasts at least three times its `EXT-X-TARGETDURATION`** (RFC 8216bis section 6.2.2), also where segments are shorter than the target: it then lists more of them than `window_segments` says. It counted three segments.
- **An origin that serves several renditions** gives the same instant the same `EXT-X-PROGRAM-DATE-TIME` when they share one `ArrivalAnchor` (`HlsOriginConfig::with_arrival_anchor`); an origin without one keeps an anchor of its own.

New: `ArrivalAnchor` and `HlsOriginConfig::with_arrival_anchor`. Clients that play such an origin need nothing new: the tags above are the usual ones.

## Upgrading

No API break of its own. With the `server` feature this version requires `media-plane` 0.17 (which requires `caption-convert` 0.12); move `media-plane`, `dash-runtime` 0.10, `dvr-runtime` 0.4 and `smooth-runtime` 0.7 together. The new `ClientBounds` fields take their values from the profile. `RECENTLY-REMOVED-DATERANGES` now names the ranges that left the playlist, as clients expect.

---

Published from tag `hls-runtime-v0.19.0`.
