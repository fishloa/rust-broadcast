# playout-runtime 0.9.0

_Released 2026-12-04._

### Breaking

- `ConditionedSplicePoint` (a re-export of `ssai_runtime::splice::ConditionedSplicePoint`) is deleted from `playout_runtime` and `scte35`: import it from `ssai-runtime`.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag `playout-runtime-v0.9.0`.
