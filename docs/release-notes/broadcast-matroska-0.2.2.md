# broadcast-matroska 0.2.2

_Released 2027-01-01._

One behaviour change for readers of large or damaged files: `FileReader` and `ForwardReader` grow their read buffer as bytes arrive, as the `isobmff` drivers do. An element header that declares more than the source holds now costs the bytes the source delivered, not the declared length (#5349).

The README now states what the crate reads or writes from each standard and what is still missing (#5269). Tests now run external tools in their own process group with a parent-death watchdog (#4874).

## Upgrading

Nothing to do. No API change.

---

Published from tag `broadcast-matroska-v0.2.2`.
