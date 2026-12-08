# mpeg-ts 0.12.0

_Released 2026-12-08._

### Changed

- Technically breaking: `resync::ResyncConfig::new` is removed. Build a `ResyncConfig` with `ResyncConfig::standard()` and `with_confirmations`, `with_strides` and `with_unlocked`.

### Added

- `resync::ResyncConfig::standard()`: lock after `LOCK_CONFIRMATIONS` sync bytes at any of `PacketStride::ALL`, keeping the unlocked window, and its `const` setters.

---

Published from tag `mpeg-ts-v0.12.0`.
