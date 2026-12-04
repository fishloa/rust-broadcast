# dvb-ci 0.15.0

_Released 2026-12-04._

### Breaking

- `ConnectionState::Reserved`, `CaEnable::Rfu` and both `ActivationState::Reserved` (`ci_ext::status_query`, `ci_ext::power_manager`) carry a `broadcast_core::reserved::FieldValue` (2, 7, 3 and 4 bits) instead of a `u8`: an out-of-range value is refused when the arm is built and `to_u8` no longer masks one into a different value. Build the arm with `from_u8` (#4632).
- `traits::ApduDef` is sealed: it is dispatch plumbing implemented by this crate's own APDU objects only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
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
