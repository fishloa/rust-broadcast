# buffering-runtime 0.6.0

_Released 2026-12-04._

This release follows `buffering-runtime` 0.5.0 and is breaking. The controller's event queue and maximum tracked-track count are no longer library numbers: every caller states them, and a serialised configuration must do the same. The 33-bit clock and microsecond conversion constants also have one home outside this crate, so no local copy can drift. Use this release when the host can own those bounds; the estimator and lead policy are unchanged.

## Highlights

- **Explicit queue and track caps.** `ControllerConfig::new` takes `event_queue_cap` and `max_tracks`; there is no default constructor and no implicit size. A config with no rows is refused rather than silently repaired.
- **Input logs state the same caps.** `ConfigField::EventQueue` and `ConfigField::MaxTracks` name the rows, and `InputLog::parse(text, fallback)` uses the fallback for keys a log does not state.
- **One clock-face vocabulary.** `Clock27` comes from `broadcast_common::clock33`, and `broadcast_common::units::MICROS_PER_SEC` replaces the local `US_PER_S`.

```rust
use buffering_runtime::{ControllerConfig, JitterConfig, PolicyConfig};
use core::time::Duration;

let config = ControllerConfig::new(
    JitterConfig::DEFAULT,
    PolicyConfig::DEFAULT,
    Duration::from_millis(20),
    Duration::from_millis(200),
    16,
    16,
)?;
```

## Breaking changes and migration

**Caller-supplied bounds.** `ControllerConfig::new(jitter, policy, starve_threshold, nodata_after, event_queue_cap, max_tracks)` replaces every `Default`, `ControllerConfig::DEFAULT`, `DEFAULT_EVENT_QUEUE_CAP`, `DEFAULT_MAX_TRACKS` and `MAX_TRACKS`; `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` remain as policy values a caller may pass. Serialised configs must include both new fields, and `InputLog::parse` takes the config to use for missing rows (#4395).

**Moved names and shared contract.** Replace `buffering_runtime::Clock27` and `time::Clock27` with `broadcast_common::clock33::Clock27`, and `US_PER_S` with `broadcast_common::units::MICROS_PER_SEC`. `Parse`, `Serialize` and the rest of the wire-format contract come from `broadcast-core` 0.1; shared error kinds are `#[non_exhaustive]` and patterns on them need `..`.

## Fixed

No fix entries are recorded for this release.

## Full changelog


### Breaking

- The root re-exports of `broadcast_common::clock33::Clock27` (`buffering_runtime::Clock27` and `time::Clock27`) are deleted: import it from `broadcast_common::clock33`.
- The caps are the caller's (audit 25): `ControllerConfig::new` takes `event_queue_cap` and `max_tracks`, and a serialised configuration must state both (the serde defaults are gone). `Default` for `JitterConfig`, `PolicyConfig` and `ControllerConfig`, `ControllerConfig::DEFAULT`, `DEFAULT_EVENT_QUEUE_CAP`, `DEFAULT_MAX_TRACKS` and `MAX_TRACKS` are removed; `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` stay as the owner-approved policy values a caller may pass. `InputLog::parse(text, fallback)` takes the configuration under any key a log does not state.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `US_PER_S` is removed; use `broadcast_common::units::MICROS_PER_SEC`, the workspace's one microseconds-per-second constant.

### Added

- `ControllerConfig::event_queue_cap` and `max_tracks` (with `ConfigField::EventQueue`/`MaxTracks`, and `event_queue_cap`/`max_tracks` input-log config rows): the event queue length and tracked-track count are the caller's; `DEFAULT_EVENT_QUEUE_CAP` and `DEFAULT_MAX_TRACKS` (16, as before) are what `ControllerConfig::DEFAULT` carries. A log without the rows replays under those defaults (#4395).

---

Published from tag `buffering-runtime-v0.6.0`.
