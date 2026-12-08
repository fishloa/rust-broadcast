# container-probe 0.8.0

_Released 2026-12-08._

Now depends on `mpeg-ts` 0.12 (was 0.11), `mpeg-ps` 0.12 (was 0.11), `isobmff` 0.2 (was 0.1) and `broadcast-bitstream` 0.2 (was 0.1), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## Upgrading

If you also depend on `mpeg-ts`, `mpeg-ps`, `isobmff` and `broadcast-bitstream` directly, move to the same versions in the same change. Two versions of one of these crates in a build are two different sets of types and do not mix.

## Changes

### Changed

- Now depends on `mpeg-ts` 0.12 (was 0.11), `mpeg-ps` 0.12 (was 0.11), `isobmff` 0.2 (was 0.1) and `broadcast-bitstream` 0.2 (was 0.1), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

---

Published from tag `container-probe-v0.8.0`.
