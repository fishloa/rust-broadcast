# scte35-splice 9.0.0

_Released 2026-12-04._

This release follows `scte35-splice-v8.0.0`. It is a major release because the tracker's public results and construction changed, reserved bits became typed fields, and the dispatch traits are sealed. The payoff is that a cue tracker now reports every non-cue section it completed and every open event it evicted, cancellation closes the event it names, and a descriptor from a private identifier is never mistaken for a standard one. Reserved bits written by an encoder are preserved byte-exactly on round-trip, and an oversized `section_length` is refused rather than accepted and then impossible to serialize.

## Highlights

- `SpliceTracker::feed` returns `Vec<NoCue>`, one entry per completed section that was not a cue, in order; it used to return one `FeedOutcome` and keep only the last. `observe_section` returns `Result<SpliceObservation, NoCue>`, and `NoCue::Cancelled { event_id, was_open }` records cancellation (R12-7, R12-8, #4730). A caller can now count cancellations and other non-cue sections without losing any of them.
- `SpliceTracker` closes the event a `splice_insert` with `splice_event_cancel_indicator` names, instead of leaving it open until eviction; a later identical "out" opens it again (R12-7, #4730).
- `TrackerLimits::max_open_events` is caller-supplied and non-zero. A zero bound used to evict every event as inserted, so every later "in" was unmatched. `SpliceObservation::evicted_event` and `observe_evicting` report the evicted event (#4702, R6-7).

```rust
use core::num::NonZeroUsize;
use scte35_splice::{SpliceTracker, TrackerLimits};

let limits = TrackerLimits {
    max_open_events: NonZeroUsize::new(64).expect("non-zero"),
};
let mut tracker = SpliceTracker::new(limits);
```

- Reserved bits are typed `broadcast_core::reserved::ReservedOnes<N>` fields written back as parsed: on `SpliceTime`, `BreakDuration`, `SegmentationDescriptor`, `SegmentationComponent`, `SpliceInsert`, `SpliceScheduleEvent`, `DtmfDescriptor`, `AudioDescriptor` and `DvbDasDescriptor`. Their defaults are the standard's fill, so `..Default::default()` and the constructors behave as before, while an encoder's values survive a parse/serialize round-trip (R12-10, #4730).
- `AnySpliceDescriptor` types a descriptor by tag and `identifier`: tags `0x00`–`0x04` only for `CUEI`, `0xF0` only for `DVB_`, everything else `Unknown` with the whole body (R12-2, #4730). A private descriptor is no longer read as an avail, DTMF, segmentation, time or audio descriptor.
- `CueTiming` and `classify_cue_timing(times, now_pts)` provide the one rule for sorting a cue's target times into immediate, future or past, replacing copies in `media-doctor` and `compliance-probe` (#4448). `ISO_CODE_LEN` names the width of an audio descriptor component's `ISO_code` field.
- The CRC seal and check use `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408), and time constants come from `broadcast_common::clock33::PTS_HZ` and `broadcast_core::units::NANOS_PER_SEC` (#4411).

## Breaking changes and migration

### Tracker results and construction

`FeedOutcome` is removed. Where old code inspected one outcome, iterate the returned vector and handle each `NoCue` in order; `observe_section` now returns `Result<SpliceObservation, NoCue>` instead of `Option`. `NoCue::Cancelled` is new (R12-7, R12-8, #4730).

```rust
// before
let outcome = tracker.feed(payload, pusi, cc, discontinuity, on_event);
// after
for reason in tracker.feed(payload, pusi, cc, discontinuity, on_event) {
    eprintln!("no cue: {reason:?}");
}
```

`tracker::MAX_OPEN_EVENTS` is removed and `SpliceTracker` no longer implements `Default`: pass `TrackerLimits { max_open_events: NonZeroUsize::new(n).expect("non-zero") }` to `new` (#4583). An eviction is visible through `SpliceObservation::evicted_event` and `observe_evicting`.

### Constructors and typed reserved bits

`BreakDuration` and `SegmentationComponent` are built with `BreakDuration::new(auto_return, duration)` and `SegmentationComponent::new(tag, offset)`; their reserved fields are typed and struct literals must name them or use `..Default::default()`. `traits::CommandDef` and `traits::SpliceDescriptorDef` are sealed dispatch plumbing: a downstream implementor must build values through this crate's types instead.

### Wire contract and re-exports

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` come from `broadcast-core` 0.1; `dvb_ta::base64_encode` is removed in favour of `broadcast_common::base64::base64_encode`, which returns a `String`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; `BitError` carries the shared kinds and a bit write past the end is `OutputBufferTooSmall`; a compact writer out of room reports that error with a `what`; `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`. Struct-like variants of the public error enums are `#[non_exhaustive]`: match with `..` and construct from another crate through the error type's constructor.

## Fixed

- **Cancellation** (R12-7, #4730): a cancel-indicator splice closes the named open event, and a later repeated "out" opens it again.
- **Cancel descriptors with a long body** (R12-11, #4730): a `segmentation_descriptor` with its cancel indicator set and a `descriptor_length` longer than the cancel body parses, keeping the rest in `trailing`, rather than failing the whole cue.
- **Private descriptor identifiers** (R12-2, #4730): tag and identifier are checked together, so unknown identifiers stay `Unknown` with their body intact and round-trip untouched.
- **Length validation** (R12-12, #4730): `SpliceInfoSection::parse` refuses `section_length` past 4093, which it previously accepted but could not serialize back.

## Full changelog

## [9.0.0] - 2026-12-04
### Breaking

- `SpliceTracker::feed` returns `Vec<NoCue>`, one entry per section the call completed that is not a cue, in order (it returned one `FeedOutcome` and kept only the last); `FeedOutcome` is removed. `SpliceTracker::observe_section` returns `Result<SpliceObservation, NoCue>` (it returned an `Option`). `NoCue::Cancelled { event_id, was_open }` is new (R12-7, R12-8, #4730).
- Reserved bits are typed fields written back as parsed, so a section whose encoder writes them as zero round-trips byte-exactly: `SpliceTime::reserved`, `BreakDuration::reserved` (build one with `BreakDuration::new(auto_return, duration)`), `SegmentationDescriptor::{reserved, delivery_reserved}`, `SegmentationComponent::reserved` (build one with `SegmentationComponent::new(tag, offset)`), `SpliceInsert::{cancel_reserved, flags_reserved}` and `SpliceScheduleEvent::{header_reserved, flags_reserved}`, `DtmfDescriptor::reserved`, `AudioDescriptor::reserved` and `DvbDasDescriptor::reserved`; each is `broadcast_core::reserved::ReservedOnes<N>` whose default is the spec's fill, so `..Default::default()` and the constructors behave as before (R12-10, #4730).
- `SpliceInfoSection::parse` refuses a `section_length` past 4093, which it accepted and could not serialize back (R12-12, #4730).
- `TrackerLimits::max_open_events` is a `NonZeroUsize`: a zero evicted every event as it was inserted, so every later "in" was reported unmatched. `SpliceObservation` gains `evicted_event` (the open event the cap pushed out) and `SpliceTracker::observe_evicting` returns it, so an eviction is reported rather than silent (#4702, R6-7).
- `traits::CommandDef` and `traits::SpliceDescriptorDef` are sealed: they are dispatch plumbing implemented by this crate's own commands and descriptors only.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- A compact splice writer that runs out of room reports `OutputBufferTooSmall`.
- `tracker::MAX_OPEN_EVENTS` is removed: `SpliceTracker::new(TrackerLimits { max_open_events })` takes the bound, and `SpliceTracker` no longer implements `Default` (#4583).
- `dvb_ta::base64_encode` is removed; use `broadcast_common::base64::base64_encode` (it returns a `String`).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `CueTiming` and `classify_cue_timing(times, now_pts)`: the one rule that sorts a cue's target times into immediate, in the future or in the past, which `media-doctor`'s watch and `compliance-probe` each carried a copy of (#4448).
- `ISO_CODE_LEN`: the byte width of an audio descriptor component's `ISO_code` field, now named in the public `AudioComponent::iso_code` type.

### Changed

- The `splice_info_section` CRC seal and check go through `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408).
- `time::TICKS_PER_SECOND` and the nanosecond constant now come from `broadcast_common::clock33::PTS_HZ` and `units::NANOS_PER_SEC` (#4411).

### Fixed

- `SpliceTracker` closes the event a `splice_insert` with `splice_event_cancel_indicator` set names, instead of leaving it open until eviction, and a later identical "out" opens it again (R12-7, #4730).
- A `segmentation_descriptor` with `segmentation_event_cancel_indicator` set and a `descriptor_length` longer than the cancel body parses, keeping the rest in `trailing`, instead of failing the whole cue (R12-11, #4730).
- `AnySpliceDescriptor` types a descriptor by tag and `identifier`: tags 0x00-0x04 only for `CUEI` and tag 0xF0 only for `DVB_`; any other identifier is `Unknown` with the whole body, identifier included, so a private descriptor is never read as an avail, DTMF, segmentation, time or audio descriptor and round-trips untouched (R12-2, #4730).

---

Published from tag scte35-splice-v9.0.0.
