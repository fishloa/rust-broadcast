# ts-fix 0.13.3

_Released 2026-12-30._

The `ts-fix` tool now ends quietly with success when its output pipe closes (`ts-fix ... | head`) instead of panicking in `println!` (#5277). The README now states what the crate reads or writes from each standard and what is still missing (#5269).

## Upgrading

Nothing to do.

---

Published from tag `ts-fix-v0.13.3`.
