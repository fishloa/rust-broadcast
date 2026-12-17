# compliance-probe 0.13.1

_Released 2026-12-17._

### Changed

- `Probe::drain_byte_tap` drains `TsResync` losses after each tap chunk and reports them as `compliance_probe_resync_losses_total`, so a long-running probe no longer retains one allocation per sync loss (#4943).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `compliance-probe-v0.13.1`.
