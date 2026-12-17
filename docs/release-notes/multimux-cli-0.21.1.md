# multimux-cli 0.21.1

_Released 2026-12-17._

Builds against multimux 0.23.1, whose `MultimuxError::config_invalid` takes `impl Into<String>`; the quick-start error now passes its message as a `&str`. Installing this release also brings in the SRT key-refresh security fixes of `srt-runtime` 0.14.1 through multimux 0.23.1: **upgrade if any route uses encrypted SRT, and rotate those passphrases** (see the multimux 0.23.1 note).

## Changes in detail

### Changed

- Builds against multimux 0.23.1, whose `MultimuxError::config_invalid` takes `impl Into<String>`: the quick-start error passes its message as a `&str`. No behaviour change.

---

Published from tag `multimux-cli-v0.21.1`.
