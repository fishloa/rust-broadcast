# buffering-runtime 0.6.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `input_log::Input::now` serialises as u64 microseconds under `serde` (it was a `Duration` `{secs,nanos}` map), and its accessor is `Input::now()`; no other public helper was added for the conversion.
- A clock reading is a `broadcast_core::stage::Instant` backed by u64 nanoseconds, so `Instant::as_micros` saturates above about 1.8e16 microseconds and a CSV row with such a `now_us` value no longer round-trips byte for byte.
- Every clock input and stored reading is `broadcast_core::stage::Instant`, not a `Duration` since the host's origin: `BufferController::{on_chunk, on_media, on_track_media, on_tick, on_hint}`, `DeliveryJitter::{on_chunk, stall_peak_at, snapshot_at}` and `Policy::follow`. `broadcast_core::stage::Instant::from_micros` converts a host microsecond reading; spans, targets and the C-ABI event records stay `Duration`. `input_log::Input` carries `now: Instant`, its accessor is `now()` (was `now_us()`), and the CSV keeps its microsecond `now_us` column (#4802).
- `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` are deleted: `JitterConfig::for_profile(Profile::Server)` and `PolicyConfig::for_profile(Profile::Server)` carry the same values (#4560, #4775).
- The public constants `DEFAULT_TRACK_SILENCE_TIMEOUT` (3 s), `DEFAULT_TRACK_GRANULARITY` (`true`), `DEFAULT_GRANULARITY_HOLD` (30 s) and `DEFAULT_GRANULARITY_DECAY` (30 s) are deleted. `ControllerConfig::new` and a configuration file that omits those keys keep the same values, and `ControllerConfig::for_profile` states them on every profile (#4560, #4775).

## Changes

### Added

- `JitterConfig`, `PolicyConfig` and `ControllerConfig` carry `for_profile(broadcast_core::Profile)` presets, with a typed `with_*` setter for every field of `JitterConfig` and `PolicyConfig` and for `ControllerConfig::{jitter, policy, starve_threshold, nodata_after, event_queue_cap, max_tracks}` (#4766, #4775).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `input_log::Input::now` serialises as u64 microseconds under `serde` (it was a `Duration` `{secs,nanos}` map), and its accessor is `Input::now()`; no other public helper was added for the conversion.
- Technically breaking: A clock reading is a `broadcast_core::stage::Instant` backed by u64 nanoseconds, so `Instant::as_micros` saturates above about 1.8e16 microseconds and a CSV row with such a `now_us` value no longer round-trips byte for byte.
- Technically breaking: Every clock input and stored reading is `broadcast_core::stage::Instant`, not a `Duration` since the host's origin: `BufferController::{on_chunk, on_media, on_track_media, on_tick, on_hint}`, `DeliveryJitter::{on_chunk, stall_peak_at, snapshot_at}` and `Policy::follow`. `broadcast_core::stage::Instant::from_micros` converts a host microsecond reading; spans, targets and the C-ABI event records stay `Duration`. `input_log::Input` carries `now: Instant`, its accessor is `now()` (was `now_us()`), and the CSV keeps its microsecond `now_us` column (#4802).
- Technically breaking: `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` are deleted: `JitterConfig::for_profile(Profile::Server)` and `PolicyConfig::for_profile(Profile::Server)` carry the same values (#4560, #4775).
- Technically breaking: The public constants `DEFAULT_TRACK_SILENCE_TIMEOUT` (3 s), `DEFAULT_TRACK_GRANULARITY` (`true`), `DEFAULT_GRANULARITY_HOLD` (30 s) and `DEFAULT_GRANULARITY_DECAY` (30 s) are deleted. `ControllerConfig::new` and a configuration file that omits those keys keep the same values, and `ControllerConfig::for_profile` states them on every profile (#4560, #4775).
