# multimux-cli 0.21.1

_Released 2026-12-17._

### Changed

- Builds against multimux 0.23.1, whose `MultimuxError::config_invalid` takes `impl Into<String>`: the quick-start error passes its message as a `&str`. No behaviour change.

---

Published from tag `multimux-cli-v0.21.1`.
