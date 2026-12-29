# mpeg-ts 0.12.3

_Released 2026-12-29._

The `transport_priority` bit of a TS header can now be read and written beside `TsHeader`, without a new field on the header (#5284). The README now states what the crate reads or writes from each standard and what is still missing (#5269).

## New

- `TsHeader::transport_priority(raw4)` reads the bit from a 4-byte header; `TsHeader::to_bytes_with_priority` and `TsPacket::transport_priority` write and read it back. `TsHeader` has no field for the bit because adding one would break every struct literal.

## Upgrading

No API break. Code that forwards packets should pass the bit through with the new helpers (see `ts-remux` 0.2.3).

---

Published from tag `mpeg-ts-v0.12.3`.
