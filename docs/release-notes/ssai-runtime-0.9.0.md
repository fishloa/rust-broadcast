# ssai-runtime 0.9.0

_Released 2026-12-04._

### Breaking

- `SessionStore::new` takes the caller's `SessionLimits` (`max_sessions`, `max_decision_items`, `max_decision_text_bytes`); `Default for SessionStore`, `with_max_sessions` and `DEFAULT_MAX_SESSIONS` (65 536) are deleted. A decision over the size limits is refused with `Error::DecisionTooLarge` (#4396).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `SessionStore::advance` (the session clock) takes `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- The Interstitial `EXT-X-DATERANGE` is `broadcast_hls::DateRange`, the workspace's one model of that tag (issue #4227): `InterstitialDateRange::to_tag_line` builds one through its typed setters and `parse_tag_line` reads one back, and this crate's private renderer and parser are deleted. Rendered tag lines are byte-identical (attribute order, quoting and decimal spelling included). Behaviour that follows from the shared model:
  - A `DURATION` or `X-PLAYOUT-LIMIT` that is NaN, infinite or negative, and a `resume_offset` that is not finite, are still `Error::InvalidDuration`.
  - Parsing now applies §4.4.5.1's own rules — an unquoted `ID`, a quoted `DURATION`, `END-ON-NEXT` with `END-DATE` — and a malformed date such as `START-DATE="not-a-date"` is refused instead of rendered back verbatim. All of these are `Error::HlsAttrValue`, the diagnosis the tag model returns.
  - A `START-DATE` keeps the caller's spelling (`...:44Z`, `...:44.500Z`, a `+01:00` offset, a zone-less local time) on render and on read-back.
  - A parsed tag's `X-SNAP=""`/`X-RESTRICT=""` reads as no identifiers rather than one empty one, and a negative `X-PLAYOUT-LIMIT` reads as absent.

---

Published from tag `ssai-runtime-v0.9.0`.
