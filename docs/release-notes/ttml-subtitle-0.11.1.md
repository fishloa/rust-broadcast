# ttml-subtitle 0.11.1

_Released 2026-12-17._

`TimeBase`, `DropMode`, `MarkerMode` and `ClockMode` gain `from_attr`, reading the `ttp:` parameter attribute values with the TTML2 initial value as the fallback, as the document reader already does. Internally `document.rs` is split into types, parse and write modules; every public path and every parsed or written byte is unchanged (#4574).

## Changes in detail

### Added

- `TimeBase::from_attr`, `DropMode::from_attr`, `MarkerMode::from_attr` and `ClockMode::from_attr` read the `ttp:timeBase`, `ttp:dropMode`, `ttp:markerMode` and `ttp:clockMode` attribute values, falling back to each parameter's TTML2 initial value (`media`, `nonDrop`, `discontinuous`, `utc`) for any other value, as the document reader already did (#4574).

### Changed

- Internal: `document.rs` is split into `document/types.rs`, `document/parse.rs` and `document/write/` (elements, namespaces, helpers). Every public item keeps its path (`ttml_subtitle::document::*`), and parsing and serialization output are unchanged (#4574).

---

Published from tag `ttml-subtitle-v0.11.1`.
