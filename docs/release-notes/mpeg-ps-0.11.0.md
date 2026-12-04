# mpeg-ps 0.11.0

_Released 2026-12-04._

`mpeg-ps` 0.11.0 follows `mpeg-ps` 0.10.0 and is breaking: limits are caller-owned, descriptor framing moved to `mpeg-ts`, and the program stream map now keeps the reserved fields it read. The release adds a sans-IO scanner for callers that receive a program stream in pieces and a typed view of DVD `private_stream_1` substream headers. The whole-buffer scan stays for callers that already hold the input.

## Highlights

- `PsScanner` (re-exported with `PsEvent`, `PsLimits`) is fed a stream in pieces and yields one structural unit at a time: `Pack`, `SystemHeader`, `ProgramStreamMap`, a complete `Pes`, `Resync { skipped }` or `End`. It holds at most one incomplete unit and resynchronises on the next `pack_start_code` after damage.
- `PsLimits { max_pes_bytes }` is a plain literal; `MAX_PES_BYTES` is exported for the protocol maximum (`6 + 65535`, the range a 16-bit `PES_packet_length` describes, ISO/IEC 13818-1 §2.4.3.7). A PES over the caller's bound is `Error::PesTooLarge`.
- `mpeg_ps::private_stream` types the DVD-Video `private_stream_1` header (`PrivateStream1Header`, `SubstreamId`, `LpcmParameters`, the quantisation, frequency and dynamic-range enums), with byte-exact round-trips on real AC-3, DTS and LPCM files and a fuzz target (#4421).
- `ProgramStreamMap` carries its `pseudo_descriptor_length`, its `reserved_flag` and its seven `reserved_bits`, so a map read from a file re-serialises byte for byte (#4620).
- `mpeg_ps::descriptor_loop` moved to `mpeg_ts::descriptor_loop::RawDescriptorLoop`; both the program stream info loop and `EsMapEntry::descriptors` now use the one walker (#4238).
- CRC-32/MPEG-2 trailers use `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`, with no behaviour change (#4408).

```rust
// the bound is this caller's number; MAX_PES_BYTES names the protocol maximum
let limits = mpeg_ps::PsLimits { max_pes_bytes: mpeg_ps::MAX_PES_BYTES };
```

## Breaking changes and migration

### Limits and descriptors

`PsLimits` is a literal: `PsLimits::new`, `Default`, `with_max_pes_bytes` and `#[non_exhaustive]` are gone (#4489). `PACKET_START_CODE_PREFIX` is no longer re-exported from this crate; import it from `mpeg-pes`. `mpeg_ps::descriptor_loop` (`DescriptorLoop`, `DescriptorEntry`, `DescriptorEntryIter`, `DESCRIPTOR_HEADER_LEN`) moved to `mpeg_ts::descriptor_loop::RawDescriptorLoop` and friends; `Error::DescriptorHeaderTruncated`/`DescriptorBodyTruncated` are replaced by `Error::Descriptor(mpeg_ts::Error)` carrying the same variants (#4238). `mpeg-ps` now depends on `mpeg-ts`.

### Wire contract, kinds and struct shape

`Parse`, `Serialize` and the rest of the wire contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, `OutputBufferTooSmall` gained `what`, `need_out` takes it, `BitError` carries the shared kinds, `Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and a damage report's track is a `broadcast_core::ids::TrackId`. `ProgramStreamMap` gained `reserved_flag` and `reserved_bits`, so a struct literal needs both; `Default::default()` is the spec fill (#4620). Struct-like variants of this crate's errors are `#[non_exhaustive]`.

## Fixed

- **Scanner progress** (#4708): `PsScanner::poll` resumes the `pack_start_code` search where it stopped instead of rescanning a held PES from its start; a byte-at-a-time feed of a 60 kB PES examined 1.8 × 10⁹ bytes and now examines about four per byte.
- **Program stream map fidelity** (#4640, #4620): serialisation refuses an over-wide `stream_id_extension` or an extension form parse would not read, writes back `pseudo_descriptor_length`, and keeps the reserved flag and bits.
- **SCR packing** (#4624): `encode_scr_field` range-checks both fields instead of masking them.
- **Truncated units**: a `PES_packet_length` running past the buffered bytes and a `pack_start_code` is treated as a truncated unit and resynchronised from its first byte instead of waiting for bytes that never arrive.

## Full changelog

### Breaking

- `ProgramStreamMap` has two more public fields, `reserved_flag` and `reserved_bits` (#4620).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `PACKET_START_CODE_PREFIX` is no longer re-exported from `mpeg-pes`: import it from there.
- `PsLimits` is a plain literal struct: `PsLimits::new`, `Default` and `with_max_pes_bytes` are deleted and `#[non_exhaustive]` is dropped. The caller states `max_pes_bytes`; `MAX_PES_BYTES` (the `6 + 65535` a 16-bit `PES_packet_length` can describe, ISO/IEC 13818-1 §2.4.3.7) is exported at the crate root for a caller that wants the protocol maximum (#4489).
- `mpeg_ps::descriptor_loop` (`DescriptorLoop`, `DescriptorEntry`, `DescriptorEntryIter`, `DESCRIPTOR_HEADER_LEN`) moved to `mpeg_ts::descriptor_loop::RawDescriptorLoop` and friends, which `ProgramStreamMap::program_stream_info` and `EsMapEntry::descriptors` now use; `mpeg-ps` depends on `mpeg-ts`. `Error::DescriptorHeaderTruncated` and `DescriptorBodyTruncated` are replaced by `Error::Descriptor(mpeg_ts::Error)` carrying the same `mpeg_ts::Error` variants (#4238).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `mpeg_ps::private_stream` (`PrivateStream1Header`, `SubstreamId`, `LpcmParameters`, `LpcmQuantization`, `LpcmSampleFrequency`, `LpcmDynamicRange`): the DVD-Video `private_stream_1` substream header (substream id, frame-header count, first-access-unit pointer, and the three LPCM parameter bytes), with `Parse`/`Serialize`, byte-exact round-trip on real AC-3, DTS and LPCM files and a fuzz target. De facto layout, recorded with its sources in the private repo (#4421).
- `mpeg_ps::scan::PsScanner` (re-exported as `mpeg_ps::{PsScanner, PsEvent, PsLimits}`):
  a sans-IO pack/PES scanner that is fed the stream in pieces and yields one
  structural unit at a time (`Pack`, `SystemHeader`, `ProgramStreamMap`, a
  complete `Pes` packet, `Resync { skipped }`, `End`). It holds at most one
  incomplete unit, reuses the crate's existing parsers, bounds a PES by
  `PsLimits::max_pes_bytes` (default `MAX_PES_BYTES`, the `6 + 65535` a 16-bit
  `PES_packet_length` can describe; over it is `Error::PesTooLarge`), and
  resynchronises on the next `pack_start_code` after damage instead of
  abandoning the stream. The whole-buffer `program_stream::scan_packs` stays
  for callers that already hold the input.

### Changed

- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).

### Fixed

- `PsScanner::poll` resumes its search for the next `pack_start_code` where the last poll stopped instead of rescanning a held PES from its start on every poll; a byte-at-a-time feed of a 60 kB PES examined 1.8 x 10^9 bytes and now examines about four per byte (#4708).
- `ProgramStreamMap::serialize_into` refuses a `stream_id_extension` wider than its 7 bits (it was masked) and refuses an entry whose extension form is not the one parse reads: the extension is present exactly when `elementary_stream_id` is `0xFD` and `single_extension_stream_flag` is 0, so a map that would not read back equal is no longer written (#4640).
- `ProgramStreamMap` writes back the carried `pseudo_descriptor_length`, and keeps the flags `reserved` bit and the 7 `reserved` bits before the marker in the new public fields `reserved_flag` and `reserved_bits` (a literal needs both, `Default::default()` is the spec fill), so a PSM re-serializes byte-identically (#4620).
- The SCR packer no longer masks: `encode_scr_field` range-checks both fields and is the only way to pack one (#4624).
- A `PES_packet_length` that runs past the buffered bytes and past a
  `pack_start_code` in them is now treated as a truncated unit and
  resynchronised from its own first byte, instead of waiting for bytes that
  never arrive and swallowing the rest of the pack (and the tail after it).

---

Published from tag `mpeg-ps-v0.11.0`.
