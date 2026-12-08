# scte35-splice 9.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `TrackerLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## Moving to `mpeg-ts` 0.12

`scte35-splice` 9.2.0 and its siblings now depend on `mpeg-ts` 0.12 (was 0.11). A build that resolves this release next to an older release of a crate still on `mpeg-ts` 0.11 gets two copies of `mpeg-ts`, and values passed between them do not type-check (the same mismatch `dvb-ci` 0.15.1 shows). Update that crate as well: `dvb-ci` 0.16.0, `container-probe` 0.8.0, `rtp-packet` 0.11.0, `ule` 0.11.0, `dvb-csa` 0.11.0, `timed-metadata` 0.14.0 and `playout-runtime` 0.10.0 ship on the new lines, as do the other crates of the 2026-12-08 release. A project with a committed `Cargo.lock` keeps building until it updates.

---

Published from tag `scte35-splice-v9.2.0`.
