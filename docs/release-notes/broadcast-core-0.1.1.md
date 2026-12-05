# broadcast-core 0.1.1

_Released 2026-12-05._

### Added

- `units::UNIT_BYTES_4K` is the one 64 MiB media-unit ceiling shared by the profile presets; a ceiling, not an allocation, so every profile accepts real 4K media (#4809).
- `Profile::{Embedded, Device, Server, Headend}` (`#[non_exhaustive]`, `name()`, `Display`, `ALL`, `select`): the deployment class a limit struct's `for_profile` preset is sized for. Re-exported at the root; `core_api_pin` re-blessed in the same change (#4766).

---

Published from tag `broadcast-core-v0.1.1`.
