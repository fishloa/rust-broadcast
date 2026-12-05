# ts-remux 0.1.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `config::InputId` keeps its number private: build it with `new` and read it with `get` (#4800).

## Changes

### Added

- `RemuxLimits::for_profile` sizes every remux bound by `broadcast_core::Profile`, with a typed setter per field and a reason on each preset constant. Headend carries the production 65 536 queued packets, 65 536 section gate keys and 2048 report keys; the CLI's `DEFAULT_MAX_DISPLACEMENT_MS` is renamed to a plain named constant (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `config::InputId` keeps its number private: build it with `new` and read it with `get` (#4800).
