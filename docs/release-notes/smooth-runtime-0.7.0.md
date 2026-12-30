# smooth-runtime 0.7.0

_Released 2026-12-30._

For Smooth Streaming clients and origins. A live session now recovers after fragments fail for longer than the server's window, plays on after a timeline restart or a source that goes back onto listed times, honours the manifest's start time over a conflicting `tfxd`, and bounds the streams, chunks and fetches it holds. The crate has no API break of its own; it takes a new minor version because the `server` feature now builds on `media-plane` 0.17.

## Behaviour changes

- **The client trusts the manifest's `c@t`** for a fragment's start time, not the fragment's `tfxd` (which states the same time): a differing `tfxd` no longer moves the fragment, and a difference beyond rounding is reported as `TimelineRepaired` (#5254).
- **A live timeline that restarts at an earlier time plays** (#5193): a list that names a chunk start time listed before is waited out as an old copy; one that has gained `max_refresh_misses` chunks and names none is a restart, and every stream joins its live edge with one `Output::Discontinuity`.
- **A source that goes back onto times already listed is marked** with one `Output::Discontinuity` before the first chunk of the new timeline (#5254).
- **Live playback recovers after fragments fail longer than the window** (#5221): a chunk the newest manifest no longer lists is not asked for again; the stream rejoins its live edge with one `Output::Discontinuity`.
- **An event that ends while its last fragments fail plays to its end** (`Output::Ended`) instead of failing; a stream whose list is empty at the join no longer stops the session.
- **A live session no longer grows by about 50 bytes per fragment** (4.3 MB a day of two streams) (#5254).
- **Limits**: `SmoothClientConfig::{max_streams, max_chunks, max_inflight_fragments}` (8/16/32/64 streams, 100 000 to 3 200 000 chunks and 4 to 32 fetches by profile): streams over the limit are left out and reported as one `TrackDropped` damage with cause `LimitExceeded` (#5193).
- **The origin** keeps the media of a segment whose last sample lasts longer than 429 s and states the longest duration it can (#5260).
- Dependencies: `quick-xml` 0.43; parsed manifests and written bytes are unchanged.

## What is new

- `SmoothClientConfig::{max_streams, max_chunks, max_inflight_fragments, max_copy_lag}` and `SmoothTuning`, each with a `with_*` setter (#5193).
- `SmoothClient::retry` ignores a retry of a fragment already given up.

## Upgrading

No API break of its own. With the `server` feature this version requires `media-plane` 0.17 (which requires `caption-convert` 0.12): move `media-plane` 0.17, `hls-runtime` 0.19, `dash-runtime` 0.10, `dvr-runtime` 0.4 and `smooth-runtime` 0.7 together. Real manifests fit the new profile limits; raise `max_streams` or `max_chunks` for unusually large ones.

## Known issues

- After a source clock jump, sound and picture can stay apart where a track had late or missing media (#5298, #5310). Both issues exist in earlier versions.

---

Published from tag `smooth-runtime-v0.7.0`.
