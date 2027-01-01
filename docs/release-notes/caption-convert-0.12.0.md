# caption-convert 0.12.0

_Released 2027-01-01._

**Breaking, by dependency:** this crate now builds on `ttml-subtitle` 0.12, and `ttml_subtitle::Error`, which `Error::Ttml` and the error of the TTML source carry, is a type of that crate. Code that names `ttml_subtitle::Error` or reads `ttml-subtitle` documents handed to this crate must move to `ttml-subtitle` 0.12 (its fields moved into attribute groups; see its release note). Nothing this crate produces changes: its golden files are the same.

The README now states what the crate reads or writes from each standard and what is still missing (#5269). The wall-clock complexity tests now measure thread CPU time (#5269).

## Upgrading

Raise `ttml-subtitle` to 0.12 in the same step. `media-plane` 0.17 requires this version. No change to this crate's own API.

---

Published from tag `caption-convert-v0.12.0`.
