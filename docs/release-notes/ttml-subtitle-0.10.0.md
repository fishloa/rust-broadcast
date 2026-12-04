# ttml-subtitle 0.10.0

_Released 2026-12-04._

### Fixed

- `flatten::flatten` resolved style references with no memo and no cycle detection: a 150-byte document (`<style xml:id="a" style="a a"/>`) made 2^depth calls and never returned. Each style is now resolved once and reused (linear in the references), a reference back into a style being resolved is skipped and reported as the new `FindingKind::StyleCycle`, and a chain past `max_style_depth` is reported as `FindingKind::StyleChainTooDeep` instead of resolving to nothing silently (#4702, R6-1). `FindingKind` is not `#[non_exhaustive]`: two variants were added.

### Breaking

- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The fixed 64-level span, metadata and style nesting caps are gone: span and metadata nesting is bounded by the caller's `XmlLimits::max_depth` (a deeper document is `Error::TooLarge`), and `flatten::flatten` takes `FlattenLimits { max_style_depth }` (#4583).
- `Document::parse_str` and the free `parse` take the caller's `XmlLimits`; `parse_str_with_limits`, `default_limits` and the `MAX_TTML_*` constants are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `flatten::flatten`: a document as timed paragraphs (absolute begin/end in nanoseconds through nested `par`/`seq` containers, `begin`/`end`/`dur` and the implicit durations of TTML2 §12.4, referential styling, region geometry in percent, whitespace and `<br/>` flow into lines of bold/italic/underline runs), with typed `Finding`s for everything it cannot carry. A `<div>` nested in a `<div>` is read from its unmodelled subtree. `ttp:timeBase="clock"` and SMPTE drop-frame timecode are refused.
- `TimeExpression::to_nanoseconds`: a parsed time expression on the document's time scale, against its frame, sub-frame and tick rates.

---

Published from tag `ttml-subtitle-v0.10.0`.
