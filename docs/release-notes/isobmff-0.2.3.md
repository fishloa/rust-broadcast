# isobmff 0.2.3

_Released 2026-12-20._

Adds the V3C configuration box `v3cC` (#5101, #5103).

## Highlights

- **`v3c_config`**: `V3cConfigurationBox` (`v3cC`) and its `V3cDecoderConfigurationRecord` with `V3cSetupUnitArray`, read and written from ISO/IEC 23090-10:2022 as corrected by Cor 1:2023. The record has no version byte of its own; a box of a version other than 0 is refused. Parameter sets and setup units are carried as bytes. Counts and lengths are computed on write, and a field that does not fit is `FieldOverflow`, never masked.
- **Spec-only.** The layout comes from the corrigendum's free preview and has not been checked against a real file or a second implementation, because none exists. The other V3C boxes and sample entries stay untyped. Typed ISO/IEC 14496-12 coverage is now 1018 boxes (`isobmff/docs/COVERAGE.md`).

## Upgrading

Additive; nothing to do.

---

Published from tag `isobmff-v0.2.3`.
