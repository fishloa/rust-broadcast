# ttml-subtitle 0.11.2

_Released 2026-12-29._

For systems that read, edit and write TTML documents: writing a document back now keeps empty attributes, namespace a foreign attribute by its URI, refuses trees no reader would accept, and the reader is bounded against long namespace declarations.

## Security

**Bounded namespace declarations.** Reading a document no longer copies every namespace declaration in scope for every element. What the model keeps is bounded by `XmlLimits::max_namespace_ratio` and `namespace_floor_bytes`; past it the document is refused with `Error::TooLarge` naming `namespace_bytes` (#5214).

## Behaviour changes

- `Document::to_xml` writes a modelled attribute whose value is empty (`style=""`, `tts:color=""`) instead of omitting it (#5254).
- `Document::to_xml` no longer changes the namespace of a preserved attribute or element when one prefix is bound to another URI elsewhere (#5233).
- `Document::to_xml` refuses with a `WriteRefusal` a hand-built tree that no reader would take: a preserved name that is not an XML name or is in the `xmlns` namespace, two attributes of one name on an element, or a character outside the XML 1.0 `Char` production (#5233).
- A preserved attribute or element is now written under its own namespace with a declared prefix (a document that read back correctly before is written byte for byte as before, except that namespaces used only below `<set>` in `<font>` are declared in another order) (#5233).

## Fixed

- `Document::to_xml` writes the children of an `<image>` or `<audio>` inside `<p>` or `<span>`, and of a `<style>` inside `<region>`, instead of dropping them (#5233).
- `Document::to_xml` no longer takes quadratic time in the number of prefixes (#5233).
- `flatten` allocates in proportion to the document (49 KB: 37 MB down to 0.16 MB) (#5233).
- `scoped_namespaces` holds the normalized URI, so a URI written with `&amp;` finds its prefix and is not escaped twice (#5214).

## Changed

- `quick-xml` 0.43; parsed documents and written bytes are unchanged (#5269).

## Upgrading

No API break. A hand-built tree with an invalid name or duplicate attribute now gets a `WriteRefusal` when written.

---

Published from tag `ttml-subtitle-v0.11.2`.
