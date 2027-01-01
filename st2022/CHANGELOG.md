# Changelog

## [Unreleased]

## [0.7.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

## [0.7.1] - 2026-12-17
### Fixed

- `seamless`: an unrelated datagram on a path no longer resets the RFC 3550 §A.1 validation of packets beyond the window; those packets now advance that path's extended count, so every index is delivered or reported as a `Loss` instead of falling a sequence wrap behind. Another stream validated on the same path keeps those packets and is still adopted during an outage (#4919).

### Added

- `seamless`: SMPTE ST 2022-7:2019 seamless protection switching (#4536). `SeamlessMerger` is a sans-IO `Stage` that merges the RTP datagrams of two or more redundant paths into one stream in sequence order, first copy wins; a hole waits `MergeBounds::max_skew` for another path's copy and the output starts after a startup window of the same length. Each path is placed by its own extended sequence count (over `rtp-packet`'s `ReorderBuffer`), and a path is merged only once one of its datagrams equals the stream's at the same position (§6), each reading one wrap of the sequence space apart staying open until confirmed or refuted; the RTP timestamp is not read, so frame length, timestamp jumps and windows wider than the sequence space make no difference. A path that is no copy of the stream within the window (a lag of whole wraps, a lag beyond the window) is reported and never merged. Each run of packets no path delivered is a `Loss` that converts into a `Damage`. `ReceiverClass`/`StreamClass` carry Table 1's path differential bounds; `MergeBounds::for_stream(class, stream, packets_per_second)` sets the window to `ceil(PD x R)` and `max_gap` to the longer of `PD` and the packet interval, and `MergeBounds::for_profile` does so at each profile's cited packet rate (`PACKET_RATE_*`). A packet beyond the window gives up the oldest holes, each reported with its count; another stream is adopted only after RFC 3550 §A.1 validation and an outage of `outage_after` (`max_skew` plus twice a decaying packet-gap estimate capped by `max_gap`); RTCP sharing the port (RFC 5761) is skipped and reported. Every adoption is reported as `Resynchronised` and restarts the ordinals. A datagram equal to one emitted within the last wrap of output positions and four times `max_skew + max_gap` of its arrival is a late copy (§7) and is never used again, before or after a resynchronisation; a sender replaying identical datagrams after a longer silence is adopted as a new stream. `MergedPacket::ordinal`, `Loss::ordinal`/`count` (carried into the `Damage`) and `MergeBounds::max_waiting(paths)` describe the output and the hold.
- Depends on `broadcast-common` and `rtp-packet`.

### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

## [0.7.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `st2022::Instant` (a re-export of `broadcast_core::stage::Instant`) is deleted: import it from `broadcast_core`.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

## [0.6.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin the HBRMT header-extension TLV end boundary, `is_empty`, and the inclusive `Reserved` range checks for `timestamp_ref`, `video_source_format.map` and `.sample` (#3231).

## [0.5.0] - 2026-11-15
### Changed
### Changed
- BREAKING: `PayloadHeader::video_timestamp` is an `Option<VideoTimestamp>` instead of a bare `u32` (#2768). The field is a count of ticks of the media clock `ClockFrequency` names (27 MHz, 148.5 MHz, ...), so the new `VideoTimestamp` type carries that meaning (`from_ticks`, `ticks`, `Display`) rather than leaving it in a doc comment; `video_timestamp_ticks()` returns the 32-bit wire count unchanged and the on-wire bytes are identical.
- The `panic_idioms` workspace guard now covers this crate (already clear of panicking idioms in non-test code) (#2773).

## [0.4.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.3.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue` now wrap `broadcast_common::error` types (tuple variants). Hand-written `From` impls removed; messages follow the common wording.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.2.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- **BREAKING:** `PayloadHeader::extension` is now `Option<HeaderExtension<'a>>`
  (typed TLV view: `HeaderExtension::new`, `items()`, `ExtensionItem::{Pad, Tlv}`,
  `PayloadHeader::extension_items()`), not a raw `&[u8]`; a malformed TLV chain
  still round-trips byte-identically and is reported by the item walk (r13-S22-W1, #1115).
### Fixed
- `PayloadHeader::validate` rejects a `Reserved(code)` variant that holds a
  defined code (it serialized as the defined code and parsed back as the named
  variant, breaking the value round-trip) (r13-S22-W2, #1115).

## [0.1.0] - 2026-10-05
### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed

- Doc accuracy (#940): `Cargo.toml` `description`, the crate-root doc
  comment, and the README no longer claim ST 2022-7 seamless protection
  switching / hitless failover support — this crate implements only the
  ST 2022-6 HBRMT payload header. Aspirational scope moved to a README
  "Planned" section.
- Removed two dead validation branches in `PayloadHeader::validate` (#941
  row 9): the `FrameStructure::Reserved`/`FrameRate::Reserved` range checks
  compared a `u8` against an 8-bit mask (`0xFF`), which can never be true.
- The 0.1.0 entry below claimed a golden-bytes test "with real HBRMT payload".
  It is synthetic, hand-derived from the spec's field tables. Corrected in
  place rather than silently (#926). A real BSD-3-Clause capture has since
  been committed and is tested; see "Publish status" below.

### Publish status — block lifted

The owner lifted the publish block on 2026-10-03, and this is the crate's
first release. The original blocker — no ST 2022-6/HBRMT capture under a
licence compatible with this workspace's MIT OR Apache-2.0 — no longer holds: a
genuine HBRMT/RTP/UDP capture from `cisco/herisson` (`ip2vf`), licensed
**BSD-3-Clause** (licence text verified; see `fixtures/st2022/PROVENANCE.md`),
is committed at
`fixtures/st2022/st2022-6-hbrmt-1080i5994-single-frame-loopback.pcap` (one full
1080i59.94 frame, 4,497 RTP packets) and exercised by
`tests/hbrmt_fixture_pcap.rs`, which parses and byte-exact round-trips every
payload header in it and checks the `RESERVE` field width against real data.
The `release-st2022.yml` block step is removed.

### Added

First release (see "Publish status" above).

- `PayloadHeader` parse/serialize for the 4/8/12+-byte HBRMT payload header
  (SMPTE ST 2022-6:2012 §6.4).
- `VideoSourceFormat` with MAP/FRAME/FRATE/SAMPLE field accessors.
- Typed field enums: `ClockFrequency`, `FecUsage`, `FrameRate`,
  `FrameStructure`, `MapStructure`, `SampleStructure`, `Scrambling`,
  `TimestampRef`, `VideoSourceId`.
- Golden-bytes round-trip test with a **synthetic** HBRMT payload, hand-derived
  from the §6.4 field tables (marker `0xDEADBEEF`). This line previously said
  "real HBRMT payload", which was untrue — see the `[Unreleased]` correction.
  A real-capture test (`tests/hbrmt_fixture_pcap.rs`) has since been added.
- `#[non_exhaustive]` + `name()` + `impl_spec_display!` on all spec enums.
- `no_std` + `alloc`, optional `serde`.
