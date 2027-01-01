# dvb-ci-runtime 0.29.1

_Released 2027-01-01._

Documentation only in the library: the README now states what the crate reads or writes from each standard and what is still missing (#5269). The `ci-probe` binary ends quietly with success when its output pipe closes (`ci-probe ... | head`) instead of panicking in `println!` (#5277).

## Upgrading

Nothing to do.

---

Published from tag `dvb-ci-runtime-v0.29.1`.
