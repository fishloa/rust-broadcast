# Changelog

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.1.3] - 2027-01-01
### Added

- `spec_enum!`: declares a spec enum from the table of the standard, one row per code with its label (`pub enum X: u8 & MASK { 1 => Name "label", _ => Reserved }`). It generates the enum, the lossless `const fn` `from_u8` / `to_u8`, `name()` and `Display` (through `impl_spec_display!`); a code listed twice fails the build. `core_api_pin` re-blessed for this addition only.

### Changed

- `bits::BitReader::read_bits` reads a byte at a time instead of a bit at a time; the values, positions and errors are unchanged (#5220).

## [0.1.2] - 2026-12-17
### Added

- `DamageLocation::count`/`with_count` and `Damage::with_count`: how many consecutive units from the ordinal a report covers, so a run of lost packets is one report that keeps its size (#4536). The serialised location gains a `count` field.

## [0.1.1] - 2026-12-05

### Added

- `units::UNIT_BYTES_4K` is the one 64 MiB media-unit ceiling shared by the profile presets; a ceiling, not an allocation, so every profile accepts real 4K media (#4809).
- `Profile::{Embedded, Device, Server, Headend}` (`#[non_exhaustive]`, `name()`, `Display`, `ALL`, `select`): the deployment class a limit struct's `for_profile` preset is sized for. Re-exported at the root; `core_api_pin` re-blessed in the same change (#4766).

## [0.1.0] - 2026-12-04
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
