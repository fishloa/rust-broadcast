# dvb-vbi 0.10.2

_Released 2027-01-01._

Documentation, plus one internal tidy-up: the README now states what the crate reads or writes from each standard and what is still missing (#5269), and `DataUnitId` is declared with `spec_enum!`. Names, codes, labels and `Display` are unchanged; `Reserved` is now declared after `UserDefined`, which only matters to a serde format that stores a variant's position. `name()` is a `const fn`.

---

Published from tag `dvb-vbi-v0.10.2`.
