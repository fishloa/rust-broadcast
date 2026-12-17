# dvb-si 17.3.0

_Released 2026-12-17._

PAT, CAT, TSDT and PMT serialization now refuses a section over the 1021-byte H.222.0 cap, and a PMT descriptor loop over 1023 bytes, with a typed `Error::LimitExceeded` instead of writing a section a receiver cannot take; parsing stays best effort. `tables::psi_split::split_psi_loop` builds the minimal set of in-cap PAT or CAT sections for a large list, which `ts-fix` and `ts-remux` now use. Section version gating does one tree operation per section instead of three.

## Changes in detail

### Added

- `tables::psi_split::split_psi_loop` builds the minimal sequence of in-cap PAT/CAT sections, with `section_number` / `last_section_number` set, so callers can emit a large program list or descriptor loop instead of dropping it.
- `tables::pmt::MAX_DESCRIPTOR_LOOP_LEN` and `tables::PSI_SECTION_LENGTH_MAX` name the H.222.0 §2.4.4.9 / §2.4.4.6 wire caps so callers need not restate them.

### Fixed

- PAT, CAT, TSDT and PMT serialization refuses a `section_length` above the 1021-byte H.222.0 cap, and PMT serialization refuses a `program_info_length` or `ES_info_length` above the 10-bit 1023-byte maximum (§2.4.4.9), with a typed `Error::LimitExceeded`. Parsing stays best effort for out-of-spec captures.

### Changed

- Section version gating uses one tree entry operation to decide change and newness instead of three lookups per section (two lookups removed per section; same gate contents, events and eviction order).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.
- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

---

Published from tag `dvb-si-v17.3.0`.
