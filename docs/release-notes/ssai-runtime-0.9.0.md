# ssai-runtime 0.9.0

_Released 2026-12-04._

This release follows `ssai-runtime-v0.8.0`. It makes the session store's size limits caller-supplied and moves Interstitial tag rendering to `broadcast-hls`, the workspace's one `EXT-X-DATERANGE` model. It is breaking: `SessionStore::new` takes `SessionLimits`, the old default and `with_max_sessions` are gone, and the session clock uses `broadcast_core::stage::Instant`. Rendered Interstitial tag lines are byte-identical, so playlists do not change. Parsing now applies the tag's own RFC 8216bis §4.4.5.1 rules, so a malformed date is refused rather than rendered back verbatim.

## Highlights

- `SessionStore::new(SessionLimits { max_sessions, max_decision_items, max_decision_text_bytes })` makes every bound the caller's (#4396). A decision above the size limits is refused with `Error::DecisionTooLarge` instead of being held.

```rust
use ssai_runtime::{SessionLimits, SessionStore};

let mut sessions = SessionStore::new(SessionLimits {
    max_sessions: 1024,
    max_decision_items: 16,
    max_decision_text_bytes: 4096,
});
```

- Interstitial `EXT-X-DATERANGE` uses `broadcast_hls::DateRange` (issue #4227). `InterstitialDateRange::to_tag_line` builds one through typed setters and `parse_tag_line` reads one back; this crate's private renderer and parser are deleted. Attribute order, quoting and decimal spelling are unchanged.
- The shared model applies the tag's own rules: a negative, NaN or infinite `DURATION` or `X-PLAYOUT-LIMIT`, and a non-finite `resume_offset`, remain `Error::InvalidDuration`; a malformed `START-DATE`, an unquoted `ID`, a quoted `DURATION` and `END-ON-NEXT` with `END-DATE` are diagnosed as `Error::HlsAttrValue`.
- A `START-DATE` keeps the caller's spelling on render and read-back, including fractional seconds, a `+01:00` offset and a zone-less local time. An empty `X-SNAP=""`/`X-RESTRICT=""` reads as no identifiers, and a negative `X-PLAYOUT-LIMIT` reads as absent.

## Breaking changes and migration

### Caller-supplied session bounds

`Default for SessionStore`, `with_max_sessions` and `DEFAULT_MAX_SESSIONS` (65 536) are deleted (#4396). Build a `SessionLimits` literal and pass it to `new`, as shown above. A decision that exceeds `max_decision_items` or `max_decision_text_bytes` returns `Error::DecisionTooLarge`.

### Clock type

`SessionStore::advance` takes `broadcast_core::stage::Instant`, the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`, for the host's monotonic reading (#4485, #4513).

```rust
// before
use broadcast_common::stage::Timestamp;
store.advance(Timestamp::from_micros(now_us));
// after
use broadcast_core::stage::Instant;
store.advance(Instant::from_micros(now_us));
```

The constructors, `ZERO` and arithmetic are the same.

### Wire contract and error shape

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` come from `broadcast-core` 0.1, not `broadcast-common`: name `broadcast_core::{Parse, Serialize}`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; `BitError` carries the shared kinds, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`. Struct-like variants of the public error enums are `#[non_exhaustive]`: match with `..` and construct from another crate through the error type's constructor.

## Full changelog

## [0.9.0] - 2026-12-04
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

Published from tag ssai-runtime-v0.9.0.
