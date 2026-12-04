---
status: DRAFT
---

# dvb-si 17.0.0

_Released 2026-12-04._

This is the lockstep major that follows the published 16.0.0 release; an interim 16.0.1 was prepared but never published, so its one version-only entry is folded into this release. Every member of the family moves to 17.0.0 because the wire contract now lives in `broadcast-core` 0.1 and this crate builds against the new epochs of `broadcast-common` and the other foundations. Most of the work here is about keeping a receiver useful on hostile input: every queue and module size is chosen by the caller, damage is reported instead of silently dropped, and sections that parse are written back byte for byte. New typed PMT, SDT, EIT and carousel keying keeps two services or networks from overwriting each other. This release is breaking: constructors take caller-supplied limits, several wire types carry new fields, and trait imports move to `broadcast-core`.

## Highlights

- **Every bound is the caller's.** The SI demux gate, the EPG store, the section collectors, the service list, the multiplexer's rejected-section list and the DSM-CC module reassembler all take explicit limits. At a bound the receiver reports what it refused or evicted and keeps processing what remains usable; there is no library default to inherit.
- **Sections are keyed by their whole identity.** `mux::SectionKey`, `SectionSetKey` and the `SiDemux` version gate distinguish the sub-table as well as the `table_id_extension`, so a second service's EIT present/following, a second PMT on one PID or the same SDT-other on two networks no longer replaces the first. A PMT PID dropped by the PAT forgets its version gate, so a returning programme's unchanged PMT is emitted again.
- **DSM-CC carousel damage is visible.** A module that cannot finish, exceeds its byte or slot budget, or announces more blocks than `blockNumber` can name is reported through `refused_modules()` and `take_damage()` rather than holding a slot until it idles out; a BIOP message with an impossible declared size is skipped while the rest of the module stays usable. Decompression now takes the caller's bound and stops one byte past it.
- **Round trips keep what the wire carried.** The ATSC caption service count up to 31 now serialises as it parsed, and a TOT or SAT section with bytes that belong to no modelled field is refused or retained so that a parsed section always writes back byte for byte. Reserved values in `RunningStatus` and AIT visibility are held in typed fields that cannot silently mask an out-of-range value.
- **One home for shared plumbing.** PSI section repetition moves here from `mpeg-ts`, the descriptor walkers share `mpeg_ts::descriptor_loop`, CRC-32/MPEG-2 uses `broadcast_common::crc32_mpeg2`, and a new typed `DoviVideoStreamDescriptor` lets a caller read Dolby Vision signalling without depending on `isobmff`.

```rust
use std::num::NonZeroUsize;
use dvb_si::demux::{SiDemux, SiDemuxConfig};

let config = SiDemuxConfig::new(NonZeroUsize::new(65_536).unwrap());
let mut demux = SiDemux::new(config);
```

## Breaking changes and migration

### Every limit comes from the caller

- `SiDemuxConfig::default()`, `with_gate_capacity` and `GATE_CAPACITY_DEFAULT` are gone: use `SiDemuxConfig::new(gate_capacity)`. The old fixed gate capacity is now the application's number (`dvb-tools` uses 65 536).
- `EpgStore::new(EpgLimits)`, `collect::EitCollector::new(max_logical_keys)` and `collect::SectionSetCollector::new(max_partial_keys)` replace the defaults and `with_max_*` setters; `EpgLimits` is a plain literal and `EIT_LOGICAL_KEYS_PER_SERVICE` is public for sizing. `PresentEventTracker::new` also takes the change-queue cap.
- `mux::SiMux::new` takes `SiMuxLimits { max_rejected }`; `rejected()` is an iterator and `take_rejected()` drains it. `services::ServiceList::new` takes `ServiceListLimits { max_services }` and counts refusals in `refused_for_capacity()`.
- `carousel::ModuleReassembler::new` takes `ReassemblerLimits` with the module, total-byte, slot and idle bounds; `Default` and the `with_*` setters are gone. The budget counts received blocks and slots, not an announced `moduleSize`.

```rust
// before
let reasm = ModuleReassembler::new();
// after
use dvb_si::carousel::{ModuleReassembler, ReassemblerLimits};
let reasm = ModuleReassembler::new(ReassemblerLimits {
    max_module_size: 64 * 1024 * 1024,
    max_total_bytes: 256 * 1024 * 1024,
    max_slots: 512,
    max_idle: 64,
});
```

### The wire contract moved to `broadcast-core`

