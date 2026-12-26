# broadcast-core 0.1.0

_Released 2026-12-04._

This is the first release of `broadcast-core`, the frozen contract the wire and stage crates build on: parse and serialize traits, checked field and bit I/O, shared error and damage kinds, track identity, byte ranges, time units and a stage driver contract. It follows no published version, so nothing here breaks an existing caller; the breaking-looking entries below record what moved into this crate from `broadcast-common` and what the 1.0 review settled before publication. The API pin records every public signature and is now frozen. Callers of other workspace crates meet these types through their own upgrades rather than through a migration from an older `broadcast-core`.

## Highlights

- One wire contract: `Parse`, `ParsePrefix`, `ParseWith` and `Serialize` live here, with `Serialize::serialize_append(&mut Vec<u8>)` for a caller that appends rather than overwrites. `use broadcast_core::{Parse, ParseWith, Serialize};` is now the import a wire parser needs.
- `wire::Reader`, `wire::Writer` and `wire::field` replace the panicking `*_at` readers and the free cursor helpers. Every read names the field, and a short buffer or over-wide value is a typed error; `Writer::zeros` writes reserved bytes explicitly.
- `error::WireError` names the whole shared vocabulary in one `#[non_exhaustive]` enum, and `error::LimitExceeded { what, limit, value }` with `len::check_limit` gives a read-side bound the same representation across crates.
- `damage` is the workspace's one best-effort report: `Damage` with `with_*` builders, a caller's `DamagePolicy` and the `DamageError` a failing policy stops with. It is serialisable in `snake_case`; `Damage::cause` is a `WireError`.
- `stage` carries `Stage` and `Demand` together with a monotonic `Instant` in nanoseconds. `on_deadline` returns `Result`, so a timeout can fail a stage, and `Demand::At { offset, len }` binds a driver to a byte range.
- `ids::TrackId` and `range::ByteRange` are the single track identity and resolved byte-range type. `ByteRange` has a checked `end()`, `from_inclusive(first, last)` and an optional `Deserialize` that keeps the `{ "offset", "len" }` form.
- `bits` provides `BitError::into_error`, `BitWriter::write_field` and `bytes_needed`, so bit readers need no local conversion copies; `reserved::FieldValue<BITS>` keeps the value a spec enum's catch-all arm carries without masking it.
- `units`, `timescale` and `cenc::CencScheme` keep the decimal ratios, media-time rescaling and scheme identity in one place. `CencScheme` includes `Cens` and `Cbc1`; import it from `cenc`, not the crate root.
- The crate is `no_std` + `alloc` with no non-optional dependency; `std` adds `Instant::from_instant`.

## Breaking changes and migration

No published `broadcast-core` exists, so there is no upgrade path to break. The following changes are against the unreleased `broadcast-common` APIs that moved here; they are described in `docs/history/MIGRATION-2026-12.md` sections 3, 4 and 7.

### Wire contract moved out of `broadcast-common`

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `cenc`, `wire` and `impl_spec_display!` are imported from `broadcast_core`, not `broadcast_common`, which re-exports nothing.

```rust
// before
use broadcast_common::{Parse, Serialize};
// after
use broadcast_core::{Parse, Serialize};
```

`CencScheme` is no longer at the crate root (`broadcast_core::cenc::CencScheme`), `FOURCC_LEN` moved to `wire`, and `cenc::SCHEME_CENC`/`SCHEME_CBCS` are private (use `CencScheme::to_four_cc`).

### Stage contract and time

`broadcast_common::stage::{Stage, Demand, Timestamp}` became `broadcast_core::stage::{Stage, Demand, Instant}`. `Instant` counts nanoseconds, `as_micros`/`as_millis` floor, and the former `saturating_sub(Instant) -> Duration` is `saturating_duration_since`. `Demand` is a `#[non_exhaustive]` enum; `Demand::new`, `at`, `saturated` and the `want_bytes`/`saturated`/`offset` fields are deleted. A host with a microsecond clock rounds a deadline up to the whole microsecond.

```rust
// before
use broadcast_common::stage::Timestamp;
let now = Timestamp::from_micros(0);
// after
use broadcast_core::stage::Instant;
let now = Instant::from_micros(0);
```

### Error kinds, bits and reserved fields

Every shared error kind is `#[non_exhaustive]` with a `const fn new` taking fields in declaration order: constructing one from another crate uses `BufferTooShort::new(need, have, what)`, and a pattern keeps `..`. `OutputBufferTooSmall` gained `what`, `need_out` takes it as its third argument, and every `wire::Writer` and bit reader/writer method names its field. `BitError::into_error()` takes no argument and is lossless; the lossy `From<BitError> for BufferTooShort` is deleted. `reserved::Reserved::try_new(value, field)` no longer masks a hand-built value.

