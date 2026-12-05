# rtsp-runtime 0.15.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `InvalidStatusCode` keeps its number private: build it with `new` and read it with `get` (#4800).

## Changes

### Added

- `RtspLimits::for_profile` sizes the framing caps and queue depths for the four deployment profiles; every profile keeps the established 1 s keepalive floor, and the Embedded inbound cap is 128 KiB so the largest valid interleaved frame is not refused (#4766).

### Changed

- `RtspLimits::for_profile` framing caps are their old Headend values on every profile: head 512 KiB, message and inbound frame 16 MiB (was 8/32/128/512 KiB, 64 KiB/1/4/16 MiB and 128 KiB/1/4/16 MiB) (#4809). Queue depths still scale.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `InvalidStatusCode` keeps its number private: build it with `new` and read it with `get` (#4800).