- Import `Parse`, `Serialize`, `ParsePrefix`, `ParseWith`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`; `broadcast_common` re-exports none of them. `AnyTableSection::parse_with(bytes, &registry)` has the bytes first. `BiopMessage::parse_at` is now the `ParsePrefix` method `parse_prefix`.
- `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum, and damage tracks are `broadcast_core::ids::TrackId` with `with_*` builders. Struct-like error variants are `#[non_exhaustive]`, so a pattern needs `..`; build one from another crate through its constructor.
- `OutputBufferTooSmall` carries a `what` name and shared error kinds are built with `Kind::new(..)`, so a match on one needs `..`.

### Types, keys and field values

- `mux::SectionKey` gains `sub_table` and `in_sub_table`; a key from `SectionKey::new` names no sub-table and removes every one's section. `SectionSetKey` carries `SubTableQualifier`, and `ServiceKey` moved from `epg` to `services`.
- `LangCode`, `MacAddress` and `Checksum` keep their bytes private: `new(bytes)` and `get()` replace the tuple constructor and `.0`.
- `RunningStatus::Reserved` and `descriptors::ait::Visibility::Other` carry a `broadcast_core::reserved::FieldValue`; build an out-of-range arm with `from_u8` and never rely on masking.
- `descriptors::scoped::ScopedDescriptorLoop` is sealed; `DescriptorDef`, `TableDef` and `ExtensionBodyDef` remain open because they bound the registries.
- `decompress_zlib`, `MAX_DECOMPRESSED_MODULE_SIZE` and `MAX_DECOMPRESSED_MODULE_LIMIT` are deleted: pass `decompress_zlib_bounded(data, Limit::new(name, bytes))` with a bound you choose, such as the module descriptor's `original_size`.

## Fixed

### Section identity and reassembly

