# dvb-conformance 17.5.0

_Released 2026-12-30._

Lockstep minor for `dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance` and `dvb-tools`, from 17.4.0 to 17.5.0. Only `dvb-si` changes; this crate's release is documentation and dependency updates.

The README now states what the crate reads or writes from each standard and what is still missing (#5269). Its comments state the rules of the cited standards in the crate's own words with the clause cited (#5294). The crate is rebuilt against `broadcast-bitstream` 0.2.3, `mpeg-pes` 0.11.2, `mpeg-ts` 0.12.3 and `dvb-si` 17.5.0.

## Upgrading

No code change is needed. 17.4 callers build unchanged against 17.5.

---

Published from tag `v17.5.0`.
