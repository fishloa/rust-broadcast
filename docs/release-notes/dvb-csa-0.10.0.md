# dvb-csa 0.10.0

_Released 2026-12-04._

### Breaking

- `ControlWord` keeps its bytes private (key material): build it with `ControlWord::from_bytes(bytes)` or `From<[u8; KEY_LEN]>`; the tuple constructor `ControlWord(bytes)` is gone. `Debug` still prints no bytes.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `KEY_LEN`, the control-word length that appears in `ControlWord`'s public tuple field and in `ControlWord::from_bytes`, so callers can name the array length instead of writing `8`.

### Changed

- the TS payload offset comes from `mpeg_ts::ts::payload_range` instead of a second adaptation-field walk (#4409).

---

Published from tag `dvb-csa-v0.10.0`.
