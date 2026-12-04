# ttml-subtitle 0.10.0

_Released 2026-12-04._

This release follows `ttml-subtitle-v0.9.0`. It adds a flattening layer that resolves a TTML2 document into timed paragraphs, and it closes a denial-of-service path in style resolution where a 150-byte self-referencing document never returned. It is breaking: all XML bounds are now supplied by the caller, nesting is bounded by `XmlLimits::max_depth` rather than fixed constants, `flatten` takes its own `FlattenLimits`, and the crate follows the `broadcast-core` 0.1 wire contract. Callers converting TTML to captions get absolute begin and end times, styled text runs and typed findings for what the format cannot carry.

## Highlights

- `flatten::flatten` turns a document into timed paragraphs: absolute begin and end times in nanoseconds resolve nested `par`/`seq` containers, `begin`/`end`/`dur` and the implicit durations of TTML2 §12.4, referential styling, region geometry in percent, and whitespace and `<br/>` flow into lines of bold, italic and underline runs. Everything it cannot carry is a typed `Finding`.

```rust
use broadcast_common::xml_chars::XmlLimits;
use ttml_subtitle::flatten::{flatten, FlattenLimits};

let limits = FlattenLimits { max_style_depth: 16 };
let flat = flatten(&doc, limits)?;
```

- Style resolution is linear in the references: each style is resolved once and the result reused. A reference back into a style being resolved is skipped and reported as `FindingKind::StyleCycle`; a chain past `max_style_depth` is reported as `FindingKind::StyleChainTooDeep` instead of resolving to nothing (#4702, R6-1).
- `TimeExpression::to_nanoseconds` evaluates a parsed time expression on the document's time scale using its frame, sub-frame and tick rates; it lets a caller compare authored times without reimplementing TTML2 §12 timing.
- A `<div>` nested in another `<div>` is read from its unmodelled subtree instead of being ignored. `ttp:timeBase="clock"` and SMPTE drop-frame timecode are refused with a typed error: neither gives an offset on a media timeline.

## Breaking changes and migration

### Bounds belong to the caller

The fixed 64-level span, metadata and style nesting caps are gone (#4583). Span and metadata nesting follows `XmlLimits::max_depth`, and a deeper document is `Error::TooLarge`; `flatten::flatten` takes `FlattenLimits { max_style_depth }`.

```rust
// before
let doc = Document::parse_str(xml)?;
// after
use broadcast_common::xml_chars::XmlLimits;
let doc = Document::parse_str(xml, XmlLimits {
    max_bytes: 4 * 1024 * 1024,
    max_depth: 128,
    max_elements: 2_000_000,
    max_attribute_bytes: 64 * 1024,
    max_attributes: 256,
})?;
```

`Document::parse_str` and the free `parse` now take `XmlLimits`. `parse_str_with_limits`, `default_limits` and the `MAX_TTML_*` constants are deleted (#4489); supply the numbers from the application, as the repository examples do. `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.

### The wire contract moved to `broadcast-core`

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` come from `broadcast-core` 0.1, not `broadcast-common`: name `broadcast_core::{Parse, Serialize}`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern keeps `..`. `BitError` carries the shared kinds and a bit write past the end is `OutputBufferTooSmall`; `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum, and damage tracks are `broadcast_core::ids::TrackId`. Struct-like variants of the public error enums are `#[non_exhaustive]`: match with `..` and construct from another crate through the error type's constructor.

## Fixed

- **Style resolution** (R6-1, #4702): a 150-byte document with `<style xml:id="a" style="a a"/>` made 2^depth calls and never returned. Resolution is memoised, cycles are skipped and reported as `FindingKind::StyleCycle`, and over-deep chains are reported as `FindingKind::StyleChainTooDeep`. `FindingKind` is not `#[non_exhaustive]`, so these two variants were added.

## Full changelog

## [0.10.0] - 2026-12-04
### Fixed

- `flatten::flatten` resolved style references with no memo and no cycle detection: a 150-byte document (`<style xml:id="a" style="a a"/>`) made 2^depth calls and never returned. Each style is now resolved once and reused (linear in the references), a reference back into a style being resolved is skipped and reported as the new `FindingKind::StyleCycle`, and a chain past `max_style_depth` is reported as `FindingKind::StyleChainTooDeep` instead of resolving to nothing silently (#4702, R6-1). `FindingKind` is not `#[non_exhaustive]`: two variants were added.

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The fixed 64-level span, metadata and style nesting caps are gone: span and metadata nesting is bounded by the caller's `XmlLimits::max_depth` (a deeper document is `Error::TooLarge`), and `flatten::flatten` takes `FlattenLimits { max_style_depth }` (#4583).
- `Document::parse_str` and the free `parse` take the caller's `XmlLimits`; `parse_str_with_limits`, `default_limits` and the `MAX_TTML_*` constants are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `flatten::flatten`: a document as timed paragraphs (absolute begin/end in nanoseconds through nested `par`/`seq` containers, `begin`/`end`/`dur` and the implicit durations of TTML2 §12.4, referential styling, region geometry in percent, whitespace and `<br/>` flow into lines of bold/italic/underline runs), with typed `Finding`s for everything it cannot carry. A `<div>` nested in a `<div>` is read from its unmodelled subtree. `ttp:timeBase="clock"` and SMPTE drop-frame timecode are refused.
- `TimeExpression::to_nanoseconds`: a parsed time expression on the document's time scale, against its frame, sub-frame and tick rates.

---

Published from tag ttml-subtitle-v0.10.0.
