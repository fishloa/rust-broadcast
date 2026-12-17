# media-doctor 0.20.1

_Released 2026-12-17._

## Highlights

- **HLS reload checks.** `HlsReloadState` applies the RFC 8216bis §6.2.1/§6.2.2 rules across successive reloads of one Media Playlist (sequence monotonicity, segment identity, target-duration stability, start-only removal, `ENDLIST` and EVENT/VOD append-only), and `watch --hls-reload <FILE>` runs them on the caller's interval with per-rule Prometheus counters (#4878).
- **Alternate renditions.** `check_hls_playlist` applies the `#EXT-X-MEDIA` rules of §4.4.6.1-§4.4.6.2 and the applicable Apple authoring items through the tolerant `broadcast-hls` read. The invented `hls-media-instream-id-on-non-cc` rule is removed: `INSTREAM-ID` is optional outside closed captions.
- **DVB-DASH.** `check_dash_mpd` applies 24 rules of ETSI TS 103 285 V1.4.1 clause 4 to an MPD naming a DVB DASH profile, each a typed `DvbDashRule` with clause and severity (#4539).
- **VP9.** `vpcc-bitstream-mismatch` compares a `vpcC` record with its track's VP9 bitstream (#4543).
- A live watch no longer keeps one allocation per TS sync loss, and checking thousands of equivalent rendition groups is linear (#4940, #4943).

## Upgrading

`check_container_codec` and `ContainerCodecChecker::new` take the caller's `&Vp9Limits` (build it with `Vp9Limits::for_profile`), and `ContainerCodecChecker` no longer implements `Default`. JSON findings keep the bare-integer `pid` field; an HLS media sequence number appears in a new optional `msn` field. The first is technically breaking and ships as a patch under the workspace's 0.x policy.

## Changes in detail

### Changed

- Technically breaking: `check_container_codec` takes a fourth argument, the caller's `&broadcast_bitstream::vp9::Vp9Limits` for the VP9 frame walk, and `ContainerCodecChecker::new` takes the same `&Vp9Limits` (it took nothing); `ContainerCodecChecker` no longer implements `Default`. Pass `Vp9Limits::for_profile(profile)` (#4543).
- Live `WatchState::feed_datagram` drains `TsResync` losses after each chunk, so a long-running watch no longer retains one allocation per sync loss (#4943). The existing resync event and dropped-byte metrics still report the damage.
- HLS multivariant-playlist validation groups renditions by canonical member set and attributes and indexes declared groups once, so checking thousands of equivalent `#EXT-X-MEDIA` groups is linear rather than quadratic (#4940). The reported findings are unchanged.
- `Location` keeps the original bare-integer `pid` field in JSON (`0` for an unknown stream); an HLS media sequence number is carried in the new optional `msn` field, omitted for every other kind of finding. Existing TS and DASH reports are byte-identical to their pre-branch form (#4878).
- HLS cross-reload findings name their media sequence number in the optional JSON `msn` field derived from their `StreamLocator::HlsMediaSequence`, rather than casting it into a packet/line index (#4878).
- `HlsReloadLimits::reload_interval` is an `Option<Duration>`: neither `for_profile` nor `WatchLimits::for_profile` chooses a number, `None` means never reload, `Duration::ZERO` also disables reloads, and `with_reload_interval` sets a positive caller value. Reload metrics stay per-rule counters; finding detail lives in `WatchState::report()` (#4878).
- `payload::decode_ts` takes `packets` as its byte-slice name: the value is a TS packet stream the caller has already bounded, and the wrapped-signature `bounded_input` guard now names that contract (#4560).

### Added

- `HlsReloadState` applies the cross-reload Media Playlist rules of RFC 8216bis §6.2.1/§6.2.2 to successive reloads of one playlist: media/discontinuity sequence monotonicity, segment identity, target-duration stability, start-only removal, ENDLIST stability and EVENT/VOD append-only. `watch --hls-reload <FILE>` observes a local playlist on the caller-supplied reload interval, prints each finding on stderr, records findings in the watch report and publishes per-rule Prometheus counters (#4878).
- `check_hls_playlist` now applies the EXT-X-MEDIA alternate-rendition rules of §4.4.6.1, §4.4.6.1.1 and §4.4.6.2 plus the applicable Apple HLS authoring items, reading the whole tag through the tolerant `broadcast_hls::MasterPlaylist` read and preserving quoted/bare attribute values (#4878).
- `vpcc-bitstream-mismatch`: compare a `vpcC` record with the VP9 bitstream of its track (profile, bit depth, chroma subsampling, full range and frame dimensions) (#4543).
- DVB-DASH profile rules: `check_dash_mpd` applies twenty-four rules of ETSI TS 103 285 V1.4.1 clause 4 (dimensions, segment lists, xlink, video Role main, live and On Demand AdaptationSet and Representation constraints, `@availabilityTimeOffset` and the low-latency ServiceDescription, video attributes, UTCTiming) to an MPD whose `@profiles` names a DVB DASH profile. Each rule is a typed `DvbDashRule` with its clause and severity (#4539).

### Fixed

- Removed the invented `hls-media-instream-id-on-non-cc` rule: RFC 8216bis makes `INSTREAM-ID` OPTIONAL outside CLOSED-CAPTIONS, so only its `[A-Za-z0-9.]` character set is checked. `hls-media-group-members-differ` now compares per-group member sets and corresponding members' non-exempt attributes, treating GROUP-ID and NAME as identities; the RFC's own §9.7 example and differently encoded groups of the same members are clean (#4878).
- A strict Multivariant parse failure with no rule of its own (`BANDWIDTH`, `RESOLUTION`, `FRAME-RATE`, a missing I-frame URI) is still reported as `hls-parse-error` even when the tolerant read emitted unrelated findings (#4878).
- Apple MUST findings for missing LANGUAGE and accessibility requirements are worded as requirements, not suggestions (#4878).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `media-doctor-v0.20.1`.
