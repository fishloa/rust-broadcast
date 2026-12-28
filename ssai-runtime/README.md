# ssai-runtime

[![crates.io](https://img.shields.io/crates/v/ssai-runtime.svg)](https://crates.io/crates/ssai-runtime)
[![docs.rs](https://img.shields.io/docsrs/ssai-runtime)](https://docs.rs/ssai-runtime)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-MIT)

Sans-IO SCTE-35 server-side ad insertion (SSAI) **session core**
([#929](https://github.com/fishloa/rust-broadcast/issues/929)): per-session
ad-break state, a pluggable ad-decision trait, splice-point conditioning against
real boundaries, and per-session HLS Interstitial playlist rendering. The
[crate-root guide](https://docs.rs/ssai-runtime) has the quickstart, the
`How do I...` task index, the module map and feature flags.

## Install

```toml
[dependencies]
ssai-runtime = "0.10"
```

## What it does / what it does not

**Does.** Decides *where* an ad break splices (aligning a SCTE-35 cue's nominal
instant to real segment or keyframe boundaries and reporting the actual drift),
remembers *which break each viewer session is in*, and renders *what that
viewer's HLS playlist should say* (an `EXT-X-DATERANGE
CLASS="com.apple.hls.interstitial"` tag over `broadcast_hls::MediaPlaylist`).
Used by a live origin (for example a `multimux` output adapter) that wants
per-session ad breaks without per-viewer media copies.

**Does not.**

- No HTTP client, no VAST/VMAP. Implementing `AdDecisionProvider` (and any
  network call it needs) is the caller's job.
- No media manipulation. Splicing the actual CMAF/TS bytes is `transmux`'s job
  (its splice/SSAI IR transforms); this crate only decides where and what the
  manifest says.
- No per-viewer media cursor. Every viewer in a break watches one of a small set
  of pre-conditioned ad assets and outside a break sees byte-identical primary
  content; what differs is a small `BreakState` record.
- No DASH MPD period insertion (HLS Interstitials only), no `multimux` HTTP
  wiring (an adapter is future work), no SCTE-35 parsing (the core takes plain
  tick counts; `scte35-splice` is a dev-dependency only).

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF draft-pantos-hls-rfc8216bis (draft dated 1 May 2026, an Internet-Draft, not an RFC), Appendix D | The interstitial `EXT-X-DATERANGE` (D.2): `CLASS`, `ID`, `START-DATE` (required, §4.4.5.1), `DURATION`, `X-ASSET-URI` or `X-ASSET-LIST` (the URI only; the JSON is not fetched), `X-RESUME-OFFSET`, `X-PLAYOUT-LIMIT`, `X-SNAP`, `X-RESTRICT`; every other `X-` attribute (the D.2 `X-CONTENT-MAY-VARY`, `X-TIMELINE-OCCUPIES`, `X-TIMELINE-STYLE`, the D.3 `X-SKIP-CONTROL-*`, vendor extensions) is kept verbatim in `InterstitialDateRange::other_attrs`; attribute values are checked against tag injection | both | Interpreting the skip-control attributes or the asset list JSON schema |
| ANSI/SCTE 35:2023r1 | The meaning of a cue as input: out of network flag, break duration, event id (`BreakContext`), and 33-bit `pts_time` wrap | check | The crate takes ticks, not SCTE 35 wire types; decoding the cue is `scte35-splice` |

By design: HLS Interstitials only (no DASH period insertion); no HTTP wiring.

## Features

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std` (and the siblings'). Off gives `#![no_std]` + `alloc`. |
| `serde` | no | `serde` derives on the decision and break-state types. |

## Quick start

```rust
use broadcast_common::clock33::Clock33;
use ssai_runtime::{
    AdBreakDecision, BreakState, InterstitialDateRange, SessionLimits, SessionStore, condition_splice_point,
};
use std::time::Duration;

// A cue targets tick 900_000 (90 kHz); the real segment boundaries nearest it
// are at 897_000 and 904_500. Allow up to 5_000 ticks of drift (~55.6 ms).
let clock = |ticks| Clock33::try_new(ticks).unwrap();
let boundaries = [clock(810_000), clock(897_000), clock(904_500)];
let point = condition_splice_point(
    clock(900_000),
    &boundaries,
    Duration::from_nanos(5_000 * 1_000_000_000 / 90_000),
)
.unwrap();
assert_eq!(point.snapped_pts, clock(897_000));
assert_eq!(point.delta_ticks, 3_000);

// Whatever ad-decision service the caller uses hands back one decision.
let decision = AdBreakDecision::single_asset("ad-1", "https://ads.example/ad-1.m3u8");

// Track the break for one viewer session ...
let mut store = SessionStore::new(SessionLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_sessions(1024)
    .with_max_decision_items(16)
    .with_max_decision_text_bytes(4096));
store
    .begin_break("viewer-42", BreakState::new(decision.clone(), point))
    .unwrap();
assert_eq!(store.len(), 1);

// ... and render the interstitial EXT-X-DATERANGE tag line for their playlist.
let tag = InterstitialDateRange::from_decision(&decision, "2026-01-01T00:00:10.000Z", Some(30.0))
    .to_tag_line()
    .unwrap();
assert!(tag.contains("CLASS=\"com.apple.hls.interstitial\""));
assert!(tag.contains("X-ASSET-URI=\"https://ads.example/ad-1.m3u8\""));
```

## What is implemented

- **`session`**: `SessionStore` maps a session id to one `BreakState` (the
  decision being rendered, plus the conditioned splice point it entered and
  resumed at): `begin_break`, `resume`, `get`, `end`, `len`. It is bounded
  by the caller's `SessionLimits` (`Error::SessionStoreFull` at the session
  bound, `Error::DecisionTooLarge` past a decision's size bound), and idle
  sessions are evicted with `expire_idle(ttl)` after `advance(now)`
  feeds the store a clock.
- **`decision`**: `AdDecisionProvider`, the one extension point for "which ad
  to play" (no I/O); `AdBreakDecision` (`single_asset` / `asset_list`),
  `AssetSource`, `SnapMode`, `RestrictMode`, `BreakContext`.
- **`splice`**: `condition_splice_point` aligns a cue's target against candidate
  boundaries within a tolerance and reports the real delta and direction
  (`SnapDirection`). Every instant is a `Clock33` on the 33-bit PTS circle, so
  a cue at `2^33 - 100` snaps to a boundary at `50` (150 ticks `After`), and
  there is one conditioning algorithm rather than a linear twin that dropped
  that break. Real cues are frequently not IDR-aligned (see below).
- **`playlist`**: `InterstitialDateRange` renders / parses the interstitial tag
  through `broadcast_hls::DateRange`, the workspace's one `EXT-X-DATERANGE`
  model (this crate builds no attribute text and owns no parser);
  `render_session_playlist` clones a base `MediaPlaylist` and appends the tag to
  `extra_tags`; `SessionPlaylistBase` renders the base once and splices the tag
  line per viewer with no per-viewer segment clone. Both refuse a base without
  `EXT-X-PROGRAM-DATE-TIME`.
- **`error`**: `Error` (`NoCandidates`, `NoAlignedBoundary`, `InvalidDuration`,
  ...).

### Splice-point conditioning: a real, non-IDR-aligned cue

`fixtures/scte35/` (Apache-2.0, a genuine DASH-IF `livesim2` capture; see its
`PROVENANCE.md`) carries a real `splice_insert()` whose nominal presentation time
is not on a video keyframe: the nearest keyframe lands 6000 ticks (67 ms) after
the cue, measured independently from the fragment's own `moof`/`traf`/`tfdt`/`trun`
boxes. `examples/condition_real_cue.rs` reproduces the measurement:

```sh
cargo run -p ssai-runtime --example condition_real_cue
```

```text
cue presentation_time = 160767315900000 (90kHz ticks, absolute representation clock)
tolerance=3000 ticks (~33ms, one 30fps frame) -> Err(NoAlignedBoundary { .. nearest_delta_ticks: 6000 })
tolerance=10000 ticks (~111ms) -> ConditionedSplicePoint { .. delta_ticks: 6000, direction: After }
conditioning correctly measured the real, non-IDR-aligned gap: 6000 ticks (~66.7ms)
```

A caller picks its own tolerance; `condition_splice_point` never silently lies
about alignment that is not there.

## Examples

- `condition_real_cue`: splice-point conditioning against the real fixture's gap.
- `session_playlist`: decode a real cue, run it through an `AdDecisionProvider`,
  condition its splice point, track it in a `SessionStore`, and render one
  viewer's `EXT-X-DATERANGE` into their playlist while every other viewer's stays
  untouched (`cargo run -p ssai-runtime --example session_playlist`).
- `many_viewers`: render the shared playlist once for many viewers, then resume,
  end and expire their breaks on the caller's clock.

## Design notes

- Sans-IO and `no_std` + `alloc`, mirroring the `rtsp-runtime` / `hls-runtime`
  split: a driveable core with no sockets and no clock.
- Not a media cursor: `media-plane`'s "writer cost is O(N) in cursor count" rule
  concerns the shared media rings, not this crate.
- `#![forbid(unsafe_code)]`; structured `thiserror` errors; spec enums carry the
  workspace `name()` + `Display` label pair; ad-decision-supplied strings are
  rejected if they contain `"`, CR or LF (no tag injection), by the tag model's
  typed setters.
- 33-bit clock arithmetic goes through `broadcast_common::clock33`
  (`workspace-guards/tests/guards/clock33.rs` pins the one documented exception).

## Related crates

Depends on `broadcast-common`, `broadcast-core` and `broadcast-hls` (playlist syntax); dev-depends
on `scte35-splice` and `isobmff` for the real-fixture tests. Media splicing is
`transmux`; the HTTP-facing origin is `multimux`.

## Spec references

- HLS Interstitials: draft-pantos-hls-rfc8216bis Appendix D, transcribed in the private
  repo (`private/specs-verified/hls/ietf/rfc8216bis-interstitials.md`).
- SCTE-35 `splice_insert()` / segmentation: ANSI/SCTE 35 2023r1, transcribed at
  the private repo (`private/specs-verified/scte/scte35-splice/`).

## MSRV and licence

MSRV 1.95.0. Licensed under either of
[Apache License, Version 2.0](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-MIT) at your option.
