# playout-runtime 0.9.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `schedule::CodecConfigId` keeps its fingerprint private: build it with `new` and read it with `get` (#4800).

## Changes

### Changed

- Technically breaking: `schedule::CodecConfigId` keeps its fingerprint private: build it with `new` and read it with `get` (#4800).
