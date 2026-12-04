# mpeg-ts 0.11.0

_Released 2026-12-04._

`mpeg-ts` 0.11.0 follows `mpeg-ts` 0.10.0 with generic MPEG-2 TS framing, section reassembly and resynchronisation, and is a breaking release. The payload-unit reassembler is now format-neutral and bounded by the caller, the section scheduler moved to `dvb-si`, resynchronisation and read chunk sizes are caller-supplied, and the wire contract comes from `broadcast-core`. The crate stays `no_std` and gains a `std` reader that frames a capture in bounded memory.

## Highlights

- `unit::UnitReassembler` reassembles a payload unit across TS packets (PUSI plus `pointer_field`) for every format, with a caller-supplied maximum unit size and typed framing options. `SectionReassembler` is built on it (#4402).
- `reader::PacketReader` (feature `std`) yields aligned 188-byte packets from any `std::io::Read`, resynchronising as the stream arrives. `TsResync::new` takes a `ResyncConfig` (confirmations, strides, unlocked policy) with no default; existing users pass the same behaviour explicitly (#4399).
- `pcr::{PcrDiscDetector, pcr_step_exceeds}` is the one TR 101 290 indicator 2.3b PCR step classifier, shared by `dvb-conformance`, `ts-fix` and `ts-remux`; the limit is the caller's (#4541).
- `descriptor_loop::RawDescriptorLoop` is the one ISO/IEC 13818-1 §2.6 tag/length walk, with `entries`, `parse_with`, header-only `tags`, `raw` and typed truncation errors. It moved here from `mpeg-ps` and is now used by `dvb-si` and `transmux` (#4238).
- `bitrate::PcrBitrateEstimator` derives the multiplex bitrate from PCRs, one clock per PID and unwrapped across the PCR wrap, replacing two private copies (#4240).
- `section::crc_ok` is the strict long-form CRC check that replaces `transmux`'s private copy, and `ts::AF_DISCONTINUITY` replaces copies in `ts-fix` and `transmux` (#4247).
- `ts::payload_range` names a raw packet's payload range, `Pid` gained `FromStr` (decimal or `0x`, 13-bit checked), and `ts::DTS_NEXT_AU_FIELD_LEN` publishes the field width a `SeamlessSplice` signature names.
- `reader::PacketReader::resync_stats` drains the resynchroniser's loss list itself, so a lossy input no longer grows the reader (#4401).

## Breaking changes and migration

### Reassembly and readers

`pusi::PusiReassembler`, its `new`/`with_max_unit_size`/`push`/`flush` and the `DEFAULT_MAX_UNIT_SIZE` re-export are deleted: use `unit::UnitReassembler` for a general unit and `mpeg_pes::PesAssembler` with a caller-supplied cap for PES (#4404, #4496). `TsResync::new` and `PacketReader::new` take a caller-supplied `ResyncConfig`; `PacketReader::new` also takes the read chunk length, and `READ_CHUNK_LEN` is gone. `ts::MAX_DATAGRAM_PAYLOAD` is removed (#4583).

### Section scheduling moved to `dvb-si`

`SiMux`, `SectionKey`, `RejectedSection`, `SectionRejection`, `SectionInterval`, `SectionIntervalTooShort`, `MIN_SECTION_INTERVAL` and the `*_MAX_INTERVAL` constants are now `dvb_si::mux`, as are `upsert_pat`, `upsert_pmt`, `upsert_sdt_actual`, `upsert_nit`, `upsert_tdt` and `upsert_tot`. This crate keeps the `SectionPacketiser`; `mux::split_sections` is public. The local `TABLE_ID_*` constants are deleted: `dvb_si::tables::TableId` names the table ids.

### Wire contract and errors

`Parse`, `Serialize` and the rest of the wire contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`; use `use broadcast_core::{Parse, Serialize};` for this crate's types. `section::Section::into_owned` is removed because it leaked the copied bytes for the process lifetime: hold the bytes in your own `Vec<u8>` and parse a view. `OutputBufferTooSmall` gained `what`, `need_out` takes it, shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, and a pattern on one keeps `..`. Struct-like variants of this crate's errors are `#[non_exhaustive]`.

## Fixed

- **Descriptor loop framing** (#4621): `descriptor_loop::frame_at` returns `DescriptorHeaderTruncated` with `have: 0` for an offset past the end instead of panicking.
- **Section continuity** (#4402): `SectionReassembler::feed_with_continuity` discards a repeat only when the payload is identical as well as the counter (ISO/IEC 13818-1 §2.4.3.3); a same-counter packet with different bytes is appended.

## Full changelog

### Breaking

- `section::Section::into_owned` is removed: it leaked the payload it copied (`Box::leak`), so every call lost its bytes for the life of the process. Hold the section's bytes in your own `Vec<u8>` and parse a view when you need one.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `ts::MAX_DATAGRAM_PAYLOAD` is removed: nothing in the workspace used it and its 1472 was a link-layer policy the crate cannot cite (#4583).
- `TsResync::new` and `reader::PacketReader::new` take a caller-supplied `ResyncConfig` (confirmations to lock, strides, and `Unlocked` policy); there is no default. New: `ResyncStats::locks`, `TsResync::open_loss_bytes`, `TsResync::feed_datagram`, `PacketStride::{ALL,TS_ONLY}`. Existing users pass 5 confirmations, all strides, `Unlocked::KeepWindow`, so their behaviour is unchanged (#4399).
- `reader::PacketReader::new` takes the read chunk length from the caller; `READ_CHUNK_LEN` is gone (#4382).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The section-repetition scheduler moved to `dvb_si::mux` (`SiMux`, `SectionKey`,
  `RejectedSection`, `SectionRejection`, `SectionInterval`,
  `SectionIntervalTooShort`, `MIN_SECTION_INTERVAL` and the `*_MAX_INTERVAL`
  constants), since what it schedules and how often is DVB signalling, not TS
  framing. `mpeg-ts` keeps the packetiser it emits through
  (`SectionPacketiser`); `mux::split_sections` is now public, the one
  section-boundary walk the scheduler checks a caller's bytes with.
  The `TABLE_ID_PAT`, `TABLE_ID_PMT`, `TABLE_ID_NIT_ACTUAL`, `TABLE_ID_SDT_ACTUAL`,
  `TABLE_ID_TDT` and `TABLE_ID_TOT` constants that module declared are deleted
  (`dvb_si::tables::TableId` names the table_ids), and `SiMux`'s `upsert_pat`,
  `upsert_pmt`, `upsert_sdt_actual`, `upsert_nit`, `upsert_tdt` and `upsert_tot`
  are `dvb_si::mux::SiMux`'s.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `pusi::PusiReassembler` (with `new`, `with_max_unit_size`, `push` and `flush`) and the `DEFAULT_MAX_UNIT_SIZE` re-export are deleted: `unit::UnitReassembler` reassembles a payload unit across TS packets for every format, and `mpeg_pes::PesAssembler`, which now holds its own bounded buffer, does it for PES (`broadcast_common::pusi` is deleted with them) (#4404, #4496).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `pcr::{PcrDiscDetector, pcr_step_exceeds}`: the TR 101 290 indicator 2.3b PCR step classifier moved here from `ts-fix` and `dvb-conformance` so one implementation serves both and `ts-remux`; the limit is the caller's (#4541).
- `unit::UnitReassembler`: the one reassembler of a payload unit across TS packets (PUSI plus `pointer_field`, the legal-duplicate discard, a synced flag, a caller-supplied maximum unit size) with per-format `Framing` and the typed options `AfterContinuation` and `PointerCheck`. `SectionReassembler` is now built on it (#4402).
- `impl FromStr for Pid` (decimal or `0x` hexadecimal, 13-bit checked) with `ParsePidError` (#4405).
- `ts::payload_range`: the payload byte range of a raw 188-byte packet, which `TsPacket::parse` now uses too (#4409).
- `reader::PacketReader::resync_stats`; the reader drains the resynchroniser's loss list itself (the spans stay counted in the stats), so it no longer grows on a lossy input (#4401).
- `section::crc_ok`: the strict long-form CRC check (a short-form, too-short or over-declared section is refused, where `validate_crc` passes it), replacing `transmux`'s private copy; `ts::AF_DISCONTINUITY` is public, replacing the copies in `ts-fix` and `transmux` (#4247).
- `descriptor_loop::RawDescriptorLoop`: the one ISO/IEC 13818-1 §2.6 `descriptor()` tag/length walk (`entries`, `parse_with`, header-only `tags`, `raw`), with `DescriptorEntry`, `frame_at` and `DESCRIPTOR_HEADER_LEN`; a truncated entry is `Error::DescriptorHeaderTruncated`/`DescriptorBodyTruncated`. It was `mpeg_ps::descriptor_loop`; `dvb-si` and `transmux` now frame their raw loops through it (#4238).
- `bitrate::PcrBitrateEstimator` / `PcrBitrate`: the multiplex bitrate from the PCRs of the PCR PID with the most samples, one clock per PID, unwrapped across the PCR wrap. It replaces the two copies in `dvb-tools pids` and the demo (#4240).
- `reader::PacketReader` (feature `std`): yields the aligned 188-byte packets of any `std::io::Read`, resynchronising through `TsResync` as the stream arrives, so a capture is framed in bounded memory. `reader::READ_CHUNK_LEN` names the read granularity.
- `ts::DTS_NEXT_AU_FIELD_LEN`: the `seamless_splice` `DTS_next_AU` field width (ISO/IEC 13818-1 §2.4.3.5, Table 2-6) that `SeamlessSplice::to_marked_field` names, so its published signature resolves to a documented constant.

### Changed

- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).

### Fixed

- `descriptor_loop::frame_at` returns `DescriptorHeaderTruncated` (`have` 0) for an offset past the end of the slice instead of panicking (#4621).
- `SectionReassembler::feed_with_continuity` discards a repeat only when the payload is identical as well as the counter (ISO/IEC 13818-1 §2.4.3.3); a same-counter packet with different bytes is appended (#4402).

---

Published from tag `mpeg-ts-v0.11.0`.
