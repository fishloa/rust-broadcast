# mpeg-pes 0.11.0

_Released 2026-12-04._

`mpeg-pes` 0.11.0 follows `mpeg-pes` 0.10.0 and is breaking: the PES assembler owns its accumulation with a cap the caller supplies, reserved bit fields are typed, and the wire contract comes from `broadcast-core`. The release also makes the PES header form explicit, so a video packet read from a live transport stream keeps the unbounded length it had on the wire when written back.

## Highlights

- `PesAssembler::new(max_unit_size)` replaces `new()`, `Default` and `with_max_unit_size`: there is no library-chosen 16 MiB cap (#4383). `capacity()` reports the bytes allocated for the unit in progress, so a caller can count a total across PIDs.
- `PesAssembler` sizes its buffer from the `PES_packet_length` the first packet announces, capped at that maximum, so a bounded PES is assembled without regrowing the buffer (#4351).
- `PesLength::{Exact, Unbounded}` and `PesPacket::length` name the form `PES_packet_length` took on the wire (ISO/IEC 13818-1 §2.4.3.7); `set_unbounded_length` writes the `0` form a TS muxer uses for video (#4234).
- `PesPacket::announces_pts(bytes)` answers whether a PES unit's flag bytes announce a PTS from the first transport packet, even when the header runs past it (#4398).
- `StreamId::PRIVATE_STREAM_1` (`private_stream_1`, 0xBD) and `ESCR_FIELD_LEN` (the 6-byte ESCR field, ISO/IEC 13818-1 §2.4.3.7 Table 2-21) publish constants callers had declared privately (#4449).
- Every wire field is read and written through `broadcast_core::wire::{Reader, Writer, field}` instead of the panicking `*_at` readers; accepted input and error values are unchanged.

```rust
// the cap is this caller's number
let mut assembler = mpeg_pes::PesAssembler::new(max_unit_size);
```

## Breaking changes and migration

### Assembly cap and reserved bits

`PesAssembler::new(max_unit_size)` is the only constructor; `Default` and `with_max_unit_size` are deleted. `ScramblingControl::Reserved` carries a `broadcast_core::reserved::FieldValue<2>` instead of a `u8`, so an out-of-range value is refused when the arm is built and `to_bits` no longer masks it into a different value. Build it with `ScramblingControl::from_u8`, `from_bits` or `FieldValue::try_new` (#4632). See `docs/history/MIGRATION-2026-12.md` section 1.

### Wire contract, kinds and errors

`Parse`, `Serialize` and the rest of the wire contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`; use `use broadcast_core::{Parse, Serialize};` to use this crate's types through the traits. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, `OutputBufferTooSmall` gained `what` and `need_out` takes it, `BitError` carries the shared kinds, `Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders. A pattern on a shared kind keeps `..`.

## Fixed

- **Extension serialisation** (#4624): `PesExtension` refuses a `PesExtensionField::low_bits` above 7 bits with `FieldOverflow` instead of masking it.
- **Real broadcast round-trip** (#4234): a video PES parsed from `PES_packet_length = 0` now re-serialises with that form instead of gaining an exact length it never had.

## Full changelog

### Breaking

- `ScramblingControl::Reserved` carries a `broadcast_core::reserved::FieldValue<2>` instead of a `u8`: a value the field cannot hold is refused when the arm is built, and `to_bits` no longer masks one into a different value. Build the arm with `ScramblingControl::from_u8`/`from_bits` or `FieldValue::try_new` (#4632).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `PesAssembler` holds the PUSI accumulation itself (the one live user of `broadcast_common::pusi`, which is deleted) and its cap is the caller's: `PesAssembler::new(max_unit_size)` replaces `new()`, `Default` and `with_max_unit_size`; no 16 MiB default (#4383).
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Added

- `PesAssembler::capacity`: the bytes allocated for the unit in progress, which a caller counts against a total across PIDs.
- `StreamId::PRIVATE_STREAM_1` (`private_stream_1`, 0xBD), the constant `media-doctor` and the demo each declared (#4449).
- `PesPacket::announces_pts(bytes)`: whether a PES unit's flag bytes announce a PTS, answerable on the first transport packet of a PES whose header runs past it (#4398).
- `ESCR_FIELD_LEN`: the 6-byte `ESCR` field width (ISO/IEC 13818-1 §2.4.3.7, Table 2-21) that `Escr`'s public constructors name, so their published signatures resolve to a documented constant.
- `PesLength` (`Exact`/`Unbounded`) and `PesPacket::length`: the form `PES_packet_length` takes on the wire (ISO/IEC 13818-1 §2.4.3.7), set by the parser from the field and read by a caller that wants to reproduce it.
- `PesPacket::set_unbounded_length`: write the unbounded `PES_packet_length = 0` form a transport-stream muxer uses for video, so a muxer frames its own PES headers through this crate instead of hand-building them.

### Changed

- `PesAssembler` sizes its buffer from the `PES_packet_length` the first packet announces (capped at its `max_unit_size`), so a bounded PES is assembled without regrowing the buffer (#4351).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).

### Fixed

- `PesExtension` serialization refuses a `PesExtensionField::low_bits` above 7 bits with `FieldOverflow` instead of masking it (#4624).
- A video PES parsed from the unbounded `PES_packet_length = 0` form now re-serializes with that form, so a real broadcast video packet round-trips byte-identically instead of gaining an exact length it never had (#4234).

---

Published from tag `mpeg-pes-v0.11.0`.
