# dvb-stream 0.13.1

_Released 2026-12-17._

Documentation only: the README and crate-root examples stream a capture in bounded chunks and use the `for_profile` presets as they are. Released with the `dvb-si` 17.3.0 lockstep it depends on.

## Changes in detail

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.
- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

---

Published from tag `dvb-stream-v0.13.1`.
