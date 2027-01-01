# compliance-probe 0.14.0

_Released 2027-01-01._

Dependency and documentation only. `metrics` moves to 0.25 and `metrics-exporter-prometheus` to 0.19. A host that installs its own `metrics` recorder must build against `metrics` 0.25; metric names, labels and values are unchanged. The README now states what the crate reads or writes from each standard and what is still missing (#5269).

## Upgrading

If you embed the crate with a custom `metrics` recorder, move that dependency to `metrics` 0.25.

---

Published from tag `compliance-probe-v0.14.0`.
