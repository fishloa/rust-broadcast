# broadcast-core 0.1.3

_Released 2026-12-29._

`bits::BitReader::read_bits` reads a byte at a time instead of a bit at a time (#5220). Values, positions and errors are unchanged; code that locates CENC slice headers in large H.264 streams is faster (18 to 44 % in `broadcast-bitstream`'s measurement).

## Upgrading

Nothing to do. 0.1 callers build and behave the same.

---

Published from tag `broadcast-core-v0.1.3`.
