# dvb-mabr 0.9.1

_Released 2026-12-30._

For hosts that parse DVB-MABR session-configuration XML from outside. A configuration with a long namespace URI no longer costs CPU in the product of its length and its element count, and `to_xml` refuses a value its own parser would reject.

## Security

**Bounded namespace work.** Reading a configuration spent 62 s of CPU on 1 MB holding one 512 KB `xmlns:x` value; it now takes 8 ms (#5214).

## Fixed

- `to_xml` refuses a character outside the XML 1.0 `Char` production in an attribute value or text node with `Error::XmlWrite(WriteRefusal::InvalidChar)` instead of returning a document the crate's own parser rejects (#5216).

## Changed

- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

## Upgrading

No API break. Real DVB-MABR configurations stay well inside the namespace bounds.

---

Published from tag `dvb-mabr-v0.9.1`.
