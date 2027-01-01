# ttml-subtitle 0.12.0

_Released 2027-01-01._

For systems that read, edit and write TTML documents. **Breaking:** the attributes that TTML2 lists together on an element now sit in four groups (`core`, `timing`, `binding`, `ttm`), so `x.xml_id` becomes `x.core.xml_id` and so on (table below). Writing a document back now keeps empty attributes, namespaces a foreign attribute by its URI and refuses trees no reader would accept, and the reader is bounded against long namespace declarations.

## Breaking: attribute groups

The attributes that the element syntax boxes of TTML2 list together are structs held by the elements whose box lists them: `CoreAttributes` (`xml:id`, `xml:lang`, `xml:space`, `xml:base`), `TimingAttributes` (`begin`, `dur`, `end`, `timeContainer`), `BindingAttributes` (`region`, `style`, `animate`, `condition`) and `TtmAttributes` (`ttm:role`, `ttm:roleSource`). One function reads each group and one writes it. The groups are `#[non_exhaustive]`, implement `Default` and have `with_*` setters. Convert by search and replace, `x` being the element:

| Old field | New field | Elements |
|---|---|---|
| `x.xml_id`, `x.xml_lang`, `x.xml_space`, `x.xml_base` | `x.core.xml_id`, `x.core.xml_lang`, `x.core.xml_space`, `x.core.xml_base` | every element but `ChunkElement` (it keeps `xml_id` and `xml_base`) and the two EBU-TT-M elements (none) |
| `x.begin`, `x.dur`, `x.end`, `x.time_container` | `x.timing.begin`, `x.timing.dur`, `x.timing.end`, `x.timing.time_container` | `BodyElement`, `DivElement`, `PElement`, `SpanElement`, `ImageElement`, `AudioElement`, `RegionElement` (`SetElement` keeps `begin`, `dur`, `end`: it has no `timeContainer`) |
| `x.region`, `x.style`, `x.animate`, `x.condition` | `x.binding.region`, `x.binding.style`, `x.binding.animate`, `x.binding.condition` | `BodyElement`, `DivElement`, `PElement`, `SpanElement`, `ImageElement`, `AudioElement` (`RegionElement`, `BrElement`, `SetElement`, `StyleElement` and the others keep the ones their box lists) |
| `x.ttm_role`, `x.ttm_role_source` | `x.ttm.role`, `x.ttm.role_source` | `BrElement`, `SetElement`, `ImageElement`, `AudioElement`, `RegionElement`, `DataElement`, `FontElement`, `SourceElement` |
| `image.tts_extent` | `image.style_attributes.tts_extent` | `ImageElement` (the parser used to fill both; there is one place now) |

## Security

**Bounded namespace declarations.** Reading a document no longer copies every namespace declaration in scope for every element. What the model keeps is bounded by `XmlLimits::max_namespace_ratio` and `namespace_floor_bytes`; past it the document is refused with `Error::TooLarge` naming `namespace_bytes` (#5214).

## Behaviour changes

- `Document::to_xml` writes a modelled attribute whose value is empty (`style=""`, `tts:color=""`) instead of omitting it (#5254).
- `Document::to_xml` no longer changes the namespace of a preserved attribute or element when one prefix is bound to another URI elsewhere (#5233).
- `Document::to_xml` refuses with a `WriteRefusal` a hand-built tree that no reader would take: a preserved name that is not an XML name or is in the `xmlns` namespace, two attributes of one name on an element, or a character outside the XML 1.0 `Char` production (#5233).
- `Document::to_xml` writes `xml:id` before `xml:lang` on `<tt>` (it wrote `xml:lang` first), and an `<image>`'s `tts:extent` with its other style attributes instead of before them. Attribute order is not significant in XML; what a document says, what `flatten` returns and what `Validator` finds are unchanged, and a document without both an `xml:id` and an `xml:lang` on `<tt>` or a `tts:extent` on an `<image>` is written byte for byte as before.
- A preserved attribute or element is now written under its own namespace with a declared prefix (a document that read back correctly before is written byte for byte as before, except that namespaces used only below `<set>` in `<font>` are declared in another order) (#5233).

## Fixed

- `Document::to_xml` writes the children of an `<image>` or `<audio>` inside `<p>` or `<span>`, and of a `<style>` inside `<region>`, instead of dropping them (#5233).
- `Document::to_xml` no longer takes quadratic time in the number of prefixes (#5233).
- `flatten` allocates in proportion to the document (49 KB: 37 MB down to 0.16 MB) (#5233).
- `scoped_namespaces` holds the normalized URI, so a URI written with `&amp;` finds its prefix and is not escaped twice (#5214).

## Changed

- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.

## Upgrading

Rename the fields as in the table above; the compiler finds every place, and parsed documents and written bytes stay the same except for the attribute order noted above. `caption-convert` 0.12.0 builds on this version and moves with it. A hand-built tree with an invalid name or duplicate attribute now gets a `WriteRefusal` when written.

---

Published from tag `ttml-subtitle-v0.12.0`.
