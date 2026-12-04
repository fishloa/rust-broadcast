# broadcast-loudness 0.11.0

_Released 2026-12-04._

This release follows `broadcast-loudness-v0.10.0`. It is an alignment-only release: the crate follows the workspace's move of the wire contract to `broadcast-core` 0.1, and its struct-like error variants are now non-exhaustive so a field can be added later without another breaking release. Loudness measurement itself is unchanged: K-weighting, gated integrated loudness, momentary and short-term values, loudness range and true peak still use the same filters and compliance vectors. Callers that construct or exhaustively match an error variant need to adjust the import and the pattern.

## Highlights

- Public struct-like error variants are `#[non_exhaustive]`. A pattern on one keeps `..`, and a caller in another crate builds one through the error type's constructor.

```rust
use broadcast_loudness::Error;

match err {
    Error::InvalidSampleRate { got, .. } => eprintln!("unsupported rate {got}"),
    other => eprintln!("{other}"),
}
```

- `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` come from `broadcast-core` rather than `broadcast-common`. The measurement API, `LoudnessMeter::new(sample_rate, layout)` and its outputs are unchanged.

## Breaking changes and migration

### Wire contract and error shape

Name `broadcast_core::{Parse, Serialize}` where those traits must be in scope. Struct-like variants of the public error enums are `#[non_exhaustive]`: match them with `..` as shown above, and construct one from another crate through the error type's constructor (`Error::invalid_sample_rate(got)` builds `InvalidSampleRate`).

## Full changelog

## [0.11.0] - 2026-12-04
### Breaking

- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag broadcast-loudness-v0.11.0.
