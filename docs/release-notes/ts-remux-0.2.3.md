# ts-remux 0.2.3

_Released 2026-12-29._

For the TS remultiplexer: a forwarded packet keeps its `transport_priority` bit, which the rewritten header wrote as 0 (#5284), and the tool ends quietly with success when its output pipe closes (#5277).

## Fixed

- `transport_priority` is carried over to the rewritten TS header.
- `ts-remux ... | head` no longer panics in `println!`.

## Upgrading

Nothing to do.

---

Published from tag `ts-remux-v0.2.3`.
