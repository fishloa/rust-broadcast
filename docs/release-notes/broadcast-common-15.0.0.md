# broadcast-common 15.0.0

_Released 2026-12-04._

`broadcast-common` 15.0.0 is the wire-foundation release after `broadcast-core` and `broadcast-net` split out of it: codecs and wrap-safe arithmetic stay here, while the frozen wire contract and runtime helpers moved to their own crates. It follows `broadcast-common` 14.0.0 and is breaking: new crates must be added to dependency lists, imports move, and several library-chosen limits are now caller-owned. `lang` stays here for `transmux`'s DASH renderer. The crate remains `no_std` + `alloc` with `std` by default.

## Highlights

- `modular` is the one home of wrap-safe arithmetic on 1..=63-bit counters: `Modulus::new::<16>()`, `forward`, `signed` with its half-range rule, `extend_near` and an `Unwrapper` that carries a counter onto an unbounded timeline. The old `seq` module is gone.
- `clock33` is the 33-bit PTS/DTS face of `modular`, with wrap-safe PCR distance helpers, `PTS_SPACE`, `Clock33::from_ticks_wrapping` and the marker-bit timestamp codec. `pcr_ticks_from_duration` converts a `Duration` to 27 MHz ticks.
- `crc32_mpeg2::{seal, verify, verify_trailer}` is the one CRC-32/MPEG-2 trailer implementation shared by `scte35-splice` and `dvb-t2mi` (#4408).
- `sdp` adds a media-section model (`SdpMedia`, `SdpMediaType`, `SdpAttribute`) so RTP APIs do not expose an SDP library's type. `SdpMediaType::parse(&str)` refuses a token that cannot be written into an `m=` line (#4702, R6-9, R6-12).
- `bounded` adds whole-document reads under a caller's `Limit`, with `BoundedReadError::TooLarge { limit_name, limit_bytes }` instead of an allocation past the bound.
- `xml_chars::XmlLimits` is a plain literal with no `Default`; `MAX_XML_*` constants are deleted and `XmlError::Limit` carries the shared `broadcast_core::error::LimitExceeded` (#4489).
- Several previously private widths are now documented public constants: `cenc::FOURCC_LEN`, `clock33::MARKED_FIELD_LEN` and the DVB BCD time widths, so published signatures resolve in rustdoc.
- `klv::KlvItem::parse_prefix` implements `broadcast_core::ParsePrefix`; bring the trait into scope to call it. `modular::Unwrapper` and `clock33` keep their results for in-range values.

## Breaking changes and migration

### New crate boundaries

`traits`, `len`, `bits`, `error`, `reserved`, `timescale`, `cenc`, `wire` and `impl_spec_display!` moved to `broadcast-core`; `stage` and `units` moved there as well. The runtime and HTTP modules moved to `broadcast-net`. Nothing is re-exported from either crate. See `docs/history/MIGRATION-2026-12.md` sections 3 and 7.

```rust
// before
use broadcast_common::{Parse, Serialize};
use broadcast_common::error::BufferTooShort;
use broadcast_common::backoff::ReconnectPolicy;
use broadcast_common::stage::{Stage, Timestamp};
// after
use broadcast_core::{Parse, Serialize};
use broadcast_core::error::BufferTooShort;
use broadcast_net::backoff::ReconnectPolicy;
use broadcast_core::stage::{Stage, Instant};
```

Moved to `broadcast-net`: `abr`, `backoff`, `net`, `timeouts`, `range`, `range_request`, `content_range`, `failures`, `weighted_queue`, `http_date` (feature `http-date`), `url_ref` (feature `url`) and `time::MonoUtc`, now `broadcast_net::mono_utc::MonoUtc` with the `WallClock`/`Anchor` aliases deleted. The `http-date` and `url` features and the `headers`, `http` and `url` dependencies are removed here. `Stage`/`Demand`/`Timestamp` root re-exports are deleted; `Timestamp` is `broadcast_core::stage::Instant`.

### Deleted modules and types

`mux` and its four container-mux traits (`Unpackage`, `Package`, `Encrypt`, `Decrypt`) are deleted: demuxers, muxers and protection passes are stages. `pusi` is deleted; `mpeg_pes::PesAssembler` owns the rule with a caller-supplied cap (#4383). `seq` is deleted: use a `modular::Modulus`, including `signed(from, to)` for signed distance. `xml_chars::LimitExceeded` is deleted in favour of the shared limit kind.

### Contract and error kinds

Every shared error kind is `#[non_exhaustive]` and built with `Kind::new(..)`, so a pattern needs `..`; `OutputBufferTooSmall` gained `what`, `need_out` takes it, `BitError` carries the shared kinds, `Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders. Struct-like variants of this crate's public errors are `#[non_exhaustive]`; construct them through the error type's constructors.

`SdpMediaType::Other` now holds `OtherMediaType`, built only by `SdpMediaType::parse`; `From<&str>` is replaced by that fallible parser so a second value for `Video` or a non-token byte cannot reach an `m=` line (#4702, R6-9, R6-12).

## Fixed

No fixes were recorded for this release; the entries above are the API and foundation work.

## Full changelog

### Breaking

- `sdp::SdpMediaType::Other` holds the new `sdp::OtherMediaType`, which only `SdpMediaType::parse` builds, and `From<&str> for SdpMediaType` is replaced by `SdpMediaType::parse(&str) -> Result<_, InvalidSdpToken>`: a registered token is always its variant (`Other("video")` was a second value for `Video`), and a text with a space, control character or other non-`token` byte is refused instead of being written into an `m=` line. The module and `SdpMedia` docs state which lines of a section the model keeps (#4702, R6-9, R6-12).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `xml_chars::XmlLimits` has no `Default`, is no longer `#[non_exhaustive]` (build it as a literal) and the `MAX_XML_*` constants are deleted: every XML bound is the caller's (#4489).
- The runtime and HTTP modules move to the new `broadcast-net` crate (#4403); import them from `broadcast_net` (there is no re-export here): `abr`, `backoff`, `net`, `timeouts`, `range`, `range_request`, `content_range`, `failures` (from `broadcast-client`), `weighted_queue`, `http_date` (feature `http-date`), `url_ref` (feature `url`) and `time::MonoUtc` (now `broadcast_net::mono_utc::MonoUtc`; its `WallClock` and `Anchor` aliases are deleted).
- The `http-date` and `url` features and the `headers`, `http` and `url` dependencies are removed with them. `lang` stays: it serves `transmux`'s DASH renderer.
- The `stage` and `units` modules and the root `Stage`/`Demand`/`Timestamp` re-exports are deleted: import `Stage`, `Demand` and `Instant` from `broadcast_core::stage` and the ratios from `broadcast_core::units` (`Timestamp` is now `Instant`) (#4485).
- `pusi` (`PusiAccumulator`, `DEFAULT_MAX_UNIT_SIZE`) is deleted: its one live user is `mpeg_pes::PesAssembler`, which now owns the rule with a caller-supplied cap (#4383).
- `xml_chars::LimitExceeded` is deleted: `XmlBudget` and `XmlError::Limit` carry `broadcast_core::error::LimitExceeded` (`what` is the `XmlLimit` name, `limit` the ceiling, `value` the count that tripped it).
- `seq` (`SeqSpace`, `seq_space!`, `InvalidSeqSpace`, `MAX_SEQ_BITS`) is deleted; sequence-number spaces are `modular::Modulus` values (`Modulus::new::<16>()`, signed distance `signed(from, to)`), with the boundary tests moved to `tests/it/modular_sequences.rs`.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `klv::KlvItem::parse_prefix` is the `broadcast_core::ParsePrefix`
  implementation (bring the trait into scope to call it).
- The `traits` (`Parse`, `Serialize`), `len`, `bits`, `error`, `reserved`, `timescale` and `cenc` modules and the `impl_spec_display!` macro moved to the new `broadcast-core` crate; this crate re-exports nothing from them. Import them from `broadcast_core::…`.
- The `wire` module (the big-endian field readers) moved to `broadcast_core::wire`; this crate no longer has it, and nothing is re-exported. Import `broadcast_core::wire::…`, or take the frozen `broadcast-core` contract directly.
- The `mux` module and its four container-mux traits (`Unpackage`, `Package`, `Encrypt`, `Decrypt`) are deleted. No production type implemented any of them: every demuxer, muxer, segmenter and protection pass is a `stage::Stage`, and the streaming demux stages are the only demuxers.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `sdp`: the media-section model of an SDP document (`SdpMedia`, `SdpMediaType`, `SdpAttribute`), the vocabulary the RTP crates exchange so that no SDP library's type is in a public API.
- `crc32_mpeg2::{seal, verify, verify_trailer, TRAILER_LEN}`: the one CRC-32 trailer seal and check that `scte35-splice` and `dvb-t2mi` repeated beside the primitive (#4408).
- `clock33::PTS_SPACE` is public: the one 33-bit `Modulus` a stateful `modular::Unwrapper` over PTS/DTS is built on (#4417).
- `clock33::Clock33::from_ticks_wrapping`: the 33-bit field position a raw clock sample names (`ticks mod 2^33`), so a muxer stamping a value from an unrolled timeline writes the same field a reader on the wire sees.
- `stage::Demand::at(offset, want_bytes)` and its `Demand::offset` field name the absolute input offset a stage wants next, so one driver loop can serve a seekable stage that asks for a range as well as a forward-only one.
- `bounded` (feature `std`): `read_bounded`, `read_file_bounded` and `read_file_bounded_string` read one whole document (a config, a playlist, an MPD, a key file) under a named `Limit` and fail with a typed `BoundedReadError::TooLarge { limit_name, limit_bytes }` rather than allocating past it.
- The length constants the public signatures already name are now public and documented: `cenc::FOURCC_LEN` (ISOBMFF `schm.scheme_type` four-CC, ISO/IEC 23001-7 §4), `clock33::MARKED_FIELD_LEN` (the 5-byte marker-bit PTS/DTS field, ISO/IEC 13818-1 §2.4.3.7), and `time::MJD_BCD_LEN` / `time::BCD_DURATION_LEN` (the DVB UTC-time and BCD-duration widths, EN 300 468 Annex C), so rustdoc shows the width a caller must supply instead of an unresolved private name.
- `modular`: wrap-safe arithmetic on 1..=63-bit counters (`Modulus`: `forward`, `signed` with the half-range rule and a forward tie, `add`, `add_signed`, the ordering predicates, `in_closed_range`, `extend_near`; `Unwrapper`: `new`, `seeded`, `position`, `unwrap`). `clock33`'s 33-bit functions are built on it, with unchanged results for in-range values; `clock33::unwrap_delta` now reduces its raw inputs modulo 2^33 first.
- `clock33::pcr_ticks_from_duration` and `PCR_TICKS_PER_MICRO`: a `Duration` as 27 MHz ticks (whole microseconds, saturating), the one home of the conversion `broadcast-client` carried twice.

---

Published from tag `broadcast-common-v15.0.0`.
