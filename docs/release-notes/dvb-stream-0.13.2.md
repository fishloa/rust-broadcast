# dvb-stream 0.13.2

_Released 2027-01-01._

For async readers of SI sections and T2-MI: a stream that is always ready no longer holds the task until it ends, so a timeout around it can fire (#5216). The README now states what the crate reads or writes from each standard and what is still missing (#5269).

## Fixed

- `SectionStream`, `T2miEventStream` and their UDP forms yield to the runtime after 16 384 frames taken from the source in one poll and wake themselves. Throughput on a TS file is unchanged.

## Upgrading

Nothing to do.

---

Published from tag `dvb-stream-v0.13.2`.
