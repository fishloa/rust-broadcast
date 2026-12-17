# compliance-probe 0.13.1

_Released 2026-12-17._

A long-running probe no longer keeps one allocation per TS sync loss: `Probe::drain_byte_tap` drains the resynchroniser's losses after each chunk and counts them in `compliance_probe_resync_losses_total` (#4943). The README streams its capture in bounded chunks.

## Changes in detail

### Changed

- `Probe::drain_byte_tap` drains `TsResync` losses after each tap chunk and reports them as `compliance_probe_resync_losses_total`, so a long-running probe no longer retains one allocation per sync loss (#4943).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `compliance-probe-v0.13.1`.