- Version gates for SDT and EIT now include `original_network_id` and `transport_stream_id`, and a PMT PID dropped from the PAT forgets its gate (R11-e, R11-g, #4711).
- A complete SDT replaces the services of its own network and transport stream only; `CarouselFs::from_modules` skips an unparseable BIOP message and reports it through `damage()` (R11-f, R11-l, #4711).
- An ATSC caption descriptor with 17 to 31 services now serialises; counts above 31 remain `FieldOverflow` (#4713).

### Byte-exact round trips

- A TOT `descriptors_loop_length` shorter than the section and a SAT beamhopping `plan_length` longer than its fields are refused, so bytes are neither fabricated nor dropped (#4713).
- The SAT writer uses one growable `BitWriter` and reports the true encoded length; local CRC copies are gone (#4410, #4408).

### Multiplexer behaviour

- `SiMux` no longer leaks serialised section bytes, and a section that cannot be serialised is rejected when scheduled rather than silently skipped on every poll (R13-8, #4729).

## Full changelog

## [17.0.0] - 2026-12-04
### Fixed

- `carousel::ModuleReassembler::note_dii` refuses a module announced with more blocks than the 16-bit `blockNumber` can number (it could never complete and held its budget until `max_idle`), and reports every module a DII had refused, including a zero size, a size over `max_module_size` and no slot or byte budget left, through the new `refused_modules()` and `take_damage()` (R13-8, #4729).
- `SiDemux`'s version gate keys an SDT by `original_network_id` and an EIT by `transport_stream_id` and `original_network_id` too, so two networks sharing a `transport_stream_id` are suppressed independently (#4711).
- `demux::SiDemux` forgets the version gate of a PMT PID the PAT dropped, so a returning programme's unchanged PMT is emitted again (R11-e, #4711).
- `carousel::biop::fs::CarouselFs::from_modules` skips a BIOP message it cannot parse by its declared size, keeps the rest of the module and reports it through `damage()` (R11-l, #4711).
- `AtscCaptionServiceDescriptor` serializes any service count its 5-bit `number_of_services` can carry (up to 31): the parser accepted 17 to 31 services and the serializer refused them, so a descriptor that parsed could not be written back. A/65's 1 to 16 range is a validation concern, not a wire limit; a count above 31 is still `FieldOverflow` (#4713).
- `TotSection::parse` rejects a `descriptors_loop_length` shorter than the section (bytes between the loop and the CRC belonged to no field and were dropped on serialize), and `SatSection::parse` rejects a beamhopping `plan_length` longer than the plan's fields, for the same reason: a section that parses now writes back byte for byte. Found by a table round-trip sweep over captures and CRC-sealed synthetic sections for every `table_id` (#4713).
- `mux::SiMux` no longer leaks every section it schedules: it keeps the serialised section bytes instead of a leaked payload, so dropping the mux frees them. A section that cannot be serialised is now rejected as `Malformed` when scheduled rather than skipped silently on every poll.

### Breaking

- `mux::SiMux::new` takes `SiMuxLimits { max_rejected }` (the `Default` impl is gone); `rejected()` is an iterator, `take_rejected()` drains it, `rejected_dropped()` counts what the bound dropped. `mux::SectionKey` gains `sub_table: Option<sub_table::SubTableId>` and `in_sub_table`: a section is keyed by `table_id_extension`, `current_next_indicator` and, for the SDT and EIT, `original_network_id` (and the EIT's `transport_stream_id`), so a second service's EIT present/following, a second PMT on one PID or a second network's SDT-other no longer replaces the first. A key from `SectionKey::new` names no sub_table and removes every one's section (R11-c, R11-g, #4711).
- `collect::SectionSetCollector::new` takes a `NonZeroUsize`; `SectionSetKey` carries the `sub_table::SubTableQualifier`, so SDT sub_tables of two networks sharing a `transport_stream_id` are collected apart (R11-d, R11-m, #4711).
- `services::ServiceList::new` takes `ServiceListLimits { max_services }`; a complete SDT replaces the services of its own `(original_network_id, transport_stream_id)`; `refused_for_capacity()` counts what the bound refused (R11-f, #4711).
- `carousel::biop::message::decompress_zlib`, `MAX_DECOMPRESSED_MODULE_SIZE` and `MAX_DECOMPRESSED_MODULE_LIMIT` are deleted: the decompressed-size bound is the caller's. Call `decompress_zlib_bounded(data, Limit::new(name, bytes))`, for example with the `original_size` of the module's `compressed_module_descriptor`. Inflation stops one byte past the limit and the result is `Error::TooLarge` (R9-15, #4708).
- `RunningStatus::Reserved` and `descriptors::ait::Visibility::Other` carry a `broadcast_core::reserved::FieldValue` (3 and 2 bits) instead of a `u8`: an out-of-range value is refused when the arm is built and `to_u8` no longer masks one into a different value. Build the arm with `from_u8` (#4632).
- `descriptors::scoped::ScopedDescriptorLoop` is sealed (the INT/UNT/RNT loop wrappers are its only implementors). `DescriptorDef`, `TableDef` and `ExtensionBodyDef` stay open on purpose, as the bounds of `DescriptorRegistry`, `TableRegistry` and `ExtensionRegistry`; their documentation says so.
- `LangCode`, `MacAddress` and `Checksum` keep their bytes private: `new(bytes)` and `get()` replace the tuple constructor and `.0` (`MacAddress::as_bytes` and `Checksum::as_bytes` stay).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `epg::EpgStore::new(EpgLimits)`, `collect::EitCollector::new(max_logical_keys)` and `collect::SectionSetCollector::new(max_partial_keys)` take the caller's caps; the `Default` impls, `with_max_services`, `with_max_events_per_service`, `with_collector_max_logical_keys`, `with_max_logical_keys`, `with_max_partial_keys` and the `DEFAULT_MAX_*` constants are gone. `epg::EpgLimits` is a plain literal struct; `epg::EIT_LOGICAL_KEYS_PER_SERVICE` is public so a caller can size the collector cap (#4560).
- `epg::PresentEventTracker::new` also takes the change-queue cap (`queue_cap`, with the `ts` feature); `PRESENT_CHANGE_QUEUE_CAP` is gone (#4560).
- `epg::PresentEventTracker::new(service_id, gate_capacity, resync)` takes the caller's section-gate bound and `ResyncConfig` (with the `ts` feature) instead of choosing them (#4384, #4399).
- `demux::SiDemuxConfig::default()`, `with_gate_capacity` and `GATE_CAPACITY_DEFAULT` are gone; `SiDemuxConfig::new(gate_capacity)` takes the caller's bound (#4384).
- `carousel::ModuleReassembler::new` takes a caller-supplied `ReassemblerLimits` (`max_module_size`, `max_total_bytes`, `max_slots`, `max_idle`); `Default`, `with_limits`, `with_max_module_size`, `with_max_slots` and the `DEFAULT_MAX_*` constants are gone. A module takes memory per received block, not for its announced `moduleSize`; the budget counts block and slot bookkeeping; a slot idle for more than `max_idle` calls is evicted; refused blocks and evicted slots are counted (`refused_blocks`, `evicted_slots`) (#4347).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `ServiceKey` moved from `epg` to the new `services` module (`dvb_si::services::ServiceKey`); `epg` no longer exports it (#4240).
- `BiopMessage::parse_at` is the `broadcast_core::ParsePrefix` implementation (`parse_prefix`); import the trait to call it.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `SiMux::{poll, poll_into}` take `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `tables::AnyTableSection::parse_with` is `broadcast_core::ParseWith` over a `TableRegistry` and takes the bytes first: `AnyTableSection::parse_with(bytes, &registry)` (was `(&registry, bytes)`).

### Added

- `mux::SectionKey::new`; `mux::SiMux::remove(key)` and `SiMux::keys()`: a section can leave the repetition schedule (a multiplexer drops a programme's PMT) (#4541).
- `PAT_MAX_INTERVAL`/`PMT_MAX_INTERVAL` cite ETSI TS 101 154 V2.10.1 clause 4.1.7; the value (100 ms) is unchanged (#4548).
- `ServiceList::feed_section` (with `services::Absorbed`) and `EpgStore::feed_sdt_section`: feed demux sections straight in, so a CLI names no SDT/NIT `table_id` (#4405).
- `descriptors::ca::CaDescriptor::from_body`: parse a `CA_descriptor` from the body a structural loop walk yields (#4400).
- `descriptors::dovi_video_stream::DoviVideoStreamDescriptor`: the Dolby Vision `DOVI_video_stream_descriptor` (tag 0xB0, Dolby Vision Streams Within the MPEG-2 Transport Stream Format Table 3-2), moved from `transmux::dovi_descriptor` and now framed with its tag and length like every other descriptor (`Parse`/`Serialize`/`DescriptorDef`, `AnyDescriptor::DoviVideoStream` as `@no_dispatch`); `find` and `is_registered` walk a PMT ES_info loop, and `DescriptorRegistry::with_dovi_video_stream` opts the tag in, scoped to a loop carrying the `DOVI` `registration_descriptor`. The descriptor types its own fields; dvb-si does not depend on `isobmff` (#4238).
- `DescriptorLoop::raw_tags`, `contains_tag` and the typed/registry/scoped loop walkers frame entries through `mpeg_ts::descriptor_loop` instead of private copies; behaviour and error values are unchanged (#4238).
- `services::ServiceList` (`absorb_sdt`, `absorb_sdt_section`, `absorb_nit`, `sorted`), `ServiceInfo` and `logical_channel_registry`: the SDT service entries joined with the NIT's logical channel numbers, keyed by `ServiceKey`. It replaces the copies in `dvb-tools services` and the demo (#4240).
- `mux::SiMux`, with `SectionKey`, `RejectedSection`, `SectionRejection`,
  `SectionInterval`/`SectionIntervalTooShort`, `MIN_SECTION_INTERVAL` and the
  `*_MAX_INTERVAL` constants, moved from `mpeg-ts`'s `mux` module: the
  scheduler that re-sends PSI/SI at their TR 101 211 §4.4 intervals now lives
  beside the tables it schedules and emits through
  `mpeg_ts::mux::SectionPacketiser`. Behaviour, errors and interval values are
  unchanged.
- The reserved-field widths, lengths and offsets that appear in the type of a public field or signature are now `pub const` with docs, so a consumer can name the `ReservedOnes`/`ReservedZero` and array types they parameterise (`LANG_CODE_LEN` and the section header's `SECTION_HEADER_RESERVED_BITS` included). No wire or behavioural change.

### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- `SiMux::upsert` of a section whose content differs from the one stored makes it due at the next poll instead of waiting out the interval (a new table version goes out at once) (#4541).
- `tables::sat` writes through the shared growable `bit_io::BitWriter` (one writer); `SatSection::serialized_len` is the true encoded length, no longer clamped at a 1 MiB trial buffer (#4410).
- one function (`describe`) turns an SDT entry's descriptors into a service description; `ServiceList::absorb_sdt`, `absorb_sdt_section` and `EpgStore::feed_sdt` share it (#4415).
- the internal bit reader is shared: `h222_bits` is now `bit_io` and gained the signed read, seek and skip the SAT parser used, so `tables::sat` no longer carries its own reader adapter (#4410).
- `carousel::biop::message::decompress_zlib_bounded` takes the `broadcast_common::bounded::Limit` it inflates under instead of a `usize`, and `decompress_zlib` uses the new `MAX_DECOMPRESSED_MODULE_LIMIT`. A stream inflating past the limit now fails with the new `Error::TooLarge { limit_name, limit_bytes }`, naming the limit, instead of an `InvalidField` whose message only said a limit existed.
- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).
- Internal: value-named constants were renamed for the field or role they describe, one definition now covers the shared bits-per-byte and integer-width concepts, and multi-byte fields are read through slices (`wire::be_u16`) instead of index arithmetic. No output byte change.

---

Published from tag `v17.0.0`.