### Removed in the 1.0 review

`timescale::MediaTime`, the free `timescale::to_micros`/`from_micros` (use `rescale` with `Timescale::MICROS`), `Timescale::as_u64` (use `u64::from`), `From<Timescale>` for `i128`/`usize`, `Instant::saturating_add_nanos`, `DamagePolicy::new` (use `default()`), `timescale::MICROS_PER_SECOND` (use `units::MICROS_PER_SEC`), and the panicking `wire` helpers named above. `damage` types derive `Serialize` only; `Deserialize` is removed from the report kinds and policy. `len` no longer re-exports error kinds.

## Fixed

- **Damage reporting** (#4702, R6-11): `Damage`'s `Display` renders every location fact it carries; the unit ordinal and four-character code were previously dropped, with non-printable bytes shown as `\xNN`.

## Full changelog

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Fixed

- `Damage`'s `Display` renders every location fact it carries: the unit ordinal (` #4711`) and the four-character code (` [trun]`, non-printable bytes as `\xNN`) were dropped before (#4702, R6-11).

### Added

- `range::ByteRange` gains `from_inclusive(first, last)` and `last()` (the checked inclusive end), the `PartialOrd`/`Ord` derives and, behind `serde`, `Deserialize` (its serialised form `{ "offset", "len" }` is unchanged). It is now the one resolved byte-range type of the workspace: `broadcast_net::range::ByteSpan` is deleted (#4672).
- `cenc::CencScheme::{Cens, Cbc1}` (`name`, `to_four_cc`, `from_four_cc` and `Display` follow): the pattern counter scheme and the full-block cipher-block-chaining scheme. Their rules are verified against MPEG's conformance files and two tools, not a held page (`private/specs-verified/de-facto/isobmff/cenc.md`). Additive on the `#[non_exhaustive]` enum; `core_api_pin` is re-blessed in the same change (#4529).
- `reserved::FieldValue<BITS>` (1..=8 bits): the value a spec enum's catch-all arm carries for a field of that width, built from the wire with `from_bits` or by hand with `try_new` (`FieldOverflow` for a value the field cannot hold), so an encoder writes `get()` as it is (#4632).
- `wire::Writer::{u48, u24_le, i24_le}` (each refuses a value wider than the
  field with `FieldOverflow`, like `u24`) and `Writer::zeros(n, what)` for
  reserved bytes written explicitly; `Writer::new` and `Writer::at` are
  `const fn`.
- `units::gcd`: the one greatest-common-divisor helper (never below 1), replacing four private copies.
- `traits::ParseWith<'a>` (`type Limits: ?Sized`, `type Error`, `parse_with(bytes, &Self::Limits)`): the parse of a structure whose work or nesting the caller must bound. A type implements `Parse` when `bytes.len()` bounds its work and the format fixes its depth, and `ParseWith` (and not `Parse`) otherwise; it is re-exported at the root beside the other traits. `Serialize::serialize_append(&self, out: &mut Vec<u8>)` appends the serialised form and leaves `out` unchanged on error.
- `ParsePrefix<'a>` (re-exported at the root): parse one length-delimited
  structure from the front of the input and return the bytes it took, the
  shape a loop walker needs. `Parse::parse` now states the extent rule.
- `error::WireError`: every shared kind as one `#[non_exhaustive]` enum
  (`From` for each kind, `name()`, `Display` delegating to the kind). It is
  the former `damage::DamageCause`, moved beside the kinds and widened to the
  whole vocabulary (`OutputBufferTooSmall`, `LimitExceeded`); `Damage::cause`
  and `Damage::with_cause` take it. A crate may wrap it as one variant or keep
  one variant per kind.
- `error::LimitExceeded { what, limit, value }`: a count or size from the input
  over a caller-supplied limit, and `len::check_limit(value, limit, what)`, the
  read-side twin of `fit_bits` that produces it.
- `wire::Reader`, `wire::Writer` and `wire::field`: the one checked wire
  convention. `Reader` is a cursor over borrowed input with big-endian
  (`u8` … `u64`, `u24`, `u48`, signed `i8` … `i64`, `i24`), little-endian
  (`u16_le` … `u64_le`, `u24_le`, signed forms), `bytes`, `array::<N>`,
  `fourcc`, `skip` and `rest`, each a `BufferTooShort` naming the field;
  `Writer` is the matching output cursor (`OutputBufferTooSmall`, and a
  `FieldOverflow` for a 24-bit value wider than its field); `field::<N>`
  borrows a fixed array at an offset. The panicking `*_at` readers stay
  until every crate has moved off them.
- `stage`: the streaming-stage contract (`Stage`, `Demand`) and the monotonic
  clock it is driven on, moved from `broadcast-common` so its trait identity
  survives a `broadcast-common` major. The clock reading is renamed
  `Instant` (it was `broadcast_common::stage::Timestamp`, which met
  `jiff::Timestamp` in the same files); behaviour is unchanged. `std` now also
  enables `Instant::from_instant`.
- `units`: the decimal time-unit ratios (`MILLIS_PER_SEC`, `MICROS_PER_MILLI`,
  `MICROS_PER_SEC`, `NANOS_PER_MICRO`, `NANOS_PER_MILLI`, `NANOS_PER_SEC`),
  moved from `broadcast-common` with `stage`, which needs them.
- `bits`: the bit-field glue every bit parser had copied. `BitError::into_error`
  converts a bit failure into a crate's own error through the shared kinds (a
  short buffer is `BufferTooShort` by the existing byte-counting conversion,
  with `what` filled in; an over-wide read or value is `InvalidValue`), so a
  crate that wraps both kinds with `#[from]` needs no mapping of its own.
  `BitWriter::write_field` writes a value into a named `n`-bit field after the
  `fit_bits` range check, and `bytes_needed` gives the
  whole-buffer size a bit read needs (`ceil((bit_pos + n) / 8)`, saturating).
  They replace the copies in `broadcast-bitstream`, `isobmff` and `rtp-packet`
  (#4248).
- `damage`: the workspace's one report of content a reader skipped (`Damage`, `DamageKind`, `Severity`, `DamageLocation`, `ByteRange`, `MediaTimeRange`; the cause is an `error::WireError`), the caller's `DamagePolicy` and `Disposition` (report or fail, per severity and optionally per kind), the `DamageError` a failing policy stops with, and `DamagePolicy::admit`, the one helper a reader calls. Best-effort reading and the rule that a silent skip is a defect are stated in `docs/API-CONVENTIONS.md`. Builders are `Damage::with_byte_range`/`with_track`/`with_media_time` and `DamagePolicy::with_severity`/`with_kind`; `DamageKind`, `Severity` and `Disposition` serialise in `snake_case`.
- Initial contents, moved out of `broadcast-common` so the wire-format
  contract can reach `1.0` and stay frozen while the format crates keep
  growing. The moved modules are `traits` (`Parse`, `Serialize`), `len`,
  `bits`, `error`, `reserved`, `timescale` (with `timescale!`) and `cenc`
  (`CencScheme`), plus the `impl_spec_display!` macro. Their behaviour and
  error messages are unchanged; the only implementation change is that the
  error kinds hand-write `Display` and `core::error::Error` instead of
  deriving `thiserror::Error`, so the crate has no non-optional dependency.
- `wire`: the big-endian field readers (`take`, `read_u8`/`read_u16`/
  `read_u32`/`read_u48`, `be_u16`/`be_u32`/`be_u64`, the unchecked `u16_at` …
  `fourcc_at`, and `U24_LEN`), moved from `broadcast-common` unchanged, so
  `isobmff` reads its fields from this crate alone. The `avcC`-specific
  16-bit-length-prefixed run reader did not come along: `isobmff` is its only
  user and keeps it private.
- `timescale::MediaTime { ticks, timescale }` (instant-ordered `Eq`/`Ord`, `rescale`, `to_micros`, `to_duration`, `checked_add`), `timescale::to_duration` and `from_duration`, `TryFrom<u64> for Timescale`, and `units::{BITS_PER_BYTE, KIB, MIB}`.

### Changed

- `ids::TrackId` (new) is the one track identity: `new`, `value`,
  `checked_next`, bare-number `Debug`/`Display`, serde transparent.
  `isobmff::TrackId` and `transmux::TrackId` are deleted; import this one.
- `range::ByteRange` (new; moved from `damage`) is `{ offset, len }` with
  `offset()`, `len()`, `is_empty()` and a checked `end() -> Option<u64>`;
  `damage::ByteRange::start` is `offset`. `isobmff::ByteRange` and
  `broadcast_matroska::reader::ByteRange` are deleted.
- Every shared error kind in `error` is `#[non_exhaustive]` with a
  `const fn new` taking its fields in declaration order (fields stay public
  and readable; a pattern needs `..`). `Copy` and `&'static str` labels are
  promised by the contract; `Display` text is diagnostic. Under `serde` each
  kind derives `Serialize`, and `WireError` serialises structurally with a
  `"kind"` tag in `snake_case` instead of its `Display` text.
- `bits::BitError` is `BufferTooShort`, `OutputBufferTooSmall`,
  `InvalidValue` or `FieldOverflow`, each carrying the shared kind (`Copy`):
  a write past the end is now an output error, not a short input. `into_error`
  is lossless (bound: the four kinds), `From<BitError> for WireError` is new,
  `BitWriter::write_field` is bound by `From<FieldOverflow> +
  From<OutputBufferTooSmall>`, and `BitBuf::write_field` is added.
- `reserved::Reserved::try_new(value, field)` builds a hand-made value
  without masking (`from_bits` is documented as the parse-side extractor).
- `stage::Stage::on_deadline` returns `Result<(), Self::Error>` (default
  `Ok(())`), so a timeout can fail a stage instead of being dropped.
- `stage::Demand` is a `#[non_exhaustive]` enum: `Next { hint }` (advisory),
  `At { offset, len }` (binding) and `Saturated` (advisory); `Default` is
  `Next { hint: 0 }` and `saturated_if` stays. `Demand::new`, `Demand::at`,
  `Demand::saturated` and the `want_bytes`/`saturated`/`offset` fields are
  deleted. The `Stage` doc now states the driver contract.
- `stage::Instant` stores nanoseconds (it stored microseconds): `from_nanos`
  and `as_nanos` are exact (`from_nanos` no longer rounds up to a
  microsecond), `as_micros`/`as_millis` floor, `from_micros`/`from_millis`
  are exact up to saturation, and `Instant` plus or minus a `Duration` is
  exact. The method names follow `std::time::Instant`: the former
  `saturating_sub(Instant) -> Duration` is `saturating_duration_since`, and
  `saturating_sub` now takes a `Duration`. Added `after_epoch`,
  `since_epoch`, `checked_sub`, `checked_duration_since`; every method is
  `const fn` except `from_instant`. A host that keeps a microsecond clock
  rounds a deadline up to the whole microsecond.
- 1.0 review, removals: `timescale::MediaTime` (no user), the free
  `timescale::to_micros`/`from_micros` (use `rescale` with
  `Timescale::MICROS`), `Timescale::as_u64` (use `u64::from`), `From<Timescale>`
  for `i128` and `usize`, `stage::Instant::saturating_add_nanos`,
  `damage::DamagePolicy::new` (use `DamagePolicy::default()`) and the root
  `CencScheme` re-export (import `cenc::CencScheme`) are deleted;
  `cenc::SCHEME_CENC`/`SCHEME_CBCS` are private (use `CencScheme::to_four_cc`).
- `timescale::MICROS_PER_SECOND` is deleted: `units::MICROS_PER_SEC` is the one microseconds-per-second constant (#4560).
- `len` no longer re-exports `BufferTooShort`, `FieldOverflow` or `OutputBufferTooSmall`; import them from `error`.
- `damage` types derive `serde::Serialize` only; `Deserialize` is removed from `DamageKind`, `Severity`, `Disposition` and `DamagePolicy`.
- `wire`: the panicking `u16_at`, `i16_at`, `u24_at`, `u32_at`, `i32_at`,
  `u64_at` and `fourcc_at`, and the absolute-offset `be_u16`, `be_u32` and
  `be_u64`, are deleted; read through `wire::Reader::at(bytes, off)` or
  `wire::field`.
- `error::OutputBufferTooSmall` gains `what: &'static str`, `len::need_out`
  takes it as its third argument, and `error::UnsupportedVersion::found` is
  `u32`. Every `wire::Writer` method takes the field name
  as a last argument, like `wire::Reader`, and reports it as `what`.
- `bits`: `BitReader::read_bits`/`read_bool`/`skip_bits`, `BitWriter::write_bits`/`write_bool`, `BitBuf::write_bits`/`write_bool`/`write_bytes` take the field name, and every `BitError` variant carries it as `what`. `BitError::into_error` takes no argument (it uses that `what`); the lossy `From<BitError> for BufferTooShort` (`what: ""`, `need: 0` for a non-shortage) is deleted.
- `cenc::FOURCC_LEN` moved to `wire::FOURCC_LEN`.
- `wire`: the free cursor helpers `take`, `read_u8`, `read_u16`, `read_u32` and `read_u48` over a `&mut usize` are deleted; read through `wire::Reader` (`bytes`, `u8`, `u16`, `u32`, `u48`) (#4489).

---

Published from tag `broadcast-core-v0.1.0`.
