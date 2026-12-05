# isobmff 0.1.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `ProtectionSchemeInfoBox` is `#[non_exhaustive]` and carries the wire order of its children privately; build one with `ProtectionSchemeInfoBox::new` (#4787).
- `HEVCDecoderConfigurationRecord` gains the typed reserved field `reserved: HvcCReserved`; a record written as a struct literal adds `reserved: HvcCReserved::default()` (the clause's all-ones value) (#4788).
- The hint statistics boxes (`trpy`, `nump`, `tpyl`, `totl`, `npck`, `tpay`, `maxr`, `dmed`, `dimm`, `drep`, `tmin`, `tmax`, `pmax`, `dmax`) and `PaytBox` carry their trailing bytes, so they are no longer `Copy` and their `new` is no longer `const` (#4790).

## Changes

### Added

- `SampleEntryVariant::fixed_len`, the length of an entry's fixed part, where its child boxes start (#4785).
- `Limits::for_profile(Profile)` and `GpmfLimits::for_profile(Profile)` presets, with a typed `with_*` setter per field. Every preset number is a documented, finite constant; `max_carried_box_bytes` is 0 for `Embedded` and `Device` (players do not repackage), 1 MiB for `Server` and 16 MiB for `Headend` (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- `Limits::for_profile` per-unit media ceilings are equal on every profile and never below their old maximum: `max_moov_bytes` 256 MiB (was 16/64/256/256 MiB), `max_sample_bytes` 64 MiB (was 16/64/64/64 MiB) and `max_fragment_bytes` 64 MiB (was 16/64/64/64 MiB); the sample and fragment ceilings name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `Limits::for_profile` `max_metadata_item_bytes` is 16 MiB on every profile (was 4/16/16/16 MiB), its old maximum (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `ProtectionSchemeInfoBox` is `#[non_exhaustive]` and carries the wire order of its children privately; build one with `ProtectionSchemeInfoBox::new` (#4787).
- Technically breaking: `HEVCDecoderConfigurationRecord` gains the typed reserved field `reserved: HvcCReserved`; a record written as a struct literal adds `reserved: HvcCReserved::default()` (the clause's all-ones value) (#4788).
- Technically breaking: The hint statistics boxes (`trpy`, `nump`, `tpyl`, `totl`, `npck`, `tpay`, `maxr`, `dmed`, `dimm`, `drep`, `tmin`, `tmax`, `pmax`, `dmax`) and `PaytBox` carry their trailing bytes, so they are no longer `Copy` and their `new` is no longer `const` (#4790).

### Fixed

- `SampleEntryInfo` finds an entry's child boxes (`btrt`, `rinf`, `sinf`, ...) where that entry's own fixed part ends: `SampleEntryVariant::fixed_len` measures every typed entry from what was parsed, so a QuickTime version 1 or 2 sound description (`lpcm`, `twos`, `sowt`, `in24`, `alac`, `samr`, ...), an entry with string fields (`stpp`, `metx`, `mett`, `sbtt`), `tx3g`, `tmcd`, the hint entries and `3gvo` are read correctly, `rgan` is measured as the metadata entry it is, and an untyped `encv`/`enca` keeps its wrapped class (#4785).
- A `sinf` rewrite keeps its children in wire order, keeps a repeated `frma`/`schm`/`schi`, and carries bytes its box walk cannot frame as trailing bytes instead of reordering or dropping them; each typed child is written from its field, so an edit to `original_format`, `scheme_type`, `scheme_info` or `extra_boxes` on a parsed box reaches the output (#4787).
- Hint statistics boxes (`trpy`, `nump`, `tpyl`, `totl`, `maxr`, `dmed`, `dimm`, `drep`, `pmax`, `tmin`, `tmax`, `dmax`) and `payt` carry the bytes after their fields on rewrite instead of shrinking the box; each reports them through `trailing()` (#4790).
- `HEVCDecoderConfigurationRecord` carries the five `hvcC` reserved runs it parsed, so a record with zero reserved bits round-trips byte for byte; `HEVCConfigurationBox` uses the record's runs instead of a second copy (#4788).
- `smooth::fragment_state` reports `Undetermined` for a byte run with no `moof` and for any box-header error, instead of classifying an HTTP error body, a bare `mdat` or a fragment truncated before its first `moof` as clear (#4791).
