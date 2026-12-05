# dvb-ci 0.15.1

_Released 2026-12-05._

### Breaking

- `ResourceId` keeps its four octets private: build it with `new` and read it with `get`. `SbValue` keeps its raw octet private: build it with `from_byte` and read it with `get` (#4800).

---

Published from tag `dvb-ci-v0.15.1`.
