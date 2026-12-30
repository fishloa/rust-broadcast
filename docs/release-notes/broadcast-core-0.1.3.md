# broadcast-core 0.1.3

_Released 2026-12-30._

`bits::BitReader::read_bits` reads a byte at a time instead of a bit at a time (#5220). Values, positions and errors are unchanged; code that locates CENC slice headers in large H.264 streams is faster (18 to 44 % in `broadcast-bitstream`'s measurement).

New: `spec_enum!` declares a spec enum from the table of the standard, one row per code with its label (`pub enum X: u8 & MASK { 1 => Name "label", _ => Reserved }`). It generates the enum, the lossless `const fn` `from_u8` and `to_u8`, `name()` and `Display`, and a code listed twice fails the build. The crates of this release use it for their code tables.

## Upgrading

Nothing to do. 0.1 callers build and behave the same; `spec_enum!` is an addition.

---

Published from tag `broadcast-core-v0.1.3`.
