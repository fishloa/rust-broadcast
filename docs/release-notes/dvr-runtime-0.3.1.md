# dvr-runtime 0.3.1

_Released 2026-12-17._

The archive's HLS playlists hold `EXT-X-MAP` as `broadcast_hls::SharedMap`, sharing one init-section value across a period's segments instead of copying it into each (#4938). On-disk output is unchanged.

## Changes in detail

### Changed

- HLS playlist rendering wraps `EXT-X-MAP` in `broadcast_hls::SharedMap`, sharing one init-section value across a period's segments (#4938).

### Documentation

- examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

---

Published from tag `dvr-runtime-v0.3.1`.
