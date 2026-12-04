# buffering-runtime 0.6.0

_Released 2026-12-04._

### Breaking

- The root re-exports of `broadcast_common::clock33::Clock27` (`buffering_runtime::Clock27` and `time::Clock27`) are deleted: import it from `broadcast_common::clock33`.
- The caps are the caller's (audit 25): `ControllerConfig::new` takes `event_queue_cap` and `max_tracks`, and a serialised configuration must state both (the serde defaults are gone). `Default` for `JitterConfig`, `PolicyConfig` and `ControllerConfig`, `ControllerConfig::DEFAULT`, `DEFAULT_EVENT_QUEUE_CAP`, `DEFAULT_MAX_TRACKS` and `MAX_TRACKS` are removed; `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` stay as the owner-approved policy values a caller may pass. `InputLog::parse(text, fallback)` takes the configuration under any key a log does not state.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `US_PER_S` is removed; use `broadcast_common::units::MICROS_PER_SEC`, the workspace's one microseconds-per-second constant.

### Added

- `ControllerConfig::event_queue_cap` and `max_tracks` (with `ConfigField::EventQueue`/`MaxTracks`, and `event_queue_cap`/`max_tracks` input-log config rows): the event queue length and tracked-track count are the caller's; `DEFAULT_EVENT_QUEUE_CAP` and `DEFAULT_MAX_TRACKS` (16, as before) are what `ControllerConfig::DEFAULT` carries. A log without the rows replays under those defaults (#4395).

---

Published from tag `buffering-runtime-v0.6.0`.
