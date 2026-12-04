---
status: DRAFT
---

# dvb-csa 0.10.0

_Released 2026-12-04._

This release follows 0.9.x and aligns this crate with the shared `broadcast-core` 0.1 wire contract. The visible API change is that a control word keeps its bytes private and is built through a checked constructor, which keeps key material out of tuple patterns. The TS payload offset now comes from `mpeg_ts::ts::payload_range` instead of a second adaptation-field walk; scrambling results are unchanged. This release is breaking for tuple construction of `ControlWord`, for patterns on shared error kinds and for imports of the wire traits from `broadcast-common`.

## Highlights

- **Key bytes stay private.** `ControlWord::from_bytes(bytes)` or `From<[u8; KEY_LEN]>` is the way to build a control word; `ControlWord(bytes)` is gone. `Debug` still prints no key bytes, and the new public `KEY_LEN` names the array length in signatures and examples.
- **One adaptation-field walk.** TS payload offsets come from `mpeg_ts::ts::payload_range`; the payload used by scramble and descramble is unchanged (#4409).
- **Shared wire and error contract.** `Parse`, `Serialize` and the other wire modules live in `broadcast-core`; struct-like error variants are `#[non_exhaustive]` and need `..` in a pattern.

```rust
use dvb_csa::{ControlWord, KEY_LEN};

let word = ControlWord::from_bytes([0x11; KEY_LEN]);
```

## Breaking changes and migration

### ControlWord construction

Replace `ControlWord(bytes)` with `ControlWord::from_bytes(bytes)` or `ControlWord::from(array)`. `KEY_LEN` is public for naming the array size. There is no getter for the bytes: a key stays opaque to callers that only pass it to the cipher.

### Wire imports and errors

Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. `OutputBufferTooSmall` carries a `what` name; shared error kinds are built with `Kind::new(..)` and are `#[non_exhaustive]`, so a pattern needs `..`. Where an API accepts shared stage or damage types, `Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and tracks are `broadcast_core::ids::TrackId`.

## Fixed

### TS payload framing

- Scrambling and descrambling take the payload range from `mpeg_ts::ts::payload_range`, removing a second adaptation-field walk with the same result (#4409).

## Full changelog

## [0.10.0] - 2026-12-04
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
