---
status: DRAFT
---

# dvb-ci 0.15.0

_Released 2026-12-04._

This release follows 0.14.x and moves the crate onto the shared `broadcast-core` 0.1 wire contract. Several reserved-bit arms now hold a typed field value rather than a raw byte, dispatch plumbing is sealed, and two re-exports of other crates' items are removed so a release of this crate no longer follows a release of its dependencies. The CA_PMT builder reads `CA_descriptor` through the typed parser in `dvb-si`, and nested APDU components use the shared `ParsePrefix` trait. This release is breaking for downstream implementations of `ApduDef`, for tuple construction of the affected enum arms and for imports through removed re-exports.

## Highlights

- **Reserved bits cannot be silently masked.** `ConnectionState::Reserved`, `CaEnable::Rfu` and both `ActivationState::Reserved` variants carry `broadcast_core::reserved::FieldValue` of 2, 7, 3 and 4 bits respectively. A value that does not fit is refused when the arm is built instead of being masked into a different, valid-looking one.
- **Other over-range fields are refused too.** `SceneEndMark`, `SceneDoneMessage`, `SceneControl`, `ComponentType` and `ActivationStatus` now report `InvalidObject` for a value outside their field rather than truncating it (#4624).
- **CA_PMT reads the descriptor properly.** The builder parses `CA_descriptor` through `dvb_si::descriptors::ca::CaDescriptor`; a body shorter than `CA_system_id` plus `CA_PID` is no longer kept (#4400).
- **One wire contract.** `Parse`, `Serialize` and the rest of the wire vocabulary are imported from `broadcast-core`, and nested APDU components parse through `ParsePrefix::parse_prefix`.

```rust
use broadcast_core::reserved::FieldValue;

let reserved = FieldValue::<2>::try_new(3, "connection state reserved")?;
```

## Breaking changes and migration

### Typed reserved fields

Replace tuple or struct construction of the named reserved arms with a checked `FieldValue`, and replace `to_u8()` with `.get()`. Use the field width of the arm: 2 bits for `ConnectionState::Reserved`, 7 for `CaEnable::Rfu`, and 3 and 4 for the two `ActivationState::Reserved` variants. An out-of-range value is now an error at construction time, so a caller that previously relied on masking must check it instead.

### Sealed dispatch and removed re-exports

`traits::ApduDef` is sealed because it is dispatch plumbing implemented only by this crate's APDU objects. A downstream implementation has nothing to migrate to: build the value through this crate's public types.

`broadcast_ci::reserved` is deleted; import `broadcast_core::reserved`. `objects::ca_pmt::CA_DESCRIPTOR_TAG` is deleted; import `dvb_si::descriptors::ca::TAG`.

### Wire types

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` now live in `broadcast-core`, which `broadcast-common` does not re-export. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern needs `..`. `OutputBufferTooSmall` carries a `what` name, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`.

### Prefix parsing

`ConnectionDescriptor` and `Text` parse a nested component through `ParsePrefix::parse_prefix`; the crate-internal `parse_component` is gone. Import `broadcast_core::ParsePrefix` to call it.

## Fixed

### Field validation

- Five APDU fields refuse an out-of-range value with `InvalidObject` instead of masking it to another, valid-looking value (#4624).

### Descriptor handling

- The CA_PMT builder no longer keeps a truncated `CA_descriptor` body (#4400).

## Full changelog

## [0.15.0] - 2026-12-04
### Breaking

- `ConnectionState::Reserved`, `CaEnable::Rfu` and both `ActivationState::Reserved` (`ci_ext::status_query`, `ci_ext::power_manager`) carry a `broadcast_core::reserved::FieldValue` (2, 7, 3 and 4 bits) instead of a `u8`: an out-of-range value is refused when the arm is built and `to_u8` no longer masks one into a different value. Build the arm with `from_u8` (#4632).
- `traits::ApduDef` is sealed: it is dispatch plumbing implemented by this crate's own APDU objects only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The `reserved` module (a re-export of `broadcast_core::reserved`) and `objects::ca_pmt::CA_DESCRIPTOR_TAG` (a re-export of `dvb_si::descriptors::ca::TAG`) are deleted: import them from their owners.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- Public constants for the reserved-bit widths that appear in the public `reserved*` fields of the APDU objects (`ReservedOnes<…>` / `ReservedZero<…>`), and for the `start_time` / `duration` array lengths of `EitEvent`, so a caller can name the types it sees instead of restating a bare literal.

### Changed

- the `ca_pmt` builder reads `CA_system_id` through `dvb_si::descriptors::ca::CaDescriptor`, and `CA_DESCRIPTOR_TAG` re-exports its tag; a `CA_descriptor` body shorter than `CA_system_id` plus `CA_PID` is no longer kept (#4400).
- `ConnectionDescriptor` and `Text` parse a nested component through `broadcast_core::ParsePrefix::parse_prefix` (was the crate-internal `parse_component`).

### Fixed

- `SceneEndMark`, `SceneDoneMessage`, `SceneControl` (`scene_tag`), `ComponentType` (`stream_content`) and `ActivationStatus` (`reserved`) refuse an over-range value with `InvalidObject` instead of masking it to a different, valid-looking one (#4624).

---

Published from tag `dvb-ci-v0.15.0`.
