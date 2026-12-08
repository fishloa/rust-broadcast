# playout-runtime 0.10.0

_Released 2026-12-08._

Now depends on `isobmff` 0.2 (was 0.1) and `ssai-runtime` 0.10 (was 0.9), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## Upgrading

If you also depend on `isobmff` and `ssai-runtime` directly, move to the same versions in the same change. Two versions of one of these crates in a build are two different sets of types and do not mix.

## Changes

### Changed

- Now depends on `isobmff` 0.2 (was 0.1) and `ssai-runtime` 0.10 (was 0.9), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

---

Published from tag `playout-runtime-v0.10.0`.
