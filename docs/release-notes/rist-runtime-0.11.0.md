# rist-runtime 0.11.0

_Released 2026-12-08._

Now depends on `rtp-packet` 0.11 (was 0.10), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## Upgrading

If you also depend on `rtp-packet` directly, move to the same versions in the same change. Two versions of one of these crates in a build are two different sets of types and do not mix.

## Changes

### Changed

- Now depends on `rtp-packet` 0.11 (was 0.10), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

---

Published from tag `rist-runtime-v0.11.0`.
