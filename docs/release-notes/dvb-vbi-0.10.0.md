# dvb-vbi 0.10.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `DataUnit::parse` is `broadcast_core::ParsePrefix::parse_prefix`.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `PageAssembler::unrendered_attributes()`: the control codes (colour, flash, size, concealment) inside the displayed area, each rendered as a space, so a converter can report the attributes it did not carry (R12-16, #4730).
- `teletext` (on by default): the ETSI EN 300 706 decode of a carried
  `TeletextDataField`'s `txt_data_block`, moved here from `timed-metadata` so
  the crate that carries a Teletext page also decodes it — `PageAssembler`
  (one `(magazine, page)` composed into display text), `PageHeader`,
  `decode_hamming_8_4` / `encode_hamming_8_4`, `decode_packet_address` /
  `PacketAddress`, `NationalOption` and `latin_g0_char`. `TXT_DATA_BLOCK_LEN`
  keeps its path and meaning. A carriage-only consumer turns the feature off.

### Fixed

- `PageAssembler::push`: a row-0 header on the tracked magazine whose Hamming 8/4 bytes do not decode now ends the tracked page, so the rows that follow it (another page's) are no longer shown as subtitle text (R12-1, #4730).
- `PageAssembler::push` ignores a data field whose `framing_code` is not the EBU Teletext one (R12-15, #4730).

---

Published from tag `dvb-vbi-v0.10.0`.
