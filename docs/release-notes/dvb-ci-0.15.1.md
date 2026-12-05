# dvb-ci 0.15.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `ResourceId` keeps its four octets private: build it with `new` and read it with `get`. `SbValue` keeps its raw octet private: build it with `from_byte` and read it with `get` (#4800).

## Changes

### Changed

- Technically breaking: `ResourceId` keeps its four octets private: build it with `new` and read it with `get`. `SbValue` keeps its raw octet private: build it with `from_byte` and read it with `get` (#4800).
