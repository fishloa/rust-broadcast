# Changelog

## [Unreleased]

## [0.12.3] - 2026-12-29
### Added

- `TsHeader::transport_priority` (reads the bit from a 4-byte header), `TsHeader::to_bytes_with_priority` and `TsPacket::transport_priority`: `TsHeader` has no field for the `transport_priority` bit (ISO/IEC 13818-1 §2.4.3.3) and adding one would break every struct literal, so a caller that passes a packet on reads the bit beside the header and writes it back (#5284).

### Changed

- `ts_dup` states the rule of duplicate packets in our own words (#5286).
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.12.2] - 2026-12-19
### Added

- `pcr::PcrTimeline::new_confirming` and `pcr::Placement::Unconfirmed`: a timeline that holds an unflagged PCR step outside `0..=max_step` back instead of re-anchoring on it; the next PCR either confirms the jump (a forward step within `max_step` from the held-back value re-anchors and reports `PcrEvent::Jump` at the held-back packet's position) or is back on the old time base (an ordinary forward step: the held-back PCR was a lone outlier). A flagged PCR and a `PCR_PID` change still re-anchor at once. `new` keeps its immediate re-anchor, so every existing caller is unchanged (#5021).
- `pcr::PcrTimeline::anchor`: the stream byte position and unwrapped 27 MHz time of the anchor the timeline is at (after a re-anchor, the re-anchored anchor), `None` before the first PCR (#5021).
- `pcr::PcrTimeline::place` and `pcr::Placement`: place one PCR the caller already parsed (its stream byte index, 27 MHz clock and `discontinuity_indicator`) on the timeline without pushing the stream again, with the same anchoring, re-anchoring, events and anchor window as a one-packet `push`. `Placement` says what it did (`Anchored`, `Followed` with the anchor it followed and its time, `Reanchored` with its time, the previous anchor and its event, or `Unconfirmed` for a held-back jump on a `new_confirming` timeline); `None` is a clock outside the 27 MHz clock. For a caller that routes each packet itself and needs no second pass over the stream (#5021).
- `unit::OnGap::HandOut`: like `Discard`, a continuity gap discards the unit in progress and reports it, and the bytes it held are also handed out through the new `UnitReassembler::pop_lost` (never through `pop`) so the caller can read what the damaged unit carried; `OnGap::name` is `hand_out` (#5048). Under `unit::UnitStart::Direct` (PES over TS) a `continuity_counter` repeated with different bytes — a continuity error, not the legal duplicate of ISO/IEC 13818-1 §2.4.3.3 — is a gap too; the pointer world keeps accepting such a packet as data (#5048).
- `unit::UnitReassembler` serves pointer-less payload carriers too (PES over TS, ISO/IEC 13818-1 §2.4.3.2, §2.4.3.6, §2.4.3.7): `unit::UnitStart` (`Pointer`, the default, or `Direct`, where a PUSI payload begins with the first unit byte and has no pointer field) with `UnitOptions::with_unit_start`; `UnitLength::OpenEnded` for a unit whose length is not announced and that runs until the next unit start or `UnitReassembler::flush`; `UnitReassembler::close_open_unit`, `push_buffered`, `take_loss`, `capacity` and the `unit::Loss` reports (`GapDiscardedUnit`, `ShortUnit`, `TrailingBytes`, `OverCap`) so nothing dropped is silent; and `Framing::stuffs_payload` (default `true`) so a carrier that stuffs no payload bytes reports the bytes past a finished unit. Additive: the existing PSI, T2-MI and ULE callers compile and behave unchanged (#5048).
- `pcr::PcrTimeline` (with `pcr::PCR_BASE_LAST_BYTE` and `pcr::PcrEvent`): the byte-arrival timeline of one programme's transport stream, from the PCRs on the PID named at construction (ISO/IEC 13818-1 §2.4.2.3, §2.4.3.5, §2.4.4.9; `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`). The byte holding the last bit of `program_clock_reference_base` (byte offset 10 of a packet) is at its PCR's 27 MHz time; the time is interpolated linearly by byte position between successive PCRs at their transport rate and extrapolated at the last measured rate past the latest PCR (one PCR only: that PCR's time). `first_time` gives the first PCR's time. `time_at` is a pure query, `None` before the first PCR, for a byte older than the retained anchors and past the bytes ingested; a caller that needs a non-decreasing clock holds its own last answer. A flagged PCR, or an unflagged step outside `0..=max_step` (the caller's bound, passed to `PcrTimeline::new` and judged by `pcr_step_exceeds`, so any step back), re-anchors so the timeline continues from where it stood, using the old interval's rate; when no interval was ever measured the time holds at the anchor until the next PCR (at most one PCR interval, ISO/IEC 13818-1 §2.7.2), then is interpolated as usual. `set_pid` follows a `PCR_PID` change: the first PCR on the new PID re-anchors the same way. `push` takes the stream in pieces of any size, carrying a TS packet split across pushes so byte positions stay exact, and reports each re-anchor and each unreadable PCR on the PCR PID (an extension of 300 or more, a truncated adaptation field) as a `PcrEvent`. PCRs on any other PID are ignored; PCR dates unwrap through `broadcast_common::clock33`. Nothing waits for a future PCR (#5020).

### Changed

- `UnitReassembler::pop_lost` (under `OnGap::HandOut`) also hands out a bounded unit that closed short of its stated length (`Loss::ShortUnit`), as received — handed out after the loss was reported and never through `pop`, so a caller can salvage what a damaged unit carried; `UnitReassembler::hand_out_lost` puts a unit the caller took out itself into the same queue (mpeg-pes's `flush` uses it for a bounded unit short at end of stream) (#5053).

## [0.12.1] - 2026-12-17
### Fixed

- `pcr_step_exceeds` and `PcrDiscDetector` now follow TR 101 290 indicator 2.3b as written: the PCR difference is signed and the range is `0..=limit`, so a backward step of any size without `discontinuity_indicator` is reported (#4902). Before, only the magnitude was compared and a backward step of 100 ms or less passed. Forward steps across the 33-bit wrap are still forward. `dvb-conformance`, `ts-fix` and `ts-remux` share this predicate.

### Dependencies

- Requires `broadcast-common` 15.3.0 for `crc32_mpeg2::{INIT, update, finish}`.

### Changed

- Continuity-aware section reassembly stores the previous payload inline instead of allocating for each packet: 55% faster on the m6 fixture and 67% on france2 in the reassembly benchmark, with unchanged duplicate and gap decisions.
- `Section::validate_crc` streams the header, extension header and payload into one CRC register instead of copying the whole section into a temporary `Vec`; verdicts are unchanged.
- `resync` hops between sync bytes with `memchr` and emits packets directly from a locked, aligned caller slice instead of copying them into the internal buffer first: 32% faster on the m6 resync benchmark (p=0.09) and 68% on france2 (p=0), with identical packets, loss records and packet indices. The `std` feature now turns on `memchr/std` so the byte search can use SIMD; no-default builds stay `no_std`.

## [0.12.0] - 2026-12-08
### Changed

- Technically breaking: `resync::ResyncConfig::new` is removed. Build a `ResyncConfig` with `ResyncConfig::standard()` and `with_confirmations`, `with_strides` and `with_unlocked`.

### Added

- `resync::ResyncConfig::standard()`: lock after `LOCK_CONFIRMATIONS` sync bytes at any of `PacketStride::ALL`, keeping the unlocked window, and its `const` setters.

## [0.11.1] - 2026-12-05

### Added

- `unit::OnGap` and `UnitOptions::with_on_gap`: how a `UnitReassembler` treats a continuity gap (`Ignore`, the default, or `Discard`); `UnitReassembler::discarded_partials()` (#4768).

### Changed

- `SectionReassembler::feed_with_continuity` discards the section in progress on a continuity gap (a `continuity_counter` that skips a value, with no `discontinuity_indicator`) and resynchronises at the next PUSI packet, so two sections are never spliced into one. `SectionReassembler::discarded_partials()` counts them (#4768).

## [0.11.0] - 2026-12-04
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

## [0.10.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `mp4-emsg` 0.8 -> 0.9). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `Timestamp`/`ByteSpan`/`emsg` values it takes are those versions' types.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
### Added
- `TsResync` locks onto 192-byte M2TS (BDAV) source packets as well as 188- and 204-byte ones and strips each 4-byte `TP_extra_header`: new `PacketStride::M2ts192`, `PacketStride::packet_len`, `M2TS_PACKET_SIZE` and `M2TS_EXTRA_HEADER_LEN`. An M2TS packet is emitted as soon as its 188 bytes arrive, not when the next packet's header does (#3988).
### Tests
- Regression tests for the audit-21 surviving mutants: `SectionReassembler`'s `pointer_field` tail that completes a section spanning into a PUSI packet, its `MAX_SECTION_SIZE` guards, `len`/`is_empty`, the discontinuity exemption from duplicate detection, and `extract_ts_payload`'s exact-fit payload start; `TsResync`'s three public resync helpers, its loss/`ResyncStats` accounting, the 204-byte stride and the truncated tail; `OwnedTsPacket`'s continuity-counter and OPCR rewrites plus its `false`/`None` accessor cases; `Section`'s `validate_crc` boundaries, `crc32()` and the `private_indicator`/high-length/high-extension serializer; every adaptation-field flag subset and its truncations; `SiMux::upsert_pmt` emission and `TS_BYTES_PER_DATAGRAM`; and the `name()`/`Display` labels plus `TsHeader`'s trait `Serialize` impl.

## [0.9.0] - 2026-11-15
### Changed
- BREAKING: `SiMux` schedules one complete `Section` at a time keyed by the new `SectionKey` (`(pid, table_id, section_number)`), and `poll`/`poll_into` take the caller's `broadcast_common::stage::Timestamp` instead of a `Duration` (#2763). The packetiser derives `section_length` and the CRC from the section itself, so an empty `Vec` can no longer collide with the PAT entry on PID 0, a batch of mixed-table sections cannot share one entry, and a truncated trailing section cannot be dropped without a word; a section that cannot be scheduled is returned and kept for `SiMux::rejected` (`RejectedSection`/`SectionRejection`). The convenience registrations (`upsert_pat`, `upsert_pmt`, `upsert_sdt_actual`, `upsert_nit`, `upsert_tdt`, `upsert_tot`) return `Result` and refuse another table's section, since a PAT interval used to apply to whatever sat under `table_id 0`; the six `TABLE_ID_*` constants name the `table_id` each one expects.
- `TsResync` reports the bytes before the first lock as a `ResyncLoss` too: they were counted in `ResyncStats::dropped_bytes` but never surfaced, so a capture that starts mid-packet disagreed with `take_losses()` (#2765). Every byte in `dropped_bytes` is now accounted for by a loss.
- `TsPacket::parse`, `extract_ts_payload`, `OwnedTsPacket::adaptation_field`, `OwnedTsPacket::set_pcr`/`set_opcr` and `ts_dup`'s PCR exemption all locate the adaptation field and its PCR/OPCR through one shared locator instead of four hand-rolled copies with their own byte offsets and flag walks (#2772). Behaviour is unchanged on every real packet; a truncated slice still reports the field as unreachable rather than reading past it.
### Added
- `OwnedTsPacket::set_opcr` rewrites the OPCR in place, and `Pcr::to_field_bytes_with_reserved` encodes the 6-byte field keeping a packet's own reserved bits (#2764).
- `TsHeader::to_bytes`: the 4 header bytes, infallibly encoded (sets `[0] = 0x47`, the PID/adaptation-control/scrambling/counter fields). `serialize_into` now copies from it, and the packet builders use it directly so a fixed-size header write can no longer go through a fallible `serialize_into` (#2773).
### Changed
- `OwnedTsPacket::set_pcr` reports the three distinct causes with three distinct errors instead of one fabricated `BufferTooShort { need: 6, have: 0 }`: `Error::NoAdaptationField` (no adaptation field, or a zero-length one), `Error::AdaptationFieldTooShort { need, have }` (the declared field is too small for the flags byte plus the PCR), and `Error::NoClockReference { which }` (the packet's own PCR flag is clear). It also keeps the packet's existing PCR reserved bits instead of forcing them to `1`, so an in-place rewrite of a captured packet changes the 6 PCR bytes and nothing else (#2764).
- BREAKING: `Section` no longer stores a CRC or a `section_length` (#2749). The CRC is recomputed on every serialize, so a section whose payload was edited can no longer carry a stale one; `section_length` is derived from `payload` (`section_length()`), so a long payload is checked against the 12-bit field (`Error::FieldOverflow`) instead of being truncated and a short one is simply written; `version_number` is `fit_bits`-checked the same way. `crc32` is now the read-only `crc32()` accessor (`parsed_crc32` is private), `validate_crc(&raw)` is the free function `mpeg_ts::section::validate_crc` (it needs only the wire bytes), `Section::validate_crc()` takes no argument, `Error::SectionPayloadLengthMismatch` is removed, and the byte 1 / byte 5 reserved bits are parsed and round-tripped (`byte1_reserved`/`byte5_reserved`) rather than forced to `11`.
- BREAKING: adaptation-field extension and PCR reserved bits are checked, not masked, on serialize (#2748). `Ltw::ltw_offset` is the new 15-bit `LtwOffset` and `AdaptationFieldExtension::piecewise_rate` the new 22-bit `PiecewiseRate` (both `new`/`get`/`MAX`, re-parsing through `from_wire_masked`); `SeamlessSplice::to_marked_field` and `AdaptationField::serialize_into` reject an out-of-range `splice_type`, `DTS_next_AU` (33 bits, exposed as `SeamlessSplice::DTS_NEXT_AU_BITS`), marker bits, `ltw_offset`, `piecewise_rate` or `pcr_reserved`/`opcr_reserved` with `Error::FieldOverflow` instead of writing a different valid value (an over-range `pcr_reserved` shifted into the PCR base bits).
- BREAKING: `TsHeader` carries typed fields (each is a wire field, parsed losslessly: an unknown or reserved value is kept, never rejected). `scrambling: u8` is now `ScramblingControl`, `has_adaptation`/`has_payload` are replaced by one `adaptation_field_control: AdaptationFieldControl` (with `has_adaptation()`/`has_payload()` accessors, so the reserved `00` that `(false, false)` used to express is named), and `continuity_counter: u8` is the new 4-bit `ContinuityCounter` (`try_new`, `from_wire_masked`, `next()`, `forward_distance_from()`). `TsHeader::scrambling_control()`/`adaptation_field_control()` (and `OwnedTsPacket::scrambling_control()`) are gone because the fields themselves are typed; `serialize_into` no longer masks, so an out-of-range counter cannot be written (#2656).
- BREAKING: `OwnedTsPacket::serialize_with_payload(.., cc: u8, ..)`, `null_packet(cc: u8)`, `set_continuity_counter(.., cc: u8)` and `SectionPacketiser::with_continuity(pid, cc: u8)` take `ContinuityCounter`; `OwnedTsPacket::continuity_counter()` and `SectionPacketiser::continuity_counter()` return it; `SectionReassembler::feed_with_continuity` takes it (#2656).
- BREAKING: `Pid::new` is removed. Constants use `Pid::from_const` (a `const fn` that fails compilation above 0x1FFF), caller values use the fallible `Pid::try_new`, and parse sites use `Pid::from_wire_masked` (the explicit masking constructor, H.222.0 §2.4.3.2); nothing masks silently any more (#2656).
- BREAKING: `Pcr` wraps the validated `broadcast_common::clock33::Clock27`: constructing is strict (`Pcr::from_parts(base, extension)` / `Pcr::from_27mhz(ticks)` return `Result`, out-of-range parts are `Error::ClockOutOfRange`), the `base`/`extension` fields are the `base()`/`extension()` accessors, and `clock()` yields the shared value. Parsing is lossless: the 9-bit wire extension can be 300..=511 (off the 27 MHz clock) in real captures, so `AdaptationField::parse` keeps such a PCR exactly as written and it re-serializes byte-identically; the new checked `Pcr::to_clock27()` reports it as `Error::ClockOutOfRange`. The wire extension is now decoded into a `u16` directly (`(extension[8] as u16) << 8`); a `u8` shift would drop bit 8 (#2656).
- BREAKING: `SiMux::upsert` takes a `SectionInterval` (`SectionInterval::try_new(Duration)` / `from_const`), enforcing the EN 300 468 §5.1.4.1 25 ms floor at construction rather than by a `debug_assert!` that release builds compiled out; the `*_MAX_INTERVAL` constants are `SectionInterval`s (`#2656`).
- The `serde` feature enables `broadcast-common/serde`, since `Pcr` serializes the shared clock value.

## [0.8.0] - 2026-11-14
### Added
- Stateless datagram resync helpers `resync`, `resync_confirmed`, `unconfirmed_candidate` moved from `dvb-stream` (lone sync byte accepted when the buffer cannot hold a confirming packet) (#2479).
- `ts_dup` module moved from `broadcast-common` (legal duplicate TS packet detection, H.222.0 §2.4.3.3) (#2466).
- `TS_PACKETS_PER_DATAGRAM` (7) and `TS_BYTES_PER_DATAGRAM` (1316) — the whole-packet TS payload of one IP datagram, the size a TS-over-UDP/SRT/RTP sender writes — and `MAX_DATAGRAM_PAYLOAD` (1472), the Ethernet-MTU datagram they fit. The SRT push, the media-doctor watch test and multimux's UDP ingest test now share them instead of a local `7 * 188` (issue #2369).
- `SectionReassembler::feed_with_continuity(payload, pusi, continuity_counter, discontinuity)`: `feed` plus the packet's `continuity_counter` and adaptation-field `discontinuity_indicator`, discarding a legally retransmitted (same-counter) continuation packet instead of appending it twice (ISO/IEC 13818-1 §2.4.3.3); with `discontinuity` set an unchanged counter is legal and the packet is processed.
- `TsResync::take_tail_packets`: drains the aligned packets `finish` recovered at end of input (`finish` keeps its signature).

### Fixed
- `SectionReassembler` (via `feed_with_continuity`) no longer loses a multi-packet section to a retransmitted continuation packet; `dvb-si`'s `SiDemux` uses it.
- `TsResync::finish` keeps the aligned packets that never reached a full `LOCK_CONFIRMATIONS` window (the tail after a corrupt sync byte, or a whole stream shorter than the window) instead of dropping them.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.7.0] - 2026-11-07
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `into_raw`.
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- BREAKING: `serde` is no longer a default feature; enable `features = ["serde"]` (owner decision 2026-11-07).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `CrcMismatch` now wrap `broadcast_common::error` types (tuple variants; `CrcMismatch` gains `what` and its message becomes "<what> CRC-32 mismatch: ..."); `InvalidSyncByte { found }` is replaced by `InvalidSync(broadcast_common::error::InvalidSync)`. The hand-written `From` impls are gone (`#[from]` replaces them); error values are otherwise unchanged.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.2] - 2026-10-18
### Documentation
- `TsResync::feed` / `take_losses` now state that the loss list is unbounded and only `take_losses()` drains it (#1352).

## [0.6.1] - 2026-10-17
### Added
- `resync::ResyncLoss`, `TsResync::take_losses()` and `TsResync::finish()`: every span the resynchroniser discards *after* its first lock (broken sync byte, garbage between packets, a tail that never re-locks, a truncated trailing packet) is now reported with its stream byte offset, length and packet index instead of only bumping `ResyncStats` (the cause of a silent sample loss in `transmux`'s `TsDemux`). Additive; junk before the first lock is still only counted.

## [0.6.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Added
- `Pid::from_wire_masked(u16)`: explicit, documented 13-bit-masking constructor for extracting the PID field from a wider wire word (same behaviour as `Pid::new`, which stays).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `mp4-emsg` 0.4 -> 0.5). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- Serialize: `AdaptationFieldExtension` `reserved_flags` and `piecewise_rate_reserved` was masked silently (`& MASK`), so an over-range hand-set value was written as a different value; it is now a checked `broadcast_common::len::fit_mask` returning `FieldOverflow` (the #1129/#1197 class, found by the extended `serialize_mask_guard` of adversarial review #1268).

### Changed
- Internal: the 5-byte marker-bit PTS/DTS/`DTS_next_AU` field is encoded/decoded by `broadcast_common::clock33::{pack_marked, pack_marked_with, unpack_marked}` instead of a local copy (each crate keeps its own prefix / marker validation and error variants); no behaviour change (#1208).

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).

### Added
- `TsResync::feed_into(&mut self, data, &mut Vec<[u8; 188]>)`: `feed` appending to a caller-owned vector; `feed` now reserves its output once from the buffered byte count (2000-packet feed: 11 -> at most 4 allocations; pinned by `tests/resync_alloc.rs`, audit r01-O4, #1074).

### Changed (BREAKING)

- **BREAKING (#1159, typed PIDs):** `TsHeader::pid` is `pid::Pid`, not `u16`. `SectionPacketiser::{new,with_continuity,pid}`, `SiMux::{upsert,upsert_pmt}`, `PusiReassembler::{new,with_max_unit_size,push}`, `OwnedTsPacket::{pid,serialize_with_payload}` take/return `Pid`. Migrate with `header.pid.value()` for the raw `u16`, or `Pid::try_new(u16)` at API boundaries that take a user-supplied number.
- **BREAKING:** `impl From<u16> for Pid` is removed (it silently masked an out-of-range value). Use `Pid::new` (masks; for already-masked wire bits) or the new checked `Pid::try_new` / `TryFrom<u16>`.
- Added `Pid::try_new` (rejects `> 0x1FFF`), `TryFrom<u16> for Pid`, the `#[non_exhaustive]` `pid::PidOutOfRange` error, and `UpperHex`/`LowerHex` for `Pid` so `{:04X}`/`{:#06x}` formatting of a PID is unchanged. Serde output is unchanged (`Pid` is `serde(transparent)`).
- Tests: `tests/pid_typed.rs` parses every packet of every committed `.ts` fixture (and, `--ignored`, of the local `.test-streams` archive: 7.1 M packets / 294 files) and checks `header.pid.value()` against the 13-bit PID computed independently from the wire bytes, plus header round-trip.

### Changed (breaking, umbrella #1139 T11 / audit r01-W2)
- `AdaptationFieldExtension` now carries every bit of ISO/IEC 13818-1 Table 2-6
  so parse -> serialize is byte-exact: new `piecewise_rate_reserved` (2 bits),
  `af_descriptor_not_present_flag`, `reserved_flags` (4 bits) and
  `trailing: &'a [u8]` (the `af_descriptor()` loop or `reserved` bytes after the
  optional fields). Previously these were dropped, so a packet with trailing
  extension bytes re-serialized with a shorter extension and a shifted payload.
  The type is now `AdaptationFieldExtension<'a>`, `#[non_exhaustive]`, with
  `AdaptationFieldExtension::new()` / `Default` (spec-convention reserved bits =
  all `1`); `AdaptationField::extension` is `Option<AdaptationFieldExtension<'a>>`.
  The writer no longer forces the flags-byte reserved bits to `0`.
- `AdaptationField::stuffing_len: usize` is replaced by
  `AdaptationField::stuffing: &'a [u8]` (the stuffing bytes verbatim; use `&[]`
  for none), so non-`0xFF` filler also round-trips. Migration:
  `stuffing_len: n` -> `stuffing: &[0xFF; n]`, `af.stuffing_len` ->
  `af.stuffing.len()`.

- `AdaptationField` gains `pcr_reserved` / `opcr_reserved` (the 6 reserved bits
  of PCR/OPCR; real streams, e.g. TSDuck `test-002.ts`, carry `0` where the
  writer previously forced `1`) and `AdaptationField::new()` / `Default`.
- `SeamlessSplice` is `#[non_exhaustive]`, gains `marker_bits` (real
  `test-147.ts` carries `0` markers) and `SeamlessSplice::new(type, dts)`.

### Added
- `tests/af_extension_roundtrip.rs`: spec-built Table 2-6 extension vectors plus
  an exhaustive gate asserting every adaptation field of every committed `.ts`
  fixture re-serializes byte-exactly. (No committed capture carries
  `adaptation_field_extension_flag == 1`; a test pins that fact.)

## [0.5.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Fixed
- `PusiReassembler` now ignores non-PUSI payloads until the first PUSI is received (ISO/IEC 13818-1 §2.4.3.2), preventing unrelated bytes from being prepended to reassembled units.
- `PusiReassembler` enforces a 65536-byte cap on accumulated unit size; units exceeding this are discarded and reassembly restarts at the next PUSI boundary.

- `OwnedTsPacket::serialize_with_payload` silently truncated a payload over
  184 bytes (`payload.len().min(184)`) with no signal; it now errors (#1129).
- `AdaptationField::serialize_into` wrote `transport_private_data_length`
  with an unchecked `as u8` cast, wrapping to a short length for data over
  255 bytes while the full data was still copied after it (#1129).
- `mux::SiMux` keyed its scheduler entries by PID alone, so two distinct
  tables sharing a PID by spec (TDT/TOT on `0x0014`, SDT/BAT on `0x0011`,
  EIT present/following vs. schedule sub-tables on `0x0012`) collided:
  `upsert_tot` after `upsert_tdt` silently replaced the TDT entry and it
  never appeared in the output. Entries are now keyed by `(pid, table_id)`,
  and every entry on one PID shares a single `SectionPacketiser` (and so one
  continuity counter), so two tables on a shared PID stay CC-continuous
  (#1000). Verified against TSDuck's own `tsp -P tables`/`tsanalyze`
  (`mpeg-ts/tests/tsduck_simux_oracle.rs`).
- `SectionPacketiser::packetise_into` could set PUSI=1 with `pointer_field ==
  183` when a section's tail exactly filled a packet's PUSI payload capacity
  — a pointer past the packet's own payload, wrongly claiming a section
  starts within it (H.222.0 §2.4.4). A related bound was also missing: a
  non-PUSI continuation packet at the same boundary could copy one byte past
  the next section's start, which the reassembler then silently dropped,
  corrupting that next section (#1074).
- `Section::serialize_into` indexed its output buffer by `payload.len()`
  while sizing it from the independently-settable `section_length` field;
  a hand-edited `Section` whose two disagreed could panic with an
  out-of-bounds slice index (oversized payload) or silently emit a
  short/misframed section with a wrong CRC (undersized payload). Now
  validated up front and rejected with a new `Error::SectionPayloadLengthMismatch`
  (#1074).
- `TsPacket::parse` silently `.min()`-truncated an adaptation field whose
  declared `adaptation_field_length` didn't fit the packet, while
  `OwnedTsPacket::adaptation_field` already rejected the same bytes as
  `None` — two views of one wire format disagreeing on a malformed AF.
  `TsPacket::parse` now also rejects it (#1074).
- `OwnedTsPacket::set_pcr` only checked `adaptation_field_length >= 1`
  (room for the flags byte), not `>= 1 + 6` (room for the PCR itself); a
  malformed adaptation field with the PCR flag set but too short a declared
  length let it write 6 PCR bytes at a fixed offset, spilling past the
  declared adaptation field into the payload. Now requires
  `adaptation_field_length >= 7` (#1074).

### Changed (breaking)
- `OwnedTsPacket`'s fields (`raw`, `pid`, `pusi`, `has_adaptation`, `has_payload`, `tei`, `scrambling`, `continuity_counter`) are now **private**, with getters of the same names (`raw()` returning `&[u8; 188]`, `into_raw()`, `pid()`, `pusi()`, `has_adaptation()`, `has_payload()`, `tei()`, `scrambling()`, `continuity_counter()`). A public copy of a header field a caller could assign drifted silently from `raw`, which is what serialises (audit r01-W8, #1074). `discontinuity` stays public: it is caller metadata, not a copy of wire bytes. `ts-fix` and `transmux` call sites updated.
- Requires `broadcast-common` 9.4 (`broadcast_common::len`).
- `OwnedTsPacket::serialize_with_payload` now returns
  `Result<[u8; TS_PACKET_SIZE], Error>` instead of `[u8; TS_PACKET_SIZE]`,
  rejecting a payload over 184 bytes (the new
  `OwnedTsPacket::MAX_PAYLOAD_LEN`) instead of silently truncating it (#1129).
  A new `Error::PayloadTooLarge` variant is added.

### Changed
- `SectionPacketiser::packetise_into` finds each packet's next section start with a forward-only cursor instead of rescanning the start list from the front (audit r01-O1, #1074); output is unchanged (differential round-trip test over 400 boundary-straddling sections). r01-O2 (per-poll section split) and r01-O4 (`TsResync::feed_into`) are deliberately not done: no measured hot path, and O4 would add public API speculatively.
- Named the remaining flag-bit literals in `section.rs`/`ts.rs` (`CURRENT_NEXT_MASK`, `PCR_RESERVED_BITS`) and replaced hand-masked low-byte splits with `to_be_bytes` (audit r01-W15, #1074). The PES header flag bits in `mpeg-pes` are named the same way.
- `PusiReassembler` is now a PID filter over `broadcast_common::pusi::PusiAccumulator`, the same accumulator `mpeg-pes::PesAssembler` uses, replacing two diverged copies of the PUSI-gating rule. One observable difference: a PUSI that closes an *empty* in-progress unit no longer returns `Some(vec![])` (audit r01-W13, #1074).
- `mux::split_sections`, `SectionReassembler`'s two internal section-length
  reads, and `Section::parse` shared one duplicated 12-bit `section_length`
  decode; extracted to a single `ts::section_total_len` helper (#1074).
- `extract_ts_payload` re-implemented the adaptation-field-skip walk that
  `TsPacket::parse` already does, with its own `adaptation_field_control`
  bit mask; both now share one `adaptation_field_skip` helper, and
  `extract_ts_payload` reuses `TsHeader::parse` instead of re-deriving the
  flag bits from the raw header byte (#1074).
- Named several bit-field masks in `section.rs`'s and `ts.rs`'s
  adaptation-field-extension code that were previously inline hex literals
  (#1074).

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.3.1] - 2026-07-27
### Changed
- Internal, test-only: dropped a redundant `&` in a `fixture_roundtrip`
  `eprintln!` argument to satisfy `clippy::needless_borrows_for_generic_args`
  on the pinned canary toolchain. No public API or behaviour change.

## [0.3.0] - 2026-07-21

### Changed (BREAKING)
- Renamed `mux::SectionPacketiser` and its `packetise`/`packetise_into`
  methods to British spelling (issue #663; both were previously spelled with
  a "z"). Pure rename — behaviour-preserving, no functional change.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.2] — 2026-07-01
### Added
- `PusiReassembler` — generic PUSI-delimited payload reassembler for non-PSI PID
  data (e.g. a DASH `emsg` box on reserved PID `0x0004`, ISO/IEC 23009-1:2022
  §5.10.3.3.5): accumulates payload bytes across a PUSI-delimited run and yields
  the complete unit (stuffing lives in the adaptation field, so accumulated
  payload = clean box bytes).
- `examples/edit_packet.rs` — walk-through demonstrating the write/edit API:
  read a PCR-bearing packet, mutate PCR and CC, build a null packet, and
  round-trip a packet.
- `AdaptationField::stuffing_len: usize` — number of trailing `0xFF` stuffing
  bytes padding the adaptation-field body out to its `adaptation_field_length`
  (ISO/IEC 13818-1 §2.4.3.4). Captured on parse and re-emitted on serialize so a
  stuffed adaptation field round-trips **byte-identical**. Additive on the
  `#[non_exhaustive]` struct; construct with `stuffing_len: 0` for no stuffing.
- `Pcr::from_27mhz(ticks: u64) -> Pcr` — construct a PCR from an absolute 27 MHz
  clock value (ISO/IEC 13818-1 §2.4.3.5).
- `Pcr::to_field_bytes(self) -> [u8; 6]` — serialize PCR to the 6-byte wire
  field; exact inverse of `Pcr::parse`.
- `ScramblingControl::to_bits(self) -> u8` — 2-bit scrambling-control code
  (ETSI TS 100 289 §5.1, H.222.0 Table 2-4).
- `AdaptationFieldControl::to_bits(self) -> u8` — 2-bit adaptation_field_control
  code (H.222.0 Table 2-5).
- `AdaptationFieldControl::to_flags(self) -> (bool, bool)` — `(has_adaptation,
  has_payload)` pair for constructing TS packet headers.
- `AdaptationField::serialize_into` — full symmetric serializer for the
  adaptation field, including all optional sub-structures.
- `Ltw`, `SeamlessSplice`, `AdaptationFieldExtension` — typed sub-structures for
  the adaptation field extension (ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5): LTW
  (2-byte: valid_flag + 15-bit offset), piecewise_rate (22-bit), and seamless
  splice (33-bit DTS-format next AU DTS with 4-bit splice_type).
- `AdaptationField::transport_private_data: Option<&[u8]>` — opaque private data
  blob (correct API per spec).
- `AdaptationField::extension: Option<AdaptationFieldExtension>` — typed extension
  sub-structure.
- `OwnedTsPacket::null_packet(cc: u8) -> [u8; 188]` — construct a null packet
  (PID 0x1FFF, no payload) per ISO/IEC 13818-1 §2.4.1.
- `OwnedTsPacket::set_continuity_counter(packet, cc)` — overwrite the CC in an
  existing 188-byte packet buffer (bits [3:0] of byte 3).
- `OwnedTsPacket::set_pcr(packet, pcr) -> Result<()>` — overwrite the PCR field
  in an existing adaptation field.
- `OwnedTsPacket::adaptation_field` — decode the adaptation field from the owned
  buffer.
- All new types are symmetric: `parse` + `serialize_into` with round-trip tests.

### Changed
- `AdaptationField` now carries a `'a` lifetime (borrows `transport_private_data`
  from the packet buffer); it is no longer `Copy` (use `Clone`).

### Fixed
- `AdaptationField::serialize_into` now reproduces the trailing `0xFF` stuffing
  instead of dropping it, so parse → serialize is byte-identical for real
  broadcast adaptation fields (PCR + stuffing, pure stuffing, etc.). Verified on
  the committed `m6-single.ts` capture and a France-TNT-derived stuffed-AF
  fixture (every unscrambled adaptation field round-trips byte-for-byte).

### Added
- `Pcr::from_27mhz(ticks: u64) -> Pcr` — construct a PCR from an absolute 27 MHz
  clock value (ISO/IEC 13818-1 §2.4.3.5).
- `Pcr::to_field_bytes(self) -> [u8; 6]` — serialize PCR to the 6-byte wire
  field; exact inverse of `Pcr::parse`.
- `ScramblingControl::to_bits(self) -> u8` — 2-bit scrambling-control code
  (ETSI TS 100 289 §5.1, H.222.0 Table 2-4).
- `AdaptationFieldControl::to_bits(self) -> u8` — 2-bit adaptation_field_control
  code (H.222.0 Table 2-5).
- `AdaptationFieldControl::to_flags(self) -> (bool, bool)` — `(has_adaptation,
  has_payload)` pair for constructing TS packet headers.
- `AdaptationField::serialize_into` — full symmetric serializer for the
  adaptation field, including all optional sub-structures.
- `Ltw`, `SeamlessSplice`, `AdaptationFieldExtension` — typed sub-structures for
  the adaptation field extension (ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5): LTW
  (2-byte: valid_flag + 15-bit offset), piecewise_rate (22-bit), and seamless
  splice (33-bit DTS-format next AU DTS with 4-bit splice_type).
- `AdaptationField::transport_private_data: Option<&[u8]>` — opaque private data
  blob (correct API per spec).
- `AdaptationField::extension: Option<AdaptationFieldExtension>` — typed extension
  sub-structure.
- `OwnedTsPacket::null_packet(cc: u8) -> [u8; 188]` — construct a null packet
  (PID 0x1FFF, no payload) per ISO/IEC 13818-1 §2.4.1.
- `OwnedTsPacket::set_continuity_counter(packet, cc)` — overwrite the CC in an
  existing 188-byte packet buffer (bits [3:0] of byte 3).
- `OwnedTsPacket::set_pcr(packet, pcr) -> Result<()>` — overwrite the PCR field
  in an existing adaptation field.
- `OwnedTsPacket::adaptation_field` — decode the adaptation field from the owned
  buffer.
- All new types are symmetric: `parse` + `serialize_into` with round-trip tests.

### Changed
- `AdaptationField` now carries a `'a` lifetime (borrows `transport_private_data`
  from the packet buffer); it is no longer `Copy` (use `Clone`).

## [0.1.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.0] — 2026-06-27

### Added
- Initial release: extracted from `dvb-si` at the 8.0.0 breaking boundary.
- `TsPacket` + `AdaptationField` + `PcrValue` — ITU-T H.222.0 §2.4.3.2 TS packet parse/serialize.
- `SectionReassembler` — per-PID PSI section assembly from TS payloads, with continuity-counter tracking and duplicate-version suppression.
- `SectionPacketizer` / `SiMux` — packetize PSI sections back into TS packets.
- `TsResync` — lost-sync recovery via sliding-window 0x47 search.
- `OwnedTsPacket` — owned aligned 188-byte buffer type (zero-copy hand-off across async boundaries), with `scrambling_control()`/`adaptation_field_control()` typed accessors and a `discontinuity` field.
- `ScramblingControl` — typed 2-bit `transport_scrambling_control` enum (`NotScrambled`/`Reserved`/`EvenKey`/`OddKey`); cited to ETSI TS 100 289 §5.1 + H.222.0 Table 2-4. `name()` + `Display` (#204).
- `AdaptationFieldControl` — typed `adaptation_field_control` enum (`Reserved`/`PayloadOnly`/`AdaptationOnly`/`AdaptationAndPayload`); H.222.0 Table 2-5. `name()` + `Display` (#204).
- `TsHeader::{scrambling_control, adaptation_field_control}` — typed accessors on the zero-copy borrowed packet header.
- `iter_packets(&[u8])` — free helper that walks a buffer of concatenated 188-byte packets, yielding `TsPacket` items.
- `extract_ts_payload(&[u8])` — free helper returning the payload slice past header+adaptation from a raw packet.
- `Pid` — typed 13-bit PID newtype with well-known constants (PAT, CAT, TSDT, NULL, NIT, SDT, EIT, TDT/TOT, …).
- `no_std` + `alloc`: suitable for embedded targets with a heap. Feature flags: `std` (default), `serde`.
