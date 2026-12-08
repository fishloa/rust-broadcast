# ts-remux 0.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `RemuxLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `RemuxLimits::si_mux` (a `dvb_si::mux::SiMuxLimits`) and `RemuxLimits::profile` are added, so the output scheduler and the input SI demultiplexers start from the caller's profile.

---

Published from tag `ts-remux-v0.2.0`.
