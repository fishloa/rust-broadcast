# broadcast-common 15.4.0

_Released 2026-12-30._

For hosts that parse XML from outside (DASH, Smooth, CPIX, DVB-MABR) and for every command-line tool of the workspace. A short document with a long namespace URI cost memory in the product of its length and its element count; each namespace declaration is now resolved once and the copied namespace text is bounded. `quick-xml` moves to 0.43.

## Security

**A long namespace URI is no longer copied for every element and namespace prefix below it.** `xml::read_tree` spent 685 MB on a 128 KB document holding one 64 KB `xmlns:x` value and 10 000 small elements; it now holds 2 MB (#5214). Each declaration is normalized and checked once, and the namespace URIs a tree keeps are bounded by `XmlLimits::max_namespace_ratio`, refused with `LimitExceeded` naming `namespace_bytes`. XML error messages keep their full description under `quick-xml` 0.43 thanks to `xml_error::describe_reader` and `xml_error::describe_write`. Limits, DOCTYPE refusal, entity handling and error positions are unchanged.

## New

- **`cli_pipe` (feature `std`)**: `quiet_on_closed_pipe`, a panic hook that ends a tool quietly with success when `print!` fails on a closed pipe; `is_closed_pipe` and `CLOSED_PIPE_EXIT_STATUS`. Every command-line tool of the workspace calls it first thing in `main` (#5277).
- **`xml_reader::ScopedReader`** (feature `xml`): a pull reader that resolves each namespace declaration once and shares it (`ScopedAttribute::namespace`, `PrefixBinding`) instead of copying it for every name (#5214).
- **`XmlLimits::max_namespace_ratio`** with `with_max_namespace_ratio`, and **`XmlLimits::namespace_floor_bytes`** with `with_namespace_floor_bytes`: the most namespace text copied into a result, relative to document length, and the floor allowed however short the document. `XmlLimit::NamespaceBytes`, `XmlBudget::for_document` and `XmlBudget::admit_namespace` enforce them (#5214).
- **`xml::Namespace::keeps_uri`** (default `true`): an owner that never reads a namespace URI it recognises returns `false`, and `ns_uri` is then `None` at no cost.

## Behaviour changes

- A document whose namespace text exceeds the new limits is refused (`LimitExceeded` naming `namespace_bytes`). The limits are generous (1 MiB floor on `Embedded`, 4 MiB on the others); real DVB and CPIX manifests are well under them. Use `with_max_namespace_ratio` / `with_namespace_floor_bytes` to adjust.
- A `quick-xml` fault now carries its full description again (0.43 reduced it to a short text).

## Upgrading

No API break. Code that reads XML from untrusted input benefits automatically; hosts with their own very large namespace-bearing documents should check the new limits.

---

Published from tag `broadcast-common-v15.4.0`.
