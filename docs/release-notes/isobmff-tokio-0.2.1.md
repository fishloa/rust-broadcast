# isobmff-tokio 0.2.1

_Released 2027-01-01._

`read_up_to` now reads into its output buffer instead of through a zeroed 8 KiB chunk per call, like `isobmff::driver::read_up_to` (#5219).

## Upgrading

Nothing to do. Reads return the same bytes.

---

Published from tag `isobmff-tokio-v0.2.1`.
